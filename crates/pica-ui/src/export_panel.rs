//! Single-document Export panel (`document_export` plugin) for `pica-ui`.
//!
//! Wraps [`pica_workbench::export_model`] with Rune-native controls, background
//! execution via [`rune::task::spawn`] + [`rune::Waker`], copy-on-write
//! document capture (`SyntaxTree` + `Rope` + `Revision`) so editing or closing
//! the panel never disrupts an in-flight export, and single terminal-event
//! emission ([`ExportTerminalEvent`]) so the workbench displays exactly one
//! terminal toast per export run (with a "Reveal in file manager" action on
//! success, matching desktop behavior).

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::Duration;

use pica_buffer::Revision;
use pica_export::{
    BundledEnvironment, ExportEnvironment, ExportError, ExportFormat, ExportJob, ExportReport,
    ExportStage, ExportTheme, OutputLayout, ReadyRuntime, RuntimeStatus, contains_emoji,
};
use pica_workbench::export_model::{
    Blocker, ExportOptions, ExportRun, ExportState, Failure, FormatControls, OutputCheck,
    RuntimeCheck, Unavailable, default_output, format_label_key, inspect_output,
    inspect_portable_directory, normalize_output, portable_file_name, retarget_output,
};
use pica_workspace::{DocumentId, WorkspaceSession};
use rune::{
    Color, El, FileDialogOptions, Key, KeyEvent, ScrollSpec, Spring, SpringPair, TextEdit,
    TextStyle, Transition, Tx, Waker, col, el, row, text, text_input,
};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit,
    Progress, SegmentedControl, Select, SelectAppearance, SelectOption, SelectState,
};

use crate::i18n;
use crate::theme::{WorkbenchTheme, focus_color, frosted_surface};

/// Root element key for the Export panel overlay.
pub(crate) const EXPORT_PANEL_KEY: &str = "export-panel";
/// Element key for the output path text input.
pub(crate) const EXPORT_OUTPUT_INPUT_KEY: &str = "export-output-input";
/// Element key for the Export submit button.
pub(crate) const EXPORT_START_BUTTON_KEY: &str = "export-run";
/// Element key for the Cancel running export button.
pub(crate) const EXPORT_CANCEL_BUTTON_KEY: &str = "export-cancel";
/// Element key for the Reveal in file manager button.
pub(crate) const EXPORT_REVEAL_BUTTON_KEY: &str = "export-reveal";
/// Element key for the Open export settings CTA button.
pub(crate) const EXPORT_SETTINGS_BUTTON_KEY: &str = "export-runtime-settings";
/// Element key for the Retry runtime verification button.
pub(crate) const EXPORT_RECHECK_BUTTON_KEY: &str = "export-runtime-recheck";
/// Element key for the overwrite confirmation button.
pub(crate) const EXPORT_OVERWRITE_CONFIRM_KEY: &str = "export-overwrite-confirm";

const EXPORT_TIMEOUT: Duration = Duration::from_secs(60);
const PANEL_WIDTH: f32 = 408.0;

/// Identifies the active Markdown document targeted by the Export panel.
///
/// Holds only identity and paths — text, syntax tree, and revision are captured
/// copy-on-write when export starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ExportTarget {
    /// Document handle inside the workspace session.
    pub doc: DocumentId,
    /// Absolute path of the Markdown source file.
    pub source: PathBuf,
    /// Absolute workspace root used to sandbox portable-export assets.
    pub workspace_root: PathBuf,
}

impl ExportTarget {
    /// Directory containing the Markdown source file.
    #[must_use]
    pub(crate) fn directory(&self) -> PathBuf {
        self.source
            .parent()
            .map_or_else(PathBuf::new, Path::to_path_buf)
    }

    /// Document filename stem without its extension.
    #[must_use]
    pub(crate) fn stem(&self) -> String {
        self.source
            .file_stem()
            .map_or_else(String::new, |s| s.to_string_lossy().into_owned())
    }

    /// Document display filename.
    #[must_use]
    pub(crate) fn name(&self) -> String {
        self.source
            .file_name()
            .map_or_else(String::new, |s| s.to_string_lossy().into_owned())
    }
}

/// Active panel subject: an exportable Markdown document or the reason it is unavailable.
pub(crate) type TargetState = Result<ExportTarget, Unavailable>;

/// Terminal event emitted exactly once per submitted background export run.
///
/// Emitted even when the Export panel was closed while the job ran, so the
/// workbench displays one terminal toast (with a Reveal action on success).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ExportTerminalEvent {
    /// Export finished and wrote `output`.
    Succeeded {
        /// Written output file or portable directory.
        output: PathBuf,
        /// Frozen document revision exported.
        revision: Revision,
        /// Local media targets left out during a portable export.
        skipped: Vec<String>,
    },
    /// Export failed with a localized explanation.
    Failed {
        /// Localized failure description.
        message: String,
    },
    /// Export was cancelled before completion.
    Cancelled,
}

/// Visual severity for a terminal export toast.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExportToastKind {
    /// Export completed successfully.
    Success,
    /// Export was cancelled by the user.
    Info,
    /// Export failed.
    Error,
}

/// Ready-to-display terminal toast specification derived from an [`ExportTerminalEvent`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ExportToast {
    /// Toast severity.
    pub kind: ExportToastKind,
    /// Localized toast body text.
    pub message: String,
    /// Optional path to reveal in the OS file manager on action click.
    pub reveal_path: Option<PathBuf>,
    /// Localized label for the reveal action button, when present.
    pub reveal_label: Option<String>,
}

/// Result of polling [`ExportPanel`] on the UI thread.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ExportPoll {
    /// Whether any visible panel state changed this frame.
    pub changed: bool,
    /// Terminal events produced by exports that completed since the last poll.
    pub events: Vec<ExportTerminalEvent>,
}

/// Pending single-file overwrite confirmation bound to one document and path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingOverwrite {
    /// Document that triggered the overwrite prompt.
    pub doc: DocumentId,
    /// Target path that already exists on disk.
    pub output: PathBuf,
}

#[derive(Default)]
struct Latch {
    done: Mutex<bool>,
    changed: Condvar,
}

impl Latch {
    fn open(&self) {
        if let Ok(mut done) = self.done.lock() {
            *done = true;
            self.changed.notify_all();
        }
    }

    fn wait(&self, timeout: Duration) {
        if let Ok(done) = self.done.lock() {
            let _ = self
                .changed
                .wait_timeout_while(done, timeout, |done| !*done);
        }
    }
}

enum WorkerMessage {
    RuntimeChecked {
        generation: u64,
        status: RuntimeStatus,
    },
    Stage {
        generation: u64,
        stage: ExportStage,
    },
    Finished {
        generation: u64,
        result: Result<ExportReport, ExportError>,
    },
}

/// Per-window state machine and background worker host for single-document Export.
pub(crate) struct ExportPanel {
    open: bool,
    retired: bool,
    check_started: bool,
    environment: Arc<dyn ExportEnvironment>,
    target: TargetState,
    options: ExportOptions,
    output: PathBuf,
    output_edit: TextEdit,
    assets_dir_edit: TextEdit,
    split_media_by_kind: bool,
    format_picker: SelectState,
    state: ExportState,
    pending_overwrite: Option<PendingOverwrite>,
    emoji: Option<(DocumentId, Revision, bool)>,
    last_report: Option<ExportReport>,
    tx: mpsc::Sender<WorkerMessage>,
    rx: mpsc::Receiver<WorkerMessage>,
    waker: Option<Waker>,
    finished: Option<Arc<Latch>>,
}

impl Default for ExportPanel {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for ExportPanel {
    fn drop(&mut self) {
        self.state.cancel();
    }
}

impl ExportPanel {
    /// Creates a closed Export panel backed by the bundled installation runtime.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::with_environment(Arc::new(BundledEnvironment::installed()))
    }

