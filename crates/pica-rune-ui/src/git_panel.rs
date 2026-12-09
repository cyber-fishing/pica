//! Rune-native Git sidebar panel (`git` official plugin).
//!
//! All Git subprocess execution delegates to [`pica_git`] on worker threads
//! spawned via [`rune::task::spawn`]. Saving dirty open documents before a
//! commit, pull, or conflict resolution—and reconciling open buffers after a
//! pull or resolution—belongs to the workbench via [`GitHostAction`]. Document
//! text always remains in `pica-buffer`; the only [`TextEdit`] here is the
//! short commit message field.

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use pica_git::{
    BranchInfo, CancelToken, Change, Committed, ConflictKind, DiffLine, DiffSide, DiffText,
    GitConfig, GitError, HttpsAuth, InProgress, PullOutcome, PushCommand, PushPlan, Repo,
    RepoStatus, Resolution, Resolved, is_pica_internal,
};
use pica_publish::{GIT_REMOTE_KIND, Registry, StateStore};
use pica_workbench::panel_gate::PanelGate;
use pica_workspace::WorkspaceConfig;
use rune::{
    Color, Cursor, El, GrowthSpec, Icon, InputMode, ScrollSpec, TextEdit, TextStyle, Tx, Waker,
    col, edit_access, el, icon, row, text, text_input,
};
use rune_kit::diff::{DiffMode, DiffState, DiffView};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Dialog, IconButton, IconButtonVariant,
    Kit, SegmentedControl, Spinner, glyphs,
};

use crate::i18n::{SIMPLIFIED_CHINESE, current_locale, text as i18n_text, tr};
use crate::theme::{WorkbenchTheme, focus_color};

/// Root element key of the Git sidebar panel.
pub(crate) const GIT_PANEL_KEY: &str = "git-panel";
/// Element key of the Refresh button in the Git header.
pub(crate) const GIT_REFRESH_KEY: &str = "git-refresh";
/// Element key of the commit message input field.
pub(crate) const GIT_MESSAGE_INPUT_KEY: &str = "git-commit-message";
/// Element key of the Commit button.
pub(crate) const GIT_COMMIT_KEY: &str = "git-commit";
/// Element key of the Pull button.
pub(crate) const GIT_PULL_KEY: &str = "git-pull";
/// Element key of the Push button.
pub(crate) const GIT_PUSH_KEY: &str = "git-push";
/// Element key of the Cancel button shown while a Git operation is running.
pub(crate) const GIT_CANCEL_KEY: &str = "git-cancel-running";
/// Element key of the Initialize Git Repository button in the `NoRepo` state.
pub(crate) const GIT_INIT_KEY: &str = "git-init-repository";
/// Element key of the Create Repository on GitHub CTA button.
pub(crate) const GIT_CREATE_REPO_KEY: &str = "git-create-repository";
/// Element key of the Sign in with GitHub CTA button.
pub(crate) const GIT_SIGN_IN_KEY: &str = "git-sign-in";
/// Element key of the Retry button shown on `Failed` or `GitMissing` states.
pub(crate) const GIT_RETRY_KEY: &str = "git-retry";
/// Element key of the inline `rune_kit::diff::DiffView`.
pub(crate) const GIT_DIFF_VIEW_KEY: &str = "git-diff-view";
/// Element key of the Unified / Split segmented toggle above the diff viewer.
pub(crate) const GIT_DIFF_MODE_KEY: &str = "git-diff-mode";
/// Element key of the two-step Push confirmation dialog.
pub(crate) const GIT_PUSH_DIALOG_KEY: &str = "git-push-dialog";
/// Element key of the confirm button inside the Push confirmation dialog.
pub(crate) const GIT_PUSH_CONFIRM_KEY: &str = "git-push-confirm";
/// Element key of the cancel button inside the Push confirmation dialog.
pub(crate) const GIT_PUSH_CANCEL_KEY: &str = "git-push-cancel";
/// Element key of the conflict resolution confirmation dialog.
pub(crate) const GIT_RESOLVE_DIALOG_KEY: &str = "git-resolve-dialog";
/// Element key of the confirm button inside the conflict resolution dialog.
pub(crate) const GIT_RESOLVE_CONFIRM_KEY: &str = "git-resolve-confirm";
/// Element key of the cancel button inside the conflict resolution dialog.
pub(crate) const GIT_RESOLVE_CANCEL_KEY: &str = "git-resolve-cancel";
/// Element key of the Publish Website CTA button in the Git panel footer.
pub(crate) const GIT_PUBLISH_SITE_KEY: &str = "git-publish-site";

static ICON_GIT_BRANCH: Icon = Icon {
    name: "pica-git-branch",
    view: 16.0,
    body: concat!(
        r#"<circle cx="5" cy="3.5" r="1.5" stroke="currentColor" stroke-width="1.25" fill="none"/>"#,
        r#"<circle cx="5" cy="12.5" r="1.5" stroke="currentColor" stroke-width="1.25" fill="none"/>"#,
        r#"<circle cx="11.5" cy="5.5" r="1.5" stroke="currentColor" stroke-width="1.25" fill="none"/>"#,
        r#"<path d="M5 5V11M11.5 7C11.5 9.5 9 10 5 10" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" fill="none"/>"#,
    ),
};

static ICON_REFRESH: Icon = Icon {
    name: "pica-git-refresh",
    view: 16.0,
    body: concat!(
        r#"<path d="M13 8A5 5 0 1 1 11.4 4.3" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" fill="none"/>"#,
        r#"<path d="M11.5 2V4.75H8.75" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
    ),
};

/// On-demand HTTPS credentials provider supplied by the workbench when GitHub sign-in is active.
pub(crate) type HttpsAuthProvider = Arc<dyn Fn() -> Option<HttpsAuth> + Send + Sync>;

/// The file list section a row belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Section {
    /// Unresolved merge/rebase/cherry-pick/revert conflicts.
    Conflicts,
    /// Changes staged in the Git index.
    Staged,
    /// Unstaged working-tree modifications and untracked files.
    Changes,
}

/// One changed path in one Git panel section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FileRow {
    /// Path relative to the workspace folder.
    pub path: PathBuf,
    /// Section this row appears under.
    pub section: Section,
    /// Single-character status indicator: `A M D R C T`, `U` (untracked), or `!` (conflict).
    pub badge: &'static str,
    /// Whether Git does not track the file yet.
    pub untracked: bool,
    /// Whether the change removes the file (cannot be opened in the editor).
    pub deleted: bool,
    /// Specific conflict classification when `section == Section::Conflicts`.
    pub conflict: Option<ConflictKind>,
    /// Previous path when a staged row is a rename or copy.
    pub original: Option<PathBuf>,
}

impl FileRow {
    /// Workspace-relative display path normalized with `/` separators.
    #[must_use]
    pub(crate) fn label(&self) -> String {
        self.path.to_string_lossy().replace('\\', "/")
    }
}

/// Status or error line displayed beneath the commit/sync controls.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GitNotice {
    /// Localized status or failure description.
    pub text: String,
    /// Whether this notice represents a failure.
    pub error: bool,
    /// Whether to display a "Sign in with GitHub" CTA beside the notice.
    pub offers_sign_in: bool,
}

/// Summary of the workspace's most recent static-site publication.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PublishedSiteSummary {
    /// Human-readable destination title derived from validated publish settings.
    pub title: String,
    /// Public HTTP(S) URL of the published site, if configured.
    pub url: Option<String>,
    /// Unix timestamp in seconds when the publication succeeded.
    pub published_at: u64,
}

/// A planned push awaiting explicit user confirmation in the Push dialog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingPush {
    /// Exact branch, remote, URL, HEAD commit, and ahead count calculated by `Repo::push_plan`.
    pub plan: PushPlan,
    /// Exact push transport mode (`git push` vs `git send-pack`) captured when planning.
    pub command: PushCommand,
}

/// Git write/sync operation that requires all dirty open documents to be saved first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PendingGitOp {
    /// Commit staged changes using the commit message field.
    Commit,
    /// Fast-forward pull from the current branch's upstream.
    Pull,
    /// Resolve the confirmed conflict file (path and side held on [`GitPanelState`]).
    Resolve,
}

/// Outcome reported for a finished background Git task.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum GitTaskOutcome {
    /// The operation completed successfully.
    Succeeded,
    /// The operation was cancelled before completion.
    Cancelled,
    /// The operation failed with a localized explanation.
    Failed(String),
}

/// Host-level effect emitted by [`GitPanelState`] for the workbench to execute.
#[derive(Clone, Debug)]
pub(crate) enum GitHostAction {
    /// Save all dirty open documents, then call [`GitPanelState::proceed`] (or
    /// [`GitPanelState::save_failed`] if any document fails to save).
    SaveAllThen(PendingGitOp),
    /// A pull or conflict resolution modified files on disk; reconcile open buffers.
    ReconcileOpenDocs,
    /// Open a workspace-relative file in the editor.
    OpenFile(PathBuf),
    /// Open the GitHub sign-in flow.
    OpenGitHubSignIn,
    /// Open the "Create repository on GitHub…" dialog.
    OpenCreateGitHubRepo,
    /// Open the Publish Website wizard.
    OpenPublishWizard,
    /// Open an external HTTP(S) URL in the system browser.
    OpenExternalUrl(String),
    /// Register a newly started background Git task in the Task Center.
    TaskStarted {
        /// Per-panel task identifier.
        id: u64,
        /// Localized task label.
        title: String,
        /// Token cancelling the underlying `git` child process.
        cancel: CancelToken,
    },
    /// Mark a previously started background Git task as finished.
    TaskFinished {
        /// Identifier matching [`Self::TaskStarted`].
        id: u64,
        /// Final task outcome.
        outcome: GitTaskOutcome,
    },
    /// Display a transient status toast.
    Toast(String),
}

/// Repository discovery and status lifecycle for the Git panel.
#[derive(Clone, Debug)]
pub(crate) enum GitLoad {
    /// Initial repository read has not completed yet.
    Pending,
    /// Workspace is inside a readable Git repository.
    Ready {
        /// Discovered repository handle.
        repo: Box<Repo>,
        /// Latest parsed repository status.
        status: Box<RepoStatus>,
    },
    /// Workspace folder is not inside any Git repository.
    NoRepo,
    /// System `git` executable was not found on `PATH`.
    GitMissing,
    /// Reading the repository failed.
    Failed {
        /// Localized failure explanation.
        message: String,
        /// Whether to offer a "Sign in with GitHub" CTA alongside Retry.
        offers_sign_in: bool,
    },
}

/// Converts a saved `pica-settings` push mode into a [`pica_git::PushCommand`].
#[must_use]
pub(crate) fn git_push_command(command: pica_settings::PushCommand) -> PushCommand {
    match command {
        pica_settings::PushCommand::Push => PushCommand::Push,
        pica_settings::PushCommand::SendPack => PushCommand::SendPack,
    }
}

/// Localized label for a [`PushCommand`] (`git push` or `git send-pack`).
#[must_use]
pub(crate) fn push_command_label(command: PushCommand) -> String {
    match command {
        PushCommand::Push => tr("settings.push_command_push"),
        PushCommand::SendPack => tr("settings.push_command_send_pack"),
    }
}

fn change_letter(change: Change) -> &'static str {
    match change {
        Change::Added => "A",
        Change::Modified => "M",
        Change::Deleted => "D",
        Change::Renamed => "R",
        Change::Copied => "C",
        Change::TypeChanged => "T",
    }
}

/// Derives panel file rows in display order: Conflicts, Staged, then Changes.
///
/// Files with both staged and unstaged edits appear in both `Staged` and
/// `Changes`. Rename source paths are attached only to `Staged` rows.
#[must_use]
pub(crate) fn rows_from_status(status: &RepoStatus) -> Vec<FileRow> {
    let mut rows = Vec::new();
    for section in [Section::Conflicts, Section::Staged, Section::Changes] {
        for entry in &status.entries {
            let (badge, change, untracked) = match section {
                Section::Conflicts => (entry.conflict.map(|_| "!"), None, false),
                Section::Staged => (entry.index.map(change_letter), entry.index, false),
                Section::Changes if entry.untracked => (Some("U"), None, true),
                Section::Changes => (entry.worktree.map(change_letter), entry.worktree, false),
            };
            let Some(badge) = badge else { continue };
            rows.push(FileRow {
                path: entry.path.clone(),
                section,
                badge,
                untracked,
                deleted: change == Some(Change::Deleted),
                conflict: entry.conflict,
                original: entry
                    .original
                    .clone()
                    .filter(|_| section == Section::Staged),
            });
        }
    }
    rows
}

/// Formats the primary branch title (branch name, unborn branch, or detached HEAD).
#[must_use]
pub(crate) fn branch_title(branch: &BranchInfo) -> String {
    let Some(head) = &branch.head else {
        return tr("git.branch_detached");
    };
    if branch.unborn {
        return i18n_text(
            "git.branch_unborn",
            &[("branch".into(), head.clone())],
            head,
        );
    }
    head.clone()
}

/// Formats the upstream tracking line (`origin/main · 1 ahead, 2 behind`, or no upstream).
#[must_use]
pub(crate) fn upstream_line(branch: &BranchInfo) -> String {
    match (&branch.upstream, branch.ahead, branch.behind) {
        (Some(upstream), Some(ahead), Some(behind)) => i18n_text(
            "git.upstream_counts",
            &[
                ("upstream".into(), upstream.clone()),
                ("ahead".into(), ahead.to_string()),
                ("behind".into(), behind.to_string()),
            ],
            upstream,
        ),
        (Some(upstream), _, _) => upstream.clone(),
        (None, _, _) => tr("git.no_upstream"),
    }
}

/// Localized description of a [`ConflictKind`].
#[must_use]
pub(crate) fn conflict_text(kind: ConflictKind) -> String {
    tr(match kind {
        ConflictKind::BothModified => "git.conflict_both_modified",
        ConflictKind::BothAdded => "git.conflict_both_added",
        ConflictKind::BothDeleted => "git.conflict_both_deleted",
        ConflictKind::AddedByUs => "git.conflict_added_by_us",
        ConflictKind::AddedByThem => "git.conflict_added_by_them",
        ConflictKind::DeletedByUs => "git.conflict_deleted_by_us",
        ConflictKind::DeletedByThem => "git.conflict_deleted_by_them",
    })
}

