//! The Git panel's state and its operations.

use std::path::PathBuf;

use gpui::{AppContext as _, Context, Entity, EventEmitter, SharedString, Subscription, Window};
use pica_git::{
    CancelToken, DiffSide, GitConfig, GitError, HttpsAuth, PullOutcome, PushPlan, Repo, RepoStatus,
    Resolution, is_pica_internal,
};

use super::diff::DiffView;
use super::view_model::{self, FileRow, Section};
use crate::components::{TextInput, TextInputEvent};
use crate::github;
use crate::i18n::{self, Locale};
use crate::model::WorkspaceModel;
use crate::sidebar::visibility::PanelGate;
use crate::task_center::{Completion, Progress, Scope, TaskHandle, TaskKind};

/// Work that needs the open documents saved first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GitAction {
    /// Commit what is staged.
    Commit,
    /// Fast-forward pull.
    Pull,
    /// Settle the conflicted file the user confirmed (the confirmed choice is
    /// kept by the panel).
    Resolve,
}

/// What the Git panel asks the workbench to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GitEvent {
    /// Save every document, then call [`GitPanel::proceed`] (or
    /// [`GitPanel::save_failed`]).
    SaveThen(GitAction),
    /// A pull or a conflict resolution changed files on disk; reconcile the open documents.
    Pulled,
    /// Open a file of the workspace in the editor.
    OpenFile(PathBuf),
}

/// What the panel knows about the repository.
#[derive(Clone, Debug)]
pub(crate) enum Load {
    /// The first read has not finished.
    Pending,
    /// A repository and its state.
    Ready {
        repo: Box<Repo>,
        status: Box<RepoStatus>,
    },
    /// The folder is not inside a repository.
    NoRepo,
    /// There is no `git` executable.
    GitMissing,
    /// Reading the repository failed.
    Failed(SharedString),
}

/// A line under the buttons: the latest result or error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Notice {
    pub(crate) text: SharedString,
    pub(crate) error: bool,
    /// Whether the line offers a button that opens the GitHub sign-in.
    pub(crate) offers_sign_in: bool,
}

/// What a background refresh brings back.
struct Snapshot {
    found: Option<(Repo, RepoStatus)>,
    diff: Option<pica_git::DiffText>,
}