    /// Creates a closed Export panel backed by an explicit [`ExportEnvironment`].
    #[must_use]
    pub(crate) fn with_environment(environment: Arc<dyn ExportEnvironment>) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            open: false,
            retired: false,
            check_started: false,
            environment,
            target: Err(Unavailable::NoDocument),
            options: ExportOptions::default(),
            output: PathBuf::new(),
            output_edit: TextEdit::new(""),
            assets_dir_edit: TextEdit::new("assets"),
            split_media_by_kind: false,
            format_picker: SelectState::default(),
            state: ExportState::new(),
            pending_overwrite: None,
            emoji: None,
            last_report: None,
            tx,
            rx,
            waker: None,
            finished: None,
        }
    }

    /// Installs the Rune [`Waker`] so worker stage/completion messages wake `poll`.
    pub(crate) fn install_waker(&mut self, waker: Waker) {
        self.waker = Some(waker);
    }

    /// Replaces the export environment and resets cached verification state.
    pub(crate) fn set_environment(&mut self, environment: Arc<dyn ExportEnvironment>) {
        self.environment = environment;
        self.check_started = false;
        if self.open && !self.retired {
            self.verify_runtime(false);
        }
    }

    /// Shared handle to this panel's export environment.
    #[must_use]
    pub(crate) fn environment(&self) -> Arc<dyn ExportEnvironment> {
        Arc::clone(&self.environment)
    }

    /// Whether the panel UI is currently open.
    #[must_use]
    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    /// Whether the panel was retired because `document_export` was disabled.
    #[must_use]
    pub(crate) fn is_retired(&self) -> bool {
        self.retired
    }

    /// Opens the Export panel for `target` and verifies the runtime if not yet checked.
    pub(crate) fn open(&mut self, target: TargetState) {
        self.retired = false;
        self.open = true;
        self.set_target(target);
        if !self.check_started {
            self.verify_runtime(false);
        }
    }

    /// Hides the Export panel without cancelling any in-flight background export.
    pub(crate) fn close(&mut self) {
        self.open = false;
        self.format_picker.close();
        self.pending_overwrite = None;
    }

    /// Retires the panel when `document_export` is disabled, cancelling active work.
    pub(crate) fn retire(&mut self) {
        self.retired = true;
        self.close();
        self.state.cancel();
    }

    /// Points the panel at another active tab without disturbing a running export.
    pub(crate) fn set_target(&mut self, target: TargetState) {
        if self.target == target {
            return;
        }
        self.state.clear_outcome();
        self.pending_overwrite = None;
        let next = default_output_for(&target, &self.options);
        self.set_output_internal(next);
        self.target = target;
    }

    /// Current target state.
    #[must_use]
    pub(crate) fn target(&self) -> &TargetState {
        &self.target
    }

    /// Current export options.
    #[must_use]
    pub(crate) fn options(&self) -> ExportOptions {
        self.options
    }

    /// Currently selected target format.
    #[must_use]
    pub(crate) fn format(&self) -> ExportFormat {
        self.options.format
    }

    /// Format-dependent option toggles applicable to the current format.
    #[must_use]
    pub(crate) fn controls(&self) -> FormatControls {
        self.options.controls()
    }

    /// Whether the next export writes a portable folder with `assets/`.
    #[must_use]
    pub(crate) fn is_portable(&self) -> bool {
        self.options.effective_portable()
    }

    /// Current destination file or directory path.
    #[must_use]
    pub(crate) fn output(&self) -> &Path {
        &self.output
    }

    /// Latest runtime verification state.
    #[must_use]
    pub(crate) fn check(&self) -> &RuntimeCheck {
        self.state.check()
    }

    /// Verified ready runtime, when available.
    #[must_use]
    pub(crate) fn ready(&self) -> Option<&ReadyRuntime> {
        match self.state.check() {
            RuntimeCheck::Done(RuntimeStatus::Ready(ready)) => Some(ready),
            _ => None,
        }
    }

    /// Current export run lifecycle state.
    #[must_use]
    pub(crate) fn run(&self) -> &ExportRun {
        self.state.run()
    }

    /// Whether an export is currently running in the background.
    #[must_use]
    pub(crate) fn is_running(&self) -> bool {
        self.state.is_running()
    }

    /// Most recent successful [`ExportReport`], if any.
    #[must_use]
    pub(crate) fn last_report(&self) -> Option<&ExportReport> {
        self.last_report.as_ref()
    }

    /// Pending overwrite confirmation prompt, if awaiting user approval.
    #[must_use]
    pub(crate) fn pending_overwrite(&self) -> Option<&PendingOverwrite> {
        self.pending_overwrite.as_ref()
    }

    /// Current reason an export cannot be started, if any.
    #[must_use]
    pub(crate) fn blocker(&self) -> Option<Blocker> {
        let target = self.target.as_ref().map(|_| ()).map_err(|reason| *reason);
        self.state.blocker(target)
    }

    /// Switches target format and retargets the suggested output path.
    pub(crate) fn set_format(&mut self, format: ExportFormat) {
        if format == self.options.format {
            return;
        }
        let was_portable = self.options.effective_portable();
        let old = self.options.format;
        self.options.format = format;
        let next = if self.options.effective_portable() != was_portable {
            default_output_for(&self.target, &self.options)
        } else if was_portable {
            self.output.clone()
        } else {
            retarget_output(&self.output, old, format)
        };
        self.set_output_internal(next);
        self.pending_overwrite = None;
        self.state.clear_outcome();
    }

    /// Sets the light or dark export theme.
    pub(crate) fn set_theme(&mut self, theme: ExportTheme) {
        self.options.theme = theme;
    }

    /// Sets the `--standalone` option for formats that support fragments.
    pub(crate) fn set_standalone(&mut self, standalone: bool) {
        self.options.standalone = standalone;
    }

    /// Sets the HTML `--embed-resources` option.
    pub(crate) fn set_embed_resources(&mut self, embed: bool) {
        self.options.embed_resources = embed;
    }

    /// Switches between single-file output and a portable folder with `assets/`.
    pub(crate) fn set_portable(&mut self, portable: bool) {
        if self.options.portable == portable {
            return;
        }
        self.options.portable = portable;
        let next = default_output_for(&self.target, &self.options);
        self.set_output_internal(next);
        self.pending_overwrite = None;
        self.state.clear_outcome();
    }

    /// Sets the destination path, normalizing its extension for single-file exports.
    pub(crate) fn set_output(&mut self, output: &Path) {
        let next = if self.options.effective_portable() {
            output.to_path_buf()
        } else {
            normalize_output(output, self.options.format)
        };
        self.set_output_internal(next);
        self.pending_overwrite = None;
        self.state.clear_outcome();
    }

    /// Synchronizes `self.output` from user typing in the path field.
    pub(crate) fn sync_output_from_edit(&mut self) {
        self.output = PathBuf::from(self.output_edit.text.trim());
        self.pending_overwrite = None;
        self.state.clear_outcome();
    }

    /// Dismisses a pending overwrite prompt without starting the export.
    pub(crate) fn cancel_overwrite(&mut self) {
        self.pending_overwrite = None;
    }

    /// Re-verifies the bundled export runtime from scratch (Retry).
    pub(crate) fn recheck(&mut self) {
        if !self.retired {
            self.verify_runtime(true);
        }
    }

    /// Scans the active document once per `(DocumentId, Revision)` for emoji
    /// when PDF format is selected.
    pub(crate) fn refresh_pdf_emoji(&mut self, workspace: &WorkspaceSession) -> bool {
        if self.options.format != ExportFormat::Pdf {
            return false;
        }
        let Ok(target) = &self.target else {
            return false;
        };
        let Some(document) = workspace.document(target.doc) else {
            return false;
        };
        let key = (target.doc, document.revision());
        if let Some((doc, revision, found)) = self.emoji
            && (doc, revision) == key
        {
            return found;
        }
        let found = contains_emoji(&document.text().to_string());
        self.emoji = Some((key.0, key.1, found));
        found
    }

    /// Cached PDF emoji detection result for pure view rendering.
    #[must_use]
    pub(crate) fn pdf_has_emoji(&self) -> bool {
        self.options.format == ExportFormat::Pdf
            && self.target.as_ref().is_ok_and(|target| {
                self.emoji
                    .is_some_and(|(doc, _, found)| doc == target.doc && found)
            })
    }

    /// Validates output safety and starts a single-document export.
    pub(crate) fn start_export(&mut self, workspace: &WorkspaceSession) -> bool {
        self.start_checked(false, workspace)
    }

    /// Confirms replacing an existing output file if document and path are unchanged.
    pub(crate) fn confirm_overwrite(&mut self, workspace: &WorkspaceSession) -> bool {
        let Some(asked) = self.pending_overwrite.take() else {
            return false;
        };
        let unchanged = self
            .target
            .as_ref()
            .is_ok_and(|target| target.doc == asked.doc)
            && self.output == asked.output;
        unchanged && self.start_checked(true, workspace)
    }

    /// Signals cancellation to the currently running background export, if any.
    pub(crate) fn cancel_export(&self) {
        self.state.cancel();
    }

    /// Cancels the running export and waits up to `timeout` for its worker to exit.
    pub(crate) fn cancel_and_wait(&mut self, timeout: Duration) {
        self.state.cancel();
        if let Some(finished) = &self.finished {
            finished.wait(timeout);
        }
    }

    /// Drains background worker messages on the UI thread, emitting at most one
    /// [`ExportTerminalEvent`] per submitted export run.
    pub(crate) fn poll(&mut self) -> ExportPoll {
        let mut out = ExportPoll::default();
        while let Ok(message) = self.rx.try_recv() {
            match message {
                WorkerMessage::RuntimeChecked { generation, status } => {
                    if self.state.finish_check(generation, status) {
                        out.changed = true;
                    }
                }
                WorkerMessage::Stage { generation, stage } => {
                    if self.state.set_stage(generation, stage) {
                        out.changed = true;
                    }
                }
                WorkerMessage::Finished { generation, result } => {
                    if self.state.finish_run(generation, result) {
                        self.finished = None;
                        out.changed = true;
                        if let Some(event) = self.record_terminal_event() {
                            out.events.push(event);
                        }
                    }
                }
            }
        }
        out
    }

    /// Converts a terminal event into a localized toast specification with a Reveal action.
    #[must_use]
    pub(crate) fn toast_for(&self, event: &ExportTerminalEvent) -> ExportToast {
        terminal_toast(event, self.last_report.as_ref())
    }

    fn set_output_internal(&mut self, output: PathBuf) {
        self.output_edit = TextEdit::new(output.to_string_lossy().into_owned());
        self.output = output;
    }

    fn verify_runtime(&mut self, force: bool) {
        self.check_started = true;
        let generation = self.state.begin_check();
        let environment = Arc::clone(&self.environment);
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        let spawned = rune::task::spawn("pica-export-runtime-check", move || {
            let status = if force {
                environment.recheck()
            } else {
                environment.status()
            };
            if tx
                .send(WorkerMessage::RuntimeChecked { generation, status })
                .is_ok()
                && let Some(wake) = &waker
            {
                wake();
            }
        });
        if let Err(error) = spawned {
            let _ = self.state.finish_check(
                generation,
                RuntimeStatus::Missing {
                    what: format!("could not verify export runtime: {error}"),
                },
            );
        }
    }

    fn start_checked(&mut self, confirmed: bool, workspace: &WorkspaceSession) -> bool {
        if self.retired || self.blocker().is_some() {
            return false;
        }
        if self.output.as_os_str().is_empty() {
            self.state.reject(Failure::OutputIsDirectory);
            return false;
        }
        let Ok(target) = self.target.clone() else {
            return false;
        };
        let check = if self.options.effective_portable() {
            inspect_portable_directory(&self.output)
        } else {
            let normalized = normalize_output(&self.output, self.options.format);
            if normalized != self.output {
                self.set_output_internal(normalized);
            }
            inspect_output(&self.output, &target.source)
        };
        let rejection = match check {
            OutputCheck::IsSource => Some(Failure::OutputIsSource),
            OutputCheck::IsDirectory => Some(Failure::OutputIsDirectory),
            OutputCheck::Occupied => Some(Failure::OutputOccupied),
            OutputCheck::Replaces if !confirmed => {
                self.pending_overwrite = Some(PendingOverwrite {
                    doc: target.doc,
                    output: self.output.clone(),
                });
                return false;
            }
            OutputCheck::Replaces | OutputCheck::Free => None,
        };
        if let Some(failure) = rejection {
            self.state.reject(failure);
            return false;
        }
        self.begin_export(&target, workspace)
    }

    fn begin_export(&mut self, target: &ExportTarget, workspace: &WorkspaceSession) -> bool {
        let Some(ready) = self.ready().cloned() else {
            return false;
        };
        let Some(job) = self.capture(target, workspace) else {
            self.state.reject(Failure::DocumentClosed);
            return false;
        };
        let Some((generation, cancel)) = self.state.begin_run(target.name(), job.revision) else {
            return false;
        };
        let finished = Arc::new(Latch::default());
        self.finished = Some(Arc::clone(&finished));
        let environment = Arc::clone(&self.environment);
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        let spawned = rune::task::spawn("pica-document-export", move || {
            let stage_tx = tx.clone();
            let stage_waker = waker.clone();
            let result = job.run(&*environment, &ready, &cancel, &mut |stage| {
                if stage_tx
                    .send(WorkerMessage::Stage { generation, stage })
                    .is_ok()
                    && let Some(wake) = &stage_waker
                {
                    wake();
                }
            });
            finished.open();
            if tx
                .send(WorkerMessage::Finished { generation, result })
                .is_ok()
                && let Some(wake) = &waker
            {
                wake();
            }
        });
        if let Err(error) = spawned {
            if let Some(latch) = self.finished.take() {
                latch.open();
            }
            let _ = self.tx.send(WorkerMessage::Finished {
                generation,
                result: Err(ExportError::Io {
                    context: "starting export worker".to_owned(),
                    source: error,
                }),
            });
            return false;
        }
        true
    }

    fn capture(&self, target: &ExportTarget, workspace: &WorkspaceSession) -> Option<ExportJob> {
        let document = workspace.document(target.doc)?;
        Some(ExportJob {
            tree: document.syntax().clone(),
            source: document.text().clone(),
            revision: document.revision(),
            document_dir: target.directory(),
            format: self.options.format,
            theme: self.options.theme,
            standalone: self.options.effective_standalone(),
            embed_resources: self.options.effective_embed(),
            output: self.output.clone(),
            layout: if self.options.effective_portable() {
                if self.options.format == ExportFormat::Markdown {
                    let assets_dir = self.assets_dir_edit.text.trim();
                    OutputLayout::PortableMarkdownBundle {
                        file_name: portable_file_name(&target.stem(), self.options.format),
                        resource_root: target.workspace_root.clone(),
                        assets_dir: if assets_dir.is_empty() {
                            "assets".to_owned()
                        } else {
                            assets_dir.to_owned()
                        },
                        split_by_kind: self.split_media_by_kind,
                        media_base_url: None,
                        public_url_profile: None,
                    }
                } else {
                    OutputLayout::PortableDirectory {
                        file_name: portable_file_name(&target.stem(), self.options.format),
                        resource_root: target.workspace_root.clone(),
                    }
                }
            } else {
                OutputLayout::SingleFile
            },
            timeout: EXPORT_TIMEOUT,
        })
    }

    fn record_terminal_event(&mut self) -> Option<ExportTerminalEvent> {
        match self.state.run() {
            ExportRun::Succeeded(report) => {
                let report = report.clone();
                let event = ExportTerminalEvent::Succeeded {
                    output: report.output.clone(),
                    revision: report.revision,
                    skipped: report.skipped.clone(),
                };
                self.last_report = Some(report);
                Some(event)
            }
            ExportRun::Failed(Failure::Cancelled) => Some(ExportTerminalEvent::Cancelled),
            ExportRun::Failed(failure) => Some(ExportTerminalEvent::Failed {
                message: failure_message(failure),
            }),
            ExportRun::Idle | ExportRun::Running { .. } | ExportRun::Rejected(_) => None,
        }
    }
}