/// Localized guidance for an in-progress multi-step Git operation.
#[must_use]
pub(crate) fn in_progress_text(operation: InProgress) -> String {
    tr(match operation {
        InProgress::Merge => "git.in_progress_merge",
        InProgress::Rebase => "git.in_progress_rebase",
        InProgress::CherryPick => "git.in_progress_cherry_pick",
        InProgress::Revert => "git.in_progress_revert",
    })
}

/// Explains a [`GitError`] in the active UI locale.
#[must_use]
pub(crate) fn describe_error(error: &GitError) -> String {
    let one = |k: &str, v: String| [(k.to_owned(), v)];
    match error {
        GitError::Timeout(_) => tr("git.err_timeout"),
        GitError::Busy => tr("git.err_busy"),
        GitError::AuthenticationNeeded { .. } => tr("git.err_auth"),
        GitError::IdentityMissing => tr("git.err_identity"),
        GitError::NoUpstream => tr("git.err_no_upstream"),
        GitError::NoRemote => tr("git.err_no_remote"),
        GitError::AmbiguousRemote(names) => i18n_text(
            "git.err_ambiguous_remote",
            &one("names", names.join(", ")),
            &error.to_string(),
        ),
        GitError::DetachedHead => tr("git.err_detached"),
        GitError::NotFastForward { ahead, behind } => i18n_text(
            "git.err_not_ff",
            &[
                ("ahead".into(), ahead.to_string()),
                ("behind".into(), behind.to_string()),
            ],
            &error.to_string(),
        ),
        GitError::PushRejected { .. } => tr("git.err_rejected"),
        GitError::PushTransportUnsupported { scheme } => i18n_text(
            "git.err_push_transport",
            &one("scheme", scheme.clone()),
            &error.to_string(),
        ),
        GitError::StalePlan => tr("git.err_stale"),
        GitError::NothingToCommit => tr("git.err_nothing"),
        GitError::EmptyMessage => tr("git.err_empty_message"),
        GitError::UnresolvedConflicts(n) => i18n_text(
            "git.err_conflicts",
            &one("count", n.to_string()),
            &error.to_string(),
        ),
        GitError::StagedOutsideWorkspace(n) => i18n_text(
            "git.err_outside",
            &one("count", n.to_string()),
            &error.to_string(),
        ),
        GitError::UnsafeRepoConfig { key } => i18n_text(
            "git.err_unsafe_config",
            &one("key", key.clone()),
            &error.to_string(),
        ),
        GitError::NoOperationInProgress => tr("git.err_no_operation"),
        GitError::PathOutsideWorkspace(path) => i18n_text(
            "git.err_outside_path",
            &one("path", path.display().to_string()),
            &error.to_string(),
        ),
        GitError::Failed {
            command, stderr, ..
        } => i18n_text(
            "git.err_failed",
            &[
                ("command".into(), command.clone()),
                ("detail".into(), stderr.clone()),
            ],
            &error.to_string(),
        ),
        GitError::GitNotFound
        | GitError::Cancelled
        | GitError::Io(_)
        | GitError::CredentialsInUrl
        | GitError::InvalidPublishTarget(_)
        | GitError::OriginExists(_)
        | GitError::UnsafePublishPath(_)
        | GitError::RootFileNotOwned { .. }
        | GitError::UnsafePublishCache { .. }
        | GitError::AlreadyRepository(_)
        | GitError::UnexpectedOutput(_) => i18n_text(
            "git.err_other",
            &one("detail", error.to_string()),
            &error.to_string(),
        ),
    }
}

/// Formats relative elapsed time since a site publication Unix timestamp.
#[must_use]
pub(crate) fn publication_age(published_at: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let age = now.saturating_sub(published_at);
    let (key, count) = if age >= 86_400 {
        ("site_publish.days_ago", age / 86_400)
    } else if age >= 3_600 {
        ("site_publish.hours_ago", age / 3_600)
    } else if age >= 60 {
        ("site_publish.minutes_ago", age / 60)
    } else {
        return tr("site_publish.just_now");
    };
    i18n_text(key, &[("count".into(), count.to_string())], "")
}

#[derive(Clone, Debug)]
struct DiffMeta {
    row: FileRow,
    truncated: bool,
    is_empty: bool,
    fallback_lines: Vec<(DiffLine, String)>,
}

#[derive(Clone, Debug)]
struct ListItem {
    key: String,
    kind: ListItemKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ListItemKind {
    Header(Section, usize),
    Row(usize),
}

struct Snapshot {
    found: Option<(Repo, RepoStatus)>,
    diff: Option<DiffText>,
}

enum OpResult {
    Init(Result<Repo, GitError>),
    Write(Result<(), GitError>),
    Commit(Result<Committed, GitError>),
    Pull(Result<PullOutcome, GitError>),
    Resolve(String, Result<Resolved, GitError>),
    PushPlan(PushCommand, Result<PushPlan, GitError>),
    Push(PushPlan, Result<(), GitError>),
}

impl OpResult {
    fn task_outcome(&self) -> GitTaskOutcome {
        match self {
            Self::Init(r) => task_outcome(r),
            Self::Write(r) | Self::Push(_, r) => task_outcome(r),
            Self::Commit(r) => task_outcome(r),
            Self::Pull(r) => task_outcome(r),
            Self::Resolve(_, r) => task_outcome(r),
            Self::PushPlan(_, r) => task_outcome(r),
        }
    }
}

#[allow(clippy::large_enum_variant)]
enum WorkerEvent {
    Snapshot {
        generation: u64,
        epoch: u64,
        task_id: u64,
        outcome: Result<Snapshot, GitError>,
        published_site: Option<PublishedSiteSummary>,
    },
    Op {
        epoch: u64,
        task_id: u64,
        result: OpResult,
    },
}

/// Complete state of the Rune Git sidebar panel.
///
/// Manages visibility gating ([`PanelGate`]), single-flight queued status
/// refreshes with generation/epoch guards, inline [`DiffState`], commit input,
/// conflict and two-step push confirmations, and host action emission.
pub(crate) struct GitPanelState {
    workspace_root: PathBuf,
    config: GitConfig,
    push_command: PushCommand,
    enabled: bool,
    github_enabled: bool,
    github_signed_in: bool,
    site_publish_enabled: bool,
    auth_provider: Option<HttpsAuthProvider>,
    load: GitLoad,
    rows: Vec<FileRow>,
    list_items: Vec<ListItem>,
    list_rev: u64,
    selected: Option<FileRow>,
    diff_meta: Option<DiffMeta>,
    diff_state: DiffState,
    published_site: Option<PublishedSiteSummary>,
    notice: Option<GitNotice>,
    pending_push: Option<PendingPush>,
    pending_resolve: Option<(PathBuf, Resolution)>,
    message: TextEdit,
    running: Option<CancelToken>,
    reading: Option<CancelToken>,
    refresh_queued: bool,
    generation: u64,
    activation_epoch: u64,
    next_task_id: u64,
    gate: PanelGate,
    sender: Sender<WorkerEvent>,
    receiver: Receiver<WorkerEvent>,
    waker: Option<Waker>,
    pending_actions: Vec<GitHostAction>,
}

impl Drop for GitPanelState {
    fn drop(&mut self) {
        self.cancel_running();
        if let Some(cancel) = &self.reading {
            cancel.cancel();
        }
    }
}

impl GitPanelState {
    /// Creates a hidden Git panel state bound to `workspace_root`.
    /// No `git` process runs until [`Self::set_visible`]`(true)` is called.
    #[must_use]
    pub(crate) fn new(workspace_root: impl Into<PathBuf>) -> Self {
        let (sender, receiver) = channel();
        let mut gate = PanelGate::with_visible(false);
        gate.admit(None, None);
        Self {
            workspace_root: workspace_root.into(),
            config: GitConfig::system(),
            push_command: PushCommand::Push,
            enabled: true,
            github_enabled: true,
            github_signed_in: false,
            site_publish_enabled: true,
            auth_provider: None,
            load: GitLoad::Pending,
            rows: Vec::new(),
            list_items: Vec::new(),
            list_rev: 0,
            selected: None,
            diff_meta: None,
            diff_state: DiffState::default(),
            published_site: None,
            notice: None,
            pending_push: None,
            pending_resolve: None,
            message: TextEdit::new(""),
            running: None,
            reading: None,
            refresh_queued: false,
            generation: 0,
            activation_epoch: 0,
            next_task_id: 1,
            gate,
            sender,
            receiver,
            waker: None,
            pending_actions: Vec::new(),
        }
    }

    /// Installs the Rune [`Waker`] so completed background workers wake the UI immediately.
    pub(crate) fn install_waker(&mut self, waker: Waker) {
        self.waker = Some(waker);
    }

    /// Replaces the Git program and environment configuration (test seam for local bare-repo
    /// and push-shim tests).
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn set_config(&mut self, config: GitConfig) {
        self.config = config;
    }

    /// Updates the workspace folder tracked by this panel and resets cached status.
    pub(crate) fn set_workspace_root(&mut self, root: impl Into<PathBuf>) {
        let next = root.into();
        if self.workspace_root == next {
            return;
        }
        self.workspace_root = next;
        self.reset_state(false);
        if self.gate.is_visible() && self.enabled {
            self.refresh();
        } else {
            self.gate.admit(None, None);
        }
    }

    /// Applies the saved `pica-settings` push command (`git push` vs `git send-pack`).
    pub(crate) fn set_push_command(&mut self, command: pica_settings::PushCommand) {
        self.push_command = git_push_command(command);
    }

    /// Updates whether the GitHub plugin is enabled and whether an account is signed in.
    pub(crate) fn set_github_context(&mut self, enabled: bool, signed_in: bool) {
        self.github_enabled = enabled;
        self.github_signed_in = signed_in;
    }

    /// Updates whether the static site publishing plugin is enabled.
    pub(crate) fn set_site_publish_enabled(&mut self, enabled: bool) {
        self.site_publish_enabled = enabled;
        if !enabled {
            self.published_site = None;
        }
    }

    /// Explicitly sets or clears the last published site summary.
    pub(crate) fn set_published_site(&mut self, summary: Option<PublishedSiteSummary>) {
        self.published_site = summary;
    }

    /// Installs an on-demand GitHub HTTPS credential provider for Pull and Push operations.
    pub(crate) fn set_auth_provider(&mut self, provider: Option<HttpsAuthProvider>) {
        self.auth_provider = provider;
    }

    /// Enables or disables the `git` plugin at runtime. Disabling immediately tears down
    /// in-flight tasks via [`Self::deactivate`].
    pub(crate) fn set_enabled(&mut self, enabled: bool) {
        if self.enabled == enabled {
            return;
        }
        self.enabled = enabled;
        if !enabled {
            self.deactivate();
        } else if self.gate.is_visible() {
            self.refresh();
        } else {
            self.gate.admit(None, None);
        }
    }

    /// Cancels all in-flight operations, retires pending confirmations, and resets panel state.
    pub(crate) fn deactivate(&mut self) {
        self.reset_state(true);
    }

    /// Updates sidebar visibility; refreshes once when becoming visible with deferred work.
    pub(crate) fn set_visible(&mut self, visible: bool) {
        if self.gate.set_visible(visible).is_some() && self.enabled {
            self.refresh();
        }
    }

    /// Current repository load state.
    #[must_use]
    pub(crate) fn load(&self) -> &GitLoad {
        &self.load
    }
    /// Latest parsed repository status when [`GitLoad::Ready`].
    #[must_use]
    pub(crate) fn status(&self) -> Option<&RepoStatus> {
        match &self.load {
            GitLoad::Ready { status, .. } => Some(status),
            _ => None,
        }
    }
    /// Current changed file rows in display order.
    #[must_use]
    pub(crate) fn rows(&self) -> &[FileRow] {
        &self.rows
    }
    /// Currently selected row whose inline diff is displayed.
    #[must_use]
    pub(crate) fn selected(&self) -> Option<&FileRow> {
        self.selected.as_ref()
    }
    /// Inline `rune_kit::diff::DiffState` backing [`DiffView`].
    #[must_use]
    pub(crate) fn diff_state(&self) -> &DiffState {
        &self.diff_state
    }
    /// Mutable access to [`DiffState`] for [`DiffView`] interactions and keyboard routing.
    pub(crate) fn diff_state_mut(&mut self) -> &mut DiffState {
        &mut self.diff_state
    }
    /// Current unified vs split diff presentation mode.
    #[must_use]
    pub(crate) fn diff_mode(&self) -> DiffMode {
        self.diff_state.mode()
    }
    /// Switches between [`DiffMode::Unified`] and [`DiffMode::Split`].
    pub(crate) fn set_diff_mode(&mut self, mode: DiffMode) {
        self.diff_state.set_mode(mode);
    }
    /// Whether an inline diff is currently loaded for the selected file.
    #[must_use]
    pub(crate) fn has_diff(&self) -> bool {
        self.diff_meta.is_some()
    }
    /// Whether the currently loaded diff was truncated at `pica_git::DIFF_LIMIT`.
    #[must_use]
    pub(crate) fn diff_truncated(&self) -> bool {
        self.diff_meta.as_ref().is_some_and(|m| m.truncated)
    }
    /// Latest status or failure notice.
    #[must_use]
    pub(crate) fn notice(&self) -> Option<&GitNotice> {
        self.notice.as_ref()
    }
    /// Text of the latest status or failure notice, if any.
    #[must_use]
    pub(crate) fn notice_text(&self) -> Option<&str> {
        self.notice.as_ref().map(|n| n.text.as_str())
    }
    /// Planned push currently awaiting confirmation in the Push dialog.
    #[must_use]
    pub(crate) fn pending_push(&self) -> Option<&PendingPush> {
        self.pending_push.as_ref()
    }
    /// Conflict resolution currently awaiting confirmation in the Resolve dialog.
    #[must_use]
    pub(crate) fn pending_resolve(&self) -> Option<&(PathBuf, Resolution)> {
        self.pending_resolve.as_ref()
    }
    /// Summary of the workspace's last successful static-site publication.
    #[must_use]
    pub(crate) fn published_site(&self) -> Option<&PublishedSiteSummary> {
        self.published_site.as_ref()
    }
    /// Current commit message text.
    #[must_use]
    pub(crate) fn message(&self) -> &str {
        &self.message.text
    }
    /// Mutable access to the commit message [`TextEdit`].
    pub(crate) fn message_edit(&mut self) -> &mut TextEdit {
        &mut self.message
    }
    /// Programmatically replaces the commit message input text.
    pub(crate) fn set_message(&mut self, value: impl Into<String>) {
        self.message = TextEdit::new(value.into());
    }
    /// Whether a write or network Git operation is currently executing.
    #[must_use]
    pub(crate) fn is_running(&self) -> bool {
        self.running.is_some()
    }
    /// Whether a background status/diff read is currently executing.
    #[must_use]
    pub(crate) fn is_reading(&self) -> bool {
        self.reading.is_some()
    }
    /// Whether the panel is currently visible to the user.
    #[must_use]
    pub(crate) fn is_visible(&self) -> bool {
        self.gate.is_visible()
    }
    /// Number of repository status refreshes started so far.
    #[must_use]
    pub(crate) fn refreshes(&self) -> usize {
        self.gate.runs()
    }
    /// Configured push command (`git push` vs `git send-pack`).
    #[must_use]
    pub(crate) fn push_command(&self) -> PushCommand {
        self.push_command
    }
    /// Whether the folder is not inside any Git repository.
    #[must_use]
    pub(crate) fn has_no_repository(&self) -> bool {
        matches!(self.load, GitLoad::NoRepo)
    }
    /// Whether `git` could not be found on `PATH`.
    #[must_use]
    pub(crate) fn git_is_missing(&self) -> bool {
        matches!(self.load, GitLoad::GitMissing)
    }
    /// Monotonic activation epoch bumped on deactivation or workspace change.
    #[must_use]
    pub(crate) fn activation_epoch(&self) -> u64 {
        self.activation_epoch
    }
    /// Whether the repository is in a merge, rebase, cherry-pick, or revert with two sides.
    #[must_use]
    pub(crate) fn can_pick_side(&self) -> bool {
        matches!(&self.load, GitLoad::Ready { status, .. } if status.in_progress.is_some())
    }

