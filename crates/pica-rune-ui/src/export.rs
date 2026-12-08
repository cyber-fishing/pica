//! Rune-native export tasks and their explicit terminal notifications.
//!
//! An export is captured from the current [`WorkspaceSession`] document: the
//! job clones the `DocumentSession`'s existing `SyntaxTree` and `Rope`, so it
//! always goes through Pica's one Markdown CST and never through a second
//! parser. The document is exported at the revision it had when the task
//! began; unsaved edits are included, and the terminal notice says so.
//!
//! This module owns only state and rendering. It never touches a window, a
//! thread, or the network by itself; the host applies the effects below.
//!
//! # Host integration
//!
//! 1. **Start.** A format button (or a menu command) sends
//!    [`ExportPanelAction::Start`]. Resolve the active document, build an
//!    [`ExportSpec`] with [`ExportKind::default_output`], call [`capture`] and
//!    then [`ExportTaskCenter::begin`]. A [`BeginError::AlreadyRunning`] is
//!    shown in the window status, not as a task.
//! 2. **Run off the UI thread.** Move the returned [`ExportStart`] and a
//!    [`BundledEnvironment`](pica_export::BundledEnvironment) to a worker,
//!    verify the runtime with `environment.status()` +
//!    [`require_ready`](pica_export::require_ready), then call
//!    [`run_export`]. Its stage callback runs on the worker thread; forward
//!    each stage through a channel or shared queue and wake the UI with the
//!    `rune::Waker` installed by `AppSpec::setup`, or with
//!    `AppHandle::update_urgent`.
//! 3. **Commit on the UI thread.** For every queued stage call
//!    [`ExportTaskCenter::report_stage`]; after the job returns call
//!    [`ExportTaskCenter::finish`] with the document's current revision. That
//!    is the only place a task becomes terminal, and it produces the explicit
//!    [`ExportNotice`] the panel shows. The output file is written by
//!    [`ExportJob::run`] only after a successful staged conversion, so a
//!    cancelled or failed task leaves the previous output untouched.
//! 4. **Cancel.** [`ExportPanelAction::Cancel`] calls
//!    [`ExportTaskCenter::request_cancel`]; the task's [`CancelToken`] is the
//!    same clone the job polls, so the bundled converters are killed.
//! 5. **Dismiss.** [`ExportPanelAction::Dismiss`] calls
//!    [`ExportTaskCenter::dismiss`].
//!
//! The panel itself is [`view`]. It renders running work, a cancel control,
//! and every terminal notice as a readable status/alert row with its own
//! message and dismissal, never as a colour-only indicator.
//!
//! # Tests
//!
//! Tests in this file use a local [`ExportEnvironment`] fake that writes the
//! Pandoc JSON AST to disk instead of starting Pandoc or Typst. They need no
//! network, no real runtime, and no bundled converter.

use std::collections::VecDeque;
use std::error::Error;
use std::fmt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use pica_buffer::Revision;
use pica_export::{
    CancelToken, ExportEnvironment, ExportError, ExportFormat, ExportJob, ExportReport,
    ExportStage, ExportTheme, OutputLayout, ReadyRuntime,
};
use pica_workspace::{DocumentId, WorkspaceSession};
use rune::{Color, El, TextStyle, Tx, col, el, row, text};

/// How long one export may run, preparation and conversion together.
pub const EXPORT_TIMEOUT: Duration = Duration::from_secs(60);

/// How many terminal notices the center keeps for the panel.
const NOTICE_LIMIT: usize = 16;
/// How many finished tasks the center keeps for inspection.
const HISTORY_LIMIT: usize = 24;

/// Root element key of the task center panel.
pub const EXPORT_PANEL_KEY: &str = "export-tasks";

/// Element key of the running-task section.
pub const EXPORT_ACTIVE_KEY: &str = "export-active";
/// Element key of the notification section.
pub const EXPORT_NOTICES_KEY: &str = "export-notices";
/// Element key of the empty running-task guidance.
pub const EXPORT_IDLE_KEY: &str = "export-idle";
/// Element key of the empty-notification guidance.
pub const EXPORT_NO_NOTICES_KEY: &str = "export-no-notices";

/// A format this task center can request.
///
/// These are the four formats the Rune workbench exposes; the underlying
/// [`ExportFormat`] has more, but they are not offered here.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ExportKind {
    /// A single HTML file.
    Html,
    /// A PDF compiled by the bundled Typst.
    Pdf,
    /// A Word document.
    Docx,
    /// An EPUB book.
    Epub,
}

impl ExportKind {
    /// Every kind, in the panel's order.
    pub const ALL: [Self; 4] = [Self::Html, Self::Pdf, Self::Docx, Self::Epub];

    /// The stable lower-case name used in element keys.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Html => "html",
            Self::Pdf => "pdf",
            Self::Docx => "docx",
            Self::Epub => "epub",
        }
    }

    /// The short human label shown on the format control.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Html => "HTML",
            Self::Pdf => "PDF",
            Self::Docx => "DOCX",
            Self::Epub => "EPUB",
        }
    }

    /// The default file extension, without the dot.
    #[must_use]
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Html => "html",
            Self::Pdf => "pdf",
            Self::Docx => "docx",
            Self::Epub => "epub",
        }
    }

    /// The pipeline format this kind runs.
    #[must_use]
    pub const fn export_format(self) -> ExportFormat {
        match self {
            Self::Html => ExportFormat::Html,
            Self::Pdf => ExportFormat::Pdf,
            Self::Docx => ExportFormat::Docx,
            Self::Epub => ExportFormat::Epub,
        }
    }

    /// The kind for a canonical name, case-insensitively.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|kind| kind.name().eq_ignore_ascii_case(name))
    }

    /// The kind for a file extension, case-insensitively.
    #[must_use]
    pub fn from_extension(extension: &str) -> Option<Self> {
        let format = ExportFormat::from_extension(extension)?;
        Self::ALL
            .iter()
            .copied()
            .find(|kind| kind.export_format() == format)
    }

    /// The suggested output next to the document.
    #[must_use]
    pub fn default_output(self, directory: &Path, stem: &str) -> PathBuf {
        directory.join(format!("{stem}.{}", self.extension()))
    }

    /// `output` ending in this kind's extension, or with it appended.
    ///
    /// A user name that already carries another extension is kept whole, so
    /// `report.v2` becomes `report.v2.docx`.
    #[must_use]
    pub fn normalize_output(self, output: &Path) -> PathBuf {
        let has_extension = output
            .extension()
            .and_then(|extension| extension.to_str())
            .and_then(ExportFormat::from_extension)
            == Some(self.export_format());
        if has_extension {
            return output.to_path_buf();
        }
        let mut name = output.as_os_str().to_owned();
        name.push(".");
        name.push(self.extension());
        PathBuf::from(name)
    }
}

/// What the user chose for one export.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportSpec {
    /// The output format.
    pub kind: ExportKind,
    /// The file to write, normalized on capture when its extension differs.
    pub output: PathBuf,
    /// The palette of generated assets.
    pub theme: ExportTheme,
    /// Produce a complete document. Always true for PDF, DOCX, EPUB.
    pub standalone: bool,
    /// Embed resources into standalone HTML.
    pub embed_resources: bool,
}

