//! Static Site Export dry-run, confirmation, and build flow (`site_publishing`
//! plugin) for `pica-rune-ui`.
//!
//! Enforces a single concurrent site export per window, requests
//! [`SiteExportCommand::SaveAllFirst`] before choosing an output folder, runs
//! [`SiteJob::preview`] and [`SiteJob::run_with_progress`] /
//! [`SiteJob::run_with_workspace_cache`] off-thread via [`rune::task::spawn`] +
//! [`rune::Waker`] with [`CancelToken`], shows page/resource/hidden counts,
//! **"Manage…"** (opening `site_visibility` and refreshing the preview on save),
//! and the first 5 broken links/skipped assets (`…and N more`), requires explicit
//! confirmation before writing anything, and emits one terminal toast event
//! with a Reveal path on completion.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use pica_export::{
    BundledEnvironment, CancelToken, ExportEnvironment, ExportError, ExportTheme,
    SiteBuildProgress, SiteIssue, SiteIssueKind, SiteJob, SitePreview, SiteProgress, SiteReport,
    collect_listed_files, collect_pages_cancellable, collect_visibility, require_ready,
};
use pica_workspace::{WorkspaceConfig, WorkspaceSession};
use rune::{El, FileDialogOptions, ScrollSpec, Tx, Waker, col, row, text};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Dialog, Kit, Progress};

use crate::i18n;
use crate::theme::WorkbenchTheme;

/// Number of broken links / skipped resources listed in the confirmation before
/// "…and N more".
pub(crate) const LISTED_ISSUES: usize = 5;

/// Element key of the Static Site Export dialog.
pub(crate) const SITE_EXPORT_DIALOG_KEY: &str = "site-export-dialog";
/// Element key of the "Manage…" button inside the confirmation dialog.
pub(crate) const SITE_EXPORT_MANAGE_KEY: &str = "site-export-manage";
/// Element key of the Cancel button.
pub(crate) const SITE_EXPORT_CANCEL_KEY: &str = "site-export-cancel";
/// Element key of the explicit Export confirmation button.
pub(crate) const SITE_EXPORT_CONFIRM_KEY: &str = "site-export-confirm";
/// Element key of the "Reveal in file manager" button on completion.
pub(crate) const SITE_EXPORT_REVEAL_KEY: &str = "site-export-reveal";
/// Element key of the Close button on terminal dialogs.
pub(crate) const SITE_EXPORT_CLOSE_KEY: &str = "site-export-close";

const SITE_EXPORT_TIMEOUT: Duration = Duration::from_secs(600);
const DIALOG_WIDTH: f32 = 520.0;

/// Host side-effect requested by [`SiteExportFlow`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SiteExportCommand {
    /// Save every dirty Markdown document before choosing an output folder,
    /// then report the outcome via [`SiteExportFlow::on_save_all_finished`].
    SaveAllFirst,
    /// Open the Site Visibility manager for `(root, config)`, then notify
    /// [`SiteExportFlow::on_visibility_saved`] or
    /// [`SiteExportFlow::on_visibility_cancelled`].
    OpenVisibilityManager {
        /// Workspace root folder.
        root: PathBuf,
        /// Workspace configuration.
        config: WorkspaceConfig,
    },
}

/// Outcome of the host's "save all dirty documents" step prior to site export.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SaveAllOutcome {
    /// Every unsaved document was written cleanly.
    Saved,
    /// The user cancelled saving.
    Cancelled,
    /// One or more documents could not be saved.
    Failed,
}

/// Owned inputs for one static site dry run and build.
#[derive(Clone)]
pub(crate) struct SiteExportRequest {
    /// Workspace root folder containing the Markdown files.
    pub root: PathBuf,
    /// Workspace configuration used to open the session.
    pub config: WorkspaceConfig,
    /// Destination directory where the static site will be placed.
    pub output: PathBuf,
    /// Site title shown in navigation and contents pages.
    pub title: String,
    /// Export theme (`Light` or `Dark`).
    pub theme: ExportTheme,
    /// Optional public base URL (used for sitemaps / 404 routing).
    pub base_url: Option<String>,
    /// Refuse to build if broken links or missing resources are found.
    pub strict: bool,
}

impl SiteExportRequest {
    /// Builds a default request for `root` targeting `output`.
    #[must_use]
    pub(crate) fn for_workspace(root: PathBuf, config: WorkspaceConfig, output: PathBuf) -> Self {
        let title = root.file_name().map_or_else(
            || "Pica".to_owned(),
            |name| name.to_string_lossy().into_owned(),
        );
        Self {
            root,
            config,
            output,
            title,
            theme: ExportTheme::Light,
            base_url: None,
            strict: false,
        }
    }

    fn build_job(&self, cancel: &CancelToken) -> Result<SiteJob, ExportError> {
        let session =
            WorkspaceSession::open(&self.root, self.config).map_err(|error| ExportError::Io {
                context: "opening the workspace".to_owned(),
                source: std::io::Error::other(error),
            })?;
        Ok(SiteJob {
            root: session.root().to_path_buf(),
            pages: collect_pages_cancellable(&session, cancel)?,
            visibility: collect_visibility(&session)?,
            listed_files: collect_listed_files(&session)?,
            output: self.output.clone(),
            title: self.title.clone(),
            theme: self.theme,
            base_url: self.base_url.clone(),
            nojekyll: true,
            strict: self.strict,
            timeout: SITE_EXPORT_TIMEOUT,
        })
    }
}

/// Current phase of [`SiteExportFlow`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SiteExportPhase {
    /// No site export is active.
    Idle,
    /// Waiting for the user to choose a destination folder after saving.
    PickingOutput,
    /// Running the dry-run preview off the UI thread.
    Previewing,
    /// Dry run finished; awaiting explicit user confirmation before writing.
    Confirming(SitePreview),
    /// Writing the static site into a staging folder and placing it at `output`.
    Building(SiteBuildProgress),
    /// Static site export completed successfully.
    Done(SiteReport),
    /// Static site export failed.
    Failed(String),
}

/// Terminal event emitted exactly once when a site export completes, fails, or is cancelled.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SiteExportTerminalEvent {
    /// Static site was built and placed at `output`.
    Succeeded {
        /// Written destination folder.
        output: PathBuf,
        /// Number of HTML pages written.
        pages: usize,
        /// Number of asset files written under `assets/`.
        assets: usize,
        /// Number of pages excluded by visibility rules.
        hidden: usize,
        /// Non-fatal broken links and skipped resources.
        issues: Vec<SiteIssue>,
    },
    /// Static site export failed with a localized explanation.
    Failed {
        /// Localized failure message.
        message: String,
    },
    /// Static site export was cancelled without writing output.
    Cancelled,
}

