//! Non-blocking atomic save flow, autosave controller, crash-recovery draft
//! writer, session state restore/persistence, and `AppState` recents.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use pica_buffer::Revision;
use pica_settings::{
    AppState, AutoSaveMode, FilesSettings, MarkdownViewMode, PaneSession, PdfPosition, PdfZoom,
    RecentEntry, RecentKind, ResourcePosition, SessionState, SettingsError, TabSession,
    TextPosition, ViewPosition, WindowFrame, session_path, user_data_dir, user_state_path,
};
use pica_workbench::session_cap::{MAX_RESTORED_TABS, tabs_to_restore};
use pica_workspace::{
    DocumentId, LoadedDocument, RecoveryDraft, RecoveryReport, RecoveryStore, SaveOutcome,
    SaveReceipt, StagedOpen, WorkspaceError, WorkspacePath, WorkspaceSession,
};
use rune::Waker;

use crate::async_slot::{EventChannel, TaskSlot};

/// Markdown files at or above this byte size load off the UI thread via [`StagedOpen`].
pub(crate) const STAGED_OPEN_THRESHOLD_BYTES: u64 = 128 * 1024;

/// Debounce interval for crash-recovery draft snapshots (matches GPUI).
pub(crate) const RECOVERY_DEBOUNCE: Duration = Duration::from_millis(400);
/// Debounce interval for workspace session persistence (matches GPUI).
pub(crate) const SESSION_DEBOUNCE: Duration = Duration::from_millis(1_500);

/// Result emitted when a background atomic save finishes.
#[derive(Debug)]
pub(crate) struct SaveCompletion {
    /// Document that was written.
    pub document: DocumentId,
    /// Revision written by the worker.
    #[allow(dead_code)]
    pub revision: Revision,
    /// Outcome of `SavePlan::write`.
    pub result: Result<SaveReceipt, WorkspaceError>,
}

/// Non-blocking 3-step atomic save runner (`begin_save` -> worker -> `finish_save`).
pub(crate) struct SaveFlow {
    events: EventChannel<SaveCompletion>,
    in_flight: BTreeSet<DocumentId>,
    #[cfg(test)]
    write_delay_ms: Arc<std::sync::atomic::AtomicU64>,
    #[cfg(test)]
    write_gate: Arc<std::sync::Mutex<Option<Arc<std::sync::Barrier>>>>,
}

impl Default for SaveFlow {
    fn default() -> Self {
        Self::new()
    }
}

impl SaveFlow {
    /// Creates an idle save flow.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self {
            events: EventChannel::new(),
            in_flight: BTreeSet::new(),
            #[cfg(test)]
            write_delay_ms: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            #[cfg(test)]
            write_gate: Arc::new(std::sync::Mutex::new(None)),
        }
    }

    /// Configures an artificial delay on background save writes for tests.
    #[cfg(test)]
    pub(crate) fn set_write_delay_ms(&self, ms: u64) {
        self.write_delay_ms.store(ms, Ordering::Relaxed);
    }

    /// Configures a barrier gate inside background save writes for tests.
    #[cfg(test)]
    pub(crate) fn set_write_gate(&self, gate: Option<Arc<std::sync::Barrier>>) {
        if let Ok(mut slot) = self.write_gate.lock() {
            *slot = gate;
        }
    }

    /// Returns `true` when any background save write is currently in flight.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn has_in_flight(&self) -> bool {
        !self.in_flight.is_empty()
    }

    /// Attaches the Rune waker so completed disk writes wake `poll`.
    pub(crate) fn install_waker(&mut self, waker: Waker) {
        self.events.install_waker(waker);
    }

    /// Whether a non-blocking write is currently in flight for `document`.
    #[must_use]
    pub(crate) fn is_saving(&self, document: DocumentId) -> bool {
        self.in_flight.contains(&document)
    }

    /// Starts a non-blocking atomic save of `document` on Rune's background pool.
    pub(crate) fn start(
        &mut self,
        workspace: &mut WorkspaceSession,
        document: DocumentId,
    ) -> Result<bool, WorkspaceError> {
        if self.in_flight.contains(&document) {
            return Ok(false);
        }
        let plan = workspace.begin_save(document)?;
        let revision = plan.revision();
        self.in_flight.insert(document);
        #[cfg(test)]
        let delay_ms = self.write_delay_ms.load(Ordering::Relaxed);
        #[cfg(test)]
        let gate = self.write_gate.lock().ok().and_then(|g| g.clone());
        let _ = self.events.spawn_send("pica-save-document", move || {
            #[cfg(test)]
            {
                if let Some(barrier) = gate {
                    barrier.wait();
                }
                if delay_ms > 0 {
                    std::thread::sleep(Duration::from_millis(delay_ms));
                }
            }
            let result = plan.write();
            SaveCompletion {
                document,
                revision,
                result,
            }
        });
        Ok(true)
    }

    /// Drains finished background writes and reconciles them with `workspace`.
    pub(crate) fn drain(
        &mut self,
        workspace: &mut WorkspaceSession,
    ) -> Vec<(DocumentId, Result<SaveOutcome, WorkspaceError>)> {
        let mut results = Vec::new();
        while let Some(done) = self.events.try_recv() {
            self.in_flight.remove(&done.document);
            let outcome = match done.result {
                Ok(receipt) => workspace.finish_save(receipt),
                Err(error) => {
                    workspace.cancel_save(done.document);
                    Err(error)
                }
            };
            results.push((done.document, outcome));
        }
        results
    }

    /// Synchronous save-all used prior to Git commit/pull, Site Export, or quit.
    pub(crate) fn save_all_sync(
        workspace: &mut WorkspaceSession,
    ) -> Result<usize, (DocumentId, WorkspaceError)> {
        let dirty_ids: Vec<DocumentId> = workspace
            .open_documents()
            .filter_map(|(id, _path)| {
                workspace
                    .document(id)
                    .is_some_and(pica_editor::DocumentSession::is_dirty)
                    .then_some(id)
            })
            .collect();
        let mut saved = 0;
        for id in dirty_ids {
            let plan = workspace.begin_save(id).map_err(|err| (id, err))?;
            match plan.write() {
                Ok(receipt) => {
                    workspace.finish_save(receipt).map_err(|err| (id, err))?;
                    saved += 1;
                }
                Err(error) => {
                    workspace.cancel_save(id);
                    return Err((id, error));
                }
            }
        }
        Ok(saved)
    }
}