/// The sidebar panel for the workspace's Git repository.
pub struct GitPanel {
    model: Entity<WorkspaceModel>,
    config: GitConfig,
    pub(crate) load: Load,
    pub(crate) rows: Vec<FileRow>,
    pub(crate) selected: Option<FileRow>,
    pub(crate) diff: Option<DiffView>,
    pub(crate) published_site: Option<crate::shell::site_publish::Publication>,
    pub(crate) notice: Option<Notice>,
    pub(crate) pending_push: Option<PushPlan>,
    /// A "keep local" / "take remote" waiting for the user's confirmation.
    pub(crate) pending_resolve: Option<(PathBuf, Resolution)>,
    pub(crate) message: Entity<TextInput>,
    running: Option<CancelToken>,
    /// The repository read in flight, if any.
    reading: Option<CancelToken>,
    /// Another read was asked for while one was in flight.
    refresh_queued: bool,
    /// Bumped whenever the answer of a read in flight is no longer wanted.
    generation: u64,
    pub(crate) activation_epoch: u64,
    gate: PanelGate,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<GitEvent> for GitPanel {}

impl Drop for GitPanel {
    fn drop(&mut self) {
        self.cancel_running();
        if let Some(cancel) = &self.reading {
            cancel.cancel();
        }
    }
}

impl GitPanel {
    /// Creates the panel for the workspace of `model`. It reads the
    /// repository when first shown.
    pub fn new(model: Entity<WorkspaceModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let message = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder(i18n::tr("git.message_placeholder"), window, cx)
                .aria_label(i18n::tr("git.message_placeholder"))
        });
        let subscriptions = vec![
            cx.subscribe(&message, |this, _, event: &TextInputEvent, cx| {
                if matches!(event, TextInputEvent::Submitted { .. }) {
                    this.request_commit(cx);
                }
            }),
            cx.observe_global_in::<Locale>(window, |this, window, cx| {
                let placeholder = i18n::tr("git.message_placeholder");
                this.message.update(cx, |field, cx| {
                    field.set_placeholder(placeholder.clone(), window, cx);
                    field.set_aria_label(placeholder, cx);
                });
                cx.notify();
            }),
        ];
        let mut gate = PanelGate::new();
        gate.set_visible(false);
        gate.admit(None, None);
        Self {
            model,
            config: GitConfig::system(),
            load: Load::Pending,
            rows: Vec::new(),
            selected: None,
            diff: None,
            published_site: None,
            notice: None,
            pending_push: None,
            pending_resolve: None,
            message,
            running: None,
            reading: None,
            refresh_queued: false,
            generation: 0,
            activation_epoch: 0,
            gate,
            _subscriptions: subscriptions,
        }
    }

    /// Replaces how git is run (the program and its environment). Test support
    /// only: tests use it to run git through the push shim.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_config(&mut self, config: GitConfig) {
        self.config = config;
    }

    /// Tells the panel whether it is on screen. A hidden panel does no Git
    /// work; it reads once when shown.
    pub fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.gate.set_visible(visible).is_some() {
            self.refresh(cx);
        }
    }

    /// How many repository reads were started.
    #[must_use]
    pub fn refreshes(&self) -> usize {
        self.gate.runs()
    }

    /// The repository state, once read.
    #[must_use]
    pub fn status(&self) -> Option<&RepoStatus> {
        match &self.load {
            Load::Ready { status, .. } => Some(status),
            _ => None,
        }
    }

    /// The file rows in display order.
    #[must_use]
    pub fn rows(&self) -> &[FileRow] {
        &self.rows
    }

    /// The row whose diff is shown.
    #[must_use]
    pub fn selected(&self) -> Option<&FileRow> {
        self.selected.as_ref()
    }

    /// The diff of the selected row.
    #[must_use]
    pub fn diff(&self) -> Option<&DiffView> {
        self.diff.as_ref()
    }

    /// The latest result or error text.
    #[must_use]
    pub fn notice_text(&self) -> Option<&str> {
        self.notice.as_ref().map(|notice| notice.text.as_ref())
    }

    /// The push waiting for the user's confirmation.
    #[must_use]
    pub fn pending_push(&self) -> Option<&PushPlan> {
        self.pending_push.as_ref()
    }

    /// Whether a Git operation is running.
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.running.is_some()
    }

    /// The commit message field.
    #[must_use]
    pub fn message_field(&self) -> &Entity<TextInput> {
        &self.message
    }

    /// Whether the folder is not in a repository.
    #[must_use]
    pub fn has_no_repository(&self) -> bool {
        matches!(self.load, Load::NoRepo)
    }

    /// Whether the `git` executable is missing.
    #[must_use]
    pub fn git_is_missing(&self) -> bool {
        matches!(self.load, Load::GitMissing)
    }

    fn start_task(
        &self,
        title: &'static str,
        cancel: &CancelToken,
        cx: &mut Context<Self>,
    ) -> Option<TaskHandle> {
        let stop = cancel.clone();
        TaskHandle::start(
            self.model.read(cx).task_center(),
            TaskKind::Git,
            Scope::Workspace,
            i18n::tr(title).to_string(),
            Progress::Indeterminate,
            move || stop.cancel(),
            cx,
        )
    }

    fn root(&self, cx: &gpui::App) -> PathBuf {
        self.model.read(cx).session().root().to_path_buf()
    }

    /// Reads the repository again (status, and the selected file's diff) on
    /// the background executor. A hidden panel only remembers that it owes a
    /// read. At most one read runs at a time: asking again while one is in
    /// flight stops it (its answer would be stale) and queues exactly one
    /// more read, however many requests arrive.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if !super::PLUGIN.enabled(cx) || !self.gate.admit(None, None) {
            return;
        }
        if let Some(reading) = &self.reading {
            reading.cancel();
            self.generation = self.generation.wrapping_add(1);
            self.refresh_queued = true;
            return;
        }
        self.gate.ran();
        let generation = self.generation;
        let cancel = CancelToken::new();
        self.reading = Some(cancel.clone());
        let task = self.start_task("tasks.git_status", &cancel, cx);
        let config = self.config.clone();
        let root = self.root(cx);
        let selection = self.selected.clone();
        let site_enabled = crate::shell::site_publish::PLUGIN.enabled(cx);
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let publication = site_enabled
                        .then(|| crate::shell::site_publish::last_publication(&root))
                        .flatten();
                    (
                        read_repository(&config, &root, selection.as_ref(), &cancel),
                        publication,
                    )
                })
                .await;
            finish_task(task, &outcome.0, cx);
            this.update(cx, |this, cx| {
                this.reading = None;
                if this.generation == generation {
                    if !matches!(outcome.0, Err(GitError::Cancelled)) {
                        this.published_site = outcome.1;
                        this.apply(outcome.0, cx);
                    } else {
                        cx.notify();
                    }
                }
                if std::mem::take(&mut this.refresh_queued) {
                    this.refresh(cx);
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn apply(&mut self, outcome: Result<Snapshot, GitError>, cx: &mut Context<Self>) {
        match outcome {
            Ok(Snapshot { found: None, .. }) => self.load = Load::NoRepo,
            Ok(Snapshot {
                found: Some((repo, status)),
                diff,
            }) => {
                self.rows = view_model::rows(&status);
                self.selected = self
                    .selected
                    .take()
                    .and_then(|old| self.rows.iter().find(|row| same_row(row, &old)).cloned());
                self.diff = self
                    .selected
                    .clone()
                    .zip(diff)
                    .map(|(row, diff)| DiffView::new(row, diff));
                self.load = Load::Ready {
                    repo: Box::new(repo),
                    status: Box::new(status),
                };
            }
            Err(GitError::GitNotFound) => self.load = Load::GitMissing,
            Err(error) => self.load = Load::Failed(view_model::describe(&error)),
        }
        cx.notify();
    }

    /// Selects `row` and loads its diff.
    pub fn select(&mut self, row: FileRow, cx: &mut Context<Self>) {
        self.pending_resolve = None;
        self.selected = Some(row);
        self.diff = None;
        // A read in flight looked at the previous selection.
        self.generation = self.generation.wrapping_add(1);
        self.refresh(cx);
    }

    /// Selects the row at `index`.
    pub fn select_index(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(row) = self.rows.get(index).cloned() {
            self.select(row, cx);
        }
    }

    /// Asks the workbench to open `row`'s file in the editor.
    pub fn open(&mut self, row: &FileRow, cx: &mut Context<Self>) {
        if !row.deleted {
            cx.emit(GitEvent::OpenFile(row.path.clone()));
        }
    }

    fn report(&mut self, error: &GitError, cx: &mut Context<Self>) {
        let cancelled = matches!(error, GitError::Cancelled);
        self.notice = Some(Notice {
            text: if cancelled {
                i18n::tr("git.cancelled")
            } else {
                view_model::describe(error)
            },
            error: !cancelled,
            offers_sign_in: github::PLUGIN.enabled(cx)
                && offers_sign_in(error, github::is_signed_in(cx)),
        });
        cx.notify();
    }

    fn say(&mut self, key: &str, args: &[(String, String)], cx: &mut Context<Self>) {
        self.notice = Some(Notice {
            text: i18n::text(key, args, key),
            error: false,
            offers_sign_in: false,
        });
        cx.notify();
    }

    /// Runs `work` on the background executor as the one running operation,
    /// with the push command the saved settings name, then `done` with its
    /// value; an error becomes the notice. Reads the repository again
    /// afterwards.
    fn run<T: Send + 'static>(
        &mut self,
        title: &'static str,
        work: impl FnOnce(&Repo, &CancelToken) -> Result<T, GitError> + Send + 'static,
        done: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !super::PLUGIN.enabled(cx) {
            return;
        }
        let Load::Ready { repo, .. } = &self.load else {
            return;
        };
        if self.running.is_some() {
            return;
        }
        let repo = (**repo).clone().with_push(super::push_command(cx));
        let cancel = CancelToken::new();
        self.running = Some(cancel.clone());
        let task = self.start_task(title, &cancel, cx);
        self.notice = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move { work(&repo, &cancel) })
                .await;
            finish_task(task, &outcome, cx);
            this.update_in(cx, |this, window, cx| {
                this.running = None;
                match outcome {
                    Ok(value) => done(this, value, window, cx),
                    Err(error) => this.report(&error, cx),
                }
                this.refresh(cx);
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn deactivate(&mut self, cx: &mut Context<Self>) {
        self.activation_epoch = self.activation_epoch.wrapping_add(1);
        self.cancel_running();
        if let Some(reading) = &self.reading {
            reading.cancel();
        }
        self.generation = self.generation.wrapping_add(1);
        self.refresh_queued = false;
        self.pending_push = None;
        self.pending_resolve = None;
        self.diff = None;
        self.load = Load::Pending;
        self.rows.clear();
        self.set_visible(false, cx);
    }

    /// Stops the running operation; its process is killed.
    pub fn cancel_running(&mut self) {
        if let Some(cancel) = &self.running {
            cancel.cancel();
        }
    }

    /// Stages `paths`.
    pub fn stage(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        self.run(
            "git.stage",
            move |repo, cancel| repo.stage(&paths, cancel),
            |_, (), _, _| {},
            window,
            cx,
        );
    }

    /// Unstages `paths`.
    pub fn unstage(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        self.run(
            "git.unstage",
            move |repo, cancel| repo.unstage(&paths, cancel),
            |_, (), _, _| {},
            window,
            cx,
        );
    }

    /// Every path in `section`, without Pica's own files.
    pub fn section_paths(&self, section: Section) -> Vec<PathBuf> {
        self.rows
            .iter()
            .filter(|row| row.section == section && !is_pica_internal(&row.path))
            .map(|row| row.path.clone())
            .collect()
    }

    /// Asks the user to confirm taking one side of a conflicted file, which
    /// replaces the file in the work tree. Only meaningful while a merge,
    /// rebase, cherry-pick or revert is in progress.
    pub fn request_resolve(
        &mut self,
        path: PathBuf,
        resolution: Resolution,
        cx: &mut Context<Self>,
    ) {
        if !self.is_running() && self.can_pick_side() {
            self.pending_resolve = Some((path, resolution));
            cx.notify();
        }
    }

    /// Withdraws the side waiting for confirmation.
    pub fn cancel_resolve(&mut self, cx: &mut Context<Self>) {
        self.pending_resolve = None;
        cx.notify();
    }

    /// The user confirmed: the workbench saves the open documents first, then
    /// the file is settled.
    pub fn confirm_resolve(&mut self, cx: &mut Context<Self>) {
        if self.pending_resolve.is_some() && !self.is_running() {
            cx.emit(GitEvent::SaveThen(GitAction::Resolve));
        }
    }

    /// The side waiting for the user's confirmation.
    #[must_use]
    pub fn pending_resolve(&self) -> Option<&(PathBuf, Resolution)> {
        self.pending_resolve.as_ref()
    }

    /// Whether the repository is in a state where a conflict has two sides to
    /// pick from; after a stash pop the file can only be edited and marked
    /// resolved.
    pub fn can_pick_side(&self) -> bool {
        matches!(&self.load, Load::Ready { status, .. } if status.in_progress.is_some())
    }

    fn resolve(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((path, resolution)) = self.pending_resolve.take() else {
            return;
        };
        let name = path.display().to_string();
        self.run(
            "tasks.git_resolve",
            move |repo, cancel| repo.resolve(&path, resolution, cancel),
            move |this, resolved, _, cx| {
                let args = [("path".to_owned(), name)];
                match resolved.backup {
                    Some(id) => {
                        let mut args = args.to_vec();
                        args.push(("id".to_owned(), id));
                        this.say("git.resolved", &args, cx);
                    }
                    None => this.say("git.resolved_plain", &args, cx),
                }
                cx.emit(GitEvent::Pulled);
            },
            window,
            cx,
        );
    }

    /// Starts a commit: the workbench saves the open documents first.
    pub fn request_commit(&mut self, cx: &mut Context<Self>) {
        if self.is_running() {
            return;
        }
        if self.message.read(cx).value(cx).trim().is_empty() {
            self.report(&GitError::EmptyMessage, cx);
            return;
        }
        cx.emit(GitEvent::SaveThen(GitAction::Commit));
    }

    /// Starts a fast-forward pull: the workbench saves the open documents
    /// first.
    pub fn request_pull(&mut self, cx: &mut Context<Self>) {
        if !self.is_running() {
            cx.emit(GitEvent::SaveThen(GitAction::Pull));
        }
    }

    /// The documents are saved: runs `action`.
    pub fn proceed(&mut self, action: GitAction, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            GitAction::Commit => self.commit(window, cx),
            GitAction::Pull => self.pull(window, cx),
            GitAction::Resolve => self.resolve(window, cx),
        }
    }

    /// Saving failed, so `action` was not run.
    pub fn save_failed(&mut self, cx: &mut Context<Self>) {
        self.pending_resolve = None;
        self.notice = Some(Notice {
            text: i18n::tr("git.save_failed"),
            error: true,
            offers_sign_in: false,
        });
        cx.notify();
    }

    fn commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let message = self.message.read(cx).value(cx).to_string();
        self.run(
            "git.commit",
            move |repo, cancel| repo.commit(&message, cancel),
            |this, committed, window, cx| {
                this.message
                    .update(cx, |field, cx| field.set_text("", window, cx));
                this.say("git.committed", &[("id".to_owned(), committed.id)], cx);
            },
            window,
            cx,
        );
    }

    /// Pulls once the GitHub credentials are known; see [`github::with_git_auth`].
    fn pull(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !github::PLUGIN.enabled(cx) {
            self.run_pull(None, window, cx);
            return;
        }
        let epoch = self.activation_epoch;
        let panel = cx.entity();
        github::with_git_auth(window, cx, move |auth, window, cx| {
            panel.update(cx, |this, cx| {
                if epoch == this.activation_epoch {
                    this.run_pull(auth, window, cx);
                }
            });
        });
    }

    fn run_pull(&mut self, auth: Option<HttpsAuth>, window: &mut Window, cx: &mut Context<Self>) {
        self.run(
            "git.pull",
            move |repo, cancel| repo.pull(cancel, auth.as_ref()),
            |this, outcome, _, cx| match outcome {
                PullOutcome::UpToDate => this.say("git.up_to_date", &[], cx),
                PullOutcome::FastForwarded { commits, changed } => {
                    this.say(
                        "git.pulled",
                        &[
                            ("commits".to_owned(), commits.to_string()),
                            ("files".to_owned(), changed.len().to_string()),
                        ],
                        cx,
                    );
                    cx.emit(GitEvent::Pulled);
                }
            },
            window,
            cx,
        );
    }

    /// Initializes a new local Git repository (`git init -b main`) in the
    /// workspace root and reloads the panel.
    pub fn init_repository(&mut self, cx: &mut Context<Self>) {
        if !super::PLUGIN.enabled(cx) || self.is_running() {
            return;
        }
        let root = self.root(cx);
        let config = self.config.clone();
        let cancel = CancelToken::new();
        self.running = Some(cancel.clone());
        let task = self.start_task("git.init_repository", &cancel, cx);
        self.notice = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_spawn(async move { Repo::init_with(&config, &root, &cancel) })
                .await;
            finish_task(task, &outcome, cx);
            this.update(cx, |this, cx| {
                this.running = None;
                match outcome {
                    Ok(_) => this.refresh(cx),
                    Err(error) => this.report(&error, cx),
                }
            })
            .ok();
        })
        .detach();
    }

    /// Starts "Create repository on GitHub…" for the workspace. The dialog names
    /// the repository, and the panel refreshes once it is linked as `origin`.
    pub fn create_repository(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.root(cx);
        let folder = github::folder_name(&root);
        let panel = cx.entity();
        let tasks = self.model.read(cx).task_center();
        github::create_repo::open(window, cx, root, &folder, tasks, move |_, cx| {
            panel.update(cx, |panel, cx| panel.refresh(cx));
        });
    }

    /// Works out what a push would do and asks the user to confirm it.
    pub fn request_push(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pending_push = None;
        let epoch = self.activation_epoch;
        self.run(
            "tasks.git_push_plan",
            |repo, cancel| repo.push_plan(cancel),
            move |this, plan, _, cx| {
                if this.activation_epoch == epoch {
                    this.pending_push = Some(plan);
                    cx.notify();
                }
            },
            window,
            cx,
        );
    }

    /// Withdraws the push waiting for confirmation.
    pub fn cancel_push(&mut self, cx: &mut Context<Self>) {
        self.pending_push = None;
        cx.notify();
    }

    /// Runs exactly the push the user was shown, once the GitHub credentials are
    /// known; see [`github::with_git_auth`].
    pub fn confirm_push(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(plan) = self.pending_push.take() else {
            return;
        };
        if !github::PLUGIN.enabled(cx) {
            self.run_push(plan, None, window, cx);
            return;
        }
        let epoch = self.activation_epoch;
        let panel = cx.entity();
        github::with_git_auth(window, cx, move |auth, window, cx| {
            panel.update(cx, |this, cx| {
                if epoch == this.activation_epoch {
                    this.run_push(plan, auth, window, cx);
                }
            });
        });
    }

    fn run_push(
        &mut self,
        plan: PushPlan,
        auth: Option<HttpsAuth>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.run(
            "git.push",
            move |repo, cancel| repo.push(&plan, cancel, auth.as_ref()).map(|()| plan),
            |this, plan, _, cx| {
                this.say(
                    "git.pushed",
                    &[
                        ("local".to_owned(), plan.local_branch),
                        ("remote".to_owned(), plan.remote),
                        ("branch".to_owned(), plan.remote_branch),
                    ],
                    cx,
                );
            },
            window,
            cx,
        );
    }
}