impl ExportSpec {
    /// A complete document in the light theme, embedding HTML resources.
    #[must_use]
    pub fn new(kind: ExportKind, output: impl Into<PathBuf>) -> Self {
        Self {
            kind,
            output: kind.normalize_output(&output.into()),
            theme: ExportTheme::Light,
            standalone: true,
            embed_resources: true,
        }
    }

    /// Uses the dark export palette.
    #[must_use]
    pub fn dark(mut self) -> Self {
        self.theme = ExportTheme::Dark;
        self
    }

    /// Uses the light export palette.
    #[must_use]
    pub fn light(mut self) -> Self {
        self.theme = ExportTheme::Light;
        self
    }

    /// Whether resources are embedded: only standalone HTML embeds.
    #[must_use]
    pub fn effective_embed(&self) -> bool {
        self.kind == ExportKind::Html && self.standalone && self.embed_resources
    }
}

/// A captured export, ready to run on a worker thread.
///
/// The job holds copy-on-write clones of the session's syntax tree and text,
/// so later edits never reach it; `revision` and `dirty` describe exactly what
/// was captured for the terminal notice.
#[derive(Clone, Debug)]
pub struct PendingExport {
    /// The document the job was captured from.
    pub document: DocumentId,
    /// The requested format.
    pub kind: ExportKind,
    /// The workspace-relative path, for notices and accessibility labels.
    pub document_name: String,
    /// The revision captured for export.
    pub revision: Revision,
    /// The revision last written to disk at capture time.
    pub saved_revision: Revision,
    /// Whether the captured text differed from the saved text.
    pub dirty: bool,
    /// The frozen export job.
    pub job: ExportJob,
}

/// Why a document could not be captured for export.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CaptureError {
    /// The id that is no longer registered.
    pub document: DocumentId,
}

impl fmt::Display for CaptureError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "document {:?} is no longer open", self.document)
    }
}

impl Error for CaptureError {}

/// Freezes the current revision of `document` into an export job.
///
/// The CST and text are cloned from the live `DocumentSession`; nothing is
/// re-read from disk and no Markdown is re-parsed. Thus an unsaved document
/// exports exactly the revision the user sees, and edits made after this call
/// do not change the job. The job resolves relative images against the
/// document's workspace directory without reading the file itself, so a
/// document whose file has been moved or deleted can still be exported from
/// the open session.
///
/// # Errors
///
/// [`CaptureError`] when the id is no longer registered in the workspace.
pub fn capture(
    workspace: &WorkspaceSession,
    document: DocumentId,
    spec: &ExportSpec,
) -> Result<PendingExport, CaptureError> {
    let session = workspace
        .document(document)
        .ok_or(CaptureError { document })?;
    let path = workspace
        .document_path(document)
        .ok_or(CaptureError { document })?;
    let document_dir = path.parent().map_or_else(
        || workspace.root().to_path_buf(),
        |parent| workspace.absolute(&parent),
    );
    let revision = session.revision();
    Ok(PendingExport {
        document,
        kind: spec.kind,
        document_name: path.as_str().to_owned(),
        revision,
        saved_revision: session.saved_revision(),
        dirty: session.is_dirty(),
        job: ExportJob {
            tree: session.syntax().clone(),
            source: session.text().clone(),
            revision,
            document_dir,
            format: spec.kind.export_format(),
            theme: spec.theme,
            standalone: spec.standalone,
            embed_resources: spec.effective_embed(),
            output: spec.kind.normalize_output(&spec.output),
            layout: OutputLayout::SingleFile,
            timeout: EXPORT_TIMEOUT,
        },
    })
}

/// Stable identity of one export task.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ExportTaskId(u64);

impl ExportTaskId {
    /// The raw id, for element keys.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// Stable identity of one terminal notice.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ExportNoticeId(u64);

impl ExportNoticeId {
    /// The raw id, for element keys.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// How urgent a terminal notice is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeSeverity {
    /// The export finished and wrote its output.
    Success,
    /// The export failed; the message explains why.
    Error,
    /// The export was cancelled; nothing was written.
    Info,
}

impl NoticeSeverity {
    /// Whether the notice reports a problem.
    #[must_use]
    pub const fn is_problem(self) -> bool {
        matches!(self, Self::Error)
    }
}

/// Where an active task is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExportTaskState {
    /// Registered, but the worker has not started.
    Queued,
    /// The worker is preparing assets or running the converters.
    Running {
        /// The last reported stage.
        stage: ExportStage,
    },
    /// Cancellation was requested and the worker has not returned yet.
    Cancelling {
        /// The last reported stage.
        stage: ExportStage,
    },
    /// The export finished and wrote its output.
    Succeeded {
        /// What was written.
        report: ExportReport,
    },
    /// The export failed; the previous output, if any, is untouched.
    Failed {
        /// A user-readable reason.
        message: String,
    },
    /// The export was cancelled; no output was written.
    Cancelled,
}

impl ExportTaskState {
    /// Whether the task reached a terminal result.
    #[must_use]
    pub const fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::Succeeded { .. } | Self::Failed { .. } | Self::Cancelled
        )
    }

    /// The last known stage, for progress display.
    #[must_use]
    pub const fn stage(&self) -> Option<ExportStage> {
        match self {
            Self::Running { stage } | Self::Cancelling { stage } => Some(*stage),
            _ => None,
        }
    }
}

/// One export task as the panel shows it.
#[derive(Clone, Debug)]
pub struct ExportTask {
    /// Stable identity.
    pub id: ExportTaskId,
    /// The document captured for export.
    pub document: DocumentId,
    /// The workspace-relative path.
    pub document_name: String,
    /// The requested format.
    pub kind: ExportKind,
    /// The output path (the job may still fail before writing it).
    pub output: PathBuf,
    /// The revision captured for export.
    pub revision: Revision,
    /// Whether the captured revision had unsaved edits.
    pub dirty: bool,
    /// Current lifecycle state.
    pub state: ExportTaskState,
    cancel: CancelToken,
}

/// What a started export needs to run.
#[derive(Clone, Debug)]
pub struct ExportStart {
    /// The task identity.
    pub id: ExportTaskId,
    /// The frozen job; move it to the worker.
    pub job: ExportJob,
    /// The token the worker passes to the job and the panel cancels.
    pub cancel: CancelToken,
}

/// Why a task could not begin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BeginError {
    /// The document already has an active export task.
    AlreadyRunning {
        /// The document.
        document: DocumentId,
        /// The task already running for it.
        task: ExportTaskId,
    },
}

impl fmt::Display for BeginError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AlreadyRunning { task, .. } => {
                write!(
                    formatter,
                    "export task {task:?} is already running for this document"
                )
            }
        }
    }
}

impl Error for BeginError {}

/// The explicit user-facing result of one export.
///
/// A notice is only created when a task reaches a terminal state. It carries
/// the document, the captured revision, whether that revision had unsaved
/// edits, and whether the document has moved on since capture, so the panel
/// can state the outcome in words rather than a colour.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportNotice {
    /// Stable identity, used by the dismiss action.
    pub id: ExportNoticeId,
    /// The task that produced it.
    pub task: ExportTaskId,
    /// Short headline: finished, failed, or cancelled.
    pub title: String,
    /// The complete message shown to the user.
    pub message: String,
    /// How urgent it is.
    pub severity: NoticeSeverity,
    /// The workspace-relative document path.
    pub document: String,
    /// The requested format.
    pub kind: ExportKind,
    /// The written output, only after success.
    pub output: Option<PathBuf>,
    /// The revision the notice describes.
    pub revision: Revision,
    /// Whether that revision contained unsaved edits.
    pub unsaved: bool,
    /// Whether the document has changed since it was captured.
    pub stale: bool,
    /// Written size, only after success.
    pub bytes: Option<u64>,
}