/// Autosave state machine (`Off` / `AfterDelay` / `OnFocusChange`).
#[derive(Clone, Debug, Default)]
pub(crate) struct AutosaveController {
    pending_deadlines: BTreeMap<DocumentId, Instant>,
    conflicted: BTreeSet<DocumentId>,
    restored_unedited: BTreeSet<DocumentId>,
    last_failure_kind: BTreeMap<DocumentId, std::io::ErrorKind>,
}

impl AutosaveController {
    /// Marks a document edited so `AfterDelay` schedules a save deadline.
    pub(crate) fn note_edit(&mut self, document: DocumentId, files: &FilesSettings, now: Instant) {
        self.restored_unedited.remove(&document);
        if files.auto_save == AutoSaveMode::AfterDelay {
            let delay = Duration::from_millis(u64::from(files.auto_save_delay_ms));
            self.pending_deadlines.insert(document, now + delay);
        }
    }

    /// Marks `document` as externally conflicted so autosave never overwrites disk.
    pub(crate) fn mark_conflict(&mut self, document: DocumentId) {
        self.conflicted.insert(document);
        self.pending_deadlines.remove(&document);
    }

    /// Clears conflict status after the user resolves it.
    pub(crate) fn clear_conflict(&mut self, document: DocumentId) {
        self.conflicted.remove(&document);
    }

    /// Whether `document` currently has an unresolved disk conflict.
    #[must_use]
    pub(crate) fn is_conflicted(&self, document: DocumentId) -> bool {
        self.conflicted.contains(&document)
    }

    /// Marks a crash-recovered draft as not yet user-edited.
    pub(crate) fn mark_restored_draft(&mut self, document: DocumentId) {
        self.restored_unedited.insert(document);
    }

    /// Whether `document` is eligible to be automatically saved before showing an
    /// unsaved-changes prompt (`auto_save != Off`, not conflicted, not unedited restored draft,
    /// and not currently composing IME text).
    #[must_use]
    pub(crate) fn eligible_before_prompt(
        &self,
        files: &FilesSettings,
        document: DocumentId,
        composing_doc: Option<DocumentId>,
    ) -> bool {
        files.auto_save != AutoSaveMode::Off
            && !self.conflicted.contains(&document)
            && !self.restored_unedited.contains(&document)
            && composing_doc != Some(document)
    }

    /// Synchronously saves every eligible dirty document in `candidates` before prompting
    /// the user, returning only the documents that remain dirty (e.g. `auto_save == Off`,
    /// conflicted, restored-unedited, composing, or failed save).
    pub(crate) fn autosave_before_prompt(
        &mut self,
        workspace: &mut WorkspaceSession,
        files: &FilesSettings,
        candidates: &[DocumentId],
        composing_doc: Option<DocumentId>,
    ) -> Vec<DocumentId> {
        let mut remaining = Vec::new();
        for &id in candidates {
            let dirty = workspace
                .document(id)
                .is_some_and(pica_editor::DocumentSession::is_dirty);
            if !dirty {
                continue;
            }
            if !self.eligible_before_prompt(files, id, composing_doc) {
                remaining.push(id);
                continue;
            }
            match workspace.save_document(id) {
                Ok(_) => {
                    self.clear_conflict(id);
                    self.clear_failure(id);
                }
                Err(WorkspaceError::DiskChanged { .. }) => {
                    self.mark_conflict(id);
                    remaining.push(id);
                }
                Err(_) => {
                    remaining.push(id);
                }
            }
        }
        remaining
    }

    /// Returns documents ready for autosave at `now`.
    pub(crate) fn take_due(
        &mut self,
        files: &FilesSettings,
        now: Instant,
        composing_doc: Option<DocumentId>,
    ) -> Vec<DocumentId> {
        if files.auto_save != AutoSaveMode::AfterDelay {
            self.pending_deadlines.clear();
            return Vec::new();
        }
        let due: Vec<DocumentId> = self
            .pending_deadlines
            .iter()
            .filter_map(|(&id, &deadline)| {
                if deadline <= now
                    && !self.conflicted.contains(&id)
                    && !self.restored_unedited.contains(&id)
                    && composing_doc != Some(id)
                {
                    Some(id)
                } else {
                    None
                }
            })
            .collect();
        for id in &due {
            self.pending_deadlines.remove(id);
        }
        due
    }