fn default_output_for(target: &TargetState, options: &ExportOptions) -> PathBuf {
    match target {
        Ok(target) => default_output(&target.directory(), &target.stem(), options),
        Err(_) => PathBuf::new(),
    }
}

fn arg(name: &str, value: impl ToString) -> (String, String) {
    (name.to_owned(), value.to_string())
}

/// Localized one-line summary of the bundled runtime check.
#[must_use]
pub(crate) fn check_message(check: &RuntimeCheck) -> String {
    match check {
        RuntimeCheck::Checking => i18n::tr("export.runtime_checking"),
        RuntimeCheck::Done(status) => status_message(status),
    }
}

/// Localized status text for a completed runtime check.
#[must_use]
pub(crate) fn status_message(status: &RuntimeStatus) -> String {
    let with_detail = |key: &str, detail: &str, fallback: &str| {
        i18n::text(key, &[arg("detail", detail)], fallback)
    };
    match status {
        RuntimeStatus::Ready(ready) => i18n::text(
            "export.runtime_ready",
            &[
                arg("pandoc", &ready.pandoc().version),
                arg("typst", &ready.typst().version),
            ],
            "Bundled export runtime ready",
        ),
        RuntimeStatus::Missing { what } => with_detail(
            "export.runtime_missing",
            what,
            "The bundled export runtime is missing",
        ),
        RuntimeStatus::Corrupt { what } => with_detail(
            "export.runtime_corrupt",
            what,
            "The bundled export runtime is damaged",
        ),
        RuntimeStatus::Incompatible { what } => with_detail(
            "export.runtime_incompatible",
            what,
            "The bundled export runtime does not match this version of Pica",
        ),
    }
}