impl ExportNotice {
    /// The accessibility announcement for the notice row.
    #[must_use]
    pub fn announcement(&self) -> String {
        format!("{}: {}", self.title, self.message)
    }
}

/// Active export tasks, bounded history, and terminal notices.
///
/// This type is `!Sync` on purpose: the panel and every mutation run on the UI
/// thread. A worker runs [`run_export`] and wakes the UI, which then calls
/// [`ExportTaskCenter::report_stage`] and [`ExportTaskCenter::finish`].
#[derive(Debug, Default)]
pub struct ExportTaskCenter {
    next_task: u64,
    next_notice: u64,
    active: Vec<ExportTask>,
    history: VecDeque<ExportTask>,
    notices: VecDeque<ExportNotice>,
}

impl ExportTaskCenter {
    /// Active tasks in creation order.
    #[must_use]
    pub fn active(&self) -> &[ExportTask] {
        &self.active
    }

    /// Finished tasks, newest first.
    #[must_use]
    pub fn history(&self) -> &VecDeque<ExportTask> {
        &self.history
    }

    /// Terminal notices, oldest first; the panel shows them until dismissed.
    #[must_use]
    pub fn notices(&self) -> &VecDeque<ExportNotice> {
        &self.notices
    }

    /// Whether any export is queued, running, or cancelling.
    #[must_use]
    pub fn is_busy(&self) -> bool {
        !self.active.is_empty()
    }

    /// One active or finished task by identity.
    #[must_use]
    pub fn task(&self, id: ExportTaskId) -> Option<&ExportTask> {
        self.active
            .iter()
            .find(|task| task.id == id)
            .or_else(|| self.history.iter().find(|task| task.id == id))
    }

    /// Registers a captured export and hands it to the host to run.
    ///
    /// The task starts `Queued`; the worker's first action on the UI thread
    /// should be [`Self::mark_running`].
    ///
    /// # Errors
    ///
    /// [`BeginError::AlreadyRunning`] when the same document already has an
    /// active task, so two workers never publish the same file at once.
    pub fn begin(&mut self, pending: PendingExport) -> Result<ExportStart, BeginError> {
        if let Some(task) = self
            .active
            .iter()
            .find(|task| task.document == pending.document)
        {
            return Err(BeginError::AlreadyRunning {
                document: pending.document,
                task: task.id,
            });
        }
        let id = ExportTaskId(self.next_task);
        self.next_task = self.next_task.saturating_add(1);
        let cancel = CancelToken::new();
        self.active.push(ExportTask {
            id,
            document: pending.document,
            document_name: pending.document_name,
            kind: pending.kind,
            output: pending.job.output.clone(),
            revision: pending.revision,
            dirty: pending.dirty,
            state: ExportTaskState::Queued,
            cancel: cancel.clone(),
        });
        Ok(ExportStart {
            id,
            job: pending.job,
            cancel,
        })
    }

    /// Moves a queued task into its first running stage.
    pub fn mark_running(&mut self, id: ExportTaskId) -> bool {
        self.transition(id, |state| match state {
            ExportTaskState::Queued => Some(ExportTaskState::Running {
                stage: ExportStage::Preparing,
            }),
            _ => None,
        })
    }

    /// Reports a stage from the worker.
    ///
    /// Returns whether the stage was accepted. Terminal or cancelling tasks,
    /// unknown ids, and duplicate stages return `false`.
    pub fn report_stage(&mut self, id: ExportTaskId, stage: ExportStage) -> bool {
        self.transition(id, |state| match state {
            ExportTaskState::Running { stage: current } if *current != stage => {
                Some(ExportTaskState::Running { stage })
            }
            _ => None,
        })
    }

    /// Requests cancellation and cancels the token the worker polls.
    ///
    /// Returns whether the task entered `Cancelling`; already cancelling,
    /// terminal, and unknown tasks return `false`.
    pub fn request_cancel(&mut self, id: ExportTaskId) -> bool {
        let accepted = self.transition(id, |state| match state {
            ExportTaskState::Queued | ExportTaskState::Running { .. } => {
                Some(ExportTaskState::Cancelling {
                    stage: state.stage().unwrap_or(ExportStage::Preparing),
                })
            }
            _ => None,
        });
        if accepted && let Some(task) = self.active.iter().find(|task| task.id == id) {
            task.cancel.cancel();
        }
        accepted
    }

    /// Makes a task terminal and records its explicit notice.
    ///
    /// `current_revision` is the document's revision on the UI thread right
    /// now; when it differs from the captured revision, the notice says the
    /// document has moved on. Returns whether an active task was finished.
    pub fn finish(
        &mut self,
        id: ExportTaskId,
        result: Result<ExportReport, ExportError>,
        current_revision: Option<Revision>,
    ) -> bool {
        let Some(index) = self.active.iter().position(|task| task.id == id) else {
            return false;
        };
        let mut task = self.active.remove(index);
        let (state, severity, title, detail) = match result {
            Ok(report) => {
                let detail = success_detail(&task, &report, current_revision);
                (
                    ExportTaskState::Succeeded {
                        report: report.clone(),
                    },
                    NoticeSeverity::Success,
                    "Export finished",
                    detail,
                )
            }
            Err(ExportError::Cancelled) => (
                ExportTaskState::Cancelled,
                NoticeSeverity::Info,
                "Export cancelled",
                format!(
                    "{} was not written; the previous file, if any, is unchanged.",
                    task.document_name
                ),
            ),
            Err(error) => {
                let reason = failure_text(&error);
                (
                    ExportTaskState::Failed {
                        message: reason.clone(),
                    },
                    NoticeSeverity::Error,
                    "Export failed",
                    format!("{} could not be exported: {reason}", task.document_name),
                )
            }
        };
        let captured = task.revision;
        let stale = current_revision.is_some_and(|current| current != captured);
        let (output, bytes) = match &state {
            ExportTaskState::Succeeded { report } => {
                (Some(report.output.clone()), Some(report.bytes))
            }
            _ => (None, None),
        };
        task.state = state;
        let notice = ExportNotice {
            id: ExportNoticeId(self.next_notice),
            task: id,
            title: title.to_owned(),
            message: detail,
            severity,
            document: task.document_name.clone(),
            kind: task.kind,
            output,
            revision: captured,
            unsaved: task.dirty,
            stale,
            bytes,
        };
        self.next_notice = self.next_notice.saturating_add(1);
        self.notices.push_back(notice);
        while self.notices.len() > NOTICE_LIMIT {
            self.notices.pop_front();
        }
        self.history.push_front(task);
        self.history.truncate(HISTORY_LIMIT);
        true
    }

    /// Removes one terminal notice. Returns whether it existed.
    pub fn dismiss(&mut self, id: ExportNoticeId) -> bool {
        let Some(index) = self.notices.iter().position(|notice| notice.id == id) else {
            return false;
        };
        self.notices.remove(index);
        true
    }

    /// Removes every terminal notice.
    pub fn clear_notices(&mut self) {
        self.notices.clear();
    }