    /// Returns eligible dirty documents to save on focus loss (`OnFocusChange`).
    #[must_use]
    pub(crate) fn eligible_on_focus_change(
        &self,
        files: &FilesSettings,
        dirty_docs: &[DocumentId],
        composing_doc: Option<DocumentId>,
    ) -> Vec<DocumentId> {
        if files.auto_save != AutoSaveMode::OnFocusChange {
            return Vec::new();
        }
        dirty_docs
            .iter()
            .copied()
            .filter(|id| {
                !self.conflicted.contains(id)
                    && !self.restored_unedited.contains(id)
                    && composing_doc != Some(*id)
            })
            .collect()
    }

    /// Deduplicates repeated autosave failures of the same `io::ErrorKind`.
    pub(crate) fn should_report_failure(
        &mut self,
        document: DocumentId,
        kind: std::io::ErrorKind,
    ) -> bool {
        self.last_failure_kind.insert(document, kind) != Some(kind)
    }

    /// Clears deduplicated failure state after a successful save.
    pub(crate) fn clear_failure(&mut self, document: DocumentId) {
        self.last_failure_kind.remove(&document);
    }

    /// Returns whether `document` has a pending `AfterDelay` autosave deadline.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn has_pending(&self, document: DocumentId) -> bool {
        self.pending_deadlines.contains_key(&document)
    }

    /// Returns whether any document has a pending `AfterDelay` autosave deadline.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn has_any_pending(&self) -> bool {
        !self.pending_deadlines.is_empty()
    }
}

enum RecoveryJob {
    Save(RecoveryDraft),
    Discard(PathBuf, WorkspacePath),
}

/// Debounced crash-recovery draft controller backed by [`RecoveryStore`].
pub(crate) struct RecoveryController {
    dir: Option<PathBuf>,
    store: Option<RecoveryStore>,
    pending: BTreeMap<DocumentId, Instant>,
    startup_report: Option<RecoveryReport>,
    async_io: bool,
    worker: Option<mpsc::Sender<RecoveryJob>>,
    scan_task: TaskSlot<Option<RecoveryReport>>,
    scan_started: bool,
    scan_notified: bool,
}

impl Default for RecoveryController {
    fn default() -> Self {
        Self::disabled()
    }
}

impl RecoveryController {
    /// Creates a disabled recovery controller (used in isolated unit tests).
    #[must_use]
    pub(crate) fn disabled() -> Self {
        Self {
            dir: None,
            store: None,
            pending: BTreeMap::new(),
            startup_report: None,
            async_io: false,
            worker: None,
            scan_task: TaskSlot::new(),
            scan_started: true,
            scan_notified: true,
        }
    }