    /// Returns every path in `section`, excluding Pica's internal `.pica-*` files.
    #[must_use]
    pub(crate) fn section_paths(&self, section: Section) -> Vec<PathBuf> {
        self.rows
            .iter()
            .filter(|row| row.section == section && !is_pica_internal(&row.path))
            .map(|row| row.path.clone())
            .collect()
    }

    /// Drains all queued [`GitHostAction`]s without polling background workers.
    pub(crate) fn take_actions(&mut self) -> Vec<GitHostAction> {
        std::mem::take(&mut self.pending_actions)
    }

    /// Schedules a single-flight background refresh of repository status, selected diff,
    /// and last published site summary.
    pub(crate) fn refresh(&mut self) {
        if !self.enabled || !self.gate.admit(None, None) {
            return;
        }
        if let Some(reading) = &self.reading {
            reading.cancel();
            self.generation = self.generation.wrapping_add(1);
            self.refresh_queued = true;
            return;
        }
        self.gate.ran();
        let (generation, epoch, cancel) =
            (self.generation, self.activation_epoch, CancelToken::new());
        self.reading = Some(cancel.clone());
        let task_id = self.start_task("tasks.git_status", &cancel);
        let (config, root, selection, site_enabled) = (
            self.config.clone(),
            self.workspace_root.clone(),
            self.selected.clone(),
            self.site_publish_enabled,
        );
        let (sender, waker) = (self.sender.clone(), self.waker.clone());
        if rune::task::spawn("pica-git-status".to_owned(), move || {
            let published_site = site_enabled.then(|| read_last_publication(&root)).flatten();
            let outcome = read_repository(&config, &root, selection.as_ref(), &cancel);
            send_and_wake(
                &sender,
                &waker,
                WorkerEvent::Snapshot {
                    generation,
                    epoch,
                    task_id,
                    outcome,
                    published_site,
                },
            );
        })
        .is_err()
        {
            self.reading = None;
            let message = tr("git.failed_title");
            self.finish_task(task_id, GitTaskOutcome::Failed(message.clone()));
            self.load = GitLoad::Failed {
                message,
                offers_sign_in: false,
            };
        }
    }

    /// Drains completed background worker results, updates panel state, and returns
    /// every [`GitHostAction`] emitted during this poll cycle.
    pub(crate) fn poll(&mut self) -> Vec<GitHostAction> {
        while let Ok(event) = self.receiver.try_recv() {
            self.handle_worker_event(event);
        }
        self.take_actions()
    }

    /// Selects `row` and triggers an inline diff read.
    pub(crate) fn select(&mut self, row: FileRow) {
        self.pending_resolve = None;
        self.selected = Some(row);
        self.clear_diff();
        self.generation = self.generation.wrapping_add(1);
        self.refresh();
    }

    /// Selects the file row at `index` in [`Self::rows`].
    pub(crate) fn select_index(&mut self, index: usize) {
        if let Some(row) = self.rows.get(index).cloned() {
            self.select(row);
        }
    }

    /// Asks the workbench to open `row`'s file in the editor (ignored for deleted files).
    pub(crate) fn open_row(&mut self, row: &FileRow) {
        if !row.deleted {
            self.emit(GitHostAction::OpenFile(row.path.clone()));
        }
    }

    /// Cancels the currently running write or network Git child process, if any.
    pub(crate) fn cancel_running(&mut self) {
        if let Some(cancel) = &self.running {
            cancel.cancel();
        }
    }

    /// Initializes a new local Git repository (`git init -b main`) in `workspace_root`.
    pub(crate) fn init_repository(&mut self) {
        if !self.enabled || self.is_running() {
            return;
        }
        let (root, config, epoch) = (
            self.workspace_root.clone(),
            self.config.clone(),
            self.activation_epoch,
        );
        let cancel = CancelToken::new();
        self.running = Some(cancel.clone());
        self.notice = None;
        let task_id = self.start_task("git.init_repository", &cancel);
        let (sender, waker) = (self.sender.clone(), self.waker.clone());
        if rune::task::spawn("pica-git-init".to_owned(), move || {
            let result = OpResult::Init(Repo::init_with(&config, &root, &cancel));
            send_and_wake(
                &sender,
                &waker,
                WorkerEvent::Op {
                    epoch,
                    task_id,
                    result,
                },
            );
        })
        .is_err()
        {
            self.handle_spawn_failure(task_id);
        }
    }

    /// Stages `paths` (defensively filtering out Pica's internal `.pica-*` files).
    pub(crate) fn stage(&mut self, paths: Vec<PathBuf>) {
        let paths: Vec<PathBuf> = paths.into_iter().filter(|p| !is_pica_internal(p)).collect();
        if paths.is_empty() {
            return;
        }
        self.spawn_repo_op(
            "pica-git-stage",
            "git.stage",
            self.push_command,
            move |repo, cancel| OpResult::Write(repo.stage(&paths, cancel)),
        );
    }

    /// Unstages `paths` without modifying working-tree files.
    pub(crate) fn unstage(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        self.spawn_repo_op(
            "pica-git-unstage",
            "git.unstage",
            self.push_command,
            move |repo, cancel| OpResult::Write(repo.unstage(&paths, cancel)),
        );
    }

    /// Stages every non-internal path in `section`.
    pub(crate) fn stage_section(&mut self, section: Section) {
        let paths = self.section_paths(section);
        self.stage(paths);
    }

    /// Unstages every non-internal path in `section`.
    pub(crate) fn unstage_section(&mut self, section: Section) {
        let paths = self.section_paths(section);
        self.unstage(paths);
    }

    /// Validates the commit message and asks the workbench to save all open documents first.
    pub(crate) fn request_commit(&mut self) {
        if !self.enabled || self.is_running() {
            return;
        }
        if self.message.text.trim().is_empty() {
            self.report_error(&GitError::EmptyMessage);
            return;
        }
        self.emit(GitHostAction::SaveAllThen(PendingGitOp::Commit));
    }

    /// Asks the workbench to save all open documents before running a fast-forward pull.
    pub(crate) fn request_pull(&mut self) {
        if self.enabled && !self.is_running() {
            self.emit(GitHostAction::SaveAllThen(PendingGitOp::Pull));
        }
    }

    /// Opens the conflict resolution confirmation dialog for `path` and `resolution`.
    pub(crate) fn request_resolve(&mut self, path: PathBuf, resolution: Resolution) {
        if !self.is_running() && self.can_pick_side() {
            self.pending_resolve = Some((path, resolution));
        }
    }

    /// Dismisses the pending conflict resolution confirmation dialog.
    pub(crate) fn cancel_resolve(&mut self) {
        self.pending_resolve = None;
    }

    /// Confirms the pending conflict resolution: saves open documents first, then settles.
    pub(crate) fn confirm_resolve(&mut self) {
        if self.pending_resolve.is_some() && !self.is_running() {
            self.emit(GitHostAction::SaveAllThen(PendingGitOp::Resolve));
        }
    }

    /// Runs `op` after the workbench successfully saved every dirty open document.
    pub(crate) fn proceed(&mut self, op: PendingGitOp, auth: Option<HttpsAuth>) {
        if !self.enabled || self.is_running() {
            return;
        }
        match op {
            PendingGitOp::Commit => {
                let message = self.message.text.clone();
                self.spawn_repo_op(
                    "pica-git-commit",
                    "git.commit",
                    self.push_command,
                    move |repo, cancel| OpResult::Commit(repo.commit(&message, cancel)),
                );
            }
            PendingGitOp::Pull => {
                let auth = auth.or_else(|| self.resolve_auth());
                self.spawn_repo_op(
                    "pica-git-pull",
                    "git.pull",
                    self.push_command,
                    move |repo, cancel| OpResult::Pull(repo.pull(cancel, auth.as_ref())),
                );
            }
            PendingGitOp::Resolve => {
                let Some((path, resolution)) = self.pending_resolve.take() else {
                    return;
                };
                let label = path.to_string_lossy().replace('\\', "/");
                self.spawn_repo_op(
                    "pica-git-resolve",
                    "tasks.git_resolve",
                    self.push_command,
                    move |repo, cancel| {
                        OpResult::Resolve(label, repo.resolve(&path, resolution, cancel))
                    },
                );
            }
        }
    }

    /// Aborts the pending commit/pull/resolve because saving dirty open documents failed.
    pub(crate) fn save_failed(&mut self) {
        self.pending_resolve = None;
        let message = tr("git.save_failed");
        self.notice = Some(GitNotice {
            text: message.clone(),
            error: true,
            offers_sign_in: false,
        });
        self.emit(GitHostAction::Toast(message));
    }

    /// Step 1 of Push: computes [`PushPlan`] off-thread and opens the Push confirmation dialog.
    pub(crate) fn request_push(&mut self) {
        if !self.enabled || self.is_running() {
            return;
        }
        self.pending_push = None;
        let command = self.push_command;
        self.spawn_repo_op(
            "pica-git-push-plan",
            "tasks.git_push_plan",
            command,
            move |repo, cancel| OpResult::PushPlan(command, repo.push_plan(cancel)),
        );
    }

    /// Dismisses the Push confirmation dialog without contacting the remote.
    pub(crate) fn cancel_push(&mut self) {
        self.pending_push = None;
    }

    /// Step 2 of Push: executes the exact [`PendingPush`] shown in the confirmation dialog,
    /// honoring optional [`HttpsAuth`] (or the installed [`HttpsAuthProvider`]).
    pub(crate) fn confirm_push(&mut self, auth: Option<HttpsAuth>) {
        let Some(pending) = self.pending_push.take() else {
            return;
        };
        let auth = auth.or_else(|| self.resolve_auth());
        let plan = pending.plan;
        self.spawn_repo_op(
            "pica-git-push",
            "git.push",
            pending.command,
            move |repo, cancel| {
                let outcome = repo.push(&plan, cancel, auth.as_ref());
                OpResult::Push(plan, outcome)
            },
        );
    }

    /// Emits [`GitHostAction::OpenGitHubSignIn`].
    pub(crate) fn request_github_sign_in(&mut self) {
        self.emit(GitHostAction::OpenGitHubSignIn);
    }
    /// Emits [`GitHostAction::OpenCreateGitHubRepo`].
    pub(crate) fn request_create_github_repo(&mut self) {
        self.emit(GitHostAction::OpenCreateGitHubRepo);
    }
    /// Emits [`GitHostAction::OpenPublishWizard`].
    pub(crate) fn request_publish_wizard(&mut self) {
        self.emit(GitHostAction::OpenPublishWizard);
    }
    /// Emits [`GitHostAction::OpenExternalUrl`] if `url` is a valid HTTP(S) URL.
    pub(crate) fn open_external_url(&mut self, url: String) {
        if is_http_url(&url) {
            self.emit(GitHostAction::OpenExternalUrl(url));
        }
    }

    /// Loads `diff` for `row` into the inline [`DiffState`] via [`rune_kit::diff::parse`],
    /// preserving [`DiffMode`] and populating a fallback line list for combined conflict diffs.
    pub(crate) fn load_diff(&mut self, row: FileRow, diff: DiffText) {
        let is_empty = diff.text.trim().is_empty();
        let files = rune_kit::diff::parse(&diff.text);
        let fallback_lines = if files.is_empty() && !is_empty {
            diff.text
                .lines()
                .map(|l| (DiffLine::of(l), l.to_owned()))
                .collect()
        } else {
            Vec::new()
        };
        self.diff_state.set_files(files);
        self.diff_meta = Some(DiffMeta {
            row,
            truncated: diff.truncated,
            is_empty,
            fallback_lines,
        });
    }

    fn reset_state(&mut self, hide: bool) {
        self.activation_epoch = self.activation_epoch.wrapping_add(1);
        self.generation = self.generation.wrapping_add(1);
        self.cancel_running();
        if let Some(cancel) = self.reading.take() {
            cancel.cancel();
        }
        self.running = None;
        self.refresh_queued = false;
        self.pending_push = None;
        self.pending_resolve = None;
        self.selected = None;
        self.clear_diff();
        self.notice = None;
        self.published_site = None;
        self.load = GitLoad::Pending;
        self.rows.clear();
        self.rebuild_list_items();
        if hide {
            self.gate.set_visible(false);
        }
    }