/// Visual severity for a terminal site-export toast.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SiteExportToastKind {
    /// Site build succeeded.
    Success,
    /// Site export was cancelled.
    Info,
    /// Site export failed.
    Error,
}

/// Ready-to-display toast specification for a completed static site export.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SiteExportToast {
    /// Toast severity.
    pub kind: SiteExportToastKind,
    /// Localized toast body text.
    pub message: String,
    /// Output folder path for the "Reveal in file manager" action on success.
    pub reveal_path: Option<PathBuf>,
    /// Localized label for the reveal action button on success.
    pub reveal_label: Option<String>,
}

/// Result of polling [`SiteExportFlow`] on the UI thread.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SiteExportPoll {
    /// Whether visible phase or progress changed this frame.
    pub changed: bool,
    /// Terminal events emitted since the last poll.
    pub events: Vec<SiteExportTerminalEvent>,
}

enum WorkerMessage {
    PreviewFinished {
        generation: u64,
        result: Result<SitePreview, ExportError>,
    },
    BuildProgress {
        generation: u64,
        progress: SiteBuildProgress,
    },
    BuildFinished {
        generation: u64,
        result: Result<SiteReport, ExportError>,
    },
}

/// State machine and background worker host for Static Site Export.
pub(crate) struct SiteExportFlow {
    phase: SiteExportPhase,
    awaiting_save: bool,
    awaiting_visibility_refresh: bool,
    retired: bool,
    environment: Arc<dyn ExportEnvironment>,
    cache_dir: Option<PathBuf>,
    request: Option<Arc<SiteExportRequest>>,
    generation: u64,
    cancel: Option<CancelToken>,
    tx: mpsc::Sender<WorkerMessage>,
    rx: mpsc::Receiver<WorkerMessage>,
    waker: Option<Waker>,
    pending_events: Vec<SiteExportTerminalEvent>,
}