    /// Creates a recovery controller backed by `dir` and scans synchronously for existing drafts.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn open(dir: PathBuf) -> Self {
        let store = RecoveryStore::new(dir.clone());
        let report = store.scan().ok();
        Self {
            dir: Some(dir),
            store: Some(store),
            pending: BTreeMap::new(),
            startup_report: report,
            async_io: false,
            worker: None,
            scan_task: TaskSlot::new(),
            scan_started: true,
            scan_notified: false,
        }
    }

    /// Creates a recovery controller backed by `dir` without scanning disk in `main`.
    ///
    /// Call [`Self::start_async_scan`] once the Rune [`Waker`] is installed and drain
    /// results from [`Self::poll_scan`]. Subsequent draft saves and discards run in
    /// strict FIFO order on a dedicated serial background worker thread.
    #[must_use]
    pub(crate) fn open_deferred(dir: PathBuf) -> Self {
        let store = RecoveryStore::new(dir.clone());
        Self {
            dir: Some(dir),
            store: Some(store),
            pending: BTreeMap::new(),
            startup_report: None,
            async_io: true,
            worker: None,
            scan_task: TaskSlot::new(),
            scan_started: false,
            scan_notified: false,
        }
    }

    /// Starts the one-shot background scan for existing crash-recovery drafts.
    pub(crate) fn start_async_scan(&mut self, waker: Waker) {
        if self.scan_started {
            return;
        }
        self.scan_started = true;
        let Some(dir) = self.dir.clone() else {
            return;
        };
        self.scan_task.install_waker(waker);
        self.scan_task.spawn("pica-recovery-scan", move || {
            RecoveryStore::new(dir).scan().ok()
        });
    }

    /// Polls for a completed background recovery scan. Returns `true` when new drafts arrived.
    pub(crate) fn poll_scan(&mut self) -> bool {
        let Some(report) = self.scan_task.poll() else {
            return false;
        };
        let has_drafts = report.as_ref().is_some_and(|r| !r.drafts.is_empty());
        self.startup_report = report;
        has_drafts
    }

    /// Returns `true` once when non-empty recovery drafts exist for `workspace_root`
    /// and have not yet been surfaced to the Notification Center.
    pub(crate) fn take_startup_notice_pending(&mut self, workspace_root: &Path) -> bool {
        if self.scan_notified || self.drafts_for_workspace(workspace_root).is_empty() {
            return false;
        }
        self.scan_notified = true;
        true
    }

    fn enqueue_job(&mut self, job: RecoveryJob) {
        let Some(dir) = self.dir.clone() else {
            return;
        };
        if self.worker.is_none() {
            let (tx, rx) = mpsc::channel::<RecoveryJob>();
            let _ = rune::task::spawn("pica-recovery-io", move || {
                let store = RecoveryStore::new(dir);
                while let Ok(item) = rx.recv() {
                    match item {
                        RecoveryJob::Save(draft) => {
                            let _ = store.save(&draft);
                        }
                        RecoveryJob::Discard(root, path) => {
                            let _ = store.discard(&root, &path);
                        }
                    }
                }
            });
            self.worker = Some(tx);
        }
        if let Some(tx) = &self.worker {
            let _ = tx.send(job);
        }
    }

    /// Returns any non-empty startup recovery report awaiting user review.
    #[must_use]
    pub(crate) fn startup_report(&self) -> Option<&RecoveryReport> {
        self.startup_report
            .as_ref()
            .filter(|report| !report.drafts.is_empty())
    }

    /// Schedules a debounced recovery snapshot after an edit.
    pub(crate) fn schedule(&mut self, document: DocumentId, now: Instant) {
        if self.store.is_some() {
            self.pending.insert(document, now + RECOVERY_DEBOUNCE);
        }
    }

    /// Returns whether `document` has a pending debounced crash-recovery draft.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn has_pending(&self, document: DocumentId) -> bool {
        self.pending.contains_key(&document)
    }

    /// Returns whether any document has a pending debounced crash-recovery draft.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn has_any_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Flushes due recovery snapshots onto background workers without blocking the UI thread.
    pub(crate) fn flush_due(&mut self, workspace: &WorkspaceSession, now: Instant) -> usize {
        if self.store.is_none() || self.dir.is_none() {
            return 0;
        }
        let due: Vec<DocumentId> = self
            .pending
            .iter()
            .filter_map(|(&id, &deadline)| (deadline <= now).then_some(id))
            .collect();
        let mut flushed = 0;
        for id in due {
            self.pending.remove(&id);
            let Some(doc) = workspace.document(id) else {
                continue;
            };
            let Some(rel) = workspace.document_path(id).cloned() else {
                continue;
            };
            if !doc.is_dirty() {
                if self.async_io {
                    self.enqueue_job(RecoveryJob::Discard(workspace.root().to_path_buf(), rel));
                } else if let Some(store) = &self.store {
                    let _ = store.discard(workspace.root(), &rel);
                }
                continue;
            }
            let updated_at_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
            if let Ok(Some(draft)) = RecoveryDraft::capture(workspace, id, updated_at_ms) {
                if self.async_io {
                    self.enqueue_job(RecoveryJob::Save(draft));
                } else if let Some(root) = self.dir.clone() {
                    let _ = rune::task::spawn("pica-recovery-write", move || {
                        let _ = RecoveryStore::new(root).save(&draft);
                    });
                }
                flushed += 1;
            }
        }
        flushed
    }

    /// Returns startup recovery drafts belonging to `workspace_root` (or all drafts if none match).
    #[must_use]
    pub(crate) fn drafts_for_workspace(&self, workspace_root: &Path) -> Vec<RecoveryDraft> {
        let Some(report) = self.startup_report() else {
            return Vec::new();
        };
        report
            .drafts
            .iter()
            .filter(|d| d.workspace == workspace_root)
            .cloned()
            .collect()
    }

    /// Looks up one startup recovery draft by workspace root and relative path.
    #[must_use]
    pub(crate) fn draft_for(&self, workspace_root: &Path, path: &str) -> Option<RecoveryDraft> {
        self.startup_report()?
            .drafts
            .iter()
            .find(|d| d.workspace == workspace_root && d.path.as_str() == path)
            .cloned()
    }

    /// Captures and writes an immediate recovery backup of `document` (used before
    /// destructive Load Disk so overwritten unsaved edits remain restorable).
    pub(crate) fn save_backup_now(
        &mut self,
        workspace: &WorkspaceSession,
        document: DocumentId,
    ) -> bool {
        // Cancel any pending debounced recovery check for this document so a
        // subsequent clean-buffer poll never discards the conflict backup we
        // are deliberately preserving here.
        self.pending.remove(&document);
        let Some(store) = &self.store else {
            return false;
        };
        let updated_at_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        matches!(
            RecoveryDraft::capture(workspace, document, updated_at_ms),
            Ok(Some(draft)) if store.save(&draft).is_ok()
        )
    }

    /// Discards the recovery draft for `path` after a clean save or user discard.
    pub(crate) fn discard(&mut self, workspace_root: &Path, path: &WorkspacePath) {
        if let Some(report) = &mut self.startup_report {
            report
                .drafts
                .retain(|draft| draft.workspace != workspace_root || draft.path != *path);
        }
        if self.async_io {
            self.enqueue_job(RecoveryJob::Discard(
                workspace_root.to_path_buf(),
                path.clone(),
            ));
        } else if let Some(store) = &self.store {
            let _ = store.discard(workspace_root, path);
        }
    }

    /// Removes `path` from the active startup banner without deleting on-disk storage
    /// (used right after restoring into a dirty buffer; saved/discarded later).
    pub(crate) fn dismiss_startup_draft(&mut self, workspace_root: &Path, path: &str) {
        if let Some(report) = &mut self.startup_report {
            report
                .drafts
                .retain(|draft| draft.workspace != workspace_root || draft.path.as_str() != path);
        }
    }
}

#[derive(Debug)]
enum SessionWriteJob {
    Session(PathBuf, SessionState),
    AppState(PathBuf, AppState),
    NotebookWindow(PathBuf, (f32, f32)),
}

#[derive(serde::Serialize, serde::Deserialize)]
struct SavedNotebookWindowSize {
    width: f32,
    height: f32,
}