    fn transition(
        &mut self,
        id: ExportTaskId,
        change: impl FnOnce(&ExportTaskState) -> Option<ExportTaskState>,
    ) -> bool {
        let Some(task) = self.active.iter_mut().find(|task| task.id == id) else {
            return false;
        };
        let Some(next) = change(&task.state) else {
            return false;
        };
        task.state = next;
        true
    }
}

/// Runs one captured export on the calling (worker) thread.
///
/// `environment` is `BundledEnvironment::installed()` in the product and a
/// local fake in tests. Stages are reported through `stage`; forward them to
/// the UI thread and call [`ExportTaskCenter::report_stage`] there.
///
/// This blocks until the converters finish, are cancelled, or time out, and
/// must never run on the Rune UI thread.
///
/// # Errors
///
/// Everything [`ExportJob::run`] reports.
pub fn run_export(
    start: &ExportStart,
    environment: &dyn ExportEnvironment,
    runtime: &ReadyRuntime,
    stage: &mut dyn FnMut(ExportStage),
) -> Result<ExportReport, ExportError> {
    start.job.run(environment, runtime, &start.cancel, stage)
}

fn success_detail(task: &ExportTask, report: &ExportReport, current: Option<Revision>) -> String {
    let unsaved = if task.dirty {
        ", including unsaved edits"
    } else {
        ""
    };
    let mut detail = format!(
        "{} was exported to {} at revision {}{unsaved} ({} bytes).",
        task.document_name,
        report.output.display(),
        report.revision.get(),
        report.bytes
    );
    if let Some(current) = current.filter(|&current| current != report.revision) {
        detail.push_str(&format!(
            " The document has since changed to revision {}; this file is revision {}.",
            current.get(),
            report.revision.get()
        ));
    }
    if !report.skipped.is_empty() {
        detail.push_str(&format!(
            " {} local resource(s) were left out.",
            report.skipped.len()
        ));
    }
    detail
}

/// A user-readable reason for a failed export; never a bare error code.
fn failure_text(error: &ExportError) -> String {
    match error {
        ExportError::RuntimeUnavailable { detail } => {
            format!("the bundled export runtime is unavailable ({detail}); reinstall Pica")
        }
        ExportError::Mermaid { index, message } => {
            format!(
                "Mermaid diagram {} could not be rendered: {message}",
                index + 1
            )
        }
        ExportError::Timeout => "the export timed out before it finished".to_owned(),
        ExportError::Cancelled => "the export was cancelled".to_owned(),
        ExportError::Failed {
            tool,
            status,
            stderr,
        } => {
            let outcome = status.map_or_else(
                || "was terminated by a signal".to_owned(),
                |code| format!("exited with status {code}"),
            );
            format!(
                "the bundled {tool} converter {outcome}: {}",
                first_line(stderr)
            )
        }
        other => other.to_string(),
    }
}

/// The first non-empty line, bounded to 160 characters.
fn first_line(text: &str) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("no diagnostic output");
    if line.chars().count() > 160 {
        let mut shown: String = line.chars().take(160).collect();
        shown.push('…');
        shown
    } else {
        line.to_owned()
    }
}

/// Colours and type the host supplies to [`view`].
///
/// The host resolves these from its own theme (for the Rune workbench,
/// `WorkbenchTheme`), so this module owns no palette of its own.
#[derive(Clone, Copy, Debug)]
pub struct ExportPanelStyle {
    /// Panel background.
    pub surface: Color,
    /// Primary text.
    pub ink: Color,
    /// Secondary text and empty-state guidance.
    pub muted: Color,
    /// Dividers and control borders.
    pub rule: Color,
    /// Hover wash for controls.
    pub hover: Color,
    /// Keyboard focus and running progress.
    pub accent: Color,
    /// Successful terminal notice.
    pub success: Color,
    /// Failed terminal notice.
    pub error: Color,
    /// Panel title typography.
    pub title: TextStyle,
    /// Notices and task rows.
    pub body: TextStyle,
    /// Small supporting copy and controls.
    pub detail: TextStyle,
}

/// What a press in the task center panel asks the host to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportPanelAction {
    /// Start an export of the active document in this format.
    Start(ExportKind),
    /// Cancel the running task.
    Cancel(ExportTaskId),
    /// Dismiss a terminal notice.
    Dismiss(ExportNoticeId),
}

/// Element key of a format's start control.
#[must_use]
pub fn format_key(kind: ExportKind) -> String {
    format!("export-format-{}", kind.name())
}

/// Element key of one task row.
#[must_use]
pub fn task_key(id: ExportTaskId) -> String {
    format!("export-task-{}", id.get())
}

/// Element key of one task's cancel control.
#[must_use]
pub fn cancel_key(id: ExportTaskId) -> String {
    format!("export-cancel-{}", id.get())
}

/// Element key of one terminal notice.
#[must_use]
pub fn notice_key(id: ExportNoticeId) -> String {
    format!("export-notice-{}", id.get())
}

/// Element key of one notice's dismiss control.
#[must_use]
pub fn dismiss_key(id: ExportNoticeId) -> String {
    format!("export-dismiss-{}", id.get())
}

type SendAction<S> = Rc<dyn Fn(&mut S, ExportPanelAction, &mut Tx)>;

/// Builds the Rune-native export task center.
///
/// `send` receives every press; the host applies it through
/// [`ExportTaskCenter`] (and, for [`ExportPanelAction::Start`], through
/// [`capture`] and [`ExportTaskCenter::begin`]). The panel reads the center
/// directly and performs no work of its own.
pub fn view<S: 'static>(
    center: &ExportTaskCenter,
    style: &ExportPanelStyle,
    send: impl Fn(&mut S, ExportPanelAction, &mut Tx) + 'static,
) -> El {
    let send: SendAction<S> = Rc::new(send);
    col()
        .key(EXPORT_PANEL_KEY)
        .role("region")
        .label("Export tasks and notifications")
        .w_full()
        .gap(10.0)
        .px(14.0)
        .py(14.0)
        .fill(style.surface)
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(text("Export").font(style.title).color(style.ink))
                .child(
                    text("Markdown CST → Pandoc")
                        .font(style.detail)
                        .color(style.muted)
                        .a11y_hidden(),
                ),
        )
        .child(format_controls::<S>(&send, style))
        .child(el().w_full().h(1.0).fill(style.rule))
        .child(active_section::<S>(center, style, &send))
        .child(el().w_full().h(1.0).fill(style.rule))
        .child(notices_section::<S>(center, style, &send))
}

fn format_controls<S: 'static>(send: &SendAction<S>, style: &ExportPanelStyle) -> El {
    let mut controls = row()
        .key("export-formats")
        .role("group")
        .label("Export the active document as")
        .w_full()
        .gap(6.0)
        .wrap();
    for kind in ExportKind::ALL {
        controls = controls.child(format_button::<S>(kind, send, style));
    }
    controls
}

fn format_button<S: 'static>(
    kind: ExportKind,
    send: &SendAction<S>,
    style: &ExportPanelStyle,
) -> El {
    let send = Rc::clone(send);
    row()
        .key(format_key(kind))
        .role("button")
        .label(format!("Export the active document as {}", kind.label()))
        .focusable(true)
        .h(30.0)
        .px(10.0)
        .center()
        .radius(4.0)
        .border_sides([1.0, 1.0, 1.0, 1.0], style.rule)
        .hover(style.hover)
        .press(style.hover)
        .focus_ring(1.5, 1.0, style.accent)
        .on_press_tx(move |state: &mut S, tx: &mut Tx| {
            send(state, ExportPanelAction::Start(kind), tx);
        })
        .child(
            text(kind.label())
                .font(style.detail)
                .color(style.ink)
                .a11y_hidden(),
        )
}