impl Default for SiteExportFlow {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for SiteExportFlow {
    fn drop(&mut self) {
        if let Some(cancel) = &self.cancel {
            cancel.cancel();
        }
    }
}

impl SiteExportFlow {
    /// Creates an idle flow backed by the bundled runtime and workspace render cache.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::with_environment_and_cache(
            Arc::new(BundledEnvironment::installed()),
            Some(pica_settings::site_render_cache_dir()),
        )
    }

    /// Creates an idle flow backed by an injected [`ExportEnvironment`] (with
    /// render cache disabled so tests stay isolated to temp directories).
    #[must_use]
    pub(crate) fn with_environment(environment: Arc<dyn ExportEnvironment>) -> Self {
        Self::with_environment_and_cache(environment, None)
    }

    fn with_environment_and_cache(
        environment: Arc<dyn ExportEnvironment>,
        cache_dir: Option<PathBuf>,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            phase: SiteExportPhase::Idle,
            awaiting_save: false,
            awaiting_visibility_refresh: false,
            retired: false,
            environment,
            cache_dir,
            request: None,
            generation: 0,
            cancel: None,
            tx,
            rx,
            waker: None,
            pending_events: Vec::new(),
        }
    }

    /// Installs the Rune [`Waker`] so preview/build updates wake `poll`.
    pub(crate) fn install_waker(&mut self, waker: Waker) {
        self.waker = Some(waker);
    }

    /// Replaces the export environment used for subsequent dry runs and builds.
    pub(crate) fn set_environment(&mut self, environment: Arc<dyn ExportEnvironment>) {
        self.environment = environment;
    }

    /// Current state-machine phase.
    #[must_use]
    pub(crate) fn phase(&self) -> &SiteExportPhase {
        &self.phase
    }

    /// Active request for the current flow, if an output folder was picked.
    #[must_use]
    pub(crate) fn request(&self) -> Option<&SiteExportRequest> {
        self.request.as_deref()
    }

    /// Whether a site export workflow is currently in flight (enforces single concurrent run).
    #[must_use]
    pub(crate) fn is_active(&self) -> bool {
        self.awaiting_save
            || self.awaiting_visibility_refresh
            || matches!(
                self.phase,
                SiteExportPhase::PickingOutput
                    | SiteExportPhase::Previewing
                    | SiteExportPhase::Confirming(_)
                    | SiteExportPhase::Building(_)
            )
    }

    /// Whether the flow was retired because `site_publishing` was disabled.
    #[must_use]
    pub(crate) fn is_retired(&self) -> bool {
        self.retired
    }

    /// Re-enables the flow after `site_publishing` is enabled again.
    pub(crate) fn activate(&mut self) {
        self.retired = false;
    }

    /// Retires the flow when `site_publishing` is disabled, cancelling in-flight work.
    pub(crate) fn retire(&mut self) {
        self.retired = true;
        self.awaiting_save = false;
        self.awaiting_visibility_refresh = false;
        self.generation = self.generation.saturating_add(1);
        if let Some(cancel) = self.cancel.take() {
            cancel.cancel();
        }
        self.request = None;
        self.pending_events.clear();
        self.phase = SiteExportPhase::Idle;
    }

    /// Starts the site export workflow by requesting [`SiteExportCommand::SaveAllFirst`].
    ///
    /// Returns `None` if retired or if another site export is already active.
    pub(crate) fn begin(&mut self) -> Option<SiteExportCommand> {
        if self.retired || self.is_active() {
            return None;
        }
        self.phase = SiteExportPhase::Idle;
        self.request = None;
        self.awaiting_save = true;
        Some(SiteExportCommand::SaveAllFirst)
    }

    /// Convenience entry point that invokes `save_all_first` after enforcing single-run guards.
    pub(crate) fn start_with_save(
        &mut self,
        save_all_first: impl FnOnce() -> SaveAllOutcome,
    ) -> Option<SiteExportTerminalEvent> {
        let Some(SiteExportCommand::SaveAllFirst) = self.begin() else {
            return None;
        };
        let outcome = save_all_first();
        self.on_save_all_finished(outcome)
    }

    /// Advances the flow once the host finishes saving dirty documents.
    pub(crate) fn on_save_all_finished(
        &mut self,
        outcome: SaveAllOutcome,
    ) -> Option<SiteExportTerminalEvent> {
        if !self.awaiting_save {
            return None;
        }
        self.awaiting_save = false;
        if self.retired {
            self.phase = SiteExportPhase::Idle;
            return None;
        }
        match outcome {
            SaveAllOutcome::Saved => {
                self.phase = SiteExportPhase::PickingOutput;
                None
            }
            SaveAllOutcome::Cancelled => {
                self.phase = SiteExportPhase::Idle;
                None
            }
            SaveAllOutcome::Failed => {
                let message = i18n::tr("site_export.unsaved_failed");
                self.phase = SiteExportPhase::Failed(message.clone());
                Some(SiteExportTerminalEvent::Failed { message })
            }
        }
    }

    /// Completes folder selection and launches [`SiteJob::preview`] off-thread.
    pub(crate) fn on_output_picked(
        &mut self,
        root: PathBuf,
        config: WorkspaceConfig,
        output: Option<PathBuf>,
    ) -> bool {
        if !matches!(self.phase, SiteExportPhase::PickingOutput) || self.retired {
            return false;
        }
        let Some(output) = output else {
            self.phase = SiteExportPhase::Idle;
            return false;
        };
        self.launch_preview(Arc::new(SiteExportRequest::for_workspace(
            root, config, output,
        )))
    }

    /// Directly starts a dry-run preview for `request` when no export is active.
    pub(crate) fn start_preview(&mut self, request: SiteExportRequest) -> bool {
        if self.retired || self.is_active() {
            return false;
        }
        self.launch_preview(Arc::new(request))
    }

    /// Suspends confirmation to open the Site Visibility manager ("Manage…").
    pub(crate) fn open_visibility_manager(&mut self) -> Option<SiteExportCommand> {
        if self.retired || !matches!(self.phase, SiteExportPhase::Confirming(_)) {
            return None;
        }
        let request = self.request.as_ref()?;
        let command = SiteExportCommand::OpenVisibilityManager {
            root: request.root.clone(),
            config: request.config,
        };
        self.awaiting_visibility_refresh = true;
        self.phase = SiteExportPhase::Idle;
        Some(command)
    }

    /// Refreshes the dry-run preview after `.pica-site.toml` was saved in "Manage…".
    pub(crate) fn on_visibility_saved(&mut self) -> bool {
        if !self.awaiting_visibility_refresh {
            return false;
        }
        self.awaiting_visibility_refresh = false;
        if self.retired {
            self.request = None;
            return false;
        }
        let Some(request) = self.request.clone() else {
            return false;
        };
        self.launch_preview(request)
    }

    /// Ends the paused confirmation flow when the user cancels "Manage…".
    pub(crate) fn on_visibility_cancelled(&mut self) {
        if self.awaiting_visibility_refresh {
            self.awaiting_visibility_refresh = false;
            self.request = None;
            self.phase = SiteExportPhase::Idle;
        }
    }

    /// Explicitly confirms the preview and spawns the off-thread site build.
    pub(crate) fn confirm_build(&mut self) -> bool {
        if self.retired || !matches!(self.phase, SiteExportPhase::Confirming(_)) {
            return false;
        }
        let Some(request) = self.request.clone() else {
            return false;
        };
        self.generation = self.generation.saturating_add(1);
        let generation = self.generation;
        let cancel = CancelToken::new();
        self.cancel = Some(cancel.clone());
        self.phase = SiteExportPhase::Building(SiteBuildProgress::Preparing(SiteProgress {
            done: 0,
            total: 0,
        }));

        let environment = Arc::clone(&self.environment);
        let cache_dir = self.cache_dir.clone();
        let tx = self.tx.clone();
        let waker = self.waker.clone();

        let spawned = rune::task::spawn("pica-site-export", move || {
            let progress_tx = tx.clone();
            let progress_waker = waker.clone();
            let result = (|| -> Result<SiteReport, ExportError> {
                let status = environment.status();
                let runtime = require_ready(&status)?;
                let job = request.build_job(&cancel)?;
                let mut on_progress = |progress: SiteBuildProgress| {
                    if progress_tx
                        .send(WorkerMessage::BuildProgress {
                            generation,
                            progress,
                        })
                        .is_ok()
                        && let Some(wake) = &progress_waker
                    {
                        wake();
                    }
                };
                match &cache_dir {
                    Some(cache) => job.run_with_workspace_cache(
                        environment.as_ref(),
                        runtime,
                        &cancel,
                        cache,
                        &mut on_progress,
                    ),
                    None => job.run_with_progress(
                        environment.as_ref(),
                        runtime,
                        &cancel,
                        &mut on_progress,
                    ),
                }
            })();
            if tx
                .send(WorkerMessage::BuildFinished { generation, result })
                .is_ok()
                && let Some(wake) = &waker
            {
                wake();
            }
        });

        if let Err(error) = spawned {
            self.cancel = None;
            let _ = self.tx.send(WorkerMessage::BuildFinished {
                generation,
                result: Err(ExportError::Io {
                    context: "starting site export worker".to_owned(),
                    source: error,
                }),
            });
            return false;
        }
        true
    }

    /// Cancels an active preview, confirmation, folder pick, or build.
    pub(crate) fn cancel(&mut self) -> Option<SiteExportTerminalEvent> {
        match self.phase {
            SiteExportPhase::Previewing | SiteExportPhase::Building(_) => {
                if let Some(cancel) = &self.cancel {
                    cancel.cancel();
                }
                None
            }
            SiteExportPhase::Confirming(_) | SiteExportPhase::PickingOutput => {
                self.request = None;
                self.phase = SiteExportPhase::Idle;
                Some(SiteExportTerminalEvent::Cancelled)
            }
            SiteExportPhase::Idle | SiteExportPhase::Done(_) | SiteExportPhase::Failed(_) => {
                self.awaiting_save = false;
                None
            }
        }
    }

    /// Cancels an active step and queues any immediate terminal event for [`Self::poll`].
    pub(crate) fn cancel_and_queue(&mut self) {
        if let Some(event) = self.cancel() {
            self.pending_events.push(event);
        }
    }

    /// Dismisses a terminal [`SiteExportPhase::Done`] or [`SiteExportPhase::Failed`] dialog.
    pub(crate) fn dismiss(&mut self) {
        if matches!(
            self.phase,
            SiteExportPhase::Done(_) | SiteExportPhase::Failed(_)
        ) {
            self.request = None;
            self.phase = SiteExportPhase::Idle;
        }
    }

    /// Drains background preview/build messages on the UI thread.
    pub(crate) fn poll(&mut self) -> SiteExportPoll {
        let mut out = SiteExportPoll::default();
        if !self.pending_events.is_empty() {
            out.changed = true;
            out.events.append(&mut self.pending_events);
        }
        while let Ok(message) = self.rx.try_recv() {
            match message {
                WorkerMessage::PreviewFinished { generation, result } => {
                    if generation != self.generation
                        || self.retired
                        || !matches!(self.phase, SiteExportPhase::Previewing)
                    {
                        continue;
                    }
                    self.cancel = None;
                    out.changed = true;
                    match result {
                        Ok(preview) => self.phase = SiteExportPhase::Confirming(preview),
                        Err(ExportError::Cancelled) => {
                            self.request = None;
                            self.phase = SiteExportPhase::Idle;
                            out.events.push(SiteExportTerminalEvent::Cancelled);
                        }
                        Err(error) => {
                            let message = failure_message(&error);
                            self.request = None;
                            self.phase = SiteExportPhase::Failed(message.clone());
                            out.events.push(SiteExportTerminalEvent::Failed { message });
                        }
                    }
                }
                WorkerMessage::BuildProgress {
                    generation,
                    progress,
                } => {
                    if generation == self.generation
                        && !self.retired
                        && matches!(self.phase, SiteExportPhase::Building(_))
                    {
                        self.phase = SiteExportPhase::Building(progress);
                        out.changed = true;
                    }
                }
                WorkerMessage::BuildFinished { generation, result } => {
                    if generation != self.generation
                        || self.retired
                        || !matches!(self.phase, SiteExportPhase::Building(_))
                    {
                        continue;
                    }
                    self.cancel = None;
                    out.changed = true;
                    match result {
                        Ok(report) => {
                            let event = SiteExportTerminalEvent::Succeeded {
                                output: report.output.clone(),
                                pages: report.pages,
                                assets: report.assets,
                                hidden: report.hidden,
                                issues: report.issues.clone(),
                            };
                            self.phase = SiteExportPhase::Done(report);
                            out.events.push(event);
                        }
                        Err(ExportError::Cancelled) => {
                            self.request = None;
                            self.phase = SiteExportPhase::Idle;
                            out.events.push(SiteExportTerminalEvent::Cancelled);
                        }
                        Err(error) => {
                            let message = failure_message(&error);
                            self.request = None;
                            self.phase = SiteExportPhase::Failed(message.clone());
                            out.events.push(SiteExportTerminalEvent::Failed { message });
                        }
                    }
                }
            }
        }
        out
    }

    fn launch_preview(&mut self, request: Arc<SiteExportRequest>) -> bool {
        self.request = Some(Arc::clone(&request));
        self.generation = self.generation.saturating_add(1);
        let generation = self.generation;
        let cancel = CancelToken::new();
        self.cancel = Some(cancel.clone());
        self.phase = SiteExportPhase::Previewing;

        let environment = Arc::clone(&self.environment);
        let tx = self.tx.clone();
        let waker = self.waker.clone();

        let spawned = rune::task::spawn("pica-site-preview", move || {
            let result = (|| -> Result<SitePreview, ExportError> {
                let status = environment.status();
                require_ready(&status)?;
                request.build_job(&cancel)?.preview(&cancel)
            })();
            if tx
                .send(WorkerMessage::PreviewFinished { generation, result })
                .is_ok()
                && let Some(wake) = &waker
            {
                wake();
            }
        });

        if let Err(error) = spawned {
            self.cancel = None;
            let _ = self.tx.send(WorkerMessage::PreviewFinished {
                generation,
                result: Err(ExportError::Io {
                    context: "starting site preview worker".to_owned(),
                    source: error,
                }),
            });
            return false;
        }
        true
    }
}