/// Platform path storing the independent Quick Note / Single-File notebook window size,
/// kept completely separate from `AppState.window` (full Workbench frame).
#[must_use]
pub(crate) fn user_notebook_window_path() -> PathBuf {
    user_data_dir().join("notebook_window.json")
}

fn load_notebook_window_size(path: &Path) -> Option<(f32, f32)> {
    let raw = std::fs::read_to_string(path).ok()?;
    let parsed: SavedNotebookWindowSize = serde_json::from_str(&raw).ok()?;
    (parsed.width.is_finite()
        && parsed.height.is_finite()
        && parsed.width > 0.0
        && parsed.height > 0.0)
        .then_some((parsed.width, parsed.height))
}

fn save_notebook_window_size(path: &Path, (width, height): (f32, f32)) {
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return;
    }
    if let Ok(bytes) = serde_json::to_vec_pretty(&SavedNotebookWindowSize { width, height }) {
        crate::ui_kit::write_atomic(path, &bytes);
    }
}

/// Workspace session restore & `AppState` recents persistence controller.
#[derive(Clone, Debug)]
pub(crate) struct SessionPersistence {
    session_file: Option<PathBuf>,
    state_file: Option<PathBuf>,
    notebook_window_file: Option<PathBuf>,
    /// Auxiliary windows on the same workspace root suspend session writes.
    pub suspended: bool,
    pending_save_at: Option<Instant>,
    pub app_state: AppState,
    /// Independent remembered logical size `(width, height)` for Notebook mode
    /// (Quick Note / Single-File), never overwriting `app_state.window`.
    pub notebook_window_size: Option<(f32, f32)>,
    pub show_gitignored: bool,
    async_io: bool,
    writer: Option<mpsc::Sender<SessionWriteJob>>,
}

impl Default for SessionPersistence {
    fn default() -> Self {
        Self::in_memory()
    }
}

impl SessionPersistence {
    /// Creates an isolated in-memory persistence controller (for tests).
    #[must_use]
    pub(crate) fn in_memory() -> Self {
        Self {
            session_file: None,
            state_file: None,
            notebook_window_file: None,
            suspended: false,
            pending_save_at: None,
            app_state: AppState::default(),
            notebook_window_size: None,
            show_gitignored: false,
            async_io: false,
            writer: None,
        }
    }

    /// Loads per-workspace `SessionState` from GPUI-compatible `user_data_dir()/sessions/`
    /// and global `AppState` from `user_state_path()` (`user_data_dir()/state.toml`).
    #[must_use]
    pub(crate) fn load_user_workspace(
        workspace_root: &Path,
        suspended: bool,
    ) -> (Self, SessionState) {
        let sessions_dir = user_data_dir().join("sessions");
        let state_file = user_state_path();
        let notebook_file = user_notebook_window_path();
        let (mut ctrl, session) = Self::load_for_workspace_paths(
            &sessions_dir,
            state_file,
            notebook_file,
            workspace_root,
            suspended,
        );
        ctrl.async_io = true;
        (ctrl, session)
    }

    /// Loads global `AppState` for the Welcome screen before any workspace is open.
    #[must_use]
    pub(crate) fn load_user_welcome() -> Self {
        let state_file = user_state_path();
        let app_state = AppState::load(&state_file);
        let notebook_file = user_notebook_window_path();
        let notebook_window_size = load_notebook_window_size(&notebook_file);
        Self {
            session_file: None,
            state_file: Some(state_file),
            notebook_window_file: Some(notebook_file),
            suspended: true,
            pending_save_at: None,
            app_state,
            notebook_window_size,
            show_gitignored: false,
            async_io: true,
            writer: None,
        }
    }

    /// Loads per-workspace `SessionState` and global `AppState` inside an explicit directory (tests).
    #[cfg(test)]
    #[must_use]
    pub(crate) fn load_for_workspace(
        base_dir: &Path,
        workspace_root: &Path,
        suspended: bool,
    ) -> (Self, SessionState) {
        Self::load_for_workspace_paths(
            &base_dir.join("sessions"),
            base_dir.join("state.toml"),
            base_dir.join("notebook_window.json"),
            workspace_root,
            suspended,
        )
    }

    fn load_for_workspace_paths(
        sessions_dir: &Path,
        state_file: PathBuf,
        notebook_window_file: PathBuf,
        workspace_root: &Path,
        suspended: bool,
    ) -> (Self, SessionState) {
        let session_file = session_path(sessions_dir, workspace_root);
        let session = SessionState::load(&session_file);
        let app_state = AppState::load(&state_file);
        let notebook_window_size = load_notebook_window_size(&notebook_window_file);
        let show_gitignored = session.show_gitignored;
        let controller = Self {
            session_file: Some(session_file),
            state_file: Some(state_file),
            notebook_window_file: Some(notebook_window_file),
            suspended,
            pending_save_at: None,
            app_state,
            notebook_window_size,
            show_gitignored,
            async_io: false,
            writer: None,
        };
        (controller, session)
    }

    fn enqueue_write(&mut self, job: SessionWriteJob) {
        if self.writer.is_none() {
            let (tx, rx) = mpsc::channel::<SessionWriteJob>();
            let _ = rune::task::spawn("pica-session-io", move || {
                while let Ok(item) = rx.recv() {
                    match item {
                        SessionWriteJob::Session(path, session) => {
                            let _ = session.save(&path);
                        }
                        SessionWriteJob::AppState(path, state) => {
                            let _ = state.save(&path);
                        }
                        SessionWriteJob::NotebookWindow(path, size) => {
                            save_notebook_window_size(&path, size);
                        }
                    }
                }
            });
            self.writer = Some(tx);
        }
        if let Some(tx) = &self.writer {
            let _ = tx.send(job);
        }
    }