/// Whether the reinstall repair hint accompanies this runtime check result.
#[must_use]
pub(crate) fn needs_repair_hint(check: &RuntimeCheck) -> bool {
    matches!(check, RuntimeCheck::Done(status) if status.ready().is_none())
}

/// Localized explanation for why the active tab cannot be exported.
#[must_use]
pub(crate) fn unavailable_message(reason: Unavailable) -> String {
    i18n::tr(match reason {
        Unavailable::NoDocument => "export.unavailable_no_document",
        Unavailable::Pdf => "export.unavailable_pdf",
        Unavailable::Resource => "export.unavailable_resource",
        Unavailable::Settings => "export.unavailable_settings",
    })
}

/// Localized label for a running [`ExportStage`].
#[must_use]
pub(crate) fn stage_message(stage: ExportStage) -> String {
    i18n::tr(match stage {
        ExportStage::Preparing => "export.task_preparing",
        ExportStage::Converting => "export.task_converting",
    })
}

/// Localized success sentence for a completed [`ExportReport`].
#[must_use]
pub(crate) fn success_message(report: &ExportReport) -> String {
    let args = [
        arg("revision", report.revision.get()),
        arg("path", report.output.display()),
        arg("assets", report.assets),
        arg("skipped", report.skipped.len()),
    ];
    let key = match (report.portable, report.skipped.is_empty()) {
        (false, _) => "export.done",
        (true, true) => "export.done_portable",
        (true, false) => "export.done_portable_skipped",
    };
    i18n::text(key, &args, "Exported")
}

/// Localized explanation for a structured export [`Failure`].
#[must_use]
pub(crate) fn failure_message(failure: &Failure) -> String {
    match failure {
        Failure::Cancelled => i18n::tr("export.failed_cancelled"),
        Failure::Timeout => i18n::tr("export.failed_timeout"),
        Failure::OutputIsSource => i18n::tr("export.failed_output_is_source"),
        Failure::OutputIsDirectory => i18n::tr("export.failed_output_is_directory"),
        Failure::OutputOccupied => i18n::tr("export.failed_output_occupied"),
        Failure::DocumentClosed => i18n::tr("export.failed_document_closed"),
        Failure::Mermaid { index, message } => i18n::text(
            "export.failed_mermaid",
            &[arg("index", index + 1), arg("message", message)],
            "A diagram could not be rendered",
        ),
        Failure::Runtime(detail) => i18n::text(
            "export.failed_runtime",
            &[arg("detail", detail)],
            "The bundled export runtime cannot be used",
        ),
        Failure::Converter {
            tool,
            status,
            stderr,
        } => i18n::text(
            "export.failed_converter",
            &[
                arg("tool", tool),
                arg(
                    "status",
                    status.map_or_else(|| "signal".to_owned(), |c| c.to_string()),
                ),
                arg("stderr", stderr.trim()),
            ],
            "A converter failed",
        ),
        Failure::Other(message) => i18n::text(
            "export.failed_other",
            &[arg("message", message)],
            "The export failed",
        ),
    }
}

/// Builds a terminal toast specification matching desktop `export.reveal` behavior.
#[must_use]
pub(crate) fn terminal_toast(
    event: &ExportTerminalEvent,
    report: Option<&ExportReport>,
) -> ExportToast {
    match event {
        ExportTerminalEvent::Succeeded {
            output,
            revision,
            skipped,
        } => {
            let message = match report {
                Some(r) if r.output == *output && r.revision == *revision => success_message(r),
                _ => {
                    let args = [
                        arg("revision", revision.get()),
                        arg("path", output.display()),
                        arg("assets", 0usize),
                        arg("skipped", skipped.len()),
                    ];
                    let key = if skipped.is_empty() {
                        "export.done"
                    } else {
                        "export.done_portable_skipped"
                    };
                    i18n::text(key, &args, "Exported")
                }
            };
            ExportToast {
                kind: ExportToastKind::Success,
                message,
                reveal_path: Some(output.clone()),
                reveal_label: Some(i18n::tr("export.reveal")),
            }
        }
        ExportTerminalEvent::Cancelled => ExportToast {
            kind: ExportToastKind::Info,
            message: failure_message(&Failure::Cancelled),
            reveal_path: None,
            reveal_label: None,
        },
        ExportTerminalEvent::Failed { message } => ExportToast {
            kind: ExportToastKind::Error,
            message: message.clone(),
            reveal_path: None,
            reveal_label: None,
        },
    }
}

type ExportCallback<S> = Rc<dyn Fn(&mut S, &mut Tx)>;

/// Host callbacks wired into [`view`] for actions that cross panel boundaries.
pub(crate) struct ExportPanelActions<S: 'static> {
    /// Start an export using the host's live [`WorkspaceSession`].
    pub start: ExportCallback<S>,
    /// Confirm replacing an existing output file using the live [`WorkspaceSession`].
    pub confirm_overwrite: ExportCallback<S>,
    /// Open Export runtime settings when tools are missing or damaged.
    pub open_settings: ExportCallback<S>,
    /// Close the panel UI (does not cancel a running export).
    pub close: ExportCallback<S>,
}

impl<S: 'static> Clone for ExportPanelActions<S> {
    fn clone(&self) -> Self {
        Self {
            start: Rc::clone(&self.start),
            confirm_overwrite: Rc::clone(&self.confirm_overwrite),
            open_settings: Rc::clone(&self.open_settings),
            close: Rc::clone(&self.close),
        }
    }
}