/// Opens Rune's native folder picker for the static site destination and feeds
/// the chosen path back into [`SiteExportFlow::on_output_picked`].
pub(crate) fn prompt_output_folder<S: 'static>(
    tx: &mut Tx,
    root: PathBuf,
    config: WorkspaceConfig,
    lens: impl for<'a> Fn(&'a mut S) -> &'a mut SiteExportFlow + 'static,
) {
    let options = FileDialogOptions {
        title: i18n::tr("site_export.choose_folder"),
        directory: root.parent().map(Path::to_path_buf),
        ..FileDialogOptions::default()
    };
    tx.open_folder(options, move |state: &mut S, result, _| {
        lens(state).on_output_picked(root, config, result.ok().flatten());
    });
}

fn args(pairs: &[(&str, String)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_owned(), value.clone()))
        .collect()
}

/// Localized confirmation summary matching desktop `site_export.preview`.
#[must_use]
pub(crate) fn preview_message(output: &Path, preview: &SitePreview) -> String {
    let mut message = i18n::text(
        "site_export.preview",
        &args(&[
            ("path", output.display().to_string()),
            ("pages", preview.pages.to_string()),
            ("assets", preview.assets.to_string()),
        ]),
        "The website will be written.",
    );
    message.push('\n');
    message.push_str(&hidden_line(preview.hidden.len()));
    message.push_str(&unmatched_lines(&preview.unmatched));
    if preview.replaces_previous {
        message.push('\n');
        message.push_str(&i18n::tr("site_export.preview_replaces"));
    }
    if !preview.issues.is_empty() {
        message.push_str("\n\n");
        message.push_str(&i18n::text(
            "site_export.preview_warnings",
            &args(&[("warnings", preview.issues.len().to_string())]),
            "Some links or resources are broken.",
        ));
        for issue in preview.issues.iter().take(LISTED_ISSUES) {
            message.push_str(&format!("\n• {}", issue_line(issue)));
        }
        if let Some(rest) = preview.issues.len().checked_sub(LISTED_ISSUES)
            && rest > 0
        {
            message.push_str(&format!("\n{}", more_issues_line(rest)));
        }
    }
    message
}

/// Localized "N documents will not be published." line.
#[must_use]
pub(crate) fn hidden_line(count: usize) -> String {
    i18n::text(
        "site_visibility.not_published",
        &args(&[("count", count.to_string())]),
        "Some documents will not be published.",
    )
}

/// Localized warning for `.pica-site.toml` entries matching nothing.
#[must_use]
pub(crate) fn unmatched_lines(unmatched: &[String]) -> String {
    if unmatched.is_empty() {
        return String::new();
    }
    let text = i18n::text(
        "site_visibility.unmatched",
        &args(&[
            ("count", unmatched.len().to_string()),
            ("entries", unmatched.join(", ")),
        ]),
        "Some entries of .pica-site.toml match nothing.",
    );
    format!("\n{text}")
}

/// Localized one-line summary for a [`SiteIssue`].
#[must_use]
pub(crate) fn issue_line(issue: &SiteIssue) -> String {
    let key = match issue.kind {
        SiteIssueKind::BrokenLink => "site_export.issue_broken_link",
        SiteIssueKind::MissingAnchor => "site_export.issue_missing_anchor",
        SiteIssueKind::SkippedResource => "site_export.issue_skipped",
        SiteIssueKind::HiddenTarget => "site_export.issue_hidden_target",
        SiteIssueKind::UnclearVisibility => "site_export.issue_unclear_visibility",
    };
    format!("{}: {} {}", issue.page, i18n::tr(key), issue.target)
}

/// Localized "…and N more" suffix for truncated issue lists.
#[must_use]
pub(crate) fn more_issues_line(count: usize) -> String {
    i18n::text(
        "site_export.preview_more",
        &args(&[("count", count.to_string())]),
        "and more",
    )
}