    /// Replaces one missing recent path with its newly relocated destination and persists `AppState`.
    pub(crate) fn relocate_recent(&mut self, old_path: &Path, new_path: PathBuf, kind: RecentKind) {
        self.app_state.forget_recent(old_path);
        self.app_state.push_recent(new_path, kind);
        self.save_app_state_async();
    }

    /// Marks session state dirty so it writes after [`SESSION_DEBOUNCE`].
    pub(crate) fn mark_dirty(&mut self, now: Instant) {
        if !self.suspended && self.session_file.is_some() {
            self.pending_save_at = Some(now + SESSION_DEBOUNCE);
        }
    }

    /// Whether a debounced session write is due at `now`.
    #[must_use]
    pub(crate) fn is_due(&self, now: Instant) -> bool {
        !self.suspended && self.pending_save_at.is_some_and(|due| due <= now)
    }

    /// Persists `session` immediately on the calling thread (used for clean shutdown and tests).
    pub(crate) fn save_session_now(&mut self, session: &SessionState) -> Result<(), SettingsError> {
        self.pending_save_at = None;
        if self.suspended {
            return Ok(());
        }
        if let Some(path) = &self.session_file {
            session.save(path)?;
        }
        Ok(())
    }

    /// Dispatches a debounced `session` write to the serial background I/O worker
    /// (or writes synchronously in isolated tests).
    pub(crate) fn save_session_async(&mut self, session: SessionState) {
        self.pending_save_at = None;
        if self.suspended {
            return;
        }
        let Some(path) = self.session_file.clone() else {
            return;
        };
        if self.async_io {
            self.enqueue_write(SessionWriteJob::Session(path, session));
        } else {
            let _ = session.save(&path);
        }
    }

    /// Records a recently opened file or workspace folder and persists `AppState`.
    pub(crate) fn record_recent(&mut self, path: PathBuf, kind: RecentKind) {
        self.app_state.push_recent(path, kind);
        self.save_app_state_async();
    }

    /// Forgets one entry from recent history.
    pub(crate) fn forget_recent(&mut self, path: &Path) {
        self.app_state.forget_recent(path);
        self.save_app_state_async();
    }

    /// Clears all recent history.
    pub(crate) fn clear_recents(&mut self) {
        self.app_state.clear_recents();
        self.save_app_state_async();
    }

    /// Recent entries list.
    #[must_use]
    pub(crate) fn recents(&self) -> &[RecentEntry] {
        self.app_state.recents()
    }

    /// Pinned workspace folders in user-pinned order.
    #[must_use]
    pub(crate) fn pinned_workspaces(&self) -> &[PathBuf] {
        self.app_state.pinned_workspaces()
    }

    /// Whether `path` is pinned as a favorite workspace.
    #[must_use]
    pub(crate) fn is_workspace_pinned(&self, path: &Path) -> bool {
        self.app_state.is_workspace_pinned(path)
    }

    /// Toggles pin status for workspace folder `path` and persists `AppState`.
    pub(crate) fn toggle_pinned_workspace(&mut self, path: PathBuf) -> bool {
        let pinned = self.app_state.toggle_pinned_workspace(path);
        self.save_app_state_async();
        pinned
    }

    /// Starred/pinned note relative paths for `workspace_root`.
    #[must_use]
    pub(crate) fn pinned_notes(&self, workspace_root: &Path) -> &[String] {
        self.app_state.pinned_notes(workspace_root)
    }

    /// Whether note `rel` is starred in `workspace_root`.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn is_note_pinned(&self, workspace_root: &Path, rel: &str) -> bool {
        self.app_state.is_note_pinned(workspace_root, rel)
    }

    /// Toggles star state for note `rel` in `workspace_root` and persists `AppState`.
    pub(crate) fn toggle_pinned_note(&mut self, workspace_root: &Path, rel: &str) -> bool {
        let starred = self.app_state.toggle_pinned_note(workspace_root, rel);
        self.save_app_state_async();
        starred
    }

    /// Updates a starred note path after rename/move.
    pub(crate) fn rename_pinned_note(&mut self, workspace_root: &Path, old: &str, new: &str) {
        self.app_state.rename_pinned_note(workspace_root, old, new);
        self.save_app_state_async();
    }

    /// Removes a deleted note from the workspace's starred list.
    pub(crate) fn remove_pinned_note(&mut self, workspace_root: &Path, rel: &str) {
        self.app_state.remove_pinned_note(workspace_root, rel);
        self.save_app_state_async();
    }

    /// Saves global `AppState` on the serial background I/O worker when running interactively.
    pub(crate) fn save_app_state_async(&mut self) {
        let Some(path) = self.state_file.clone() else {
            return;
        };
        if self.async_io {
            self.enqueue_write(SessionWriteJob::AppState(path, self.app_state.clone()));
        } else {
            let _ = self.app_state.save(&path);
        }
    }

    /// Updates remembered full Workbench window frame bounds in `AppState`.
    pub(crate) fn set_window_frame(&mut self, frame: WindowFrame) {
        self.app_state.window = Some(frame);
        self.save_app_state_async();
    }

    /// Updates remembered Notebook window size (Quick Note / Single-File) without
    /// touching Workbench's saved `AppState.window` frame.
    pub(crate) fn set_notebook_window_size(&mut self, size: (f32, f32)) {
        self.notebook_window_size = Some(size);
        let Some(path) = self.notebook_window_file.clone() else {
            return;
        };
        if self.async_io {
            self.enqueue_write(SessionWriteJob::NotebookWindow(path, size));
        } else {
            save_notebook_window_size(&path, size);
        }
    }
}