    fn spawn_repo_op(
        &mut self,
        thread_name: &'static str,
        title_key: &'static str,
        push_command: PushCommand,
        work: impl FnOnce(&Repo, &CancelToken) -> OpResult + Send + 'static,
    ) {
        if !self.enabled || self.is_running() {
            return;
        }
        let GitLoad::Ready { repo, .. } = &self.load else {
            return;
        };
        let repo = (**repo).clone().with_push(push_command);
        let (epoch, cancel) = (self.activation_epoch, CancelToken::new());
        self.running = Some(cancel.clone());
        self.notice = None;
        let task_id = self.start_task(title_key, &cancel);
        let (sender, waker) = (self.sender.clone(), self.waker.clone());
        if rune::task::spawn(thread_name.to_owned(), move || {
            let result = work(&repo, &cancel);
            send_and_wake(
                &sender,
                &waker,
                WorkerEvent::Op {
                    epoch,
                    task_id,
                    result,
                },
            );
        })
        .is_err()
        {
            self.handle_spawn_failure(task_id);
        }
    }

    fn handle_spawn_failure(&mut self, task_id: u64) {
        self.running = None;
        let message = tr("git.failed_title");
        self.finish_task(task_id, GitTaskOutcome::Failed(message.clone()));
        self.notice = Some(GitNotice {
            text: message,
            error: true,
            offers_sign_in: false,
        });
    }

    fn handle_worker_event(&mut self, event: WorkerEvent) {
        match event {
            WorkerEvent::Snapshot {
                generation,
                epoch,
                task_id,
                outcome,
                published_site,
            } => {
                self.finish_task(task_id, task_outcome(&outcome));
                self.reading = None;
                if epoch == self.activation_epoch
                    && generation == self.generation
                    && !matches!(outcome, Err(GitError::Cancelled))
                {
                    self.published_site = published_site;
                    self.apply_snapshot(outcome);
                }
                if std::mem::take(&mut self.refresh_queued) && self.enabled {
                    self.refresh();
                }
            }
            WorkerEvent::Op {
                epoch,
                task_id,
                result,
            } => {
                self.finish_task(task_id, result.task_outcome());
                self.running = None;
                if epoch != self.activation_epoch {
                    return;
                }
                let mut should_refresh = true;
                match result {
                    OpResult::Init(Ok(_)) => {}
                    OpResult::Init(Err(error)) => {
                        self.report_error(&error);
                        should_refresh = false;
                    }
                    OpResult::Write(Ok(())) => {}
                    OpResult::Write(Err(error)) => self.report_error(&error),
                    OpResult::Commit(Ok(committed)) => {
                        self.message = TextEdit::new("");
                        self.say("git.committed", &[("id".into(), committed.id)]);
                    }
                    OpResult::Commit(Err(error)) => self.report_error(&error),
                    OpResult::Pull(Ok(PullOutcome::UpToDate)) => self.say("git.up_to_date", &[]),
                    OpResult::Pull(Ok(PullOutcome::FastForwarded { commits, changed })) => {
                        self.say(
                            "git.pulled",
                            &[
                                ("commits".into(), commits.to_string()),
                                ("files".into(), changed.len().to_string()),
                            ],
                        );
                        self.emit(GitHostAction::ReconcileOpenDocs);
                    }
                    OpResult::Pull(Err(error)) => self.report_error(&error),
                    OpResult::Resolve(path, Ok(resolved)) => {
                        match resolved.backup {
                            Some(id) => self
                                .say("git.resolved", &[("path".into(), path), ("id".into(), id)]),
                            None => self.say("git.resolved_plain", &[("path".into(), path)]),
                        }
                        self.emit(GitHostAction::ReconcileOpenDocs);
                    }
                    OpResult::Resolve(_, Err(error)) => self.report_error(&error),
                    OpResult::PushPlan(command, Ok(plan)) => {
                        self.pending_push = Some(PendingPush { plan, command });
                    }
                    OpResult::PushPlan(_, Err(error)) => self.report_error(&error),
                    OpResult::Push(plan, Ok(())) => self.say(
                        "git.pushed",
                        &[
                            ("local".into(), plan.local_branch),
                            ("remote".into(), plan.remote),
                            ("branch".into(), plan.remote_branch),
                        ],
                    ),
                    OpResult::Push(_, Err(error)) => self.report_error(&error),
                }
                if should_refresh {
                    self.refresh();
                }
            }
        }
    }

    fn apply_snapshot(&mut self, outcome: Result<Snapshot, GitError>) {
        match outcome {
            Ok(Snapshot {
                found: Some((repo, status)),
                diff,
            }) => {
                self.rows = rows_from_status(&status);
                self.rebuild_list_items();
                self.selected = self
                    .selected
                    .take()
                    .and_then(|old| self.rows.iter().find(|row| same_row(row, &old)).cloned());
                match (self.selected.clone(), diff) {
                    (Some(row), Some(diff)) => self.load_diff(row, diff),
                    _ => self.clear_diff(),
                }
                self.load = GitLoad::Ready {
                    repo: Box::new(repo),
                    status: Box::new(status),
                };
            }
            other => {
                self.rows.clear();
                self.rebuild_list_items();
                self.selected = None;
                self.clear_diff();
                self.load = match other {
                    Ok(Snapshot { found: None, .. }) => GitLoad::NoRepo,
                    Err(GitError::GitNotFound) => GitLoad::GitMissing,
                    Err(error) => GitLoad::Failed {
                        message: describe_error(&error),
                        offers_sign_in: self.should_offer_sign_in(&error),
                    },
                    Ok(_) => GitLoad::Pending,
                };
            }
        }
    }

    fn clear_diff(&mut self) {
        self.diff_meta = None;
        self.diff_state.set_files(Vec::new());
    }

    fn rebuild_list_items(&mut self) {
        self.list_items.clear();
        for section in [Section::Conflicts, Section::Staged, Section::Changes] {
            let members: Vec<usize> = self
                .rows
                .iter()
                .enumerate()
                .filter(|(_, r)| r.section == section)
                .map(|(i, _)| i)
                .collect();
            if !members.is_empty() {
                self.list_items.push(ListItem {
                    key: format!("git-section-{section:?}"),
                    kind: ListItemKind::Header(section, members.len()),
                });
                for index in members {
                    let key = format!("git-row-{section:?}-{}", self.rows[index].label());
                    self.list_items.push(ListItem {
                        key,
                        kind: ListItemKind::Row(index),
                    });
                }
            }
        }
        self.list_rev = self.list_rev.wrapping_add(1);
    }

    fn should_offer_sign_in(&self, error: &GitError) -> bool {
        self.github_enabled
            && !self.github_signed_in
            && matches!(error, GitError::AuthenticationNeeded { .. })
    }

    fn resolve_auth(&self) -> Option<HttpsAuth> {
        self.github_enabled
            .then(|| self.auth_provider.as_ref().and_then(|provider| provider()))
            .flatten()
    }

    fn report_error(&mut self, error: &GitError) {
        let cancelled = matches!(error, GitError::Cancelled);
        let text = if cancelled {
            tr("git.cancelled")
        } else {
            describe_error(error)
        };
        self.notice = Some(GitNotice {
            text: text.clone(),
            error: !cancelled,
            offers_sign_in: self.should_offer_sign_in(error),
        });
        self.emit(GitHostAction::Toast(text));
    }

    fn say(&mut self, key: &str, args: &[(String, String)]) {
        let text = i18n_text(key, args, key);
        self.notice = Some(GitNotice {
            text: text.clone(),
            error: false,
            offers_sign_in: false,
        });
        self.emit(GitHostAction::Toast(text));
    }

    fn start_task(&mut self, title_key: &'static str, cancel: &CancelToken) -> u64 {
        let id = self.next_task_id;
        self.next_task_id = self.next_task_id.wrapping_add(1);
        self.emit(GitHostAction::TaskStarted {
            id,
            title: tr(title_key),
            cancel: cancel.clone(),
        });
        id
    }

    fn finish_task(&mut self, id: u64, outcome: GitTaskOutcome) {
        self.emit(GitHostAction::TaskFinished { id, outcome });
    }

    fn emit(&mut self, action: GitHostAction) {
        self.pending_actions.push(action);
    }
}

fn send_and_wake(sender: &Sender<WorkerEvent>, waker: &Option<Waker>, event: WorkerEvent) {
    if sender.send(event).is_ok()
        && let Some(wake) = waker
    {
        wake();
    }
}

fn task_outcome<T>(result: &Result<T, GitError>) -> GitTaskOutcome {
    match result {
        Ok(_) => GitTaskOutcome::Succeeded,
        Err(GitError::Cancelled) => GitTaskOutcome::Cancelled,
        Err(error) => GitTaskOutcome::Failed(describe_error(error)),
    }
}

fn same_row(a: &FileRow, b: &FileRow) -> bool {
    a.path == b.path && a.section == b.section
}

fn is_http_url(raw: &str) -> bool {
    url::Url::parse(raw).is_ok_and(|parsed| matches!(parsed.scheme(), "http" | "https"))
}

fn read_repository(
    config: &GitConfig,
    root: &Path,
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
    let rows = rows_from_status(&status);
    let diff = selection
        .filter(|row| rows.iter().any(|candidate| same_row(candidate, row)))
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

fn read_last_publication(root: &Path) -> Option<PublishedSiteSummary> {
    let state = StateStore::new(root, WorkspaceConfig::default())
        .load()
        .ok()?;
    let record = state.latest(GIT_REMOTE_KIND)?;
    let last = record.last.as_ref()?;
    let restored = Registry::builtin()
        .restore(&record.kind, &record.values)
        .ok()?;
    Some(PublishedSiteSummary {
        title: restored.title,
        url: last.url.clone().filter(|url| is_http_url(url)),
        published_at: last.at,
    })
}

/// Builds the Git sidebar panel element and mounts any open confirmation dialogs
/// above it via [`rune_kit::root`].
///
/// For full-window modal dialog centering inside the workbench shell, prefer
/// [`view_with_overlays`] and mount the returned overlays at the window root.
pub(crate) fn view<S: 'static>(
    state: &S,
    theme: WorkbenchTheme,
    get: impl for<'a> Fn(&'a S) -> &'a GitPanelState + Clone + 'static,
    get_mut: impl for<'a> Fn(&'a mut S) -> &'a mut GitPanelState + Clone + 'static,
    on_action: impl Fn(&mut S, GitHostAction, &mut Tx) + Clone + 'static,
) -> El {
    let (panel, overlays) = view_with_overlays(state, theme, get, get_mut, on_action);
    rune_kit::root(panel, overlays)
}

/// Builds the Git sidebar panel element alongside any active modal confirmation
/// dialogs (`Push` and `Conflict Resolve`) to mount on the window overlay layer.
pub(crate) fn view_with_overlays<S: 'static>(
    state: &S,
    theme: WorkbenchTheme,
    get: impl for<'a> Fn(&'a S) -> &'a GitPanelState + Clone + 'static,
    get_mut: impl for<'a> Fn(&'a mut S) -> &'a mut GitPanelState + Clone + 'static,
    on_action: impl Fn(&mut S, GitHostAction, &mut Tx) + Clone + 'static,
) -> (El, Vec<El>) {
    let kit = theme.kit();
    let panel = get(state);
    let body = match &panel.load {
        GitLoad::Ready { status, .. } => ready_view(
            state,
            panel,
            status,
            theme,
            &kit,
            get,
            get_mut.clone(),
            on_action.clone(),
        ),
        GitLoad::Pending => state_placeholder(
            theme,
            &kit,
            PlaceholderKind::Pending,
            get_mut.clone(),
            on_action.clone(),
        ),
        GitLoad::NoRepo => state_placeholder(
            theme,
            &kit,
            PlaceholderKind::NoRepo {
                github_enabled: panel.github_enabled,
                busy: panel.is_running(),
            },
            get_mut.clone(),
            on_action.clone(),
        ),
        GitLoad::GitMissing => state_placeholder(
            theme,
            &kit,
            PlaceholderKind::GitMissing,
            get_mut.clone(),
            on_action.clone(),
        ),
        GitLoad::Failed {
            message,
            offers_sign_in,
        } => state_placeholder(
            theme,
            &kit,
            PlaceholderKind::Failed {
                message: message.clone(),
                offers_sign_in: *offers_sign_in,
            },
            get_mut.clone(),
            on_action.clone(),
        ),
    };
    let footer = published_site_footer(panel, theme, &kit, get_mut.clone(), on_action.clone());
    let overlays = dialog_overlays(panel, theme, &kit, get_mut, on_action);
    let root = col()
        .key(GIT_PANEL_KEY)
        .w_full()
        .h_full()
        .min_h(0.0)
        .fill(theme.canvas)
        .child(el().w_full().grow(1.0).min_h(0.0).child(body))
        .children(footer);
    (root, overlays)
}

/// Builds modal confirmation dialogs (`Push` and `Resolve`) for `panel` when active.
pub(crate) fn dialog_overlays<S: 'static>(
    panel: &GitPanelState,
    theme: WorkbenchTheme,
    kit: &Kit,
    get_mut: impl for<'a> Fn(&'a mut S) -> &'a mut GitPanelState + Clone + 'static,
    on_action: impl Fn(&mut S, GitHostAction, &mut Tx) + Clone + 'static,
) -> Vec<El> {
    let mut overlays = Vec::new();
    if let Some(pending) = panel.pending_push() {
        build_push_dialog(
            pending,
            panel.is_running(),
            theme,
            kit,
            get_mut.clone(),
            on_action.clone(),
            &mut overlays,
        );
    }
    if let Some((path, resolution)) = panel.pending_resolve() {
        build_resolve_dialog(
            path,
            *resolution,
            panel.is_running(),
            theme,
            kit,
            get_mut,
            on_action,
            &mut overlays,
        );
    }
    overlays
}

fn dispatch<S: 'static>(
    state: &mut S,
    tx: &mut Tx,
    get_mut: &impl Fn(&mut S) -> &mut GitPanelState,
    on_action: &impl Fn(&mut S, GitHostAction, &mut Tx),
    mutate: impl FnOnce(&mut GitPanelState),
) {
    let actions = {
        let panel = get_mut(state);
        mutate(panel);
        panel.take_actions()
    };
    for action in actions {
        on_action(state, action, tx);
    }
}