/// Localized failure sentence for a site [`ExportError`].
#[must_use]
pub(crate) fn failure_message(error: &ExportError) -> String {
    if matches!(error, ExportError::Cancelled) {
        return i18n::tr("site_export.cancelled");
    }
    i18n::text(
        "site_export.failed",
        &args(&[("message", error.to_string())]),
        "The website export failed.",
    )
}

/// Converts a [`SiteExportTerminalEvent`] into a terminal toast with a Reveal action.
#[must_use]
pub(crate) fn terminal_toast(event: &SiteExportTerminalEvent) -> SiteExportToast {
    match event {
        SiteExportTerminalEvent::Succeeded {
            output,
            pages,
            assets,
            ..
        } => SiteExportToast {
            kind: SiteExportToastKind::Success,
            message: i18n::text(
                "site_export.preview",
                &args(&[
                    ("path", output.display().to_string()),
                    ("pages", pages.to_string()),
                    ("assets", assets.to_string()),
                ]),
                "The website was written.",
            ),
            reveal_path: Some(output.clone()),
            reveal_label: Some(i18n::tr("export.reveal")),
        },
        SiteExportTerminalEvent::Cancelled => SiteExportToast {
            kind: SiteExportToastKind::Info,
            message: i18n::tr("site_export.cancelled"),
            reveal_path: None,
            reveal_label: None,
        },
        SiteExportTerminalEvent::Failed { message } => SiteExportToast {
            kind: SiteExportToastKind::Error,
            message: message.clone(),
            reveal_path: None,
            reveal_label: None,
        },
    }
}

type SiteManageCb<S> = Rc<dyn Fn(&mut S, PathBuf, WorkspaceConfig, &mut Tx)>;
type SiteTerminalCb<S> = Rc<dyn Fn(&mut S, SiteExportTerminalEvent, &mut Tx)>;

/// Host callbacks wired into [`view`].
pub(crate) struct SiteExportActions<S: 'static> {
    /// Open the Site Visibility manager for `(root, config)`.
    pub on_manage: SiteManageCb<S>,
    /// Hook receiving immediate cancellation events from the confirmation Cancel button.
    pub on_terminal: SiteTerminalCb<S>,
}

impl<S: 'static> Clone for SiteExportActions<S> {
    fn clone(&self) -> Self {
        Self {
            on_manage: Rc::clone(&self.on_manage),
            on_terminal: Rc::clone(&self.on_terminal),
        }
    }
}

/// Mounts the frosted Static Site Export [`Dialog`] into `layer` when previewing,
/// confirming, building, done, or failed.
pub(crate) fn view<S: 'static>(
    flow: &SiteExportFlow,
    theme: WorkbenchTheme,
    lens: impl for<'a> Fn(&'a mut S) -> &'a mut SiteExportFlow + Clone + 'static,
    actions: SiteExportActions<S>,
    layer: &mut Vec<El>,
) {
    let kit = frosted_dialog_kit(theme);
    match &flow.phase {
        SiteExportPhase::Idle | SiteExportPhase::PickingOutput => {}
        SiteExportPhase::Previewing => {
            let cancel_lens = lens.clone();
            let body = col().w_full().gap(10.0).backdrop_blur(14.0).child(
                Progress::new(None)
                    .label(i18n::tr("site_export.checking"))
                    .build(&kit),
            );
            let footer = Button::new(i18n::tr("site_visibility.cancel"))
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Regular)
                .on_press(move |state: &mut S| cancel_lens(state).cancel_and_queue())
                .build(&kit)
                .key(SITE_EXPORT_CANCEL_KEY);
            mount_dialog(
                &kit,
                layer,
                body,
                footer,
                i18n::tr("site_visibility.cancel"),
                move |state: &mut S| lens(state).cancel_and_queue(),
            );
        }
        SiteExportPhase::Confirming(preview) => {
            render_confirm_dialog(flow, preview, theme, &kit, lens, actions, layer);
        }
        SiteExportPhase::Building(progress) => {
            let cancel_lens = lens.clone();
            let (fraction, detail) = build_progress_parts(*progress);
            let mut bar = Progress::new(fraction).label(i18n::tr("site_export.exporting"));
            if let Some(detail) = detail {
                bar = bar.show_value().value_text(detail);
            }
            let body = col()
                .w_full()
                .gap(10.0)
                .backdrop_blur(14.0)
                .child(bar.build(&kit));
            let footer = Button::new(i18n::tr("site_visibility.cancel"))
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Regular)
                .on_press(move |state: &mut S| cancel_lens(state).cancel_and_queue())
                .build(&kit)
                .key(SITE_EXPORT_CANCEL_KEY);
            mount_dialog(
                &kit,
                layer,
                body,
                footer,
                i18n::tr("site_visibility.cancel"),
                move |state: &mut S| lens(state).cancel_and_queue(),
            );
        }
        SiteExportPhase::Done(report) => {
            let close_lens = lens.clone();
            let output_path = report.output.clone();
            let summary = i18n::text(
                "site_export.preview",
                &args(&[
                    ("path", report.output.display().to_string()),
                    ("pages", report.pages.to_string()),
                    ("assets", report.assets.to_string()),
                ]),
                "The website was written.",
            );
            let mut body = col()
                .w_full()
                .gap(10.0)
                .backdrop_blur(14.0)
                .child(
                    text(summary)
                        .font(theme.ui)
                        .color(theme.ink)
                        .wrap()
                        .w_full(),
                )
                .child(
                    text(hidden_line(report.hidden))
                        .font(theme.detail)
                        .color(theme.muted)
                        .wrap()
                        .w_full(),
                );
            if !report.issues.is_empty() {
                body = body.child(issues_card(&report.issues, theme));
            }
            let footer = row()
                .gap(8.0)
                .items_center()
                .child(
                    Button::new(i18n::tr("export.reveal"))
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Regular)
                        .on_press_tx(move |_state: &mut S, tx: &mut Tx| {
                            let _ = tx.reveal_path(&output_path);
                        })
                        .build(&kit)
                        .key(SITE_EXPORT_REVEAL_KEY),
                )
                .child(
                    Button::new(i18n::tr("status.notice_close"))
                        .variant(ButtonVariant::Submit)
                        .control_size(ControlSize::Regular)
                        .on_press(move |state: &mut S| close_lens(state).dismiss())
                        .build(&kit)
                        .key(SITE_EXPORT_CLOSE_KEY),
                );
            mount_dialog(
                &kit,
                layer,
                body,
                footer,
                i18n::tr("status.notice_close"),
                move |state: &mut S| lens(state).dismiss(),
            );
        }
        SiteExportPhase::Failed(message) => {
            let close_lens = lens.clone();
            let body = col().w_full().gap(10.0).backdrop_blur(14.0).child(
                text(message.clone())
                    .font(theme.detail)
                    .color(theme.error)
                    .wrap()
                    .w_full(),
            );
            let footer = Button::new(i18n::tr("status.notice_close"))
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Regular)
                .on_press(move |state: &mut S| close_lens(state).dismiss())
                .build(&kit)
                .key(SITE_EXPORT_CLOSE_KEY);
            mount_dialog(
                &kit,
                layer,
                body,
                footer,
                i18n::tr("status.notice_close"),
                move |state: &mut S| lens(state).dismiss(),
            );
        }
    }
}