/// Applies the shared [`MAX_RESTORED_TABS`] budget to a loaded [`SessionState`].
#[must_use]
pub(crate) fn capped_session_tabs(session: &SessionState) -> Vec<Vec<TabSession>> {
    let counts: Vec<(usize, Option<usize>)> = session
        .panes
        .iter()
        .map(|pane| (pane.tabs.len(), pane.active))
        .collect();
    let kept = tabs_to_restore(&counts, MAX_RESTORED_TABS);
    session
        .panes
        .iter()
        .zip(kept)
        .map(|(pane, indices)| {
            indices
                .into_iter()
                .filter_map(|idx| pane.tabs.get(idx).cloned())
                .collect()
        })
        .collect()
}

/// Builds a [`TabSession`] snapshot for a Markdown/text, PDF, or media resource tab.
#[must_use]
pub(crate) fn make_tab_session(path: String, view: ViewPosition) -> TabSession {
    TabSession { path, view }
}

/// Helper building text restore metadata.
#[must_use]
pub(crate) fn text_tab_position(
    anchor: usize,
    head: usize,
    scroll_offset: usize,
    scroll_y: f32,
    view_mode: MarkdownViewMode,
) -> ViewPosition {
    ViewPosition::Text(TextPosition {
        anchor: anchor as u64,
        head: head as u64,
        scroll_offset: scroll_offset as u64,
        scroll_y,
        markdown_view: Some(view_mode),
    })
}

/// Helper building PDF tab restore metadata.
#[must_use]
pub(crate) fn pdf_tab_position(page: u32, zoom: PdfZoom) -> ViewPosition {
    ViewPosition::Pdf(PdfPosition { page, zoom })
}

/// Helper building standalone media resource restore metadata.
#[must_use]
pub(crate) fn resource_tab_position(position_ms: Option<u64>) -> ViewPosition {
    ViewPosition::Resource(ResourcePosition::new(position_ms))
}

/// Builds a complete [`SessionState`] from pane snapshots.
#[must_use]
pub(crate) fn build_session_state(
    panes: Vec<PaneSession>,
    active_pane: usize,
    show_gitignored: bool,
) -> SessionState {
    let mut state = SessionState::new(panes, active_pane);
    state.show_gitignored = show_gitignored;
    state
}

/// Completion event emitted when a background [`StagedOpen`] finishes reading & parsing.
pub(crate) struct StagedOpenOutcome {
    /// Generation ID matching the active request (supersedes stale completions).
    pub generation: u64,
    /// Workspace-relative path that was opened.
    pub path: WorkspacePath,
    /// Whether the tab was requested as a preview tab.
    pub preview: bool,
    /// Task Center token associated with this open operation, if any.
    #[allow(dead_code)]
    pub task_id: Option<pica_workbench::tasks::TaskId>,
    /// Loaded document (`Ok(None)` when cancelled), or workspace I/O/decode error.
    pub result: Result<Option<LoadedDocument>, WorkspaceError>,
}

/// Cancellable background runner for large Markdown files (≥ 128 KiB) via [`StagedOpen`].
///
/// Interactive opens occupy the single latest-wins `active` slot (clicking a new
/// large file cancels the previous in-flight interactive open), while concurrent
/// session-restore opens live in `queued` so restoring multiple large tabs across
/// panes never cancels sibling tabs.
pub(crate) struct StagedOpenHost {
    next_generation: u64,
    active: Option<(
        u64,
        WorkspacePath,
        Arc<AtomicBool>,
        Option<pica_workbench::tasks::TaskId>,
    )>,
    queued: BTreeMap<
        u64,
        (
            WorkspacePath,
            Arc<AtomicBool>,
            Option<pica_workbench::tasks::TaskId>,
        ),
    >,
    tx: mpsc::Sender<StagedOpenOutcome>,
    rx: mpsc::Receiver<StagedOpenOutcome>,
    waker: Option<Waker>,
}

impl Default for StagedOpenHost {
    fn default() -> Self {
        Self::new()
    }
}