#[allow(clippy::too_many_arguments)]
fn action_button<S: 'static>(
    label: String,
    variant: ButtonVariant,
    size: ControlSize,
    disabled: bool,
    key: impl Into<String>,
    kit: &Kit,
    get_mut: impl for<'a> Fn(&'a mut S) -> &'a mut GitPanelState + 'static,
    on_action: impl Fn(&mut S, GitHostAction, &mut Tx) + 'static,
    mutate: impl Fn(&mut GitPanelState) + 'static,
) -> El {
    Button::new(label)
        .variant(variant)
        .control_size(size)
        .disabled(disabled)
        .on_press_tx(move |s: &mut S, tx: &mut Tx| dispatch(s, tx, &get_mut, &on_action, &mutate))
        .build(kit)
        .key(key)
}

#[allow(clippy::too_many_arguments)]
fn action_icon_button<S: 'static>(
    glyph: &'static Icon,
    size: ControlSize,
    label: String,
    disabled: bool,
    key: impl Into<String>,
    kit: &Kit,
    get_mut: impl for<'a> Fn(&'a mut S) -> &'a mut GitPanelState + 'static,
    on_action: impl Fn(&mut S, GitHostAction, &mut Tx) + 'static,
    mutate: impl Fn(&mut GitPanelState) + 'static,
) -> El {
    IconButton::new(glyph)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(size)
        .label(label.clone())
        .help(label)
        .disabled(disabled)
        .on_press_tx(move |s: &mut S, tx: &mut Tx| dispatch(s, tx, &get_mut, &on_action, &mutate))
        .build(kit)
        .key(key)
}

#[allow(clippy::too_many_arguments)]
fn ready_view<S: 'static>(
    state: &S,
    panel: &GitPanelState,
    status: &RepoStatus,
    theme: WorkbenchTheme,
    kit: &Kit,
    get: impl for<'a> Fn(&'a S) -> &'a GitPanelState + Clone + 'static,
    get_mut: impl for<'a> Fn(&'a mut S) -> &'a mut GitPanelState + Clone + 'static,
    on_action: impl Fn(&mut S, GitHostAction, &mut Tx) + Clone + 'static,
) -> El {
    let busy = panel.is_running();
    let header = row()
        .w_full()
        .px(12.0)
        .py(8.0)
        .items_center()
        .justify_between()
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule)
        .child(
            row()
                .items_center()
                .gap(6.0)
                .child(icon(&ICON_GIT_BRANCH, 14.0).color(theme.muted))
                .child(
                    text(tr("git.panel"))
                        .font(TextStyle::new(13.0, 600.0).lh(18.0))
                        .color(theme.ink),
                ),
        )
        .child(action_icon_button(
            &ICON_REFRESH,
            ControlSize::Small,
            tr("git.refresh"),
            busy,
            GIT_REFRESH_KEY,
            kit,
            get_mut.clone(),
            on_action.clone(),
            GitPanelState::refresh,
        ));

    col()
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(header)
        .child(branch_section(status, theme))
        .child(commit_controls(
            panel,
            theme,
            kit,
            get_mut.clone(),
            on_action.clone(),
        ))
        .children(running_banner(
            panel,
            theme,
            kit,
            get_mut.clone(),
            on_action.clone(),
        ))
        .children(notice_banner(
            panel,
            theme,
            kit,
            get_mut.clone(),
            on_action.clone(),
        ))
        .children(no_remote_offer(
            panel,
            status,
            theme,
            kit,
            get_mut.clone(),
            on_action.clone(),
        ))
        .child(el().w_full().h(1.0).fill(theme.rule))
        .child(file_list_view(
            panel,
            theme,
            kit,
            get.clone(),
            get_mut.clone(),
            on_action.clone(),
        ))
        .children(conflict_controls(
            panel,
            theme,
            kit,
            get_mut.clone(),
            on_action,
        ))
        .children(diff_panel(state, panel, theme, kit, get, get_mut))
}

fn branch_section(status: &RepoStatus, theme: WorkbenchTheme) -> El {
    let mut block = col()
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(3.0)
        .child(
            text(branch_title(&status.branch))
                .font(TextStyle::new(13.0, 600.0).lh(18.0))
                .color(theme.ink)
                .truncate(),
        )
        .child(
            text(upstream_line(&status.branch))
                .font(theme.detail)
                .color(theme.muted)
                .truncate(),
        );
    if let Some(op) = status.in_progress {
        block = block.child(
            text(in_progress_text(op))
                .font(theme.detail)
                .color(theme.warning)
                .wrap(),
        );
    }
    if status.outside_changes > 0 {
        let note = i18n_text(
            "git.outside",
            &[("count".into(), status.outside_changes.to_string())],
            "",
        );
        block = block.child(text(note).font(theme.detail).color(theme.muted).wrap());
    }
    block
}

fn commit_controls<S: 'static>(
    panel: &GitPanelState,
    theme: WorkbenchTheme,
    kit: &Kit,
    get_mut: impl for<'a> Fn(&'a mut S) -> &'a mut GitPanelState + Clone + 'static,
    on_action: impl Fn(&mut S, GitHostAction, &mut Tx) + Clone + 'static,
) -> El {
    let busy = panel.is_running();
    let (edit_mut, submit_mut, submit_act) = (get_mut.clone(), get_mut.clone(), on_action.clone());
    col()
        .w_full()
        .px(12.0)
        .pb(8.0)
        .gap(6.0)
        .child(
            text_input(&panel.message, theme.ui)
                .key(GIT_MESSAGE_INPUT_KEY)
                .single_line()
                .input_mode(InputMode::Text)
                .placeholder(tr("git.message_placeholder"), theme.muted)
                .label(tr("git.message_placeholder"))
                .color(theme.ink)
                .caret(focus_color(theme), theme.selection)
                .w_full()
                .px(8.0)
                .py(6.0)
                .radius(6.0)
                .fill(theme.paper)
                .border(1.0, theme.rule)
                .on_edit(edit_access(move |s: &mut S| &mut edit_mut(s).message))
                .on_submit(move |s: &mut S, tx: &mut Tx| {
                    dispatch(
                        s,
                        tx,
                        &submit_mut,
                        &submit_act,
                        GitPanelState::request_commit,
                    );
                }),
        )
        .child(
            row()
                .w_full()
                .gap(6.0)
                .child(
                    action_button(
                        tr("git.commit"),
                        ButtonVariant::Contrast,
                        ControlSize::Small,
                        busy,
                        GIT_COMMIT_KEY,
                        kit,
                        get_mut.clone(),
                        on_action.clone(),
                        GitPanelState::request_commit,
                    )
                    .grow(1.0),
                )
                .child(
                    action_button(
                        tr("git.pull"),
                        ButtonVariant::Neutral,
                        ControlSize::Small,
                        busy,
                        GIT_PULL_KEY,
                        kit,
                        get_mut.clone(),
                        on_action.clone(),
                        GitPanelState::request_pull,
                    )
                    .grow(1.0),
                )
                .child(
                    action_button(
                        tr("git.push"),
                        ButtonVariant::Neutral,
                        ControlSize::Small,
                        busy,
                        GIT_PUSH_KEY,
                        kit,
                        get_mut,
                        on_action,
                        GitPanelState::request_push,
                    )
                    .grow(1.0),
                ),
        )
}

fn running_banner<S: 'static>(
    panel: &GitPanelState,
    theme: WorkbenchTheme,
    kit: &Kit,
    get_mut: impl for<'a> Fn(&'a mut S) -> &'a mut GitPanelState + Clone + 'static,
    on_action: impl Fn(&mut S, GitHostAction, &mut Tx) + Clone + 'static,
) -> Option<El> {
    panel.is_running().then(|| {
        row()
            .w_full()
            .px(12.0)
            .py(6.0)
            .items_center()
            .justify_between()
            .gap(8.0)
            .child(
                row()
                    .items_center()
                    .gap(6.0)
                    .child(Spinner::new().size(14.0).color(theme.muted).build(kit))
                    .child(
                        text(tr("git.running"))
                            .font(theme.detail)
                            .color(theme.muted),
                    ),
            )
            .child(action_button(
                tr("git.cancel"),
                ButtonVariant::Ghost,
                ControlSize::Small,
                false,
                GIT_CANCEL_KEY,
                kit,
                get_mut,
                on_action,
                GitPanelState::cancel_running,
            ))
    })
}

fn notice_banner<S: 'static>(
    panel: &GitPanelState,
    theme: WorkbenchTheme,
    kit: &Kit,
    get_mut: impl for<'a> Fn(&'a mut S) -> &'a mut GitPanelState + Clone + 'static,
    on_action: impl Fn(&mut S, GitHostAction, &mut Tx) + Clone + 'static,
) -> Option<El> {
    if panel.is_running() {
        return None;
    }
    let notice = panel.notice()?;
    let color = if notice.error {
        theme.error
    } else {
        theme.muted
    };
    let mut box_el = col().w_full().px(12.0).py(6.0).gap(6.0).child(
        text(notice.text.clone())
            .font(theme.detail)
            .color(color)
            .wrap(),
    );
    if notice.offers_sign_in && panel.github_enabled {
        box_el = box_el.child(action_button(
            tr("github.sign_in"),
            ButtonVariant::Contrast,
            ControlSize::Small,
            false,
            GIT_SIGN_IN_KEY,
            kit,
            get_mut,
            on_action,
            GitPanelState::request_github_sign_in,
        ));
    }
    Some(box_el)
}

fn no_remote_offer<S: 'static>(
    panel: &GitPanelState,
    status: &RepoStatus,
    theme: WorkbenchTheme,
    kit: &Kit,
    get_mut: impl for<'a> Fn(&'a mut S) -> &'a mut GitPanelState + Clone + 'static,
    on_action: impl Fn(&mut S, GitHostAction, &mut Tx) + Clone + 'static,
) -> Option<El> {
    (status.remotes.is_empty() && panel.github_enabled).then(|| {
        col()
            .w_full()
            .px(12.0)
            .py(6.0)
            .gap(6.0)
            .child(
                text(tr("git.no_remote_offer"))
                    .font(theme.detail)
                    .color(theme.muted)
                    .wrap(),
            )
            .child(action_button(
                tr("github.create_repository"),
                ButtonVariant::Outline,
                ControlSize::Small,
                false,
                GIT_CREATE_REPO_KEY,
                kit,
                get_mut,
                on_action,
                GitPanelState::request_create_github_repo,
            ))
    })
}

fn section_title(section: Section) -> String {
    tr(match section {
        Section::Conflicts => "git.section_conflicts",
        Section::Staged => "git.section_staged",
        Section::Changes => "git.section_changes",
    })
}

fn file_list_view<S: 'static>(
    panel: &GitPanelState,
    theme: WorkbenchTheme,
    kit: &Kit,
    get: impl for<'a> Fn(&'a S) -> &'a GitPanelState + Clone + 'static,
    get_mut: impl for<'a> Fn(&'a mut S) -> &'a mut GitPanelState + Clone + 'static,
    on_action: impl Fn(&mut S, GitHostAction, &mut Tx) + Clone + 'static,
) -> El {
    let count = panel.list_items.len();
    if count == 0 {
        return col()
            .key("git-files-empty")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .center()
            .gap(6.0)
            .px(16.0)
            .child(icon(&glyphs::CIRCLE_CHECK, 18.0).color(theme.saved))
            .child(text(tr("git.clean")).font(theme.detail).color(theme.muted));
    }
    let (key_get, build_get, kit_copy) = (get.clone(), get, kit.clone());
    let selected_sig = panel.selected.as_ref().map(|r| (r.section, r.path.clone()));
    let version = (panel.list_rev, selected_sig, panel.is_running(), theme.dark);

    let scroll = col()
        .key("git-files-scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(
            col()
                .key("git-file-rows")
                .w_full()
                .growth(GrowthSpec::default())
                .virtual_rows(
                    count,
                    28.0,
                    move |s: &S, index: usize| {
                        key_get(s)
                            .list_items
                            .get(index)
                            .map_or(Cow::Borrowed("git-empty"), |item| {
                                Cow::Borrowed(item.key.as_str())
                            })
                    },
                    move |s: &S, index: usize| {
                        let panel = build_get(s);
                        let Some(item) = panel.list_items.get(index) else {
                            return el();
                        };
                        match item.kind {
                            ListItemKind::Header(section, total) => section_header_row(
                                section,
                                total,
                                panel.is_running(),
                                theme,
                                &kit_copy,
                                get_mut.clone(),
                                on_action.clone(),
                            ),
                            ListItemKind::Row(row_index) => {
                                panel.rows.get(row_index).map_or_else(el, |row| {
                                    file_item_row(
                                        row_index,
                                        row,
                                        panel
                                            .selected
                                            .as_ref()
                                            .is_some_and(|sel| same_row(sel, row)),
                                        panel.is_running(),
                                        theme,
                                        &kit_copy,
                                        get_mut.clone(),
                                        on_action.clone(),
                                    )
                                })
                            }
                        }
                    },
                )
                .virtual_rows_version(version),
        );
    rune_kit::scroll_bar(kit, "git-files-scroll", "git-files-scrollbar", scroll)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
}

fn section_header_row<S: 'static>(
    section: Section,
    count: usize,
    busy: bool,
    theme: WorkbenchTheme,
    kit: &Kit,
    get_mut: impl for<'a> Fn(&'a mut S) -> &'a mut GitPanelState + Clone + 'static,
    on_action: impl Fn(&mut S, GitHostAction, &mut Tx) + Clone + 'static,
) -> El {
    let badge_variant = match section {
        Section::Conflicts => BadgeVariant::Danger,
        Section::Staged => BadgeVariant::Success,
        Section::Changes => BadgeVariant::Neutral,
    };
    let batch = match section {
        Section::Conflicts => None,
        Section::Staged => Some(("git-unstage-all", &glyphs::MINUS, "git.unstage_all")),
        Section::Changes => Some(("git-stage-all", &glyphs::PLUS, "git.stage_all")),
    };
    row()
        .w_full()
        .h(28.0)
        .px(12.0)
        .items_center()
        .justify_between()
        .child(
            row()
                .items_center()
                .gap(6.0)
                .child(
                    text(section_title(section))
                        .font(TextStyle::new(11.5, 600.0).lh(16.0))
                        .color(theme.muted),
                )
                .child(
                    Badge::new(count.to_string())
                        .variant(badge_variant)
                        .mono()
                        .build(kit),
                ),
        )
        .children(batch.map(|(key, glyph, tip)| {
            action_icon_button(
                glyph,
                ControlSize::Mini,
                tr(tip),
                busy,
                key,
                kit,
                get_mut,
                on_action,
                move |panel| {
                    if section == Section::Staged {
                        panel.unstage_section(section);
                    } else {
                        panel.stage_section(section);
                    }
                },
            )
        }))
}