fn finish_task<T>(task: Option<TaskHandle>, result: &Result<T, GitError>, cx: &gpui::AsyncApp) {
    if let Some(task) = task {
        let (outcome, message) = match result {
            Ok(_) => (Completion::Succeeded, String::new()),
            Err(GitError::Cancelled) => (Completion::Cancelled, String::new()),
            Err(error) => (Completion::Failed, view_model::describe(error).to_string()),
        };
        cx.update(|cx| task.finish_simple(outcome, message, cx));
    }
}

fn same_row(a: &FileRow, b: &FileRow) -> bool {
    a.path == b.path && a.section == b.section
}

/// Whether a failure offers the GitHub sign-in: git asked for credentials that
/// nobody can supply while the account is signed out.
fn offers_sign_in(error: &GitError, signed_in: bool) -> bool {
    matches!(error, GitError::AuthenticationNeeded { .. }) && !signed_in
}

/// Discovers the repository, reads its status and, for a selected row, its
/// diff. Runs on the background executor.
fn read_repository(
    config: &GitConfig,
    root: &std::path::Path,
    selection: Option<&FileRow>,
    cancel: &CancelToken,
) -> Result<Snapshot, GitError> {
    let Some(repo) = Repo::discover(config, root, cancel)? else {
        return Ok(Snapshot {
            found: None,
            diff: None,
        });
    };
    let status = repo.status(cancel)?;
    let rows = view_model::rows(&status);
    let diff = selection
        .filter(|row| rows.iter().any(|r| same_row(r, row)))
        .map(|row| {
            let side = match row.section {
                Section::Staged => DiffSide::Staged,
                Section::Conflicts | Section::Changes => DiffSide::Unstaged,
            };
            repo.diff(&row.path, side, row.untracked, cancel)
        })
        .transpose()?;
    Ok(Snapshot {
        found: Some((repo, status)),
        diff,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_credential_prompt_offers_sign_in_only_while_signed_out() {
        let prompt = GitError::AuthenticationNeeded {
            detail: "could not read Username".to_owned(),
        };
        assert!(offers_sign_in(&prompt, false));
        assert!(!offers_sign_in(&prompt, true));
        let other = GitError::NoUpstream;
        assert!(!offers_sign_in(&other, false));
    }
}