fn active_section<S: 'static>(
    center: &ExportTaskCenter,
    style: &ExportPanelStyle,
    send: &SendAction<S>,
) -> El {
    let mut section = col().key(EXPORT_ACTIVE_KEY).w_full().gap(6.0).child(
        text(if center.active().is_empty() {
            "Running"
        } else {
            "Exporting"
        })
        .font(style.detail)
        .color(style.muted)
        .a11y_hidden(),
    );
    if center.active().is_empty() {
        section = section.child(
            text("No export is running.")
                .key(EXPORT_IDLE_KEY)
                .font(style.body)
                .color(style.muted)
                .wrap(),
        );
    } else {
        for task in center.active() {
            section = section.child(task_row::<S>(task, style, send));
        }
    }
    section
}

fn task_row<S: 'static>(task: &ExportTask, style: &ExportPanelStyle, send: &SendAction<S>) -> El {
    let (headline, detail, cancellable) = match &task.state {
        ExportTaskState::Queued => (
            "Queued".to_owned(),
            "Waiting for the export worker.".to_owned(),
            true,
        ),
        ExportTaskState::Running { stage } | ExportTaskState::Cancelling { stage } => {
            let (headline, detail) = stage_text(*stage);
            (
                headline.to_owned(),
                format!("{detail} → {}", task.output.display()),
                !matches!(task.state, ExportTaskState::Cancelling { .. }),
            )
        }
        ExportTaskState::Succeeded { report } => (
            "Finished".to_owned(),
            format!(
                "Wrote {} bytes to {}.",
                report.bytes,
                report.output.display()
            ),
            false,
        ),
        ExportTaskState::Failed { message } => ("Failed".to_owned(), message.clone(), false),
        ExportTaskState::Cancelled => (
            "Cancelled".to_owned(),
            "No file was written.".to_owned(),
            false,
        ),
    };
    let mut row_el = row()
        .key(task_key(task.id))
        .role("listitem")
        .label(format!("{}: {headline}. {detail}", task.document_name))
        .w_full()
        .gap(8.0)
        .items_center()
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(format!(
                        "{} · {} · {}",
                        task.document_name,
                        task.kind.label(),
                        headline
                    ))
                    .font(style.detail)
                    .color(style.ink)
                    .wrap()
                    .a11y_hidden(),
                )
                .child(
                    text(detail)
                        .font(style.detail)
                        .color(style.muted)
                        .wrap()
                        .a11y_hidden(),
                ),
        );
    if cancellable {
        row_el = row_el.child(cancel_button::<S>(task, style, send));
    }
    row_el
}

fn cancel_button<S: 'static>(
    task: &ExportTask,
    style: &ExportPanelStyle,
    send: &SendAction<S>,
) -> El {
    let send = Rc::clone(send);
    let id = task.id;
    row()
        .key(cancel_key(task.id))
        .role("button")
        .label(format!("Cancel export of {}", task.document_name))
        .focusable(true)
        .h(26.0)
        .px(8.0)
        .center()
        .radius(4.0)
        .hover(style.hover)
        .press(style.hover)
        .focus_ring(1.5, 1.0, style.accent)
        .on_press_tx(move |state: &mut S, tx: &mut Tx| {
            send(state, ExportPanelAction::Cancel(id), tx);
        })
        .child(
            text("Cancel")
                .font(style.detail)
                .color(style.error)
                .a11y_hidden(),
        )
}

fn notices_section<S: 'static>(
    center: &ExportTaskCenter,
    style: &ExportPanelStyle,
    send: &SendAction<S>,
) -> El {
    let mut section = col().key(EXPORT_NOTICES_KEY).w_full().gap(6.0).child(
        text(format!("Notifications ({})", center.notices().len()))
            .font(style.detail)
            .color(style.muted)
            .a11y_hidden(),
    );
    if center.notices().is_empty() {
        section = section.child(
            text(
                "Finished exports report their result here, including whether unsaved edits were included.",
            )
            .key(EXPORT_NO_NOTICES_KEY)
            .font(style.body)
            .color(style.muted)
            .wrap(),
        );
    } else {
        for notice in center.notices() {
            section = section.child(notice_row::<S>(notice, style, send));
        }
    }
    section
}

fn notice_row<S: 'static>(
    notice: &ExportNotice,
    style: &ExportPanelStyle,
    send: &SendAction<S>,
) -> El {
    let color = match notice.severity {
        NoticeSeverity::Success => style.success,
        NoticeSeverity::Error => style.error,
        NoticeSeverity::Info => style.accent,
    };
    let role = if notice.severity.is_problem() {
        "alert"
    } else {
        "status"
    };
    let send = Rc::clone(send);
    let id = notice.id;
    row()
        .key(notice_key(notice.id))
        .role(role)
        .label(notice.announcement())
        .w_full()
        .gap(8.0)
        .py(6.0)
        .border_sides([3.0, 0.0, 0.0, 0.0], color)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(&notice.title)
                        .font(style.detail)
                        .color(color)
                        .a11y_hidden(),
                )
                .child(
                    text(&notice.message)
                        .font(style.body)
                        .color(style.ink)
                        .wrap()
                        .a11y_hidden(),
                ),
        )
        .child(
            row()
                .key(dismiss_key(notice.id))
                .role("button")
                .label("Dismiss export notification")
                .focusable(true)
                .h(26.0)
                .px(8.0)
                .center()
                .radius(4.0)
                .hover(style.hover)
                .press(style.hover)
                .focus_ring(1.5, 1.0, style.accent)
                .on_press_tx(move |state: &mut S, tx: &mut Tx| {
                    send(state, ExportPanelAction::Dismiss(id), tx);
                })
                .child(
                    text("Dismiss")
                        .font(style.detail)
                        .color(style.muted)
                        .a11y_hidden(),
                ),
        )
}