/// Renders the frosted right-hand Export panel when open.
///
/// Format dropdown popovers mount into `layer` (pass `layer` to `rune_kit::root`).
#[must_use]
pub(crate) fn view<S: 'static>(
    panel: &ExportPanel,
    theme: WorkbenchTheme,
    lens: impl for<'a> Fn(&'a mut S) -> &'a mut ExportPanel + Clone + 'static,
    actions: ExportPanelActions<S>,
    layer: &mut Vec<El>,
) -> Option<El> {
    if !panel.is_open() {
        return None;
    }
    let kit = theme.kit();
    let mut body = col()
        .key("export-body")
        .w_full()
        .min_w(0.0)
        .shrink()
        .min_h(0.0)
        .pr(14.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .scroll_edge_fade(10.0)
        .gap(12.0);

    match &panel.target {
        Err(reason) => {
            body = body.child(
                detail_wrap(unavailable_message(*reason), theme.muted, theme)
                    .key("export-unavailable"),
            );
        }
        Ok(_) => {
            body = body
                .child(runtime_section(
                    panel,
                    theme,
                    &kit,
                    lens.clone(),
                    actions.clone(),
                ))
                .child(format_section(panel, theme, &kit, lens.clone(), layer))
                .child(output_section(panel, theme, &kit, lens.clone()))
                .child(theme_section(panel, theme, &kit, lens.clone()));
            for section in option_sections(panel, theme, &kit, lens.clone()) {
                body = body.child(section);
            }
            if panel.pdf_has_emoji() {
                body = body.child(
                    detail_wrap(i18n::tr("export.runtime_pdf_emoji"), theme.warning, theme)
                        .key("export-pdf-emoji-warning"),
                );
            }
            if let Some(pending) = panel.pending_overwrite() {
                body = body.child(overwrite_banner(
                    pending,
                    theme,
                    &kit,
                    lens.clone(),
                    actions.clone(),
                ));
            }
        }
    }

    if let Some(status_section) = run_status_section(panel, theme, &kit, lens.clone()) {
        body = body.child(status_section);
    }

    let close_key = Rc::clone(&actions.close);
    let start_key = Rc::clone(&actions.start);
    let header_close = Rc::clone(&actions.close);
    let key_lens = lens.clone();
    let doc_name = panel
        .target
        .as_ref()
        .map(ExportTarget::name)
        .unwrap_or_default();

    let header = row()
        .key("export-header")
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(i18n::tr("export.title"))
                        .font(TextStyle::new(16.0, 600.0).lh(22.0))
                        .color(theme.ink),
                )
                .child(
                    text(doc_name)
                        .font(theme.detail)
                        .color(theme.muted)
                        .truncate(),
                ),
        )
        .child(
            IconButton::new(kit.glyph.close)
                .variant(IconButtonVariant::Ghost)
                .control_size(ControlSize::Regular)
                .label(i18n::tr("export.close"))
                .on_press_tx(move |state: &mut S, tx| header_close(state, tx))
                .build(&kit)
                .key("export-close"),
        );

    let panel_transition = Transition::scale(0.98)
        .combined(Transition::opacity())
        .springs(SpringPair::new(Spring::SNAPPY, Spring::SMOOTH));

    let scrolled_body = rune_kit::scroll_bar(&kit, "export-body", "export-scrollbar", body)
        .w_full()
        .shrink()
        .min_h(0.0);

    let card = frosted_surface(
        col()
            .key(EXPORT_PANEL_KEY)
            .role("dialog")
            .label(i18n::tr("export.title"))
            .w(PANEL_WIDTH)
            .max_w(420.0)
            .max_h(640.0)
            .px(16.0)
            .py(14.0)
            .gap(12.0)
            .transition(panel_transition)
            .on_key_preview(move |state: &mut S, event: &KeyEvent, tx| {
                let primary = event.mods.cmd || event.mods.ctrl;
                match event.key {
                    Key::Escape if !key_lens(state).format_picker.is_open() => {
                        close_key(state, tx);
                        true
                    }
                    Key::Enter if primary => {
                        start_key(state, tx);
                        true
                    }
                    _ => false,
                }
            })
            .child(header)
            .child(el().w_full().h(1.0).fill(theme.rule))
            .child(scrolled_body)
            .child(el().w_full().h(1.0).fill(theme.rule))
            .child(footer_section(panel, &kit, lens, actions)),
        theme,
        12.0,
    );

    Some(
        el().key("export-panel-anchor")
            .pin(None, Some(56.0), Some(16.0), None)
            .child(card),
    )
}

fn wrappable_path_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 16);
    for ch in raw.chars() {
        out.push(ch);
        if matches!(ch, '/' | '\\') {
            out.push('\u{200B}');
        }
    }
    out
}

fn detail_wrap(label: String, color: Color, theme: WorkbenchTheme) -> El {
    text(wrappable_path_text(&label))
        .font(theme.detail)
        .color(color)
        .wrap()
        .w_full()
        .min_w(0.0)
}

fn card_box(key: &'static str, fill: Color, border: Color) -> El {
    col()
        .key(key)
        .w_full()
        .min_w(0.0)
        .px(10.0)
        .py(8.0)
        .gap(6.0)
        .radius(8.0)
        .fill(fill)
        .border(1.0, border)
}

fn labelled(theme: WorkbenchTheme, label: String, content: El) -> El {
    col()
        .w_full()
        .gap(5.0)
        .child(text(label).font(theme.detail).color(theme.muted))
        .child(content)
}

fn runtime_section<S: 'static>(
    panel: &ExportPanel,
    theme: WorkbenchTheme,
    kit: &Kit,
    lens: impl for<'a> Fn(&'a mut S) -> &'a mut ExportPanel + Clone + 'static,
    actions: ExportPanelActions<S>,
) -> El {
    let status_text = check_message(panel.check());
    let (badge_label, badge_variant) = match panel.check() {
        RuntimeCheck::Checking => (i18n::tr("export.runtime_checking"), BadgeVariant::Subtle),
        RuntimeCheck::Done(RuntimeStatus::Ready(_)) => ("OK".to_owned(), BadgeVariant::Success),
        RuntimeCheck::Done(_) => (i18n::tr("export.runtime_blocked"), BadgeVariant::Danger),
    };
    let broken = needs_repair_hint(panel.check());
    let mut box_el = card_box(
        "export-runtime-status",
        if broken {
            theme.error.alpha(if theme.dark { 0.12 } else { 0.06 })
        } else {
            theme.sunken
        },
        if broken {
            theme.error.alpha(0.32)
        } else {
            theme.rule
        },
    )
    .child(
        row()
            .w_full()
            .items_center()
            .justify_between()
            .gap(8.0)
            .child(Badge::new(badge_label).variant(badge_variant).build(kit)),
    )
    .child(
        text(status_text)
            .font(theme.detail)
            .color(if broken { theme.error } else { theme.muted })
            .wrap()
            .w_full()
            .min_w(0.0),
    );
    if broken {
        let open_settings = Rc::clone(&actions.open_settings);
        box_el = box_el
            .child(detail_wrap(
                i18n::tr("export.runtime_repair_hint"),
                theme.muted,
                theme,
            ))
            .child(
                row()
                    .w_full()
                    .items_center()
                    .gap(8.0)
                    .child(
                        Button::new(i18n::tr("export.runtime_settings"))
                            .variant(ButtonVariant::Outline)
                            .control_size(ControlSize::Small)
                            .on_press_tx(move |state: &mut S, tx| open_settings(state, tx))
                            .build(kit)
                            .key(EXPORT_SETTINGS_BUTTON_KEY),
                    )
                    .child(
                        Button::new(i18n::tr("export.recheck"))
                            .variant(ButtonVariant::Ghost)
                            .control_size(ControlSize::Small)
                            .on_press(move |state: &mut S| lens(state).recheck())
                            .build(kit)
                            .key(EXPORT_RECHECK_BUTTON_KEY),
                    ),
            );
    }
    box_el
}

fn format_section<S: 'static>(
    panel: &ExportPanel,
    theme: WorkbenchTheme,
    kit: &Kit,
    lens: impl for<'a> Fn(&'a mut S) -> &'a mut ExportPanel + Clone + 'static,
    layer: &mut Vec<El>,
) -> El {
    let options: Vec<SelectOption> = ExportFormat::ALL
        .iter()
        .copied()
        .map(|format| SelectOption::new(format.name(), i18n::tr(&format_label_key(format))))
        .collect();
    let state_lens = lens.clone();
    let picker = Select::options("export-format", options)
        .appearance(SelectAppearance::Field)
        .fill()
        .match_trigger_width()
        .label(i18n::tr("export.format"))
        .current(Some(panel.format().name()))
        .open_state(&panel.format_picker, move |state: &mut S| {
            &mut state_lens(state).format_picker
        })
        .on_choose(move |state: &mut S, id: &str, _tx| {
            if let Some(format) = ExportFormat::from_name(id) {
                lens(state).set_format(format);
            }
        })
        .build(kit, layer);
    labelled(theme, i18n::tr("export.format"), picker)
}