impl StagedOpenHost {
    /// Creates an idle staged-open host.
    #[must_use]
    pub(crate) fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            next_generation: 1,
            active: None,
            queued: BTreeMap::new(),
            tx,
            rx,
            waker: None,
        }
    }

    /// Attaches the Rune waker so completed loads wake `poll`.
    pub(crate) fn install_waker(&mut self, waker: Waker) {
        self.waker = Some(waker);
    }

    /// Starts loading `staged` off the UI thread, cancelling any previous in-flight
    /// interactive open. Returns `(generation, cancel)` so `TaskCenter` can also
    /// cancel it and `poll` can match its task token.
    pub(crate) fn start_with_generation(
        &mut self,
        staged: StagedOpen,
        preview: bool,
        task_id: Option<pica_workbench::tasks::TaskId>,
    ) -> (u64, Arc<AtomicBool>) {
        self.cancel();
        let generation = self.next_generation;
        self.next_generation = self.next_generation.saturating_add(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let path = staged.path().clone();
        self.active = Some((generation, path.clone(), Arc::clone(&cancel), task_id));
        self.spawn_worker(
            staged,
            generation,
            path,
            preview,
            task_id,
            Arc::clone(&cancel),
        );
        (generation, cancel)
    }

    /// Starts loading `staged` off the UI thread, cancelling any previous in-flight open.
    /// Returns the shared cancellation token so `TaskCenter` can also cancel it.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn start(
        &mut self,
        staged: StagedOpen,
        preview: bool,
        task_id: Option<pica_workbench::tasks::TaskId>,
    ) -> Arc<AtomicBool> {
        self.start_with_generation(staged, preview, task_id).1
    }

    /// Starts loading `staged` off the UI thread as an independent queued restore
    /// request (never cancelling other in-flight queued or interactive opens).
    pub(crate) fn start_queued(
        &mut self,
        staged: StagedOpen,
        preview: bool,
        task_id: Option<pica_workbench::tasks::TaskId>,
    ) -> (u64, Arc<AtomicBool>) {
        let generation = self.next_generation;
        self.next_generation = self.next_generation.saturating_add(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let path = staged.path().clone();
        self.queued
            .insert(generation, (path.clone(), Arc::clone(&cancel), task_id));
        self.spawn_worker(
            staged,
            generation,
            path,
            preview,
            task_id,
            Arc::clone(&cancel),
        );
        (generation, cancel)
    }

    fn spawn_worker(
        &self,
        staged: StagedOpen,
        generation: u64,
        path: WorkspacePath,
        preview: bool,
        task_id: Option<pica_workbench::tasks::TaskId>,
        cancel_worker: Arc<AtomicBool>,
    ) {
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        let _ = rune::task::spawn("pica-staged-open", move || {
            let result = staged.load_unless_cancelled(&cancel_worker);
            let _ = tx.send(StagedOpenOutcome {
                generation,
                path,
                preview,
                task_id,
                result,
            });
            if let Some(waker) = waker {
                waker();
            }
        });
    }

    /// Cancels the active interactive staged open, if any.
    pub(crate) fn cancel(&mut self) -> Option<pica_workbench::tasks::TaskId> {
        if let Some((_, _, cancel, task_id)) = self.active.take() {
            cancel.store(true, Ordering::Relaxed);
            task_id
        } else {
            None
        }
    }

    /// Cancels the active interactive open AND all queued restore opens.
    #[allow(dead_code)]
    pub(crate) fn cancel_all(&mut self) {
        let _ = self.cancel();
        for (_, (_, cancel, _)) in std::mem::take(&mut self.queued) {
            cancel.store(true, Ordering::Relaxed);
        }
    }

    /// Cancels if `task_id` matches the active or any queued staged open,
    /// returning the cancelled generation ID when matched.
    pub(crate) fn cancel_task(&mut self, target: pica_workbench::tasks::TaskId) -> Option<u64> {
        if let Some((gen_id, _, _, id)) = self.active.as_ref()
            && *id == Some(target)
        {
            let gen_id = *gen_id;
            let _ = self.cancel();
            return Some(gen_id);
        }
        let queued_gen = self
            .queued
            .iter()
            .find_map(|(&gen_id, (_, _, id))| (*id == Some(target)).then_some(gen_id));
        if let Some(gen_id) = queued_gen
            && let Some((_, cancel, _)) = self.queued.remove(&gen_id)
        {
            cancel.store(true, Ordering::Relaxed);
            return Some(gen_id);
        }
        None
    }

    /// Path currently loading off-thread, if any.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn active_path(&self) -> Option<&WorkspacePath> {
        self.active.as_ref().map(|(_, path, _, _)| path)
    }

    /// Registers a queued staged open without spawning a worker thread, allowing
    /// integration tests to deliver completions in any deterministic order.
    #[cfg(test)]
    pub(crate) fn register_queued_for_tests(&mut self, path: WorkspacePath) -> u64 {
        let generation = self.next_generation;
        self.next_generation = self.next_generation.saturating_add(1);
        let cancel = Arc::new(AtomicBool::new(false));
        self.queued.insert(generation, (path, cancel, None));
        generation
    }

    /// Injects a completed [`StagedOpenOutcome`] into the drain queue for
    /// deterministic completion-order testing.
    #[cfg(test)]
    pub(crate) fn push_outcome_for_tests(&self, outcome: StagedOpenOutcome) {
        let _ = self.tx.send(outcome);
    }

    /// Returns whether any interactive or queued staged open is still pending.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn has_pending(&self) -> bool {
        self.active.is_some() || !self.queued.is_empty()
    }

    /// Drains finished staged-open outcomes, ignoring superseded generations.
    pub(crate) fn drain(&mut self) -> Vec<StagedOpenOutcome> {
        let mut ready = Vec::new();
        while let Ok(outcome) = self.rx.try_recv() {
            let matches_active = self
                .active
                .as_ref()
                .is_some_and(|(gen_id, _, _, _)| *gen_id == outcome.generation);
            if matches_active {
                self.active = None;
                ready.push(outcome);
            } else if self.queued.remove(&outcome.generation).is_some() {
                ready.push(outcome);
            }
        }
        ready
    }
}

#[cfg(test)]
#[path = "persistence_tests.rs"]
mod tests;