fn mount_dialog<S: 'static>(
    kit: &Kit,
    layer: &mut Vec<El>,
    body: El,
    footer: El,
    close_label: String,
    on_close: impl Fn(&mut S) + Clone + 'static,
) {
    Dialog::new(
        SITE_EXPORT_DIALOG_KEY,
        i18n::tr("site_export.confirm_title"),
    )
    .open(true)
    .width(DIALOG_WIDTH)
    .fit()
    .body_padded(true)
    .close_label(close_label)
    .on_close(on_close)
    .child(body)
    .footer(footer)
    .build(kit, layer);
}

#[allow(clippy::too_many_arguments)]
fn render_confirm_dialog<S: 'static>(
    flow: &SiteExportFlow,
    preview: &SitePreview,
    theme: WorkbenchTheme,
    kit: &Kit,
    lens: impl for<'a> Fn(&'a mut S) -> &'a mut SiteExportFlow + Clone + 'static,
    actions: SiteExportActions<S>,
    layer: &mut Vec<El>,
) {
    let output_path = flow
        .request()
        .map(|req| req.output.as_path())
        .unwrap_or_else(|| Path::new(""));
    let summary = i18n::text(
        "site_export.preview",
        &args(&[
            ("path", output_path.display().to_string()),
            ("pages", preview.pages.to_string()),
            ("assets", preview.assets.to_string()),
        ]),
        "The website will be written.",
    );

    let counts = row()
        .key("site-export-counts")
        .w_full()
        .items_center()
        .gap(8.0)
        .child(
            Badge::new(format!("{} pages", preview.pages))
                .variant(BadgeVariant::Accent)
                .mono()
                .build(kit),
        )
        .child(
            Badge::new(format!("{} assets", preview.assets))
                .variant(BadgeVariant::Neutral)
                .mono()
                .build(kit),
        )
        .child(
            Badge::new(format!("{} hidden", preview.hidden.len()))
                .variant(if preview.hidden.is_empty() {
                    BadgeVariant::Subtle
                } else {
                    BadgeVariant::Warning
                })
                .mono()
                .build(kit),
        );

    let mut body = col()
        .key("site-export-confirm-body")
        .w_full()
        .max_h(360.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .gap(10.0)
        .backdrop_blur(14.0)
        .child(
            text(summary)
                .font(theme.ui)
                .color(theme.ink)
                .wrap()
                .w_full(),
        )
        .child(counts)
        .child(
            text(hidden_line(preview.hidden.len()))
                .font(theme.detail)
                .color(theme.muted)
                .wrap()
                .w_full(),
        );

    let unmatched = unmatched_lines(&preview.unmatched);
    if !unmatched.is_empty() {
        body = body.child(
            text(unmatched.trim_start_matches('\n').to_owned())
                .key("site-export-unmatched")
                .font(theme.detail)
                .color(theme.warning)
                .wrap()
                .w_full(),
        );
    }
    if preview.replaces_previous {
        body = body.child(
            col()
                .key("site-export-replaces")
                .w_full()
                .px(10.0)
                .py(6.0)
                .radius(6.0)
                .fill(theme.warning.alpha(if theme.dark { 0.14 } else { 0.09 }))
                .border(1.0, theme.warning.alpha(0.4))
                .child(
                    text(i18n::tr("site_export.preview_replaces"))
                        .font(theme.detail)
                        .color(theme.warning)
                        .wrap()
                        .w_full(),
                ),
        );
    }
    if !preview.issues.is_empty() {
        body = body.child(issues_card(&preview.issues, theme));
    }

    let manage_lens = lens.clone();
    let on_manage = Rc::clone(&actions.on_manage);
    let cancel_lens = lens.clone();
    let cancel_terminal = Rc::clone(&actions.on_terminal);
    let confirm_lens = lens.clone();
    let footer = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            Button::new(i18n::tr("site_visibility.manage"))
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Regular)
                .on_press_tx(move |state: &mut S, tx: &mut Tx| {
                    if let Some(SiteExportCommand::OpenVisibilityManager { root, config }) =
                        manage_lens(state).open_visibility_manager()
                    {
                        on_manage(state, root, config, tx);
                    }
                })
                .build(kit)
                .key(SITE_EXPORT_MANAGE_KEY),
        )
        .child(
            row()
                .items_center()
                .gap(8.0)
                .child(
                    Button::new(i18n::tr("site_visibility.cancel"))
                        .variant(ButtonVariant::Neutral)
                        .control_size(ControlSize::Regular)
                        .on_press_tx(move |state: &mut S, tx: &mut Tx| {
                            if let Some(event) = cancel_lens(state).cancel() {
                                cancel_terminal(state, event, tx);
                            }
                        })
                        .build(kit)
                        .key(SITE_EXPORT_CANCEL_KEY),
                )
                .child(
                    Button::new(i18n::tr("site_export.confirm_export"))
                        .variant(ButtonVariant::Submit)
                        .control_size(ControlSize::Regular)
                        .on_press(move |state: &mut S| {
                            confirm_lens(state).confirm_build();
                        })
                        .build(kit)
                        .key(SITE_EXPORT_CONFIRM_KEY),
                ),
        );

    mount_dialog(
        kit,
        layer,
        body,
        footer,
        i18n::tr("site_visibility.cancel"),
        move |state: &mut S| lens(state).cancel_and_queue(),
    );
}

fn issues_card(issues: &[SiteIssue], theme: WorkbenchTheme) -> El {
    let header = i18n::text(
        "site_export.preview_warnings",
        &args(&[("warnings", issues.len().to_string())]),
        "Some links or resources are broken.",
    );
    let mut list = col()
        .key("site-export-issues")
        .w_full()
        .px(10.0)
        .py(8.0)
        .gap(4.0)
        .radius(8.0)
        .fill(theme.sunken)
        .border(1.0, theme.rule)
        .child(
            text(header)
                .font(theme.detail)
                .color(theme.warning)
                .wrap()
                .w_full(),
        );
    for (idx, issue) in issues.iter().take(LISTED_ISSUES).enumerate() {
        list = list.child(
            text(format!("• {}", issue_line(issue)))
                .key(format!("site-export-issue-{idx}"))
                .font(theme.detail)
                .color(theme.muted)
                .wrap()
                .w_full(),
        );
    }
    if let Some(rest) = issues.len().checked_sub(LISTED_ISSUES)
        && rest > 0
    {
        list = list.child(
            text(more_issues_line(rest))
                .key("site-export-issues-more")
                .font(theme.detail)
                .color(theme.muted)
                .wrap()
                .w_full(),
        );
    }
    list
}