fn output_section<S: 'static>(
    panel: &ExportPanel,
    theme: WorkbenchTheme,
    kit: &Kit,
    lens: impl for<'a> Fn(&'a mut S) -> &'a mut ExportPanel + Clone + 'static,
) -> El {
    let edit_lens = lens.clone();
    let change_lens = lens.clone();
    let is_portable = panel.is_portable();
    let format = panel.format();
    let current_output = panel.output().to_path_buf();
    let label_key = if is_portable {
        "export.output_directory"
    } else {
        "export.output"
    };

    let path_field = text_input(&panel.output_edit, theme.ui)
        .key(EXPORT_OUTPUT_INPUT_KEY)
        .single_line()
        .placeholder(i18n::tr(label_key), theme.muted)
        .color(theme.ink)
        .caret(theme.accent, theme.selection)
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .px(8.0)
        .py(6.0)
        .radius(6.0)
        .fill(theme.paper)
        .border(1.0, focus_color(theme).alpha(0.35))
        .on_edit(move |state: &mut S| &mut edit_lens(state).output_edit)
        .on_input_change(move |state: &mut S, _| change_lens(state).sync_output_from_edit());

    let choose_btn = Button::new(i18n::tr("export.choose"))
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Regular)
        .on_press_tx(move |_state: &mut S, tx: &mut Tx| {
            let directory = current_output
                .parent()
                .filter(|dir| !dir.as_os_str().is_empty())
                .map(Path::to_path_buf);
            let mut opts = FileDialogOptions {
                title: i18n::tr(label_key),
                directory,
                file_name: (!is_portable)
                    .then(|| current_output.file_name())
                    .flatten()
                    .map(|name| name.to_string_lossy().into_owned()),
                ..FileDialogOptions::default()
            };
            let apply = lens.clone();
            if is_portable {
                tx.open_folder(opts, move |state: &mut S, result, _| {
                    if let Ok(Some(path)) = result {
                        apply(state).set_output(&path);
                    }
                });
            } else {
                opts = opts.filter(
                    i18n::tr(&format_label_key(format)),
                    &[format.default_extension()],
                );
                tx.save_file(opts, move |state: &mut S, result, _| {
                    if let Ok(Some(path)) = result {
                        apply(state).set_output(&path);
                    }
                });
            }
        })
        .build(kit)
        .key("export-choose");

    labelled(
        theme,
        i18n::tr(label_key),
        row()
            .w_full()
            .items_center()
            .gap(8.0)
            .child(path_field)
            .child(choose_btn),
    )
}

fn theme_section<S: 'static>(
    panel: &ExportPanel,
    theme: WorkbenchTheme,
    kit: &Kit,
    lens: impl for<'a> Fn(&'a mut S) -> &'a mut ExportPanel + Clone + 'static,
) -> El {
    let labels = [
        i18n::tr("export.theme_light"),
        i18n::tr("export.theme_dark"),
    ];
    let selected = usize::from(panel.options.theme == ExportTheme::Dark);
    let control = SegmentedControl::new(&labels, Some(selected))
        .label(i18n::tr("export.theme"))
        .width(None)
        .on_pick(move |state: &mut S, index: usize, _| {
            let next = if index == 1 {
                ExportTheme::Dark
            } else {
                ExportTheme::Light
            };
            lens(state).set_theme(next);
        })
        .build(kit)
        .key("export-theme");
    labelled(theme, i18n::tr("export.theme"), control)
}

fn option_sections<S: 'static>(
    panel: &ExportPanel,
    theme: WorkbenchTheme,
    _kit: &Kit,
    lens: impl for<'a> Fn(&'a mut S) -> &'a mut ExportPanel + Clone + 'static,
) -> Vec<El> {
    let controls = panel.controls();
    let mut sections = Vec::new();
    let switch_row = |label: String, switch_el: El, disabled: bool| {
        row()
            .w_full()
            .items_center()
            .justify_between()
            .gap(12.0)
            .child(
                text(label)
                    .font(theme.detail)
                    .color(if disabled { theme.muted } else { theme.ink })
                    .grow(1.0)
                    .min_w(0.0)
                    .wrap(),
            )
            .child(switch_el)
    };
    if controls.standalone {
        let next = !panel.options.standalone;
        let standalone_lens = lens.clone();
        let label = i18n::tr("export.standalone");
        sections.push(switch_row(
            label.clone(),
            crate::theme::pica_switch(
                panel.options.standalone,
                label,
                false,
                false,
                theme,
                move |state: &mut S| standalone_lens(state).set_standalone(next),
            )
            .key("export-standalone"),
            false,
        ));
    }
    if controls.portable {
        let next = !panel.is_portable();
        let portable_lens = lens.clone();
        let label = i18n::tr("export.portable");
        let mut portable_col = col().w_full().gap(4.0).child(switch_row(
            label.clone(),
            crate::theme::pica_switch(
                panel.is_portable(),
                label,
                false,
                false,
                theme,
                move |state: &mut S| portable_lens(state).set_portable(next),
            )
            .key("export-portable"),
            false,
        ));
        if panel.is_portable() {
            portable_col = portable_col.child(detail_wrap(
                i18n::tr("export.portable_hint"),
                theme.muted,
                theme,
            ));
            if panel.options.format == ExportFormat::Markdown {
                let assets_lens = lens.clone();
                let split_lens = lens.clone();
                let split_label = i18n::tr("media_vault.export_split_by_kind");
                let next_split = !panel.split_media_by_kind;
                portable_col = portable_col
                    .child(
                        col()
                            .w_full()
                            .gap(4.0)
                            .pt(4.0)
                            .child(
                                text(i18n::tr("media_vault.export_assets_dir"))
                                    .font(TextStyle::new(11.5, 500.0).lh(15.0))
                                    .color(theme.ink),
                            )
                            .child(
                                text_input(&panel.assets_dir_edit, theme.ui)
                                    .key("export-assets-dir-input")
                                    .role("textbox")
                                    .label(i18n::tr("media_vault.export_assets_dir"))
                                    .single_line()
                                    .color(theme.ink)
                                    .caret(theme.accent, theme.selection)
                                    .w_full()
                                    .px(9.0)
                                    .py(5.0)
                                    .fill(theme.paper)
                                    .outline(1.0, 0.0, theme.rule)
                                    .radius(6.0)
                                    .focus_ring(1.5, 1.0, focus_color(theme))
                                    .on_edit(move |state: &mut S| {
                                        &mut assets_lens(state).assets_dir_edit
                                    }),
                            )
                            .child(detail_wrap(
                                i18n::tr("media_vault.export_assets_dir_hint"),
                                theme.muted,
                                theme,
                            )),
                    )
                    .child(switch_row(
                        split_label.clone(),
                        crate::theme::pica_switch(
                            panel.split_media_by_kind,
                            split_label,
                            false,
                            false,
                            theme,
                            move |state: &mut S| {
                                split_lens(state).split_media_by_kind = next_split;
                            },
                        )
                        .key("export-split-media-by-kind"),
                        false,
                    ));
            }
        }
        sections.push(portable_col);
    }
    if controls.embed_resources {
        let next = !panel.options.embed_resources;
        let disabled = !panel.options.effective_standalone() || panel.is_portable();
        let label = i18n::tr("export.embed");
        sections.push(switch_row(
            label.clone(),
            crate::theme::pica_switch(
                panel.options.effective_embed(),
                label,
                false,
                disabled,
                theme,
                move |state: &mut S| lens(state).set_embed_resources(next),
            )
            .key("export-embed"),
            disabled,
        ));
    }
    sections
}

fn overwrite_banner<S: 'static>(
    pending: &PendingOverwrite,
    theme: WorkbenchTheme,
    kit: &Kit,
    lens: impl for<'a> Fn(&'a mut S) -> &'a mut ExportPanel + Clone + 'static,
    actions: ExportPanelActions<S>,
) -> El {
    let name = pending
        .output
        .file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
    let message = i18n::text(
        "export.overwrite_message",
        &[arg("name", name)],
        "Replace the existing file?",
    );
    let confirm = Rc::clone(&actions.confirm_overwrite);
    card_box(
        "export-overwrite-banner",
        theme.warning.alpha(if theme.dark { 0.14 } else { 0.10 }),
        theme.warning.alpha(0.45),
    )
    .child(
        text(i18n::tr("export.overwrite_title"))
            .font(theme.ui)
            .color(theme.ink),
    )
    .child(detail_wrap(message, theme.muted, theme))
    .child(
        row()
            .w_full()
            .justify_end()
            .gap(8.0)
            .child(
                Button::new(i18n::tr("files.cancel"))
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press(move |state: &mut S| lens(state).cancel_overwrite())
                    .build(kit)
                    .key("export-overwrite-cancel"),
            )
            .child(
                Button::new(i18n::tr("export.overwrite_confirm"))
                    .variant(ButtonVariant::Danger)
                    .control_size(ControlSize::Small)
                    .on_press_tx(move |state: &mut S, tx| confirm(state, tx))
                    .build(kit)
                    .key(EXPORT_OVERWRITE_CONFIRM_KEY),
            ),
    )
}

