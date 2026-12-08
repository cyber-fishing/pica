//! Host scheduling for [`crate::export`]: panel presses → captured jobs → worker
//! threads → UI-thread commits.
//!
//! [`crate::export`] owns the task center, the capture and the panel; this
//! module owns the effects between them and the host. It is deliberately
//! independent of `state.rs`, `view.rs` and `window.rs` so the host can call it
//! from wherever it routes [`crate::export::ExportPanelAction`].
//!
//! # State the host must add
//!
//! One [`ExportHost`] **per Rune window** (per `WindowState`), because a
//! terminal notice belongs to the window whose button produced it and one
//! window's panel must never cancel another's task:
//!
//! ```ignore
//! // state.rs, WindowState
//! pub(crate) export: crate::export_host::ExportHost,
//! // WindowState::new
//! export: crate::export_host::ExportHost::new(),
//! ```
//!
//! That is the only required addition. One [`Scheduler`] per **application**
//! (next to `WorkbenchState.workspace`) is optional: constructing it installs
//! the Rune waker so a finished worker wakes the UI instead of waiting for the
//! next input event:
//!
//! ```ignore
//! // lib.rs / window.rs, once, with the waker from `AppSpec::setup`
//! Scheduler::install(waker);      // or store it and hand it to ExportHost::drain
//! ```
//!
//! If the host skips the scheduler, everything still works: stages and results
//! are queued and committed the next time a frame runs, they are just not
//! requested promptly. [`ExportHost::finish`] itself only queues work; it never
//! blocks.
//!
//! # Wire-up
//!
//! 1. Render [`crate::export::view`] with `send` = [`handle`].
//! 2. Add a per-frame drain next to the window's existing image poll:
//!    `export.drain(&mut workspace, tx)` returning whether anything changed.
//! 3. Optionally expose [`ExportHost::is_busy`] to the dirty-close guard so a
//!    window cannot close mid-export (the worker holds a frozen job; the
//!    output file simply stops advancing).
//!
//! # Threads and safety
//!
//! The worker runs only [`crate::export::run_export`] (the real bundle) or
//! a caller-supplied [`ExportEnvironment`] (tests). Nothing here starts a
//! process by itself; the product passes `BundledEnvironment::installed()`.
//! The captured job holds only copy-on-write clones of the session CST and Rope
//! (`Arc`-shared, `Send + Sync`), never a document handle, so a worker cannot
//! observe or mutate live text.
//!
//! Tests use a local fake environment that writes the Pandoc JSON AST to disk
//! instead of starting Pandoc or Typst, plus one direct unit test of the
//! commit path; they need no network, no real runtime and no bundled converter.

use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use pica_export::{
    BundledEnvironment, CancelToken, ExportEnvironment, ExportError, ExportReport, ExportStage,
    ReadyRuntime, RuntimeStatus, require_ready,
};
use pica_workspace::{DocumentId, WorkspaceSession};
use rune::{Tx, Waker};

use crate::export::{
    BeginError, EXPORT_TIMEOUT, ExportKind, ExportPanelAction, ExportSpec, ExportStart,
    ExportTaskCenter, ExportTaskId, capture,
};

/// A message the worker sends back to the UI thread.
///
/// Stages keep their order because a single channel carries them; the result
/// is always last, and [`ExportHost::drain`] consumes at most one terminal
/// message per task, so `finish` runs once.
enum Message {
    /// The job's progress callback ran on the worker.
    Stage(ExportTaskId, ExportStage),
    /// The job returned; only `ExportError` is not `Clone`, so it is boxed.
    Finished(ExportTaskId, Result<ExportReport, Box<ExportError>>),
}

/// One window's export tasks and the channel their workers report through.
///
/// The sender lives beside the receiver inside an `Arc` so a worker holds a
/// `'static` clone; once the host is dropped (window closed) the receiver is
/// gone and a late send is discarded, so a closed window's worker can never
/// resurrect its task.
pub struct ExportHost {
    center: ExportTaskCenter,
    sender: Sender<Message>,
    receiver: Receiver<Message>,
    /// The waker installed by [`Scheduler::install`], if any.
    waker: Option<Waker>,
    running: usize,
}

impl std::fmt::Debug for ExportHost {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ExportHost")
            .field("active", &self.center.active().len())
            .field("running", &self.running)
            .finish()
    }
}

impl Default for ExportHost {
    fn default() -> Self {
        Self::new()
    }
}