#[allow(clippy::too_many_arguments)]
fn file_item_row<S: 'static>(
    row_index: usize,
    item: &FileRow,
    active: bool,
    busy: bool,
    theme: WorkbenchTheme,
    kit: &Kit,
    get_mut: impl for<'a> Fn(&'a mut S) -> &'a mut GitPanelState + Clone + 'static,
    on_action: impl Fn(&mut S, GitHostAction, &mut Tx) + Clone + 'static,
) -> El {
    let badge_color = match item.badge {
        "A" | "U" | "C" => theme.saved,
        "D" | "!" => theme.error,
        "R" | "T" => theme.info,
        _ => theme.warning,
    };
    let label = item.label();
    let display = match &item.original {
        Some(orig) => format!("{} → {label}", orig.to_string_lossy().replace('\\', "/")),
        None => label,
    };
    let (sel_mut, sel_act, dbl_mut, dbl_act, dbl_row) = (
        get_mut.clone(),
        on_action.clone(),
        get_mut.clone(),
        on_action.clone(),
        item.clone(),
    );

    let mut actions = row().items_center().gap(2.0);
    if !item.deleted {
        let open_row = item.clone();
        actions = actions.child(action_icon_button(
            &glyphs::FILE_TEXT,
            ControlSize::Mini,
            tr("git.open_file"),
            false,
            format!("git-open-{row_index}"),
            kit,
            get_mut.clone(),
            on_action.clone(),
            move |panel| panel.open_row(&open_row),
        ));
    }
    if item.section != Section::Conflicts {
        let (path, section) = (item.path.clone(), item.section);
        let (glyph, tip) = if section == Section::Staged {
            (&glyphs::MINUS, "git.unstage")
        } else {
            (&glyphs::PLUS, "git.stage")
        };
        actions = actions.child(action_icon_button(
            glyph,
            ControlSize::Mini,
            tr(tip),
            busy,
            format!("git-toggle-{row_index}"),
            kit,
            get_mut,
            on_action,
            move |panel| {
                if section == Section::Staged {
                    panel.unstage(vec![path.clone()]);
                } else {
                    panel.stage(vec![path.clone()]);
                }
            },
        ));
    }

    row()
        .w_full()
        .h(28.0)
        .px(8.0)
        .gap(4.0)
        .items_center()
        .radius(5.0)
        .fill(if active {
            theme.active_tab
        } else {
            Color::TRANSPARENT
        })
        .hover_fill(theme.hover)
        .child(
            row()
                .key(format!("git-select-{row_index}"))
                .grow(1.0)
                .min_w(0.0)
                .h_full()
                .px(4.0)
                .gap(6.0)
                .items_center()
                .cursor(Cursor::Pointer)
                .help(display.clone())
                .on_press_tx(move |s: &mut S, tx: &mut Tx| {
                    dispatch(s, tx, &sel_mut, &sel_act, |p| p.select_index(row_index));
                })
                .on_double_press_tx(move |s: &mut S, tx: &mut Tx| {
                    dispatch(s, tx, &dbl_mut, &dbl_act, |p| p.open_row(&dbl_row));
                })
                .child(
                    text(item.badge)
                        .font(TextStyle::new(11.5, 700.0).lh(16.0).mono())
                        .color(badge_color),
                )
                .child(text(display).font(theme.detail).color(theme.ink).truncate()),
        )
        .child(actions)
}

fn conflict_controls<S: 'static>(
    panel: &GitPanelState,
    theme: WorkbenchTheme,
    kit: &Kit,
    get_mut: impl for<'a> Fn(&'a mut S) -> &'a mut GitPanelState + Clone + 'static,
    on_action: impl Fn(&mut S, GitHostAction, &mut Tx) + Clone + 'static,
) -> Option<El> {
    let row_item = panel.selected()?;
    let kind = row_item.conflict?;
    let busy = panel.is_running();
    let mut buttons = row().w_full().gap(6.0);
    if panel.can_pick_side() {
        let (p_local, p_remote) = (row_item.path.clone(), row_item.path.clone());
        buttons = buttons
            .child(
                action_button(
                    tr("git.keep_local"),
                    ButtonVariant::Neutral,
                    ControlSize::Small,
                    busy,
                    "git-keep-local",
                    kit,
                    get_mut.clone(),
                    on_action.clone(),
                    move |p| p.request_resolve(p_local.clone(), Resolution::KeepLocal),
                )
                .grow(1.0),
            )
            .child(
                action_button(
                    tr("git.take_remote"),
                    ButtonVariant::Neutral,
                    ControlSize::Small,
                    busy,
                    "git-take-remote",
                    kit,
                    get_mut.clone(),
                    on_action.clone(),
                    move |p| p.request_resolve(p_remote.clone(), Resolution::TakeRemote),
                )
                .grow(1.0),
            );
    }
    let stage_path = row_item.path.clone();
    buttons = buttons.child(
        action_button(
            tr("git.mark_resolved"),
            ButtonVariant::Outline,
            ControlSize::Small,
            busy,
            "git-mark-resolved",
            kit,
            get_mut,
            on_action,
            move |p| p.stage(vec![stage_path.clone()]),
        )
        .grow(1.0),
    );
    Some(
        col()
            .key("git-conflict-bar")
            .w_full()
            .px(12.0)
            .py(8.0)
            .gap(6.0)
            .border_sides([1.0, 0.0, 0.0, 0.0], theme.rule)
            .child(
                text(format!("{} — {}", row_item.label(), conflict_text(kind)))
                    .font(theme.detail)
                    .color(theme.warning)
                    .wrap(),
            )
            .child(buttons),
    )
}

fn diff_panel<S: 'static>(
    state: &S,
    panel: &GitPanelState,
    theme: WorkbenchTheme,
    kit: &Kit,
    get: impl for<'a> Fn(&'a S) -> &'a GitPanelState + Clone + 'static,
    get_mut: impl for<'a> Fn(&'a mut S) -> &'a mut GitPanelState + Clone + 'static,
) -> Option<El> {
    let meta = panel.diff_meta.as_ref()?;
    let side_label = match meta.row.section {
        Section::Staged => tr("git.diff_staged"),
        Section::Changes | Section::Conflicts => tr("git.diff_unstaged"),
    };
    let (unified_label, split_label) = if current_locale() == SIMPLIFIED_CHINESE {
        ("统一", "分栏")
    } else {
        ("Unified", "Split")
    };
    let selected_mode = usize::from(panel.diff_state.mode() == DiffMode::Split);
    let mode_mut = get_mut.clone();
    let mode_toggle = SegmentedControl::new(&[unified_label, split_label], Some(selected_mode))
        .label("Diff layout")
        .fit()
        .on_pick(move |s: &mut S, index: usize, _tx: &mut Tx| {
            mode_mut(s).set_diff_mode(if index == 1 {
                DiffMode::Split
            } else {
                DiffMode::Unified
            });
        })
        .build(kit)
        .key(GIT_DIFF_MODE_KEY);

    let body = if meta.is_empty {
        el().w_full().grow(1.0).min_h(0.0).px(12.0).py(10.0).child(
            text(tr("git.diff_empty"))
                .font(theme.detail)
                .color(theme.muted),
        )
    } else if !panel.diff_state.files().is_empty() {
        DiffView::new(
            move |s: &S| &get(s).diff_state,
            move |s: &mut S| &mut get_mut(s).diff_state,
        )
        .key(GIT_DIFF_VIEW_KEY)
        .look(theme.diff_look())
        .header_height(0.0)
        .scroll_bar(true)
        .build(state, kit)
    } else {
        fallback_diff_view(&meta.fallback_lines, theme)
    };

    Some(
        col()
            .key("git-diff-pane")
            .w_full()
            .h(260.0)
            .border_sides([1.0, 0.0, 0.0, 0.0], theme.rule)
            .child(
                row()
                    .w_full()
                    .px(10.0)
                    .py(6.0)
                    .gap(6.0)
                    .items_center()
                    .justify_between()
                    .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule)
                    .child(
                        text(format!("{} · {side_label}", meta.row.label()))
                            .font(theme.detail)
                            .color(theme.muted)
                            .truncate(),
                    )
                    .child(mode_toggle),
            )
            .child(body)
            .children(meta.truncated.then(|| {
                row()
                    .key("git-diff-truncated")
                    .w_full()
                    .px(10.0)
                    .py(5.0)
                    .border_sides([1.0, 0.0, 0.0, 0.0], theme.rule)
                    .child(
                        text(tr("git.diff_truncated"))
                            .font(theme.detail)
                            .color(theme.warning),
                    )
            })),
    )
}

fn fallback_diff_view(lines: &[(DiffLine, String)], theme: WorkbenchTheme) -> El {
    let mono = TextStyle::new(12.0, 400.0).lh(18.0).mono();
    let mut list = col()
        .key("git-diff-fallback")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(10.0)
        .py(6.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });
    for (index, (kind, line)) in lines.iter().enumerate() {
        let color = match kind {
            DiffLine::Added => theme.saved,
            DiffLine::Removed => theme.error,
            DiffLine::Hunk => theme.info,
            DiffLine::Header => theme.muted,
            DiffLine::Context => theme.ink,
        };
        list = list.child(
            text(line.clone())
                .key(format!("git-fallback-line-{index}"))
                .font(mono)
                .color(color),
        );
    }
    list
}

fn published_site_footer<S: 'static>(
    panel: &GitPanelState,
    theme: WorkbenchTheme,
    kit: &Kit,
    get_mut: impl for<'a> Fn(&'a mut S) -> &'a mut GitPanelState + Clone + 'static,
    on_action: impl Fn(&mut S, GitHostAction, &mut Tx) + Clone + 'static,
) -> Option<El> {
    if !panel.site_publish_enabled && panel.published_site.is_none() {
        return None;
    }
    let (pub_mut, pub_act) = (get_mut.clone(), on_action.clone());
    let label = if panel.published_site.is_some() {
        tr("site_publish.publish_again")
    } else {
        tr("site_publish.title")
    };
    let mut box_el = col()
        .key("git-publish-footer")
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(4.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], theme.rule);
    if let Some(site) = &panel.published_site {
        box_el = box_el
            .child(
                text(publication_age(site.published_at))
                    .font(theme.detail)
                    .color(theme.muted),
            )
            .child(
                text(site.title.clone())
                    .font(theme.ui)
                    .color(theme.ink)
                    .truncate(),
            );
        if let Some(url) = &site.url {
            let link_url = url.clone();
            box_el = box_el.child(
                el().key("git-published-url")
                    .cursor(Cursor::Pointer)
                    .on_press_tx(move |s: &mut S, tx: &mut Tx| {
                        let href = link_url.clone();
                        dispatch(s, tx, &get_mut, &on_action, |p| p.open_external_url(href));
                    })
                    .child(
                        text(url.clone())
                            .font(theme.detail)
                            .color(theme.syntax.link)
                            .truncate(),
                    ),
            );
        }
    }
    Some(box_el.child(action_button(
        label,
        ButtonVariant::Neutral,
        ControlSize::Small,
        false,
        GIT_PUBLISH_SITE_KEY,
        kit,
        pub_mut,
        pub_act,
        GitPanelState::request_publish_wizard,
    )))
}

enum PlaceholderKind {
    Pending,
    NoRepo {
        github_enabled: bool,
        busy: bool,
    },
    GitMissing,
    Failed {
        message: String,
        offers_sign_in: bool,
    },
}

fn state_placeholder<S: 'static>(
    theme: WorkbenchTheme,
    kit: &Kit,
    kind: PlaceholderKind,
    get_mut: impl for<'a> Fn(&'a mut S) -> &'a mut GitPanelState + Clone + 'static,
    on_action: impl Fn(&mut S, GitHostAction, &mut Tx) + Clone + 'static,
) -> El {
    let title_style = TextStyle::new(13.5, 600.0).lh(19.0);
    let base = col().w_full().h_full().center().px(16.0).gap(10.0);
    match kind {
        PlaceholderKind::Pending => base
            .key("git-state-pending")
            .child(Spinner::new().size(18.0).color(theme.muted).build(kit))
            .child(
                text(tr("git.loading"))
                    .font(theme.detail)
                    .color(theme.muted),
            ),
        PlaceholderKind::NoRepo {
            github_enabled,
            busy,
        } => {
            let mut actions = col().items_center().gap(6.0).child(action_button(
                tr("git.init_repository"),
                ButtonVariant::Contrast,
                ControlSize::Small,
                busy,
                GIT_INIT_KEY,
                kit,
                get_mut.clone(),
                on_action.clone(),
                GitPanelState::init_repository,
            ));
            if github_enabled {
                actions = actions.child(action_button(
                    tr("github.create_repository"),
                    ButtonVariant::Outline,
                    ControlSize::Small,
                    busy,
                    GIT_CREATE_REPO_KEY,
                    kit,
                    get_mut,
                    on_action,
                    GitPanelState::request_create_github_repo,
                ));
            }
            base.key("git-state-no-repo")
                .child(icon(&ICON_GIT_BRANCH, 22.0).color(theme.muted))
                .child(
                    text(tr("git.no_repo_title"))
                        .font(title_style)
                        .color(theme.ink)
                        .wrap(),
                )
                .child(
                    text(tr("git.no_repo_description"))
                        .font(theme.detail)
                        .color(theme.muted)
                        .wrap(),
                )
                .child(actions)
        }
        PlaceholderKind::GitMissing => base
            .key("git-state-missing")
            .child(icon(&glyphs::WARNING, 22.0).color(theme.warning))
            .child(
                text(tr("git.missing_title"))
                    .font(title_style)
                    .color(theme.ink)
                    .wrap(),
            )
            .child(
                text(tr("git.missing_description"))
                    .font(theme.detail)
                    .color(theme.muted)
                    .wrap(),
            )
            .child(action_button(
                tr("tasks.retry"),
                ButtonVariant::Neutral,
                ControlSize::Small,
                false,
                GIT_RETRY_KEY,
                kit,
                get_mut,
                on_action,
                GitPanelState::refresh,
            )),
        PlaceholderKind::Failed {
            message,
            offers_sign_in,
        } => {
            let mut actions = row().gap(6.0).child(action_button(
                tr("tasks.retry"),
                ButtonVariant::Neutral,
                ControlSize::Small,
                false,
                GIT_RETRY_KEY,
                kit,
                get_mut.clone(),
                on_action.clone(),
                GitPanelState::refresh,
            ));
            if offers_sign_in {
                actions = actions.child(action_button(
                    tr("github.sign_in"),
                    ButtonVariant::Contrast,
                    ControlSize::Small,
                    false,
                    GIT_SIGN_IN_KEY,
                    kit,
                    get_mut,
                    on_action,
                    GitPanelState::request_github_sign_in,
                ));
            }
            base.key("git-state-failed")
                .child(icon(&glyphs::WARNING, 22.0).color(theme.error))
                .child(
                    text(tr("git.failed_title"))
                        .font(title_style)
                        .color(theme.ink)
                        .wrap(),
                )
                .child(text(message).font(theme.detail).color(theme.muted).wrap())
                .child(actions)
        }
    }
}