fn run_status_section<S: 'static>(
    panel: &ExportPanel,
    theme: WorkbenchTheme,
    kit: &Kit,
    lens: impl for<'a> Fn(&'a mut S) -> &'a mut ExportPanel + Clone + 'static,
) -> Option<El> {
    match panel.run() {
        ExportRun::Idle => None,
        ExportRun::Running {
            name,
            revision,
            stage,
        } => Some(
            card_box("export-progress", theme.sunken, theme.rule)
                .child(Progress::new(None).label(stage_message(*stage)).build(kit))
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(8.0)
                        .child(
                            text(format!("{name} · r{}", revision.get()))
                                .font(theme.detail)
                                .color(theme.muted)
                                .truncate()
                                .grow(1.0)
                                .shrink(),
                        )
                        .child(
                            Button::new(i18n::tr("files.cancel"))
                                .variant(ButtonVariant::Ghost)
                                .control_size(ControlSize::Small)
                                .on_press(move |state: &mut S| lens(state).cancel_export())
                                .build(kit)
                                .key(EXPORT_CANCEL_BUTTON_KEY),
                        ),
                ),
        ),
        ExportRun::Succeeded(report) => {
            let reveal_path = report.output.clone();
            Some(
                card_box(
                    "export-succeeded",
                    theme.saved.alpha(if theme.dark { 0.14 } else { 0.09 }),
                    theme.saved.alpha(0.4),
                )
                .child(detail_wrap(success_message(report), theme.ink, theme))
                .child(
                    row().w_full().justify_end().child(
                        Button::new(i18n::tr("export.reveal"))
                            .variant(ButtonVariant::Outline)
                            .control_size(ControlSize::Small)
                            .on_press_tx(move |_state: &mut S, tx: &mut Tx| {
                                let _ = tx.reveal_path(&reveal_path);
                            })
                            .build(kit)
                            .key(EXPORT_REVEAL_BUTTON_KEY),
                    ),
                ),
            )
        }
        ExportRun::Rejected(failure) | ExportRun::Failed(failure) => {
            let tint = if matches!(failure, Failure::Cancelled) {
                theme.muted
            } else {
                theme.error
            };
            Some(
                card_box(
                    "export-failure",
                    tint.alpha(if theme.dark { 0.14 } else { 0.08 }),
                    tint.alpha(0.35),
                )
                .child(detail_wrap(failure_message(failure), tint, theme)),
            )
        }
    }
}