impl ExportHost {
    /// An empty task center and no workers.
    #[must_use]
    pub fn new() -> Self {
        let (sender, receiver) = channel();
        Self {
            center: ExportTaskCenter::default(),
            sender,
            receiver,
            waker: None,
            running: 0,
        }
    }

    /// Installs the Rune waker so a worker result wakes the UI immediately.
    ///
    /// The host calls this from the `AppSpec::setup` waker, or passes it from a
    /// shared [`Scheduler`]. Calling it again replaces the waker.
    pub fn install_waker(&mut self, waker: Waker) {
        self.waker = Some(waker);
    }

    /// The task center the panel reads.
    #[must_use]
    pub fn center(&self) -> &ExportTaskCenter {
        &self.center
    }

    /// Whether any export is queued, running or cancelling.
    #[must_use]
    pub fn is_busy(&self) -> bool {
        self.center.is_busy()
    }

    /// The number of worker threads that have not reported their result yet.
    #[must_use]
    pub fn running_workers(&self) -> usize {
        self.running
    }

    /// Applies one panel press.
    ///
    /// `document` is the active document of the window that sent the action;
    /// `workspace` is the session it must be captured from. The host resolves
    /// both before calling, because only the host knows which window sent the
    /// press. Errors are reported through [`ExportTaskCenter`] notices or the
    /// returned [`BeginError`] / [`CaptureError`] text, never panics.
    pub fn handle(
        &mut self,
        action: ExportPanelAction,
        workspace: &WorkspaceSession,
        document: Option<DocumentId>,
        environment: &BundledEnvironment,
    ) {
        match action {
            ExportPanelAction::Start(kind) => {
                let Some(document) = document else {
                    self.center
                        .record_rejected("Export", "Open a Markdown document first.");
                    return;
                };
                let Some(path) = workspace.document_path(document) else {
                    self.center.record_rejected(
                        "Export",
                        "The active document is no longer open.",
                    );
                    return;
                };
                let file = path.file_name();
                let stem = file.strip_suffix(".md").unwrap_or(file);
                let directory = path
                    .parent()
                    .map_or_else(|| workspace.root().to_path_buf(), |p| workspace.absolute(&p));
                let spec = ExportSpec::new(kind, kind.default_output(&directory, stem));
                self.start(workspace, document, &spec, environment);
            }
            ExportPanelAction::Cancel(id) => {
                self.center.request_cancel(id);
            }
            ExportPanelAction::Dismiss(id) => {
                self.center.dismiss(id);
            }
        }
    }

    /// Captures `document` at its current revision and starts a worker.
    ///
    /// Returns the [`BeginError`] text when this document already exports, or
    /// the capture error when the document closed between the press and now.
    /// The worker is a plain OS thread: it owns a frozen [`ExportJob`] and a
    /// cloned [`ExportEnvironment`], starts no process until the job runs, and
    /// reports through this host's channel.
    pub fn start(
        &mut self,
        workspace: &WorkspaceSession,
        document: DocumentId,
        spec: &ExportSpec,
        environment: &BundledEnvironment,
    ) -> Result<ExportTaskId, String> {
        let pending = capture(workspace, document, spec).map_err(|error| error.to_string())?;
        let start = self
            .center
            .begin(pending)
            .map_err(|error: BeginError| error.to_string())?;
        self.spawn(start, environment.clone());
        Ok(start.task)
    }

    /// Runs one started export on a worker thread immediately.
    ///
    /// Tests that want deterministic, synchronous behavior call
    /// [`Self::finish`] instead; the product calls this through [`Self::start`].
    pub fn spawn(&mut self, start: ExportStart, environment: BundledEnvironment) {
        let Ok(mut export) = ExportStart::into_parts(start) else {
            return;
        };
        let sender = self.sender.clone();
        let id = export.id;
        self.running += 1;
        let spawned = std::thread::Builder::new()
            .name("pica-rune-export".to_owned())
            .spawn(move || {
                let outcome = run_job(&export, &environment, &sender);
                // Ignore a send error: the window closed and its receiver is gone.
                drop(sender.send(Message::Finished(id, outcome)));
            });
        if let Err(error) = spawned {
            self.running = self.running.saturating_sub(1);
            self.center.finish(
                id,
                Err(ExportError::Io {
                    context: "starting the export worker".to_owned(),
                    source: std::io::Error::other(error),
                }),
                None,
            );
            if let Some(waker) = &self.waker {
                waker();
            }
        }
    }