fn build_progress_parts(progress: SiteBuildProgress) -> (Option<f32>, Option<String>) {
    match progress {
        SiteBuildProgress::Preparing(SiteProgress { done, total })
        | SiteBuildProgress::Writing(SiteProgress { done, total })
            if total > 0 =>
        {
            let frac = (done as f32 / total as f32).clamp(0.0, 1.0);
            (Some(frac), Some(format!("{done} / {total}")))
        }
        SiteBuildProgress::Preparing(_) | SiteBuildProgress::Writing(_) => (None, None),
        SiteBuildProgress::Finishing => (Some(1.0), None),
    }
}

fn frosted_dialog_kit(theme: WorkbenchTheme) -> Kit {
    let mut kit = theme.kit();
    kit.c.layer_01 = theme.raised.alpha(if theme.dark { 0.88 } else { 0.92 });
    kit
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use pica_export::{ExportRequest, ReadyRuntime, RuntimeStatus};
    use rune::{Cx, Env, PathAction, Runtime};
    use tempfile::TempDir;

    use super::*;

    struct FakeSiteEnv {
        status: Mutex<RuntimeStatus>,
        wait_for_cancel: AtomicBool,
        writes: AtomicUsize,
    }

    impl FakeSiteEnv {
        fn ready() -> Arc<Self> {
            Arc::new(Self {
                status: Mutex::new(RuntimeStatus::Ready(ReadyRuntime::for_tests(
                    "/opt/export-runtime",
                ))),
                wait_for_cancel: AtomicBool::new(false),
                writes: AtomicUsize::new(0),
            })
        }
    }

    impl ExportEnvironment for FakeSiteEnv {
        fn status(&self) -> RuntimeStatus {
            self.status.lock().unwrap().clone()
        }

        fn recheck(&self) -> RuntimeStatus {
            self.status()
        }

        fn run(&self, _: &ReadyRuntime, request: &ExportRequest<'_>) -> Result<(), ExportError> {
            if self.wait_for_cancel.load(Ordering::SeqCst) {
                for _ in 0..200 {
                    if request.cancel.is_some_and(CancelToken::is_cancelled) {
                        return Err(ExportError::Cancelled);
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
            if request.cancel.is_some_and(CancelToken::is_cancelled) {
                return Err(ExportError::Cancelled);
            }
            if let Some(parent) = request.output.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(
                request.output,
                format!("<!doctype html><body>{}</body>", request.document.to_json()),
            )
            .unwrap();
            self.writes.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    fn poll_until(
        flow: &mut SiteExportFlow,
        predicate: impl Fn(&SiteExportFlow, &[SiteExportTerminalEvent]) -> bool,
    ) -> Vec<SiteExportTerminalEvent> {
        let mut events = Vec::new();
        for _ in 0..500 {
            let polled = flow.poll();
            events.extend(polled.events);
            if predicate(flow, &events) {
                return events;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!(
            "site export worker did not settle; phase={:?}",
            flow.phase()
        );
    }

    fn sample_workspace() -> (TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("workspace");
        let output = dir.path().join("网站输出 🌐");
        std::fs::create_dir_all(root.join("笔记")).unwrap();
        std::fs::write(
            root.join("index.md"),
            "# 首页\n\n[正文](笔记/正文.md) [坏链接](missing.md)\n",
        )
        .unwrap();
        std::fs::write(root.join("笔记/正文.md"), "# 正文\n\n内容\n").unwrap();
        std::fs::write(
            root.join("笔记/草稿 🙂.md"),
            "---\ndraft: true\n---\n秘密\n",
        )
        .unwrap();
        (dir, root, output)
    }

    #[test]
    fn preview_message_lists_first_five_issues_and_more_line() {
        let issue = |n: usize| SiteIssue {
            page: format!("笔记/页 {n}.md"),
            kind: SiteIssueKind::SkippedResource,
            target: format!("private/表 {n}.xlsx"),
        };
        let preview = SitePreview {
            pages: 7,
            hidden: vec!["私人/秘密 🙂.md".to_owned(); 2],
            unmatched: vec!["拼错 🙂.md".to_owned()],
            assets: 3,
            asset_paths: Vec::new(),
            issues: (0..7).map(issue).collect(),
            replaces_previous: true,
        };
        let msg = preview_message(Path::new("/out/网站 🌐"), &preview);
        for needle in [
            "/out/网站 🌐",
            "7",
            "3",
            "笔记/页 0.md",
            "private/表 4.xlsx",
            "拼错 🙂.md",
        ] {
            assert!(msg.contains(needle), "missing {needle:?} in:\n{msg}");
        }
        assert!(!msg.contains("表 5.xlsx"), "only first 5 issues: {msg}");
        assert!(
            msg.contains(&more_issues_line(2)),
            "expected +2 more: {msg}"
        );
    }

    #[test]
    fn state_machine_enforces_single_run_save_first_confirm_and_emits_reveal_toast() {
        let (_dir, root, output) = sample_workspace();
        let env = FakeSiteEnv::ready();
        let wakes = Arc::new(AtomicUsize::new(0));
        let mut flow =
            SiteExportFlow::with_environment(Arc::clone(&env) as Arc<dyn ExportEnvironment>);
        flow.install_waker({
            let wakes = Arc::clone(&wakes);
            Arc::new(move || {
                wakes.fetch_add(1, Ordering::SeqCst);
            })
        });

        assert_eq!(flow.phase(), &SiteExportPhase::Idle);
        assert!(!flow.is_active());

        assert_eq!(flow.begin(), Some(SiteExportCommand::SaveAllFirst));
        assert!(flow.is_active());
        assert_eq!(flow.begin(), None, "single concurrent run enforced");

        assert_eq!(flow.on_save_all_finished(SaveAllOutcome::Saved), None);
        assert_eq!(flow.phase(), &SiteExportPhase::PickingOutput);
        assert!(
            !flow.confirm_build(),
            "cannot build before preview confirms"
        );

        assert!(flow.on_output_picked(
            root.clone(),
            WorkspaceConfig::default(),
            Some(output.clone())
        ));
        assert_eq!(flow.phase(), &SiteExportPhase::Previewing);
        assert_eq!(flow.begin(), None, "blocked while previewing");

        let preview_events = poll_until(&mut flow, |f, _| {
            matches!(f.phase(), SiteExportPhase::Confirming(_))
        });
        assert!(preview_events.is_empty());
        assert!(
            !output.exists(),
            "preview writes nothing before confirmation"
        );
        assert_eq!(env.writes.load(Ordering::SeqCst), 0);

        let SiteExportPhase::Confirming(preview) = flow.phase() else {
            panic!("expected Confirming");
        };
        assert_eq!(preview.pages, 2);
        assert_eq!(preview.hidden, vec!["笔记/草稿 🙂.md".to_owned()]);
        assert_eq!(preview.issues.len(), 1);
        assert_eq!(preview.issues[0].kind, SiteIssueKind::BrokenLink);

        let manage_cmd = flow.open_visibility_manager().expect("manage command");
        assert_eq!(
            manage_cmd,
            SiteExportCommand::OpenVisibilityManager {
                root: root.clone(),
                config: WorkspaceConfig::default(),
            }
        );
        assert!(flow.is_active(), "still active while Manage dialog is open");
        std::fs::write(
            root.join(".pica-site.toml"),
            "hidden = [\"笔记/正文.md\"]\n",
        )
        .unwrap();
        assert!(flow.on_visibility_saved());
        assert_eq!(flow.phase(), &SiteExportPhase::Previewing);
        poll_until(&mut flow, |f, _| {
            matches!(f.phase(), SiteExportPhase::Confirming(_))
        });
        let SiteExportPhase::Confirming(refreshed) = flow.phase() else {
            panic!("expected refreshed Confirming");
        };
        assert_eq!(
            refreshed.pages, 1,
            "preview refreshed after visibility save"
        );
        assert_eq!(refreshed.hidden.len(), 2);

        assert!(flow.confirm_build());
        assert!(matches!(flow.phase(), SiteExportPhase::Building(_)));
        assert_eq!(flow.begin(), None, "blocked while building");

        let done_events = poll_until(&mut flow, |f, evs| {
            matches!(f.phase(), SiteExportPhase::Done(_)) && !evs.is_empty()
        });
        assert_eq!(done_events.len(), 1);
        assert!(wakes.load(Ordering::SeqCst) >= 1);
        assert!(output.join("index.html").is_file());
        assert!(
            !flow.is_active(),
            "Done allows starting another export later"
        );

        let toast = terminal_toast(&done_events[0]);
        assert_eq!(toast.kind, SiteExportToastKind::Success);
        assert_eq!(toast.reveal_path.as_deref(), Some(output.as_path()));
        assert_eq!(
            toast.reveal_label.as_deref(),
            Some(i18n::tr("export.reveal").as_str())
        );
    }

    #[test]
    fn save_all_failure_and_cancellation_transition_cleanly() {
        let (_dir, root, output) = sample_workspace();
        let env = FakeSiteEnv::ready();
        let mut flow =
            SiteExportFlow::with_environment(Arc::clone(&env) as Arc<dyn ExportEnvironment>);

        let event = flow.start_with_save(|| SaveAllOutcome::Failed);
        assert!(matches!(
            event,
            Some(SiteExportTerminalEvent::Failed { .. })
        ));
        assert!(matches!(flow.phase(), SiteExportPhase::Failed(_)));
        flow.dismiss();
        assert_eq!(flow.phase(), &SiteExportPhase::Idle);

        assert!(flow.start_preview(SiteExportRequest::for_workspace(
            root,
            WorkspaceConfig::default(),
            output.clone(),
        )));
        poll_until(&mut flow, |f, _| {
            matches!(f.phase(), SiteExportPhase::Confirming(_))
        });
        env.wait_for_cancel.store(true, Ordering::SeqCst);
        assert!(flow.confirm_build());
        assert_eq!(flow.cancel(), None);

        let events = poll_until(&mut flow, |f, evs| {
            matches!(f.phase(), SiteExportPhase::Idle) && !evs.is_empty()
        });
        assert_eq!(events, vec![SiteExportTerminalEvent::Cancelled]);
        assert!(
            !output.exists(),
            "cancelled build leaves no output directory"
        );
    }

    #[test]
    fn headless_confirm_dialog_renders_manage_and_reveal_actions() {
        struct Harness {
            flow: SiteExportFlow,
            managed: usize,
            cancelled: usize,
        }

        let (_dir, root, output) = sample_workspace();
        let env = FakeSiteEnv::ready();
        let mut flow =
            SiteExportFlow::with_environment(Arc::clone(&env) as Arc<dyn ExportEnvironment>);
        assert!(flow.start_preview(SiteExportRequest::for_workspace(
            root,
            WorkspaceConfig::default(),
            output.clone(),
        )));
        poll_until(&mut flow, |f, _| {
            matches!(f.phase(), SiteExportPhase::Confirming(_))
        });

        fn harness_view(state: &Harness, _: &mut Cx<Harness>) -> El {
            let theme = WorkbenchTheme::new(false);
            let mut layer = Vec::new();
            let actions = SiteExportActions {
                on_manage: Rc::new(|s: &mut Harness, _, _, _| s.managed += 1),
                on_terminal: Rc::new(|s: &mut Harness, ev, _| {
                    if matches!(ev, SiteExportTerminalEvent::Cancelled) {
                        s.cancelled += 1;
                    }
                }),
            };
            view(
                &state.flow,
                theme,
                |s: &mut Harness| &mut s.flow,
                actions,
                &mut layer,
            );
            rune_kit::root(col().w_full().h_full(), layer)
        }

        let mut rt = Runtime::new(
            Harness {
                flow,
                managed: 0,
                cancelled: 0,
            },
            harness_view,
            (840.0, 640.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);

        rt.click(SITE_EXPORT_MANAGE_KEY);
        rt.frame(0.016);
        assert_eq!(rt.state.managed, 1);

        assert!(rt.state.flow.on_visibility_saved());
        poll_until(&mut rt.state.flow, |f, _| {
            matches!(f.phase(), SiteExportPhase::Confirming(_))
        });
        rt.frame(0.016);
        rt.click(SITE_EXPORT_CONFIRM_KEY);
        rt.frame(0.016);
        poll_until(&mut rt.state.flow, |f, _| {
            matches!(f.phase(), SiteExportPhase::Done(_))
        });
        rt.frame(0.016);
        rt.settle_all();
        rt.frame(0.016);

        rt.click(SITE_EXPORT_REVEAL_KEY);
        rt.frame(0.016);
        let requests = rt.take_path_requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].action, PathAction::Reveal);
        assert_eq!(requests[0].path, output);
    }
}