fn build_push_dialog<S: 'static>(
    pending: &PendingPush,
    busy: bool,
    theme: WorkbenchTheme,
    kit: &Kit,
    get_mut: impl for<'a> Fn(&'a mut S) -> &'a mut GitPanelState + Clone + 'static,
    on_action: impl Fn(&mut S, GitHostAction, &mut Tx) + Clone + 'static,
    overlays: &mut Vec<El>,
) {
    let plan = &pending.plan;
    let base_args = [
        ("local".into(), plan.local_branch.clone()),
        ("remote".into(), plan.remote.clone()),
        ("branch".into(), plan.remote_branch.clone()),
        ("url".into(), plan.url.clone()),
    ];
    let question = match plan.ahead {
        Some(count) => {
            let mut args = base_args.to_vec();
            args.push(("count".into(), count.to_string()));
            i18n_text("git.confirm_push_commits", &args, "")
        }
        None => i18n_text("git.confirm_push", &base_args, ""),
    };
    let upstream_note = plan.sets_upstream.then(|| {
        i18n_text(
            "git.confirm_upstream",
            &[("local".into(), plan.local_branch.clone())],
            "",
        )
    });
    let close_mut = get_mut.clone();
    let mut body = col()
        .w_full()
        .gap(8.0)
        .child(text(question).font(theme.ui).color(theme.ink).wrap())
        .child(
            row()
                .items_center()
                .gap(6.0)
                .child(
                    text(tr("settings.push_command"))
                        .font(theme.detail)
                        .color(theme.muted),
                )
                .child(
                    Badge::new(push_command_label(pending.command))
                        .variant(BadgeVariant::Subtle)
                        .mono()
                        .build(kit),
                ),
        );
    if let Some(note) = upstream_note {
        body = body.child(text(note).font(theme.detail).color(theme.muted).wrap());
    }
    let footer = row()
        .gap(8.0)
        .child(action_button(
            tr("git.cancel"),
            ButtonVariant::Neutral,
            ControlSize::Regular,
            false,
            GIT_PUSH_CANCEL_KEY,
            kit,
            get_mut.clone(),
            on_action.clone(),
            GitPanelState::cancel_push,
        ))
        .child(action_button(
            tr("git.confirm_push_button"),
            ButtonVariant::Contrast,
            ControlSize::Regular,
            busy,
            GIT_PUSH_CONFIRM_KEY,
            kit,
            get_mut,
            on_action,
            |p| p.confirm_push(None),
        ));
    Dialog::new(GIT_PUSH_DIALOG_KEY, tr("git.push"))
        .open(true)
        .fit()
        .width(420.0)
        .body_padded(true)
        .close_label(tr("git.cancel"))
        .close_disabled(busy)
        .on_close(move |s: &mut S| close_mut(s).cancel_push())
        .child(body)
        .footer(footer)
        .build(kit, overlays);
}