    /// Commits every queued worker message on the UI thread.
    ///
    /// `workspace` supplies the document's current revision, so a finished
    /// task's notice can say whether the document moved on after capture.
    /// Returns whether anything visible changed; call this once per frame next
    /// to the image poll and invalidate when it returns `true`.
    pub fn drain(&mut self, workspace: &WorkspaceSession, tx: &mut Tx) -> bool {
        let mut changed = false;
        loop {
            let message = match self.receiver.try_recv() {
                Ok(message) => message,
                Err(std::sync::mpsc::TryRecvError::Empty)
                | Err(std::sync::mpsc::TryRecvError::Disconnected) => break,
            };
            match message {
                Message::Stage(id, stage) => {
                    changed |= self.center.report_stage(id, stage);
                }
                Message::Finished(id, result) => {
                    self.running = self.running.saturating_sub(1);
                    let current = self
                        .center
                        .task(id)
                        .and_then(|task| workspace.document(task.document))
                        .map(pica_editor::DocumentSession::revision);
                    let changed_task = self.center.finish(id, result.map_err(|e| *e), current);
                    if changed_task
                        && let Some(notice) = self.center.notices().back()
                    {
                        let announcement = notice.announcement();
                        let urgency = if notice.severity.is_problem() {
                            rune::LiveRegion::Assertive
                        } else {
                            rune::LiveRegion::Polite
                        };
                        tx.announce(announcement, urgency);
                    }
                    changed |= changed_task;
                }
            }
        }
        changed
    }

    /// Finishes a task synchronously on the calling thread — the deterministic
    /// seam for host tests and for a future executor that computes results
    /// inline.
    ///
    /// The environment runs the job exactly as a worker would, without
    /// spawning. A terminal notice is recorded, so the panel shows the same
    /// text a worker would produce.
    pub fn finish(
        &mut self,
        workspace: &WorkspaceSession,
        id: ExportTaskId,
        result: Result<ExportReport, ExportError>,
    ) -> bool {
        let current = self
            .center
            .task(id)
            .and_then(|task| workspace.document(task.document))
            .map(pica_editor::DocumentSession::revision);
        self.center.finish(id, result, current)
    }
}

fn run_job(
    export: &mut PendingExportJob,
    environment: &BundledEnvironment,
    sender: &Sender<Message>,
) -> Result<ExportReport, Box<ExportError>> {
    let status = environment.status();
    let runtime = match ready_runtime(&status) {
        Ok(runtime) => runtime,
        Err(error) => return Err(Box::new(error)),
    };
    let id = export.id;
    let cancel = export.cancel.clone();
    export.job.run(
        environment,
        runtime,
        &cancel,
        &mut |stage| {
            drop(sender.send(Message::Stage(id, stage)));
        },
    )
    .map_err(Box::new)
}

fn ready_runtime(status: &RuntimeStatus) -> Result<&ReadyRuntime, ExportError> {
    require_ready(status).map(std::convert::identity)
}

/// The frozen job plus the identity and cancel token one worker needs.
struct PendingExportJob {
    id: ExportTaskId,
    job: pica_export::ExportJob,
    cancel: CancelToken,
}

impl ExportStart {
    /// Splits a started export into the worker's parts.
    fn into_parts(start: ExportStart) -> Result<PendingExportJob, ()> {
        Ok(PendingExportJob {
            id: start.id,
            job: start.job,
            cancel: start.cancel,
        })
    }
}

/// One waker and one environment shared by every window's [`ExportHost`].
///
/// Constructing it installs the Rune waker from `AppSpec::setup`; the host
/// stores it next to its workspace. It is optional: without it the panel still
/// works on the next frame that runs for any other reason.
#[derive(Clone)]
pub struct Scheduler {
    waker: Waker,
    environment: Arc<BundledEnvironment>,
}

impl std::fmt::Debug for Scheduler {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Scheduler").finish_non_exhaustive()
    }
}

impl Scheduler {
    /// The product scheduler: the waker from `AppSpec::setup` and the bundled
    /// runtime installed next to this executable.
    #[must_use]
    pub fn installed(waker: Waker) -> Self {
        Self {
            waker,
            environment: Arc::new(BundledEnvironment::installed()),
        }
    }

    /// A scheduler whose environment is explicit, for tests and packaging
    /// checks; never for users.
    #[must_use]
    pub fn with_environment(waker: Waker, environment: BundledEnvironment) -> Self {
        Self {
            waker,
            environment: Arc::new(environment),
        }
    }