fn footer_section<S: 'static>(
    panel: &ExportPanel,
    kit: &Kit,
    lens: impl for<'a> Fn(&'a mut S) -> &'a mut ExportPanel + Clone + 'static,
    actions: ExportPanelActions<S>,
) -> El {
    let mut footer = row()
        .key("export-footer")
        .w_full()
        .items_center()
        .justify_end()
        .gap(8.0);
    if panel.is_running() {
        footer = footer.child(
            Button::new(i18n::tr("files.cancel"))
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Regular)
                .on_press(move |state: &mut S| lens(state).cancel_export())
                .build(kit)
                .key("export-footer-cancel"),
        );
    }
    let start = Rc::clone(&actions.start);
    footer.child(
        Button::new(i18n::tr("export.export"))
            .variant(ButtonVariant::Submit)
            .control_size(ControlSize::Regular)
            .disabled(panel.blocker().is_some())
            .on_press_tx(move |state: &mut S, tx| start(state, tx))
            .build(kit)
            .key(EXPORT_START_BUTTON_KEY),
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use pica_buffer::{TextEdit as BufferEdit, Timestamp, Transaction};
    use pica_export::ExportRequest;
    use pica_workspace::WorkspaceConfig;
    use rune::{Cx, Env, PathAction, Runtime};
    use tempfile::TempDir;

    use super::*;

    struct FakeEnv {
        status: Mutex<RuntimeStatus>,
        failure: Mutex<Option<ExportError>>,
        wait_for_cancel: AtomicBool,
        runs: Mutex<Vec<(ExportFormat, PathBuf, String)>>,
        rechecks: AtomicUsize,
    }

    impl FakeEnv {
        fn ready() -> Arc<Self> {
            Arc::new(Self {
                status: Mutex::new(RuntimeStatus::Ready(ReadyRuntime::for_tests(
                    "/opt/export-runtime",
                ))),
                failure: Mutex::new(None),
                wait_for_cancel: AtomicBool::new(false),
                runs: Mutex::new(Vec::new()),
                rechecks: AtomicUsize::new(0),
            })
        }

        fn missing(detail: &str) -> Arc<Self> {
            Arc::new(Self {
                status: Mutex::new(RuntimeStatus::Missing {
                    what: detail.to_owned(),
                }),
                failure: Mutex::new(None),
                wait_for_cancel: AtomicBool::new(false),
                runs: Mutex::new(Vec::new()),
                rechecks: AtomicUsize::new(0),
            })
        }
    }

    impl ExportEnvironment for FakeEnv {
        fn status(&self) -> RuntimeStatus {
            self.status.lock().unwrap().clone()
        }

        fn recheck(&self) -> RuntimeStatus {
            self.rechecks.fetch_add(1, Ordering::SeqCst);
            self.status.lock().unwrap().clone()
        }

        fn run(&self, _: &ReadyRuntime, request: &ExportRequest<'_>) -> Result<(), ExportError> {
            if self.wait_for_cancel.load(Ordering::SeqCst) {
                for _ in 0..200 {
                    if request
                        .cancel
                        .is_some_and(pica_export::CancelToken::is_cancelled)
                    {
                        return Err(ExportError::Cancelled);
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
            if request
                .cancel
                .is_some_and(pica_export::CancelToken::is_cancelled)
            {
                return Err(ExportError::Cancelled);
            }
            if let Some(error) = self.failure.lock().unwrap().take() {
                return Err(error);
            }
            let json = request.document.to_json();
            std::fs::write(request.output, &json).unwrap();
            self.runs
                .lock()
                .unwrap()
                .push((request.format, request.output.to_path_buf(), json));
            Ok(())
        }
    }

    struct WorkspaceFixture {
        _dir: TempDir,
        session: WorkspaceSession,
        doc: DocumentId,
        target: ExportTarget,
    }

    impl WorkspaceFixture {
        fn new(file_name: &str, body: &str) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().join("notes");
            std::fs::create_dir_all(&root).unwrap();
            let file_path = root.join(file_name);
            if let Some(parent) = file_path.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(&file_path, body).unwrap();
            let mut session = WorkspaceSession::open(&root, WorkspaceConfig::default()).unwrap();
            let ws_path = session.resolve(file_name).unwrap();
            let doc = session.open_document(&ws_path).unwrap();
            let source = session.absolute(&ws_path);
            let target = ExportTarget {
                doc,
                source,
                workspace_root: session.root().to_path_buf(),
            };
            Self {
                _dir: dir,
                session,
                doc,
                target,
            }
        }

        fn append(&mut self, text: &str) {
            let document = self.session.document_mut(self.doc).unwrap();
            let end = document.text().end();
            let tx = Transaction::new(vec![BufferEdit::replace(end..end, text.to_owned())]);
            document
                .commit(None, &tx, None, Timestamp::from_millis(1))
                .unwrap();
        }
    }

    fn poll_until(
        panel: &mut ExportPanel,
        predicate: impl Fn(&ExportPanel, &[ExportTerminalEvent]) -> bool,
    ) -> Vec<ExportTerminalEvent> {
        let mut all_events = Vec::new();
        for _ in 0..500 {
            let polled = panel.poll();
            all_events.extend(polled.events);
            if predicate(panel, &all_events) {
                return all_events;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("export worker did not settle in time");
    }

    #[test]
    fn full_capture_edit_during_run_close_panel_and_single_terminal_toast() {
        let mut fx = WorkspaceFixture::new("笔记 📝.md", "# 第一版\n\n原始正文\n");
        let env = FakeEnv::ready();
        let wakes = Arc::new(AtomicUsize::new(0));
        let mut panel =
            ExportPanel::with_environment(Arc::clone(&env) as Arc<dyn ExportEnvironment>);
        panel.install_waker({
            let wakes = Arc::clone(&wakes);
            Arc::new(move || {
                wakes.fetch_add(1, Ordering::SeqCst);
            })
        });

        panel.open(Ok(fx.target.clone()));
        poll_until(&mut panel, |p, _| p.ready().is_some());
        assert_eq!(panel.blocker(), None);

        let captured_rev = fx.session.document(fx.doc).unwrap().revision();
        assert!(panel.start_export(&fx.session));
        assert!(panel.is_running());

        fx.append("\n后续新增内容\n");
        panel.close();
        assert!(!panel.is_open());

        let events = poll_until(&mut panel, |p, evs| !p.is_running() && !evs.is_empty());
        assert_eq!(events.len(), 1, "exactly one terminal event per export");
        assert!(wakes.load(Ordering::SeqCst) >= 1);

        let expected_output = fx.target.directory().join("笔记 📝.html");
        match &events[0] {
            ExportTerminalEvent::Succeeded {
                output,
                revision,
                skipped,
            } => {
                assert_eq!(output, &expected_output);
                assert_eq!(*revision, captured_rev);
                assert!(skipped.is_empty());
            }
            other => panic!("expected Succeeded, got {other:?}"),
        }

        let runs = env.runs.lock().unwrap();
        assert_eq!(runs.len(), 1);
        assert!(runs[0].2.contains("原始正文"));
        assert!(!runs[0].2.contains("后续新增内容"));

        let toast = panel.toast_for(&events[0]);
        assert_eq!(toast.kind, ExportToastKind::Success);
        assert_eq!(
            toast.reveal_path.as_deref(),
            Some(expected_output.as_path())
        );
        assert_eq!(
            toast.reveal_label.as_deref(),
            Some(i18n::tr("export.reveal").as_str())
        );
        assert!(
            panel.poll().events.is_empty(),
            "no duplicate terminal events"
        );
    }

    #[test]
    fn cancellation_stops_running_export_and_emits_cancelled_terminal_event() {
        let fx = WorkspaceFixture::new("cancel-note.md", "# Cancel me\n");
        let env = FakeEnv::ready();
        env.wait_for_cancel.store(true, Ordering::SeqCst);

        let mut panel =
            ExportPanel::with_environment(Arc::clone(&env) as Arc<dyn ExportEnvironment>);
        panel.open(Ok(fx.target.clone()));
        poll_until(&mut panel, |p, _| p.ready().is_some());

        assert!(panel.start_export(&fx.session));
        assert!(panel.is_running());
        panel.cancel_export();

        let events = poll_until(&mut panel, |p, evs| !p.is_running() && !evs.is_empty());
        assert_eq!(events, vec![ExportTerminalEvent::Cancelled]);
        let toast = panel.toast_for(&events[0]);
        assert_eq!(toast.kind, ExportToastKind::Info);
        assert!(toast.reveal_path.is_none());
    }

    #[test]
    fn converter_failure_emits_single_failed_toast_and_missing_runtime_blocks() {
        let fx = WorkspaceFixture::new("fail.md", "# Fail\n");
        let env = FakeEnv::missing("bin/pandoc");
        let mut panel =
            ExportPanel::with_environment(Arc::clone(&env) as Arc<dyn ExportEnvironment>);
        panel.open(Ok(fx.target.clone()));
        poll_until(&mut panel, |p, _| {
            matches!(p.check(), RuntimeCheck::Done(_))
        });

        assert_eq!(panel.blocker(), Some(Blocker::Runtime));
        assert!(needs_repair_hint(panel.check()));
        assert!(!panel.start_export(&fx.session));

        *env.status.lock().unwrap() =
            RuntimeStatus::Ready(ReadyRuntime::for_tests("/opt/export-runtime"));
        panel.recheck();
        poll_until(&mut panel, |p, _| p.ready().is_some());
        assert_eq!(env.rechecks.load(Ordering::SeqCst), 1);

        *env.failure.lock().unwrap() = Some(ExportError::Failed {
            tool: "pandoc",
            status: Some(2),
            stderr: "boom".to_owned(),
        });
        assert!(panel.start_export(&fx.session));
        let events = poll_until(&mut panel, |p, evs| !p.is_running() && !evs.is_empty());
        assert_eq!(events.len(), 1);
        match &events[0] {
            ExportTerminalEvent::Failed { message } => {
                assert!(message.contains("pandoc"));
                assert!(message.contains("boom"));
            }
            other => panic!("expected Failed, got {other:?}"),
        }
        assert_eq!(panel.toast_for(&events[0]).kind, ExportToastKind::Error);
    }

    #[test]
    fn format_switching_portable_toggle_and_overwrite_confirmation() {
        let fx = WorkspaceFixture::new("guide.md", "# Guide 🙂\n");
        let env = FakeEnv::ready();
        let mut panel =
            ExportPanel::with_environment(Arc::clone(&env) as Arc<dyn ExportEnvironment>);
        panel.open(Ok(fx.target.clone()));
        poll_until(&mut panel, |p, _| p.ready().is_some());

        panel.set_format(ExportFormat::Pdf);
        assert!(panel.output().ends_with("guide.pdf"));
        assert!(panel.refresh_pdf_emoji(&fx.session));
        assert!(panel.pdf_has_emoji());
        assert!(!panel.controls().standalone);
        assert!(!panel.controls().portable);

        panel.set_format(ExportFormat::Markdown);
        assert!(panel.output().ends_with("guide.export.md"));
        assert!(panel.controls().portable);
        panel.set_portable(true);
        assert!(panel.is_portable());
        assert!(panel.output().ends_with("guide-portable"));
        panel.set_portable(false);
        panel.set_format(ExportFormat::Html);

        let existing = panel.output().to_path_buf();
        std::fs::write(&existing, "old").unwrap();
        assert!(!panel.start_export(&fx.session));
        assert!(panel.pending_overwrite().is_some());
        assert!(!panel.is_running());

        assert!(panel.confirm_overwrite(&fx.session));
        let events = poll_until(&mut panel, |p, evs| !p.is_running() && !evs.is_empty());
        assert!(matches!(
            events.as_slice(),
            [ExportTerminalEvent::Succeeded { .. }]
        ));
    }

    #[test]
    fn headless_view_renders_panel_and_triggers_settings_and_reveal() {
        struct Harness {
            panel: ExportPanel,
            settings_opened: usize,
            closed: usize,
        }

        let fx = WorkspaceFixture::new("demo.md", "# Demo\n");
        let env = FakeEnv::missing("bin/typst");
        let mut panel =
            ExportPanel::with_environment(Arc::clone(&env) as Arc<dyn ExportEnvironment>);
        panel.open(Ok(fx.target.clone()));
        poll_until(&mut panel, |p, _| {
            matches!(p.check(), RuntimeCheck::Done(_))
        });

        fn harness_view(state: &Harness, _: &mut Cx<Harness>) -> El {
            let theme = WorkbenchTheme::new(false);
            let mut layer = Vec::new();
            let actions = ExportPanelActions {
                start: Rc::new(|_, _| {}),
                confirm_overwrite: Rc::new(|_, _| {}),
                open_settings: Rc::new(|s: &mut Harness, _| s.settings_opened += 1),
                close: Rc::new(|s: &mut Harness, _| {
                    s.closed += 1;
                    s.panel.close();
                }),
            };
            let overlay = view(
                &state.panel,
                theme,
                |s: &mut Harness| &mut s.panel,
                actions,
                &mut layer,
            );
            let mut base = col().w_full().h_full();
            if let Some(el) = overlay {
                base = base.child(el);
            }
            rune_kit::root(base, layer)
        }

        let mut rt = Runtime::new(
            Harness {
                panel,
                settings_opened: 0,
                closed: 0,
            },
            harness_view,
            (900.0, 760.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);

        rt.click(EXPORT_SETTINGS_BUTTON_KEY);
        rt.frame(0.016);
        assert_eq!(rt.state.settings_opened, 1);

        let out_path = fx.target.directory().join("demo.html");
        std::fs::write(&out_path, "<html/>").unwrap();
        let rev = fx.session.document(fx.doc).unwrap().revision();
        let (gen_id, _) = rt
            .state
            .panel
            .state
            .begin_run("demo.md".to_owned(), rev)
            .unwrap();
        assert!(rt.state.panel.state.finish_run(
            gen_id,
            Ok(ExportReport {
                output: out_path.clone(),
                revision: rev,
                bytes: 7,
                portable: false,
                assets: 0,
                skipped: Vec::new(),
            })
        ));
        rt.frame(0.016);
        rt.click(EXPORT_REVEAL_BUTTON_KEY);
        rt.frame(0.016);
        let requests = rt.take_path_requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].action, PathAction::Reveal);
        assert_eq!(requests[0].path, out_path);
    }
}