#[allow(clippy::too_many_arguments)]
fn build_resolve_dialog<S: 'static>(
    path: &Path,
    resolution: Resolution,
    busy: bool,
    theme: WorkbenchTheme,
    kit: &Kit,
    get_mut: impl for<'a> Fn(&'a mut S) -> &'a mut GitPanelState + Clone + 'static,
    on_action: impl Fn(&mut S, GitHostAction, &mut Tx) + Clone + 'static,
    overlays: &mut Vec<El>,
) {
    let (title_key, prompt_key) = match resolution {
        Resolution::KeepLocal => ("git.keep_local", "git.confirm_keep_local"),
        Resolution::TakeRemote => ("git.take_remote", "git.confirm_take_remote"),
    };
    let display = path.to_string_lossy().replace('\\', "/");
    let question = i18n_text(prompt_key, &[("path".into(), display)], prompt_key);
    let close_mut = get_mut.clone();
    let footer = row()
        .gap(8.0)
        .child(action_button(
            tr("git.cancel"),
            ButtonVariant::Neutral,
            ControlSize::Regular,
            false,
            GIT_RESOLVE_CANCEL_KEY,
            kit,
            get_mut.clone(),
            on_action.clone(),
            GitPanelState::cancel_resolve,
        ))
        .child(action_button(
            tr("git.confirm_resolve_button"),
            ButtonVariant::Danger,
            ControlSize::Regular,
            busy,
            GIT_RESOLVE_CONFIRM_KEY,
            kit,
            get_mut,
            on_action,
            GitPanelState::confirm_resolve,
        ));
    Dialog::new(GIT_RESOLVE_DIALOG_KEY, tr(title_key))
        .open(true)
        .fit()
        .width(420.0)
        .body_padded(true)
        .close_label(tr("git.cancel"))
        .close_disabled(busy)
        .on_close(move |s: &mut S| close_mut(s).cancel_resolve())
        .child(text(question).font(theme.ui).color(theme.ink).wrap())
        .footer(footer)
        .build(kit, overlays);
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use std::fs;
    use std::process::Command;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use pica_git::{GitEnv, testing::push_shim};
    use rune::{Cx, Env, Runtime};
    use tempfile::TempDir;

    use super::*;

    fn git(dir: &Path, args: &[&str]) -> String {
        let output = Command::new(push_shim())
            .current_dir(dir)
            .args(args)
            .output()
            .expect("spawn git");
        assert!(
            output.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    fn init_configured_repo(dir: &Path) {
        git(dir, &["init", "--quiet", "-b", "main"]);
        git(dir, &["config", "user.name", "Pica Test"]);
        git(dir, &["config", "user.email", "test@pica.local"]);
    }

    fn poll_until(
        panel: &mut GitPanelState,
        probe: impl Fn(&GitPanelState) -> bool,
    ) -> Vec<GitHostAction> {
        let mut collected = Vec::new();
        for _ in 0..1_000 {
            collected.extend(panel.poll());
            if probe(panel) {
                return collected;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!(
            "GitPanelState did not reach expected state; load={:?}, running={}, reading={}",
            panel.load(),
            panel.is_running(),
            panel.is_reading()
        );
    }

    #[test]
    fn no_repo_initializes_on_main_branch_and_becomes_ready() {
        let temp = TempDir::new().unwrap();
        let workspace = temp.path().join("新 笔记 🙂");
        fs::create_dir(&workspace).unwrap();

        let wakes = Arc::new(AtomicUsize::new(0));
        let mut panel = GitPanelState::new(&workspace);
        panel.install_waker({
            let wakes = Arc::clone(&wakes);
            Arc::new(move || {
                wakes.fetch_add(1, Ordering::SeqCst);
            })
        });

        assert!(!panel.is_visible());
        assert_eq!(panel.refreshes(), 0);

        panel.set_visible(true);
        let actions = poll_until(&mut panel, GitPanelState::has_no_repository);
        assert!(panel.has_no_repository());
        assert!(wakes.load(Ordering::SeqCst) >= 1);
        assert!(
            actions
                .iter()
                .any(|a| matches!(a, GitHostAction::TaskStarted { .. }))
        );
        assert!(actions.iter().any(|a| matches!(
            a,
            GitHostAction::TaskFinished {
                outcome: GitTaskOutcome::Succeeded,
                ..
            }
        )));

        panel.init_repository();
        poll_until(&mut panel, |p| {
            !p.is_running() && !p.is_reading() && p.status().is_some()
        });
        let status = panel.status().expect("initialized repo is Ready");
        assert_eq!(status.branch.head.as_deref(), Some("main"));
        assert!(status.branch.unborn);
        assert!(workspace.join(".git").is_dir());
    }

    #[test]
    fn status_sections_split_staged_unstaged_untracked_renames_and_exclude_pica_internal() {
        let temp = TempDir::new().unwrap();
        let dir = temp.path();
        init_configured_repo(dir);

        fs::write(dir.join("笔记 🙂.md"), "first\n").unwrap();
        fs::write(dir.join("old-name.md"), "rename me\n").unwrap();
        git(dir, &["add", "."]);
        git(dir, &["commit", "--quiet", "-m", "initial"]);

        // Both staged and unstaged edits on the same CJK/emoji file.
        fs::write(dir.join("笔记 🙂.md"), "staged\n").unwrap();
        git(dir, &["add", "笔记 🙂.md"]);
        fs::write(dir.join("笔记 🙂.md"), "staged\nunstaged\n").unwrap();

        // Renamed file in index.
        git(dir, &["mv", "old-name.md", "new-name.md"]);

        // Untracked note plus internal Pica files that must never be staged.
        fs::write(dir.join("fresh.md"), "hello\n").unwrap();
        fs::write(dir.join(".pica-session.json"), "{}\n").unwrap();
        fs::create_dir(dir.join(".pica-recovery")).unwrap();
        fs::write(dir.join(".pica-recovery/draft.md"), "draft\n").unwrap();

        let mut panel = GitPanelState::new(dir);
        panel.set_visible(true);
        poll_until(&mut panel, |p| p.status().is_some() && !p.is_reading());

        let summary: Vec<_> = panel
            .rows()
            .iter()
            .map(|row| (row.label(), row.section, row.badge, row.untracked))
            .collect();
        assert!(summary.contains(&("new-name.md".to_owned(), Section::Staged, "R", false)));
        assert!(summary.contains(&("笔记 🙂.md".to_owned(), Section::Staged, "M", false)));
        assert!(summary.contains(&("笔记 🙂.md".to_owned(), Section::Changes, "M", false)));
        assert!(summary.contains(&("fresh.md".to_owned(), Section::Changes, "U", true)));

        let renamed = panel
            .rows()
            .iter()
            .find(|row| row.label() == "new-name.md" && row.section == Section::Staged)
            .expect("renamed staged row");
        assert_eq!(renamed.original.as_deref(), Some(Path::new("old-name.md")));

        // Verify .pica-* exclusion in both rows and section_paths / defensive stage().
        assert!(!panel.rows().iter().any(|row| is_pica_internal(&row.path)));
        let change_paths = panel.section_paths(Section::Changes);
        assert!(change_paths.iter().all(|path| !is_pica_internal(path)));
        assert!(change_paths.contains(&PathBuf::from("fresh.md")));

        // Bulk stage Changes section and verify .pica-session.json remains unstaged.
        panel.stage_section(Section::Changes);
        poll_until(&mut panel, |p| !p.is_running() && !p.is_reading());
        let cached = git(dir, &["diff", "--cached", "--name-only"]);
        assert!(cached.contains("fresh.md"));
        assert!(!cached.contains(".pica-"));
    }

    #[test]
    fn inline_diff_parses_into_diff_state_supports_unified_split_and_truncation() {
        let temp = TempDir::new().unwrap();
        let dir = temp.path();
        init_configured_repo(dir);
        fs::write(dir.join("note.md"), "旧行\n保持不变\n").unwrap();
        git(dir, &["add", "."]);
        git(dir, &["commit", "--quiet", "-m", "initial"]);

        fs::write(dir.join("note.md"), "新行 🙂\n保持不变\n追加\n").unwrap();

        let mut panel = GitPanelState::new(dir);
        panel.set_visible(true);
        poll_until(&mut panel, |p| !p.rows().is_empty() && !p.is_reading());

        assert_eq!(panel.diff_mode(), DiffMode::Unified);
        panel.select_index(0);
        poll_until(&mut panel, |p| p.has_diff() && !p.is_reading());
        assert_eq!(panel.diff_state().files().len(), 1);
        assert!(!panel.diff_state().files()[0].hunks.is_empty());
        assert!(!panel.diff_truncated());

        // Switching to Split persists across subsequent diff loads.
        panel.set_diff_mode(DiffMode::Split);
        assert_eq!(panel.diff_mode(), DiffMode::Split);
        let row = panel.rows()[0].clone();
        panel.load_diff(
            row.clone(),
            DiffText {
                text: "diff --git a/note.md b/note.md\n--- a/note.md\n+++ b/note.md\n@@ -1 +1 @@\n-old\n+new\n".to_owned(),
                truncated: true,
            },
        );
        assert_eq!(panel.diff_mode(), DiffMode::Split);
        assert!(panel.diff_truncated());
        assert_eq!(panel.diff_state().files().len(), 1);

        // Combined conflict diff (`diff --cc`) falls back cleanly without saying empty.
        panel.load_diff(
            row,
            DiffText {
                text: "diff --cc note.md\n@@@ -1,1 -1,1 +1,5 @@@\n++<<<<<<< HEAD\n +local\n"
                    .to_owned(),
                truncated: false,
            },
        );
        assert!(panel.has_diff());
        assert!(panel.diff_state().files().is_empty());
        assert!(!panel.diff_meta.as_ref().unwrap().is_empty);
        assert!(!panel.diff_meta.as_ref().unwrap().fallback_lines.is_empty());
    }

    #[test]
    fn commit_validation_save_all_then_save_failed_and_proceed() {
        let temp = TempDir::new().unwrap();
        let dir = temp.path();
        init_configured_repo(dir);
        fs::write(dir.join("chapter.md"), "# One\n").unwrap();
        git(dir, &["add", "chapter.md"]);

        let mut panel = GitPanelState::new(dir);
        panel.set_visible(true);
        poll_until(&mut panel, |p| p.status().is_some() && !p.is_reading());

        // Whitespace-only commit message is rejected locally without SaveAllThen.
        panel.set_message("   \t ");
        panel.request_commit();
        let actions = panel.take_actions();
        assert!(
            !actions
                .iter()
                .any(|a| matches!(a, GitHostAction::SaveAllThen(_)))
        );
        assert!(panel.notice().is_some_and(|n| n.error));

        // Valid commit message emits SaveAllThen(Commit).
        panel.set_message("Add chapter 🙂");
        panel.request_commit();
        let actions = panel.take_actions();
        assert!(
            actions
                .iter()
                .any(|a| matches!(a, GitHostAction::SaveAllThen(PendingGitOp::Commit)))
        );

        // Failed document save aborts without committing.
        panel.save_failed();
        assert!(panel.notice().is_some_and(|n| n.error));
        assert!(
            panel
                .take_actions()
                .iter()
                .any(|a| matches!(a, GitHostAction::Toast(_)))
        );

        // Successful save proceeds with commit, clears message, and refreshes clean tree.
        panel.proceed(PendingGitOp::Commit, None);
        let actions = poll_until(&mut panel, |p| {
            !p.is_running() && !p.is_reading() && p.rows().is_empty()
        });
        assert_eq!(panel.message(), "");
        assert!(panel.notice().is_some_and(|n| !n.error));
        assert!(actions.iter().any(|a| matches!(a, GitHostAction::Toast(_))));
        assert_eq!(
            git(dir, &["log", "-1", "--pretty=%s"]).trim(),
            "Add chapter 🙂"
        );
    }

    #[test]
    fn two_step_push_plan_and_confirm_and_pull_fast_forward_with_bare_remote() {
        let temp = TempDir::new().unwrap();
        let bare = temp.path().join("remote.git");
        let work_a = temp.path().join("work-a");
        let work_b = temp.path().join("work-b");
        fs::create_dir(&bare).unwrap();
        fs::create_dir(&work_a).unwrap();

        git(&bare, &["init", "--bare", "--quiet", "-b", "main"]);
        init_configured_repo(&work_a);
        git(
            &work_a,
            &["remote", "add", "origin", bare.to_str().unwrap()],
        );
        fs::write(work_a.join("readme.md"), "v1\n").unwrap();
        git(&work_a, &["add", "."]);
        git(&work_a, &["commit", "--quiet", "-m", "v1"]);

        // Test two-step push with PushCommand::SendPack via set_config + push_shim.
        let mut panel = GitPanelState::new(&work_a);
        panel.set_config(GitConfig::new(push_shim(), GitEnv::from_process()));
        panel.set_push_command(pica_settings::PushCommand::SendPack);
        panel.set_visible(true);
        poll_until(&mut panel, |p| p.status().is_some() && !p.is_reading());

        panel.request_push();
        poll_until(&mut panel, |p| {
            p.pending_push().is_some() && !p.is_running()
        });
        let pending = panel.pending_push().expect("push plan ready");
        assert_eq!(pending.plan.remote, "origin");
        assert_eq!(pending.plan.local_branch, "main");
        assert_eq!(pending.plan.remote_branch, "main");
        assert!(pending.plan.sets_upstream);
        assert_eq!(pending.command, PushCommand::SendPack);

        panel.cancel_push();
        assert!(panel.pending_push().is_none());

        panel.request_push();
        poll_until(&mut panel, |p| {
            p.pending_push().is_some() && !p.is_running()
        });
        panel.confirm_push(None);
        poll_until(&mut panel, |p| {
            !p.is_running()
                && !p.is_reading()
                && p.status().and_then(|s| s.branch.upstream.as_deref()) == Some("origin/main")
        });

        // Clone into work-b, push a second commit via push_shim, then fast-forward pull from work-a.
        git(
            temp.path(),
            &[
                "clone",
                "--quiet",
                bare.to_str().unwrap(),
                work_b.to_str().unwrap(),
            ],
        );
        git(&work_b, &["config", "user.name", "Peer"]);
        git(&work_b, &["config", "user.email", "peer@pica.local"]);
        fs::write(work_b.join("readme.md"), "v2\n").unwrap();
        git(&work_b, &["add", "."]);
        git(&work_b, &["commit", "--quiet", "-m", "v2"]);
        git(&work_b, &["push", "--quiet", "origin", "main"]);

        panel.request_pull();
        assert!(
            panel
                .take_actions()
                .iter()
                .any(|a| matches!(a, GitHostAction::SaveAllThen(PendingGitOp::Pull)))
        );
        panel.proceed(PendingGitOp::Pull, None);
        let actions = poll_until(&mut panel, |p| {
            !p.is_running()
                && !p.is_reading()
                && fs::read_to_string(work_a.join("readme.md")).unwrap_or_default() == "v2\n"
        });
        assert!(
            actions
                .iter()
                .any(|a| matches!(a, GitHostAction::ReconcileOpenDocs))
        );
    }

    #[test]
    fn conflict_resolution_confirms_backs_up_and_reconciles_open_docs() {
        let temp = TempDir::new().unwrap();
        let dir = temp.path();
        init_configured_repo(dir);
        fs::write(dir.join("clash.md"), "base\n").unwrap();
        git(dir, &["add", "."]);
        git(dir, &["commit", "--quiet", "-m", "base"]);

        git(dir, &["checkout", "--quiet", "-b", "remote-branch"]);
        fs::write(dir.join("clash.md"), "remote-version\n").unwrap();
        git(dir, &["add", "."]);
        git(dir, &["commit", "--quiet", "-m", "remote"]);

        git(dir, &["checkout", "--quiet", "main"]);
        fs::write(dir.join("clash.md"), "local-version\n").unwrap();
        git(dir, &["add", "."]);
        git(dir, &["commit", "--quiet", "-m", "local"]);

        let merge = Command::new(push_shim())
            .current_dir(dir)
            .args(["merge", "remote-branch"])
            .output()
            .unwrap();
        assert!(!merge.status.success(), "expected merge conflict");

        let mut panel = GitPanelState::new(dir);
        panel.set_visible(true);
        poll_until(&mut panel, |p| !p.rows().is_empty() && !p.is_reading());

        assert!(panel.can_pick_side());
        assert_eq!(panel.rows()[0].section, Section::Conflicts);
        assert_eq!(panel.rows()[0].badge, "!");

        panel.request_resolve(PathBuf::from("clash.md"), Resolution::KeepLocal);
        assert_eq!(
            panel.pending_resolve(),
            Some(&(PathBuf::from("clash.md"), Resolution::KeepLocal))
        );
        panel.cancel_resolve();
        assert!(panel.pending_resolve().is_none());

        panel.request_resolve(PathBuf::from("clash.md"), Resolution::TakeRemote);
        panel.confirm_resolve();
        assert!(
            panel
                .take_actions()
                .iter()
                .any(|a| matches!(a, GitHostAction::SaveAllThen(PendingGitOp::Resolve)))
        );

        panel.proceed(PendingGitOp::Resolve, None);
        let actions = poll_until(&mut panel, |p| {
            !p.is_running()
                && !p.is_reading()
                && p.rows().iter().all(|row| row.section != Section::Conflicts)
        });
        assert_eq!(
            fs::read_to_string(dir.join("clash.md")).unwrap(),
            "remote-version\n"
        );
        assert!(
            actions
                .iter()
                .any(|a| matches!(a, GitHostAction::ReconcileOpenDocs))
        );
        assert!(
            panel
                .notice_text()
                .is_some_and(|notice| notice.contains("git cat-file -p"))
        );
    }

    #[test]
    fn panel_gate_and_single_flight_deactivate_behave_cleanly() {
        let temp = TempDir::new().unwrap();
        init_configured_repo(temp.path());
        let mut panel = GitPanelState::new(temp.path());

        // Hidden refreshes are coalesced without running git.
        panel.refresh();
        panel.refresh();
        assert_eq!(panel.refreshes(), 0);

        // Showing runs once; showing again does not re-run.
        panel.set_visible(true);
        assert_eq!(panel.refreshes(), 1);
        panel.set_visible(true);
        assert_eq!(panel.refreshes(), 1);
        // Back-to-back refreshes while reading coalesce into a single queued follow-up.
        panel.refresh();
        panel.refresh();
        assert_eq!(panel.refreshes(), 1);
        poll_until(&mut panel, |p| p.status().is_some() && !p.is_reading());
        assert_eq!(panel.refreshes(), 2);

        // Disabling plugin deactivates cleanly and bumps activation epoch.
        let epoch_before = panel.activation_epoch();
        panel.set_enabled(false);
        assert!(!panel.is_visible());
        assert_ne!(panel.activation_epoch(), epoch_before);
        assert!(matches!(panel.load(), GitLoad::Pending));
    }

    #[test]
    fn auth_needed_offers_github_sign_in_and_errors_localize_cleanly() {
        let temp = TempDir::new().unwrap();
        let mut panel = GitPanelState::new(temp.path());
        let auth_err = GitError::AuthenticationNeeded {
            detail: "could not read Username".to_owned(),
        };

        panel.set_github_context(true, false);
        assert!(panel.should_offer_sign_in(&auth_err));
        panel.set_github_context(true, true);
        assert!(!panel.should_offer_sign_in(&auth_err));
        panel.set_github_context(false, false);
        assert!(!panel.should_offer_sign_in(&auth_err));

        let errors = [
            GitError::GitNotFound,
            GitError::Busy,
            GitError::NoRemote,
            GitError::NoUpstream,
            GitError::DetachedHead,
            GitError::NotFastForward {
                ahead: 2,
                behind: 3,
            },
            GitError::PushTransportUnsupported {
                scheme: "ftp".to_owned(),
            },
            GitError::UnresolvedConflicts(2),
            GitError::StagedOutsideWorkspace(1),
            GitError::UnsafeRepoConfig {
                key: "core.sshCommand".to_owned(),
            },
            GitError::NoOperationInProgress,
            auth_err,
        ];
        for error in errors {
            let text = describe_error(&error);
            assert!(!text.starts_with("git."), "untranslated key: {text}");
            assert!(!text.contains("%{"), "unexpanded placeholder: {text}");
        }
    }

    #[test]
    fn headless_rune_runtime_renders_states_diff_and_confirmation_dialogs() {
        struct Harness {
            git: GitPanelState,
            actions: Vec<GitHostAction>,
        }

        let temp = TempDir::new().unwrap();
        let dir = temp.path().join("workspace");
        fs::create_dir(&dir).unwrap();

        let mut git_state = GitPanelState::new(&dir);
        git_state.load = GitLoad::NoRepo;
        git_state.set_github_context(true, false);

        let harness = Harness {
            git: git_state,
            actions: Vec::new(),
        };
        let render = |state: &Harness, cx: &mut Cx<Harness>| {
            let theme = WorkbenchTheme::new(cx.system_dark());
            view(
                state,
                theme,
                |s: &Harness| &s.git,
                |s: &mut Harness| &mut s.git,
                |s: &mut Harness, action, _tx| s.actions.push(action),
            )
        };

        let mut rt = Runtime::new(harness, render, (520.0, 760.0), Env::new(true, 1.0));
        rt.frame(0.0);
        assert!(rt.find(GIT_INIT_KEY).is_some());
        assert!(rt.find(GIT_CREATE_REPO_KEY).is_some());

        rt.click(GIT_CREATE_REPO_KEY);
        assert!(
            rt.state
                .actions
                .iter()
                .any(|a| matches!(a, GitHostAction::OpenCreateGitHubRepo))
        );

        // Switch to Failed with AuthenticationNeeded -> shows Retry + Sign in with GitHub.
        rt.state.git.load = GitLoad::Failed {
            message: tr("git.err_auth"),
            offers_sign_in: true,
        };
        rt.invalidate();
        rt.frame(1.0 / 60.0);
        assert!(rt.find(GIT_RETRY_KEY).is_some());
        assert!(rt.find(GIT_SIGN_IN_KEY).is_some());
        rt.click(GIT_SIGN_IN_KEY);
        assert!(
            rt.state
                .actions
                .iter()
                .any(|a| matches!(a, GitHostAction::OpenGitHubSignIn))
        );

        // Mount Ready state with a parsed inline DiffView and a Push confirmation dialog.
        init_configured_repo(&dir);
        fs::write(dir.join("doc.md"), "a\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "--quiet", "-m", "init"]);
        fs::write(dir.join("doc.md"), "a\nb\n").unwrap();

        rt.state.git.set_visible(true);
        poll_until(&mut rt.state.git, |p| {
            p.status().is_some() && !p.is_reading()
        });
        rt.state.git.select_index(0);
        poll_until(&mut rt.state.git, |p| p.has_diff() && !p.is_reading());
        rt.invalidate();
        rt.frame(1.0 / 60.0);
        assert!(rt.find(GIT_DIFF_VIEW_KEY).is_some());
        assert!(rt.find(GIT_DIFF_MODE_KEY).is_some());

        // Publish website footer CTA emits OpenPublishWizard.
        rt.click(GIT_PUBLISH_SITE_KEY);
        assert!(
            rt.state
                .actions
                .iter()
                .any(|a| matches!(a, GitHostAction::OpenPublishWizard))
        );

        // Open Push confirmation dialog and cancel via its real button.
        rt.state.git.pending_push = Some(PendingPush {
            plan: PushPlan {
                remote: "origin".to_owned(),
                url: "https://github.com/octo/notes.git".to_owned(),
                local_branch: "main".to_owned(),
                head: "0123456789abcdef".to_owned(),
                remote_branch: "main".to_owned(),
                ahead: Some(2),
                sets_upstream: true,
            },
            command: PushCommand::SendPack,
        });
        rt.invalidate();
        rt.frame(1.0 / 60.0);
        assert!(rt.find(GIT_PUSH_CONFIRM_KEY).is_some());
        rt.click(GIT_PUSH_CANCEL_KEY);
        assert!(rt.state.git.pending_push().is_none());

        // Open Conflict resolve confirmation dialog and confirm -> emits SaveAllThen(Resolve).
        rt.state.git.pending_resolve = Some((PathBuf::from("doc.md"), Resolution::KeepLocal));
        rt.invalidate();
        rt.frame(1.0 / 60.0);
        assert!(rt.find(GIT_RESOLVE_CONFIRM_KEY).is_some());
        rt.click(GIT_RESOLVE_CONFIRM_KEY);
        assert!(
            rt.state
                .actions
                .iter()
                .any(|a| matches!(a, GitHostAction::SaveAllThen(PendingGitOp::Resolve)))
        );
    }
}