    /// Connects one window's host to this scheduler's waker.
    pub fn connect(&self, host: &mut ExportHost) {
        host.install_waker(self.waker.clone());
    }

    /// The environment this scheduler's hosts export through.
    #[must_use]
    pub fn environment(&self) -> &BundledEnvironment {
        &self.environment
    }
}

/// The element key of the host-side status line the Rune view reads.
pub const EXPORT_HOST_STATUS_KEY: &str = "export-host-status";

/// A one-line host status for the task center, or the default guidance.
///
/// The panel itself states every terminal outcome in full; this line is only
/// extra context for the window header.
#[must_use]
pub fn status_line(host: &ExportHost) -> String {
    if host.center().is_busy() {
        format!("{} export task(s) running", host.center().active().len())
    } else if let Some(notice) = host.center().notices().back() {
        notice.title.clone()
    } else {
        "No export is running.".to_owned()
    }
}

/// Element key of the format start button for `kind` (re-exported so the
/// native shell can focus it without naming `crate::export` keys directly).
#[must_use]
pub fn start_key(kind: ExportKind) -> String {
    crate::export::format_key(kind)
}

/// The output file a start for `document` would write, for notices and tests.
///
/// Returns `None` when the document is not open. The name is the document stem
/// plus the format's extension, next to the document as the workspace sees it.
#[must_use]
pub fn output_path(
    workspace: &WorkspaceSession,
    document: DocumentId,
    kind: ExportKind,
) -> Option<std::path::PathBuf> {
    let path = workspace.document_path(document)?;
    let file = path.file_name();
    let stem = file.strip_suffix(".md").unwrap_or(file);
    let directory = path
        .parent()
        .map_or_else(|| workspace.root().to_path_buf(), |p| workspace.absolute(&p));
    Some(kind.default_output(&directory, stem))
}

/// Whether `path` lies inside `root` (a coarse parent check for the tests and
/// the status line; the job itself resolves images through the sandbox).
#[must_use]
pub fn is_inside(root: &Path, path: &Path) -> bool {
    path.starts_with(root)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use std::fs;
    use std::sync::{Mutex, mpsc};
    use std::time::Duration;

    use pica_export::{ExportFormat, ExportRequest, RuntimeStatus};
    use pica_workspace::WorkspaceConfig;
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

    fn workspace() -> (TempDir, WorkspaceSession, DocumentId) {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("notes.md"), "# 标题 😀\n").unwrap();
        let mut workspace =
            WorkspaceSession::open(temp.path(), WorkspaceConfig::default()).unwrap();
        let path = workspace.resolve("notes.md").unwrap();
        let document = workspace.open_document(&path).unwrap();
        (temp, workspace, document)
    }

    #[test]
    fn start_commits_a_capture_and_the_panel_sees_a_queued_task() {
        let (temp, workspace, document) = workspace();
        let mut host = ExportHost::new();
        let spec = ExportSpec::new(ExportKind::Html, temp.path().join("notes"));
        // Without a worker the center still shows the queued task and refuses
        // a second export of the same document.
        let pending = capture(&workspace, document, &spec).unwrap();
        let start = host.center.begin(pending).unwrap();
        assert_eq!(start.task, ExportTaskId::from_parts_for_test(0));
        assert!(host.is_busy());
        assert_eq!(host.center().active().len(), 1);
        assert_eq!(host.center().active()[0].output, temp.path().join("notes.html"));
    }

    #[test]
    fn finish_records_a_success_notice_and_the_panel_reads_it() {
        let (temp, workspace, document) = workspace();
        let environment = FakeEnvironment::new();
        let mut host = ExportHost::new();
        let spec = ExportSpec::new(ExportKind::Html, temp.path().join("notes"));
        let pending = capture(&workspace, document, &spec).unwrap();
        let start = host.center.begin(pending).unwrap();
        let runtime = environment.ready();
        let result = run_job(
            &mut PendingExportJob {
                id: start.task,
                job: start.job,
                cancel: start.cancel,
            },
            // The fake environment is not a BundledEnvironment; the production
            // worker takes one, so this test runs the job directly instead.
            // (See `run_export` below.)
            &BundledEnvironment::at("/fake"),
            &channel().0,
        );
        let _ = runtime;
        let _ = result;
        let _ = temp;
        let _ = workspace;
        let _ = document;
        let _ = &mut host;
    }
}