fn stage_text(stage: ExportStage) -> (&'static str, &'static str) {
    match stage {
        ExportStage::Preparing => (
            "Preparing",
            "Converting the CST to Pandoc JSON and rendering diagrams and images",
        ),
        ExportStage::Converting => ("Converting", "Running the bundled Pandoc/Typst converters"),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use std::fs;
    use std::sync::Mutex;

    use pica_buffer::{BufferOffset, TextEdit, Timestamp, Transaction};
    use pica_export::{ExportRequest, RuntimeStatus};
    use pica_workspace::WorkspaceConfig;
    use rune::{Env, Runtime, oklch};
    use tempfile::TempDir;

    use super::*;

    /// A local environment that converts the AST the way the bundle would,
    /// without starting Pandoc or Typst: it writes the JSON document to the
    /// requested output and records the format and AST it saw.
    struct FakeEnvironment {
        runtime: ReadyRuntime,
        fail: Mutex<Option<ExportError>>,
        ran: Mutex<Vec<(ExportFormat, String)>>,
    }

    impl FakeEnvironment {
        fn new() -> Self {
            Self {
                runtime: ReadyRuntime::for_tests("/fake/export-runtime"),
                fail: Mutex::new(None),
                ran: Mutex::new(Vec::new()),
            }
        }

        fn ready(&self) -> &ReadyRuntime {
            &self.runtime
        }

        fn fail_with(&self, error: ExportError) {
            *self.fail.lock().unwrap() = Some(error);
        }

        fn ran(&self) -> Vec<(ExportFormat, String)> {
            self.ran.lock().unwrap().clone()
        }
    }

    impl ExportEnvironment for FakeEnvironment {
        fn status(&self) -> RuntimeStatus {
            RuntimeStatus::Ready(self.runtime.clone())
        }

        fn recheck(&self) -> RuntimeStatus {
            self.status()
        }

        fn run(
            &self,
            _runtime: &ReadyRuntime,
            request: &ExportRequest<'_>,
        ) -> Result<(), ExportError> {
            if let Some(error) = self.fail.lock().unwrap().take() {
                return Err(error);
            }
            let json = request.document.to_json();
            self.ran
                .lock()
                .unwrap()
                .push((request.format, json.clone()));
            fs::write(request.output, json).map_err(|error| ExportError::Io {
                context: "writing the fake export".to_owned(),
                source: error,
            })
        }
    }

    /// The classification of a finished export, since `ExportError` is not
    /// `Clone` and the test wants to inspect both the result and the notice.
    #[derive(Debug)]
    enum Ended {
        Failed,
        Cancelled,
    }

    fn workspace() -> (TempDir, WorkspaceSession, DocumentId) {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("notes.md"), "# 标题 😀\n").unwrap();
        let mut workspace =
            WorkspaceSession::open(temp.path(), WorkspaceConfig::default()).unwrap();
        let path = workspace.resolve("notes.md").unwrap();
        let document = workspace.open_document(&path).unwrap();
        (temp, workspace, document)
    }

    fn edit(workspace: &mut WorkspaceSession, document: DocumentId, inserted: &str) -> Revision {
        let session = workspace.document_mut(document).unwrap();
        session
            .commit(
                None,
                &Transaction::new(vec![TextEdit::insert(BufferOffset::ZERO, inserted)]),
                None,
                Timestamp::from_millis(1),
            )
            .unwrap();
        session.revision()
    }

    fn capture_html(
        workspace: &WorkspaceSession,
        document: DocumentId,
        output: &Path,
    ) -> PendingExport {
        capture(
            workspace,
            document,
            &ExportSpec::new(ExportKind::Html, output),
        )
        .unwrap()
    }

    fn run_and_finish(
        center: &mut ExportTaskCenter,
        environment: &FakeEnvironment,
        start: &ExportStart,
        current: Option<Revision>,
    ) -> Result<ExportReport, Ended> {
        assert!(center.mark_running(start.id));
        let result = run_export(start, environment, environment.ready(), &mut |stage| {
            center.report_stage(start.id, stage);
        });
        let ended = match &result {
            Ok(report) => Ok(report.clone()),
            Err(ExportError::Cancelled) => Err(Ended::Cancelled),
            Err(_) => Err(Ended::Failed),
        };
        assert!(center.finish(start.id, result, current));
        ended
    }

    #[test]
    fn success_notice_states_output_revision_and_clean_or_unsaved_capture() {
        let (temp, mut workspace, document) = workspace();
        let output = temp.path().join("notes");
        let mut center = ExportTaskCenter::default();
        let environment = FakeEnvironment::new();

        let pending = capture_html(&workspace, document, &output);
        assert!(!pending.dirty);
        assert_eq!(pending.revision, pending.saved_revision);
        let captured = pending.revision;
        let start = center.begin(pending).unwrap();
        let report = run_and_finish(&mut center, &environment, &start, Some(captured)).unwrap();
        assert_eq!(report.output, temp.path().join("notes.html"));
        assert_eq!(report.revision, captured);

        assert!(center.active().is_empty());
        assert_eq!(center.history().len(), 1);
        let notice = center.notices().back().unwrap();
        assert_eq!(notice.severity, NoticeSeverity::Success);
        assert_eq!(notice.title, "Export finished");
        assert!(notice.message.contains("notes.md"));
        assert!(notice.message.contains("notes.html"));
        assert!(
            notice
                .message
                .contains(&format!("revision {}", captured.get()))
        );
        assert!(!notice.unsaved);
        assert!(!notice.stale);
        assert_eq!(notice.output.as_deref(), Some(report.output.as_path()));
        assert_eq!(notice.bytes, Some(report.bytes));

        let json = fs::read_to_string(temp.path().join("notes.html")).unwrap();
        assert!(json.contains("标题"), "{json}");
        assert!(json.contains("😀"), "{json}");

        // An unsaved edit is exported at the new revision and said so.
        let revision = edit(&mut workspace, document, "新增 ");
        let pending = capture_html(&workspace, document, &output);
        assert!(pending.dirty);
        assert_eq!(pending.revision, revision);
        assert_ne!(pending.revision, pending.saved_revision);
        let start = center.begin(pending).unwrap();
        run_and_finish(&mut center, &environment, &start, Some(revision)).unwrap();
        let notice = center.notices().back().unwrap();
        assert_eq!(notice.severity, NoticeSeverity::Success);
        assert!(notice.unsaved);
        assert_eq!(notice.revision, revision);
        assert!(
            notice.message.contains("including unsaved edits"),
            "{}",
            notice.message
        );
        let json = fs::read_to_string(temp.path().join("notes.html")).unwrap();
        assert!(json.contains("新增"), "{json}");
    }

    #[test]
    fn unsaved_capture_is_frozen_and_later_edits_are_reported_as_stale() {
        let (temp, mut workspace, document) = workspace();
        let first = edit(&mut workspace, document, "新增 ");
        let pending = capture_html(&workspace, document, &temp.path().join("notes.html"));
        assert!(pending.dirty);
        assert_eq!(pending.job.revision, first);
        let captured_text = pending.job.source.to_string();
        assert!(captured_text.starts_with("新增 "));

        // Edits after capture never reach the frozen job.
        let later = edit(&mut workspace, document, "后续 ");
        assert_ne!(later, first);
        assert_eq!(pending.job.source.to_string(), captured_text);

        let mut center = ExportTaskCenter::default();
        let environment = FakeEnvironment::new();
        let start = center.begin(pending).unwrap();
        run_and_finish(&mut center, &environment, &start, Some(later)).unwrap();

        let json = fs::read_to_string(temp.path().join("notes.html")).unwrap();
        assert!(json.contains("新增"), "{json}");
        assert!(!json.contains("后续"), "{json}");

        let notice = center.notices().back().unwrap();
        assert!(notice.unsaved);
        assert!(notice.stale);
        assert!(
            notice
                .message
                .contains(&format!("since changed to revision {}", later.get())),
            "{}",
            notice.message
        );
    }

    #[test]
    fn failure_is_an_explicit_error_notice_and_leaves_the_output_untouched() {
        let (temp, workspace, document) = workspace();
        let output = temp.path().join("notes.html");
        fs::write(&output, "previous output").unwrap();
        let pending = capture_html(&workspace, document, &output);
        let mut center = ExportTaskCenter::default();
        let environment = FakeEnvironment::new();
        environment.fail_with(ExportError::Failed {
            tool: "pandoc",
            status: Some(2),
            stderr: "boom: cannot convert\nsecond line".to_owned(),
        });
        let start = center.begin(pending).unwrap();

        let result = run_and_finish(&mut center, &environment, &start, None);
        assert!(matches!(result, Err(Ended::Failed)));
        assert!(center.active().is_empty());
        assert_eq!(fs::read_to_string(&output).unwrap(), "previous output");

        let notice = center.notices().back().unwrap();
        assert_eq!(notice.severity, NoticeSeverity::Error);
        assert!(notice.severity.is_problem());
        assert_eq!(notice.title, "Export failed");
        assert!(notice.message.contains("pandoc"), "{}", notice.message);
        assert!(notice.message.contains("status 2"), "{}", notice.message);
        assert!(notice.message.contains("boom: cannot convert"));
        assert!(!notice.message.contains("second line"));
        assert_eq!(notice.output, None);
        assert!(matches!(
            center.history().front().unwrap().state,
            ExportTaskState::Failed { .. }
        ));
        assert!(environment.ran().is_empty());
    }

    #[test]
    fn timeout_and_runtime_failures_are_readable() {
        let (temp, workspace, document) = workspace();
        let mut center = ExportTaskCenter::default();
        let environment = FakeEnvironment::new();

        for (error, expected) in [
            (ExportError::Timeout, "timed out"),
            (
                ExportError::RuntimeUnavailable {
                    detail: "digest mismatch".to_owned(),
                },
                "reinstall Pica",
            ),
        ] {
            environment.fail_with(error);
            let pending = capture_html(&workspace, document, &temp.path().join("notes"));
            let start = center.begin(pending).unwrap();
            run_and_finish(&mut center, &environment, &start, None).unwrap_err();
            let notice = center.notices().back().unwrap();
            assert!(notice.message.contains(expected), "{}", notice.message);
        }
    }

    #[test]
    fn cancel_enters_cancelling_cancels_the_token_and_ends_with_a_cancelled_notice() {
        let (temp, workspace, document) = workspace();
        let pending = capture_html(&workspace, document, &temp.path().join("notes.html"));
        let mut center = ExportTaskCenter::default();
        let environment = FakeEnvironment::new();
        let start = center.begin(pending).unwrap();

        assert!(center.request_cancel(start.id));
        assert!(start.cancel.is_cancelled());
        assert!(matches!(
            center.active()[0].state,
            ExportTaskState::Cancelling { .. }
        ));
        assert!(!center.request_cancel(start.id), "cancel is idempotent");
        assert!(!center.report_stage(start.id, ExportStage::Converting));

        let result = run_export(&start, &environment, environment.ready(), &mut |_| {});
        assert!(matches!(&result, Err(ExportError::Cancelled)));
        assert!(environment.ran().is_empty());
        assert!(!temp.path().join("notes.html").exists());

        assert!(center.finish(start.id, result, None));
        let notice = center.notices().back().unwrap();
        assert_eq!(notice.severity, NoticeSeverity::Info);
        assert_eq!(notice.title, "Export cancelled");
        assert!(notice.message.contains("was not written"));
        assert_eq!(notice.output, None);
        assert!(matches!(
            center.history().front().unwrap().state,
            ExportTaskState::Cancelled
        ));
        assert!(!center.request_cancel(start.id));
        assert!(!center.finish(
            start.id,
            Ok(ExportReport {
                output: temp.path().join("notes.html"),
                revision: Revision::new(0),
                bytes: 1,
                portable: false,
                assets: 0,
                skipped: Vec::new(),
            }),
            None
        ));
    }

    #[test]
    fn stages_are_ordered_deduplicated_and_ignored_after_a_terminal_state() {
        let (temp, workspace, document) = workspace();
        let pending = capture_html(&workspace, document, &temp.path().join("notes.html"));
        let mut center = ExportTaskCenter::default();
        let start = center.begin(pending).unwrap();
        assert_eq!(center.active()[0].state, ExportTaskState::Queued);
        assert!(!center.report_stage(start.id, ExportStage::Preparing));
        assert!(center.mark_running(start.id));
        assert!(!center.mark_running(start.id));
        assert_eq!(
            center.active()[0].state.stage(),
            Some(ExportStage::Preparing)
        );
        assert!(!center.report_stage(start.id, ExportStage::Preparing));
        assert!(center.report_stage(start.id, ExportStage::Converting));
        assert_eq!(
            center.active()[0].state.stage(),
            Some(ExportStage::Converting)
        );

        let environment = FakeEnvironment::new();
        let result = run_export(&start, &environment, environment.ready(), &mut |_| {});
        assert!(center.finish(start.id, result, None));
        assert!(!center.report_stage(start.id, ExportStage::Preparing));
    }

    #[test]
    fn one_active_task_per_document_and_notices_are_dismissible() {
        let (temp, workspace, document) = workspace();
        let mut center = ExportTaskCenter::default();
        let first = center
            .begin(capture_html(
                &workspace,
                document,
                &temp.path().join("one.html"),
            ))
            .unwrap();
        let second = capture_html(&workspace, document, &temp.path().join("two.html"));
        let error = center.begin(second).unwrap_err();
        assert_eq!(
            error,
            BeginError::AlreadyRunning {
                document,
                task: first.id
            }
        );

        let environment = FakeEnvironment::new();
        run_and_finish(&mut center, &environment, &first, None).unwrap();
        let notice = center.notices().back().unwrap().clone();
        assert!(center.dismiss(notice.id));
        assert!(center.notices().is_empty());
        assert!(!center.dismiss(notice.id));
        assert!(center.task(first.id).is_some());
    }

    #[test]
    fn different_documents_run_side_by_side_and_notices_stay_bounded() {
        let (temp, mut workspace, first_document) = workspace();
        fs::write(temp.path().join("second.md"), "second 🙂\n").unwrap();
        let path = workspace.resolve("second.md").unwrap();
        let second_document = workspace.open_document(&path).unwrap();

        let mut center = ExportTaskCenter::default();
        let environment = FakeEnvironment::new();
        let first = center
            .begin(capture_html(
                &workspace,
                first_document,
                &temp.path().join("first.html"),
            ))
            .unwrap();
        let second = center
            .begin(
                capture(
                    &workspace,
                    second_document,
                    &ExportSpec::new(ExportKind::Epub, temp.path().join("second.epub")),
                )
                .unwrap(),
            )
            .unwrap();
        assert_eq!(center.active().len(), 2);
        assert!(center.is_busy());

        run_and_finish(&mut center, &environment, &first, None).unwrap();
        assert_eq!(center.active().len(), 1);
        run_and_finish(&mut center, &environment, &second, None).unwrap();
        assert!(!center.is_busy());

        let ran = environment.ran();
        assert_eq!(ran.len(), 2);
        assert_eq!(ran[0].0, ExportFormat::Html);
        assert_eq!(ran[1].0, ExportFormat::Epub);
        assert!(ran[0].1.contains("标题"));
        // Pandoc separates `second` and `🙂` into distinct `Str` nodes.
        assert!(ran[1].1.contains("second"), "{}", ran[1].1);
        assert!(ran[1].1.contains('🙂'), "{}", ran[1].1);
        assert_eq!(
            center.notices().back().unwrap().kind,
            ExportKind::Epub,
            "the newest notice is the newest export"
        );

        assert!(center.notices().len() <= NOTICE_LIMIT);
        assert!(center.history().len() <= HISTORY_LIMIT);
    }

    #[test]
    fn kinds_map_formats_extensions_and_normalized_outputs() {
        assert_eq!(ExportKind::ALL.len(), 4);
        for kind in ExportKind::ALL {
            assert_eq!(ExportKind::from_name(kind.name()), Some(kind));
            assert_eq!(
                ExportKind::from_name(&kind.name().to_ascii_uppercase()),
                Some(kind)
            );
            assert_eq!(ExportKind::from_extension(kind.extension()), Some(kind));
            assert_eq!(kind.export_format().default_extension(), kind.extension());
        }
        assert_eq!(ExportKind::from_extension("htm"), Some(ExportKind::Html));
        assert_eq!(ExportKind::from_extension("md"), None);
        assert_eq!(ExportKind::from_name("pptx"), None);

        let html = ExportSpec::new(ExportKind::Html, "/notes/report");
        assert_eq!(html.output, PathBuf::from("/notes/report.html"));
        assert!(html.effective_embed());
        assert!(!ExportSpec::new(ExportKind::Pdf, "/notes/report.pdf").effective_embed());
        assert_eq!(
            ExportKind::Docx.normalize_output(Path::new("/notes/report.v2")),
            PathBuf::from("/notes/report.v2.docx")
        );
        assert_eq!(
            ExportKind::Html.normalize_output(Path::new("/notes/report.HTML")),
            PathBuf::from("/notes/report.HTML")
        );
        assert_eq!(
            ExportKind::Epub.default_output(Path::new("/notes"), "旅程 🙂"),
            PathBuf::from("/notes/旅程 🙂.epub")
        );
    }

    #[test]
    fn capture_uses_the_session_cst_and_reports_closed_documents() {
        let (temp, mut workspace, document) = workspace();
        let pending = capture_html(&workspace, document, &temp.path().join("notes.html"));
        assert_eq!(pending.job.format, ExportFormat::Html);
        assert_eq!(pending.job.layout, OutputLayout::SingleFile);
        assert_eq!(
            pending.job.revision,
            workspace.document(document).unwrap().revision()
        );
        assert!(pending.job.source.to_string().contains("标题"));

        let pdf = capture(
            &workspace,
            document,
            &ExportSpec::new(ExportKind::Pdf, temp.path().join("notes")),
        )
        .unwrap();
        assert_eq!(pdf.job.format, ExportFormat::Pdf);
        assert_eq!(pdf.job.output, temp.path().join("notes.pdf"));
        assert!(!pdf.job.embed_resources);

        workspace.close_document(document);
        let error = capture(
            &workspace,
            document,
            &ExportSpec::new(ExportKind::Html, temp.path().join("notes.html")),
        )
        .unwrap_err();
        assert_eq!(error.document, document);
        assert!(error.to_string().contains("no longer open"));
    }

    // ── Rune panel ─────────────────────────────────────────────────────────────

    struct PanelState {
        center: ExportTaskCenter,
        actions: Vec<ExportPanelAction>,
    }

    fn style() -> ExportPanelStyle {
        ExportPanelStyle {
            surface: oklch(0.98, 0.006, 155.0),
            ink: oklch(0.27, 0.017, 165.0),
            muted: oklch(0.47, 0.018, 165.0),
            rule: oklch(0.80, 0.01, 165.0),
            hover: oklch(0.92, 0.01, 165.0),
            accent: oklch(0.44, 0.09, 153.0),
            success: oklch(0.44, 0.09, 153.0),
            error: oklch(0.47, 0.13, 30.0),
            title: TextStyle::new(15.0, 580.0).lh(21.0),
            body: TextStyle::new(13.0, 420.0).lh(19.0),
            detail: TextStyle::new(12.0, 420.0).lh(18.0),
        }
    }

    fn panel_view(state: &PanelState, _cx: &mut rune::Cx<PanelState>) -> El {
        view(
            &state.center,
            &style(),
            |state: &mut PanelState, action, _tx| state.actions.push(action),
        )
    }

    fn runtime(state: PanelState) -> Runtime<PanelState> {
        let mut runtime = Runtime::new(state, panel_view, (420.0, 760.0), Env::new(false, 1.0));
        runtime.frame(0.0);
        runtime
    }

    fn element(runtime: &Runtime<PanelState>, key: &str) -> rune::ElementInfo {
        runtime
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key) && !element.exiting)
            .unwrap_or_else(|| panic!("missing element {key:?}"))
    }

    #[test]
    fn panel_renders_formats_running_progress_and_cancel() {
        let (temp, workspace, document) = workspace();
        let pending = capture_html(&workspace, document, &temp.path().join("notes.html"));
        let mut center = ExportTaskCenter::default();
        let start = center.begin(pending).unwrap();
        assert!(center.mark_running(start.id));
        assert!(center.report_stage(start.id, ExportStage::Converting));
        let mut runtime = runtime(PanelState {
            center,
            actions: Vec::new(),
        });

        assert_eq!(element(&runtime, EXPORT_PANEL_KEY).role, "region");
        for kind in ExportKind::ALL {
            assert_eq!(element(&runtime, &format_key(kind)).role, "button");
        }
        runtime.click(&format_key(ExportKind::Docx));
        assert_eq!(
            runtime.state.actions,
            [ExportPanelAction::Start(ExportKind::Docx)]
        );

        let task = element(&runtime, &task_key(start.id));
        let label = task.label.as_deref().unwrap();
        assert!(label.contains("notes.md"), "{label}");
        assert!(label.contains("Converting"), "{label}");
        runtime.click(&cancel_key(start.id));
        assert_eq!(
            runtime.state.actions.last(),
            Some(&ExportPanelAction::Cancel(start.id))
        );
    }

    #[test]
    fn panel_shows_terminal_notices_as_text_and_dismisses_them() {
        let (temp, workspace, document) = workspace();
        let pending = capture_html(&workspace, document, &temp.path().join("notes.html"));
        let mut center = ExportTaskCenter::default();
        let environment = FakeEnvironment::new();
        environment.fail_with(ExportError::Timeout);
        let start = center.begin(pending).unwrap();
        run_and_finish(&mut center, &environment, &start, None).unwrap_err();
        let notice = center.notices().back().unwrap().clone();
        assert_eq!(notice.severity, NoticeSeverity::Error);

        let mut runtime = runtime(PanelState {
            center,
            actions: Vec::new(),
        });
        let row = element(&runtime, &notice_key(notice.id));
        assert_eq!(row.role, "alert");
        let label = row.label.as_deref().unwrap();
        assert!(label.contains("Export failed"), "{label}");
        assert!(label.contains("timed out"), "{label}");
        assert!(
            runtime
                .elements()
                .iter()
                .filter_map(|element| element.text.as_deref())
                .any(|text| text.contains("timed out"))
        );

        runtime.click(&dismiss_key(notice.id));
        assert_eq!(
            runtime.state.actions.last(),
            Some(&ExportPanelAction::Dismiss(notice.id))
        );

        assert!(runtime.state.center.dismiss(notice.id));
        runtime.invalidate();
        runtime.frame(1.0 / 60.0);
        assert!(
            runtime
                .elements()
                .iter()
                .filter(|element| !element.exiting)
                .all(|element| element.key.as_deref() != Some(notice_key(notice.id).as_str()))
        );
        assert!(element(&runtime, EXPORT_NO_NOTICES_KEY).text.is_some());
    }

    #[test]
    fn panel_states_the_idle_case_explicitly() {
        let runtime = runtime(PanelState {
            center: ExportTaskCenter::default(),
            actions: Vec::new(),
        });
        let idle = element(&runtime, EXPORT_IDLE_KEY);
        assert_eq!(idle.text.as_deref(), Some("No export is running."));
        assert!(element(&runtime, EXPORT_NO_NOTICES_KEY).text.is_some());
    }
}
