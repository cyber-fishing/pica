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
    tx: mpsc::Sender<SaveCompletion>,
    rx: mpsc::Receiver<SaveCompletion>,
    waker: Option<Waker>,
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
        let (tx, rx) = mpsc::channel();
        Self {
            tx,
            rx,
            waker: None,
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
        self.waker = Some(waker);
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
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        #[cfg(test)]
        let delay_ms = self.write_delay_ms.load(Ordering::Relaxed);
        #[cfg(test)]
        let gate = self.write_gate.lock().ok().and_then(|g| g.clone());
        let _ = rune::task::spawn("pica-save-document", move || {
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
            let _ = tx.send(SaveCompletion {
                document,
                revision,
                result,
            });
            if let Some(waker) = waker {
                waker();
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
        while let Ok(done) = self.rx.try_recv() {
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
    scan_rx: Option<mpsc::Receiver<Option<RecoveryReport>>>,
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
            scan_rx: None,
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
            scan_rx: None,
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
            scan_rx: None,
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
        let (tx, rx) = mpsc::channel();
        self.scan_rx = Some(rx);
        let _ = rune::task::spawn("pica-recovery-scan", move || {
            let report = RecoveryStore::new(dir).scan().ok();
            let _ = tx.send(report);
            waker();
        });
    }

    /// Polls for a completed background recovery scan. Returns `true` when new drafts arrived.
    pub(crate) fn poll_scan(&mut self) -> bool {
        let received = self.scan_rx.as_ref().and_then(|rx| rx.try_recv().ok());
        let Some(report) = received else {
            return false;
        };
        self.scan_rx = None;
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
}

/// Workspace session restore & `AppState` recents persistence controller.
#[derive(Clone, Debug)]
pub(crate) struct SessionPersistence {
    session_file: Option<PathBuf>,
    state_file: Option<PathBuf>,
    /// Auxiliary windows on the same workspace root suspend session writes.
    pub suspended: bool,
    pending_save_at: Option<Instant>,
    pub app_state: AppState,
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
            suspended: false,
            pending_save_at: None,
            app_state: AppState::default(),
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
        let (mut ctrl, session) =
            Self::load_for_workspace_paths(&sessions_dir, state_file, workspace_root, suspended);
        ctrl.async_io = true;
        (ctrl, session)
    }

    /// Loads global `AppState` for the Welcome screen before any workspace is open.
    #[must_use]
    pub(crate) fn load_user_welcome() -> Self {
        let state_file = user_state_path();
        let app_state = AppState::load(&state_file);
        Self {
            session_file: None,
            state_file: Some(state_file),
            suspended: true,
            pending_save_at: None,
            app_state,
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
            workspace_root,
            suspended,
        )
    }

    fn load_for_workspace_paths(
        sessions_dir: &Path,
        state_file: PathBuf,
        workspace_root: &Path,
        suspended: bool,
    ) -> (Self, SessionState) {
        let session_file = session_path(sessions_dir, workspace_root);
        let session = SessionState::load(&session_file);
        let app_state = AppState::load(&state_file);
        let show_gitignored = session.show_gitignored;
        let controller = Self {
            session_file: Some(session_file),
            state_file: Some(state_file),
            suspended,
            pending_save_at: None,
            app_state,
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

    /// Updates remembered window frame bounds in `AppState`.
    pub(crate) fn set_window_frame(&mut self, frame: WindowFrame) {
        self.app_state.window = Some(frame);
        self.save_app_state_async();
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
mod tests {
    use super::*;

    #[test]
    fn autosave_respects_conflicts_and_ime_composition() {
        let mut auto = AutosaveController::default();
        let files = FilesSettings {
            auto_save: AutoSaveMode::AfterDelay,
            auto_save_delay_ms: 1_000,
            ..FilesSettings::default()
        };
        let dir = tempfile::tempdir().expect("dir");
        std::fs::write(dir.path().join("a.md"), "hi").expect("write");
        let mut ws = WorkspaceSession::open(dir.path(), Default::default()).expect("open");
        let rel = ws.resolve("a.md").expect("rel");
        let doc = ws.open_document(&rel).expect("doc");

        let t0 = Instant::now();
        auto.note_edit(doc, &files, t0);
        assert!(
            auto.take_due(&files, t0 + Duration::from_millis(500), None)
                .is_empty()
        );
        assert!(
            auto.take_due(&files, t0 + Duration::from_secs(2), Some(doc))
                .is_empty()
        );
        auto.mark_conflict(doc);
        assert!(
            auto.take_due(&files, t0 + Duration::from_secs(2), None)
                .is_empty()
        );
        auto.clear_conflict(doc);
        auto.note_edit(doc, &files, t0);
        assert_eq!(
            auto.take_due(&files, t0 + Duration::from_secs(2), None),
            vec![doc]
        );
    }

    #[test]
    fn auxiliary_window_suspends_session_writes() {
        let dir = tempfile::tempdir().expect("dir");
        let root = dir.path().join("ws");
        std::fs::create_dir(&root).expect("mkdir");
        let (mut ctrl, _) = SessionPersistence::load_for_workspace(dir.path(), &root, true);
        let session = build_session_state(Vec::new(), 0, true);
        ctrl.save_session_now(&session).expect("no-op ok");
        assert!(!session_path(&dir.path().join("sessions"), &root).exists());
    }

    #[test]
    fn deferred_recovery_scans_off_thread_without_blocking_open() {
        let dir = tempfile::tempdir().expect("dir");
        let rec_dir = dir.path().join("recovery");
        let ws_dir = dir.path().join("ws");
        std::fs::create_dir(&ws_dir).expect("mkdir");
        std::fs::write(ws_dir.join("note.md"), "saved").expect("write");
        let mut state = crate::state::WorkbenchState::open_for_tests(&ws_dir).expect("open");
        let doc_id = state.open_markdown("note.md").expect("open doc");
        assert!(state.insert_text(" unsaved"));
        let draft = RecoveryDraft::capture(&state.workspace, doc_id, 1234)
            .expect("capture")
            .expect("dirty draft");
        RecoveryStore::new(rec_dir.clone())
            .save(&draft)
            .expect("save draft");

        let mut ctrl = RecoveryController::open_deferred(rec_dir);
        assert!(
            ctrl.startup_report().is_none(),
            "open_deferred must not synchronously scan disk"
        );
        let woke = Arc::new(AtomicBool::new(false));
        let woke_cb = Arc::clone(&woke);
        ctrl.start_async_scan(Arc::new(move || {
            woke_cb.store(true, Ordering::Release);
        }));
        let deadline = Instant::now() + Duration::from_secs(5);
        while !ctrl.poll_scan() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            woke.load(Ordering::Acquire),
            "background scan must invoke waker"
        );
        assert_eq!(ctrl.drafts_for_workspace(state.workspace.root()).len(), 1);
        assert!(ctrl.take_startup_notice_pending(state.workspace.root()));
        assert!(!ctrl.take_startup_notice_pending(state.workspace.root()));
    }

    const TINY_PNG: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];

    fn boot_after_delay_workbench(
        files: &[(&str, &str)],
        active: &str,
        as_preview: bool,
    ) -> (
        tempfile::TempDir,
        PathBuf,
        PathBuf,
        DocumentId,
        rune::Runtime<crate::state::WorkbenchState>,
    ) {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("ws");
        let rec_dir = temp.path().join("recovery");
        std::fs::create_dir_all(&root).expect("mkdir ws");
        for (rel, content) in files {
            let full = root.join(rel);
            if let Some(parent) = full.parent() {
                std::fs::create_dir_all(parent).expect("mkdir parent");
            }
            std::fs::write(&full, content).expect("write note");
        }
        let mut state = crate::state::WorkbenchState::open_for_tests(&root).expect("open");
        {
            let w = state
                .windows
                .get_mut(crate::state::MAIN_WINDOW_KEY)
                .expect("main window");
            let all = pica_workbench::plugins::all_plugins_enabled();
            for plugin in pica_workbench::plugins::OFFICIAL_PLUGINS {
                w.settings_panel
                    .set_plugin_enabled(plugin.id, all.enabled(plugin.id));
            }
            w.settings_panel
                .set_auto_save_mode(AutoSaveMode::AfterDelay);
            assert!(w.settings_panel.save());
            w.sub.recovery = RecoveryController::open(rec_dir.clone());
        }
        let doc_id = state.open_markdown(active).expect("open active");
        if as_preview {
            let w = state
                .windows
                .get_mut(crate::state::MAIN_WINDOW_KEY)
                .expect("main window");
            if let Some(dock_pane) = w.sub.dock.active_mut() {
                let target = crate::dock::PaneTab::Document(doc_id);
                dock_pane.preview_tab = dock_pane
                    .ordered_tabs()
                    .into_iter()
                    .find_map(|(handle, tab)| (*tab == target).then_some(handle));
            }
        }
        let mut rt =
            crate::window::app(state).headless_runtime((1280.0, 800.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);
        (temp, root, rec_dir, doc_id, rt)
    }

    fn assert_autosave_and_recovery_flush(
        rt: &mut rune::Runtime<crate::state::WorkbenchState>,
        root: &Path,
        rec_dir: &Path,
        rel_path: &str,
        doc_id: DocumentId,
        expected_text: &str,
    ) {
        let w = &rt.state.windows[crate::state::MAIN_WINDOW_KEY];
        assert!(
            w.sub.autosave.has_pending(doc_id),
            "AfterDelay autosave deadline must be scheduled for {rel_path}"
        );
        assert!(
            w.sub.recovery.has_pending(doc_id),
            "crash-recovery draft must be scheduled for {rel_path}"
        );

        // Flush recovery draft before autosave saves the buffer, verifying real draft output.
        let future_recovery = Instant::now() + RECOVERY_DEBOUNCE + Duration::from_secs(1);
        let flushed = rt
            .state
            .windows
            .get_mut(crate::state::MAIN_WINDOW_KEY)
            .expect("win")
            .sub
            .recovery
            .flush_due(&rt.state.workspace, future_recovery);
        assert_eq!(flushed, 1, "expected 1 recovery draft flush for {rel_path}");
        let rec_deadline = Instant::now() + Duration::from_secs(5);
        let mut draft_found = false;
        while Instant::now() < rec_deadline {
            if let Ok(report) = RecoveryStore::new(rec_dir.to_path_buf()).scan()
                && report
                    .drafts
                    .iter()
                    .any(|d| d.path.as_str() == rel_path && d.content == expected_text)
            {
                draft_found = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            draft_found,
            "recovery draft for {rel_path} must be persisted to disk"
        );

        // Advance past AfterDelay deadline, kick SaveFlow, and pump poll until clean on disk.
        let files = rt.state.windows[crate::state::MAIN_WINDOW_KEY]
            .settings_panel
            .applied_settings()
            .files;
        let future_auto =
            Instant::now() + Duration::from_millis(u64::from(files.auto_save_delay_ms) + 50);
        let due = rt
            .state
            .windows
            .get_mut(crate::state::MAIN_WINDOW_KEY)
            .expect("win")
            .sub
            .autosave
            .take_due(&files, future_auto, None);
        assert_eq!(due, vec![doc_id]);
        {
            let ws = &mut rt.state.workspace;
            let w = rt
                .state
                .windows
                .get_mut(crate::state::MAIN_WINDOW_KEY)
                .expect("win");
            w.sub.save_flow.start(ws, doc_id).expect("start autosave");
        }
        let save_deadline = Instant::now() + Duration::from_secs(5);
        while rt
            .state
            .workspace
            .document(doc_id)
            .is_some_and(pica_editor::DocumentSession::is_dirty)
            && Instant::now() < save_deadline
        {
            rt.frame(1.0 / 60.0);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            !rt.state.workspace.document(doc_id).expect("doc").is_dirty(),
            "document {rel_path} must be clean after AfterDelay autosave"
        );
        assert_eq!(
            std::fs::read_to_string(root.join(rel_path)).expect("read disk"),
            expected_text
        );
    }

    #[test]
    fn issue_438_readonly_blocks_insert_media_drop_paste_and_mid_import_transitions() {
        let initial = "# 只读文档 🙂\r\n\r\n正文内容。\r\n";
        let (temp, root, _rec_dir, doc_id, mut rt) = boot_after_delay_workbench(
            &[("note.md", initial), ("other.md", "# 另一篇\n")],
            "note.md",
            false,
        );
        let ext_png = temp.path().join("external.png");
        std::fs::write(&ext_png, TINY_PNG).expect("write external png");
        let other_path = root.join("other.md");

        // 1. Direct Reading mode: InsertMedia unavailable, file drop & image paste blocked,
        //    and `.pica-assets/` is never created.
        rt.state
            .set_projection(pica_editor::ProjectionPolicy::Reading);
        rt.frame(1.0 / 60.0);
        let before_rev = rt.state.workspace.document(doc_id).expect("doc").revision();
        assert_eq!(
            crate::commands::availability(&rt.state, crate::commands::CommandId::InsertMedia),
            Err(crate::commands::READ_ONLY_REASON)
        );
        rt.update(|s, tx| {
            crate::workbench_host::open_insert_media_dialog(s, crate::state::MAIN_WINDOW_KEY, tx);
            crate::workbench_host::handle_editor_file_drop(
                s,
                crate::state::MAIN_WINDOW_KEY,
                &[ext_png.clone(), other_path.clone()],
                tx,
            );
            let clip_img =
                rune::clipboard::ClipboardImage::from_png(TINY_PNG.to_vec()).expect("png");
            let clip = rune::ClipboardContent::new("").with_image(clip_img);
            crate::input::paste_content(s, &clip, tx);
        });
        for _ in 0..5 {
            rt.frame(1.0 / 60.0);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            !root.join(pica_workspace::MANAGED_MEDIA_DIR).exists(),
            "Reading mode must never create or write into .pica-assets/"
        );
        let doc = rt.state.workspace.document(doc_id).expect("doc");
        assert_eq!(doc.text().to_string(), initial);
        assert_eq!(doc.revision(), before_rev);
        assert!(!doc.can_undo());
        assert!(
            !rt.state.windows[crate::state::MAIN_WINDOW_KEY]
                .sub
                .autosave
                .has_any_pending()
        );

        // 2. Start import in Live mode, switch to Reading before completion drains -> no commit.
        rt.state
            .set_projection(pica_editor::ProjectionPolicy::LiveWysiwyg);
        rt.frame(1.0 / 60.0);
        rt.update(|s, tx| {
            crate::workbench_host::handle_editor_file_drop(
                s,
                crate::state::MAIN_WINDOW_KEY,
                std::slice::from_ref(&ext_png),
                tx,
            );
        });
        // Switch immediately to Reading before poll drains completion!
        rt.state
            .set_projection(pica_editor::ProjectionPolicy::Reading);
        let wait_deadline = Instant::now() + Duration::from_secs(5);
        while rt.state.windows[crate::state::MAIN_WINDOW_KEY]
            .sub
            .media_import
            .is_busy()
            && Instant::now() < wait_deadline
        {
            rt.frame(1.0 / 60.0);
            std::thread::sleep(Duration::from_millis(10));
        }
        rt.frame(1.0 / 60.0);
        let doc = rt.state.workspace.document(doc_id).expect("doc");
        assert_eq!(doc.text().to_string(), initial);
        assert_eq!(doc.revision(), before_rev);
        assert!(!doc.can_undo());

        // 3. Split pane: start import in Live pane 1, switch focus to Reading pane 2 mid-import -> no commit.
        rt.state
            .set_projection(pica_editor::ProjectionPolicy::LiveWysiwyg);
        rt.frame(1.0 / 60.0);
        rt.update(|s, tx| {
            crate::workbench_host::dispatch_command_effect(
                s,
                crate::state::MAIN_WINDOW_KEY,
                crate::commands::CommandEffect::SplitRight,
                tx,
            );
        });
        rt.frame(1.0 / 60.0);
        let slots = rt.state.windows[crate::state::MAIN_WINDOW_KEY]
            .sub
            .dock
            .pane_order();
        assert_eq!(slots.len(), 2);
        // Make pane 2 Reading, focus pane 1 (Live), start import, then switch active pane to pane 2.
        rt.state
            .set_projection(pica_editor::ProjectionPolicy::Reading);
        {
            let w = rt
                .state
                .windows
                .get_mut(crate::state::MAIN_WINDOW_KEY)
                .expect("win");
            w.sub.dock.active_pane = slots[0];
            crate::workbench_host::sync_active_surface_from_dock(w);
        }
        rt.frame(1.0 / 60.0);
        rt.update(|s, tx| {
            crate::workbench_host::handle_editor_file_drop(
                s,
                crate::state::MAIN_WINDOW_KEY,
                std::slice::from_ref(&ext_png),
                tx,
            );
        });
        {
            let w = rt
                .state
                .windows
                .get_mut(crate::state::MAIN_WINDOW_KEY)
                .expect("win");
            w.sub.dock.active_pane = slots[1];
            crate::workbench_host::sync_active_surface_from_dock(w);
        }
        let wait_deadline = Instant::now() + Duration::from_secs(5);
        while rt.state.windows[crate::state::MAIN_WINDOW_KEY]
            .sub
            .media_import
            .is_busy()
            && Instant::now() < wait_deadline
        {
            rt.frame(1.0 / 60.0);
            std::thread::sleep(Duration::from_millis(10));
        }
        rt.frame(1.0 / 60.0);
        let doc = rt.state.workspace.document(doc_id).expect("doc");
        assert_eq!(doc.text().to_string(), initial);
        assert_eq!(doc.revision(), before_rev);
        assert!(!doc.can_undo());

        // 4. Closing target tab mid-import -> no commit on re-open / remaining tabs.
        {
            let w = rt
                .state
                .windows
                .get_mut(crate::state::MAIN_WINDOW_KEY)
                .expect("win");
            w.sub.dock.active_pane = slots[0];
            crate::workbench_host::sync_active_surface_from_dock(w);
        }
        let _other_id = rt.state.open_markdown("other.md").expect("open other");
        let _ = rt.state.open_markdown("note.md").expect("refocus note");
        rt.state
            .set_projection(pica_editor::ProjectionPolicy::LiveWysiwyg);
        rt.frame(1.0 / 60.0);
        rt.update(|s, tx| {
            crate::workbench_host::handle_editor_file_drop(
                s,
                crate::state::MAIN_WINDOW_KEY,
                std::slice::from_ref(&ext_png),
                tx,
            );
        });
        // Switch active tab away to other.md before completion drains!
        let _ = rt.state.open_markdown("other.md").expect("switch to other");
        let wait_deadline = Instant::now() + Duration::from_secs(5);
        while rt.state.windows[crate::state::MAIN_WINDOW_KEY]
            .sub
            .media_import
            .is_busy()
            && Instant::now() < wait_deadline
        {
            rt.frame(1.0 / 60.0);
            std::thread::sleep(Duration::from_millis(10));
        }
        rt.frame(1.0 / 60.0);
        let doc = rt.state.workspace.document(doc_id).expect("doc");
        assert_eq!(doc.text().to_string(), initial);
        assert_eq!(doc.revision(), before_rev);
        assert!(!doc.can_undo());
    }

    #[test]
    fn issue_443_readonly_editor_quickfix_popover_views_diagnostics_without_mutating() {
        let broken = "# 诊断测试 🙂\r\n\r\n```rust\r\nfn main() {}\r\n";
        let (_temp, _root, _rec_dir, doc_id, mut rt) =
            boot_after_delay_workbench(&[("diag.md", broken)], "diag.md", false);

        rt.state
            .set_projection(pica_editor::ProjectionPolicy::Reading);
        rt.state
            .windows
            .get_mut(crate::state::MAIN_WINDOW_KEY)
            .expect("win")
            .sub
            .problems
            .notify_document_changed(Some(doc_id), &rt.state.workspace);
        rt.frame(1.0 / 60.0);

        let before_rev = rt.state.workspace.document(doc_id).expect("doc").revision();
        let pane_id = rt.state.windows[crate::state::MAIN_WINDOW_KEY]
            .active_pane_id(doc_id)
            .expect("pane");

        // Diagnostic badge is clickable in Reading mode so the user can still inspect it.
        let badge_key = rt
            .elements()
            .into_iter()
            .filter_map(|el| el.key)
            .find(|k| k.starts_with("diag-squiggle-"))
            .expect("diagnostic badge must remain visible in Reading mode");
        rt.click(&badge_key);
        rt.frame(1.0 / 60.0);

        let has_key = |rt: &rune::Runtime<crate::state::WorkbenchState>, key: &str| {
            rt.elements()
                .iter()
                .any(|el| el.key.as_deref() == Some(key) && !el.exiting)
        };
        assert!(has_key(&rt, "quickfix-popover-card"));
        assert!(has_key(&rt, "quickfix-readonly-notice"));
        assert!(
            !has_key(&rt, "quickfix-action-0"),
            "Reading popover must not mount clickable QuickFix apply buttons"
        );

        // Even calling the commit handler directly against the Reading pane refuses mutation.
        let res = crate::workbench_chrome::apply_editor_quickfix_popover(
            &mut rt.state,
            crate::state::MAIN_WINDOW_KEY,
            doc_id,
            pane_id,
            0,
            0,
        );
        assert_eq!(res, Some(Err(crate::problems::QuickFixError::ReadOnly)));
        let doc = rt.state.workspace.document(doc_id).expect("doc");
        assert_eq!(doc.text().to_string(), broken);
        assert_eq!(doc.revision(), before_rev);
        assert!(!doc.can_undo());

        // Switching to Live updates the popover so clickable QuickFix actions appear,
        // and switching back to Reading mid-popover refuses mutation cleanly.
        rt.update(|s, _| {
            s.set_projection(pica_editor::ProjectionPolicy::LiveWysiwyg);
        });
        rt.frame(1.0 / 60.0);
        assert!(has_key(&rt, "quickfix-action-0"));

        // Mid-popover Live -> Reading transition must still refuse apply.
        rt.update(|s, _| {
            s.set_projection(pica_editor::ProjectionPolicy::Reading);
        });
        rt.frame(1.0 / 60.0);
        let mid_res = crate::workbench_chrome::apply_editor_quickfix_popover(
            &mut rt.state,
            crate::state::MAIN_WINDOW_KEY,
            doc_id,
            pane_id,
            0,
            0,
        );
        assert_eq!(mid_res, Some(Err(crate::problems::QuickFixError::ReadOnly)));
        assert_eq!(
            rt.state.workspace.document(doc_id).expect("doc").revision(),
            before_rev
        );

        // Switching back to Live and applying the same QuickFix succeeds cleanly.
        rt.update(|s, _| {
            s.set_projection(pica_editor::ProjectionPolicy::LiveWysiwyg);
        });
        rt.frame(1.0 / 60.0);
        assert!(has_key(&rt, "quickfix-action-0"));
        let ok = crate::workbench_chrome::apply_editor_quickfix_popover(
            &mut rt.state,
            crate::state::MAIN_WINDOW_KEY,
            doc_id,
            pane_id,
            0,
            0,
        );
        assert!(matches!(ok, Some(Ok(_))));
        assert!(
            rt.state
                .workspace
                .document(doc_id)
                .expect("doc")
                .text()
                .to_string()
                .contains("```\r\n")
        );
    }

    #[test]
    fn issue_445_media_import_completion_triggers_autosave_recovery_and_preview_promotion() {
        let initial = "# 媒体测试 🙂\n\n正文。\n";
        let (temp, root, rec_dir, doc_id, mut rt) =
            boot_after_delay_workbench(&[("media.md", initial)], "media.md", true);
        let ext_png = temp.path().join("hero.png");
        std::fs::write(&ext_png, TINY_PNG).expect("write png");

        rt.state
            .set_projection(pica_editor::ProjectionPolicy::LiveWysiwyg);
        rt.frame(1.0 / 60.0);
        assert!(
            rt.state.windows[crate::state::MAIN_WINDOW_KEY]
                .sub
                .dock
                .active()
                .expect("dock")
                .is_preview(&crate::dock::PaneTab::Document(doc_id))
        );

        rt.update(|s, tx| {
            crate::workbench_host::handle_editor_file_drop(
                s,
                crate::state::MAIN_WINDOW_KEY,
                std::slice::from_ref(&ext_png),
                tx,
            );
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        while rt.state.workspace.document(doc_id).expect("doc").text() == initial
            && Instant::now() < deadline
        {
            rt.frame(1.0 / 60.0);
            std::thread::sleep(Duration::from_millis(10));
        }

        let updated = rt
            .state
            .workspace
            .document(doc_id)
            .expect("doc")
            .text()
            .to_string();
        assert!(
            updated.contains("![](.pica-assets/images/"),
            "unexpected text: {updated}"
        );
        assert!(
            !rt.state.windows[crate::state::MAIN_WINDOW_KEY]
                .sub
                .dock
                .active()
                .expect("dock")
                .is_preview(&crate::dock::PaneTab::Document(doc_id)),
            "media import mutation must promote preview tab to permanent"
        );
        assert_autosave_and_recovery_flush(&mut rt, &root, &rec_dir, "media.md", doc_id, &updated);
    }

    #[test]
    fn issue_445_live_image_width_resize_triggers_autosave_and_recovery() {
        let initial = "![示意图](pic.png)\n";
        let (_temp, root, rec_dir, doc_id, mut rt) =
            boot_after_delay_workbench(&[("img.md", initial)], "img.md", true);
        rt.state
            .set_projection(pica_editor::ProjectionPolicy::LiveWysiwyg);
        rt.frame(1.0 / 60.0);
        let pane_id = rt.state.windows[crate::state::MAIN_WINDOW_KEY]
            .active_pane_id(doc_id)
            .expect("pane");
        let range = pica_buffer::BufferOffset::ZERO
            ..pica_buffer::BufferOffset::new(initial.trim_end().len());

        let changed = crate::view::commit_image_width_resize(
            &mut rt.state,
            crate::state::MAIN_WINDOW_KEY,
            doc_id,
            pane_id,
            range,
            Some(crate::rich_islands::ImageSizeSpec::Percent(50.0)),
        );
        assert!(changed);
        let expected = "![示意图|50%](pic.png)\n";
        assert_eq!(
            rt.state
                .workspace
                .document(doc_id)
                .expect("doc")
                .text()
                .to_string(),
            expected
        );
        assert!(
            !rt.state.windows[crate::state::MAIN_WINDOW_KEY]
                .sub
                .dock
                .active()
                .expect("dock")
                .is_preview(&crate::dock::PaneTab::Document(doc_id))
        );
        assert_autosave_and_recovery_flush(&mut rt, &root, &rec_dir, "img.md", doc_id, expected);

        // No-op resize on a clean saved doc must NOT schedule spurious autosave/recovery.
        let same_range = pica_buffer::BufferOffset::ZERO
            ..pica_buffer::BufferOffset::new(expected.trim_end().len());
        let noop = crate::view::commit_image_width_resize(
            &mut rt.state,
            crate::state::MAIN_WINDOW_KEY,
            doc_id,
            pane_id,
            same_range,
            Some(crate::rich_islands::ImageSizeSpec::Percent(50.0)),
        );
        assert!(!noop);
        assert!(
            !rt.state.windows[crate::state::MAIN_WINDOW_KEY]
                .sub
                .autosave
                .has_pending(doc_id)
        );
        assert!(
            !rt.state.windows[crate::state::MAIN_WINDOW_KEY]
                .sub
                .recovery
                .has_pending(doc_id)
        );
    }

    #[test]
    fn issue_445_local_history_restore_triggers_autosave_and_recovery() {
        let initial = "第二版内容 🙂\n";
        let snapshot_text = "第一版历史 🙂\n";
        let (_temp, root, rec_dir, doc_id, mut rt) =
            boot_after_delay_workbench(&[("hist.md", initial)], "hist.md", true);
        let snap_id = {
            let w = rt
                .state
                .windows
                .get_mut(crate::state::MAIN_WINDOW_KEY)
                .expect("win");
            w.sub
                .local_history
                .record(
                    "hist.md",
                    snapshot_text,
                    crate::local_history::HistoryReason::Saved,
                )
                .expect("record snapshot")
        };

        // 1. RestoreHunk from clean document triggers autosave, recovery, and preview promotion.
        rt.update(|s, tx| {
            crate::workbench_host::handle_history_action(
                s,
                crate::state::MAIN_WINDOW_KEY,
                crate::local_history::HistoryAction::RestoreHunk {
                    live_range: 0..initial.len(),
                    before: "局部恢复 🙂\n".to_owned(),
                },
                tx,
            );
        });
        assert_eq!(
            rt.state
                .workspace
                .document(doc_id)
                .expect("doc")
                .text()
                .to_string(),
            "局部恢复 🙂\n"
        );
        assert!(
            !rt.state.windows[crate::state::MAIN_WINDOW_KEY]
                .sub
                .dock
                .active()
                .expect("dock")
                .is_preview(&crate::dock::PaneTab::Document(doc_id))
        );
        assert_autosave_and_recovery_flush(
            &mut rt,
            &root,
            &rec_dir,
            "hist.md",
            doc_id,
            "局部恢复 🙂\n",
        );

        // 2. RestoreFull from clean document also triggers autosave and recovery.
        rt.update(|s, tx| {
            crate::workbench_host::handle_history_action(
                s,
                crate::state::MAIN_WINDOW_KEY,
                crate::local_history::HistoryAction::RestoreFull(snap_id),
                tx,
            );
        });
        assert_eq!(
            rt.state
                .workspace
                .document(doc_id)
                .expect("doc")
                .text()
                .to_string(),
            snapshot_text
        );
        assert_autosave_and_recovery_flush(
            &mut rt,
            &root,
            &rec_dir,
            "hist.md",
            doc_id,
            snapshot_text,
        );
    }

    #[test]
    fn issue_445_editor_and_problems_panel_quickfixes_notify_open_docs_only() {
        let open_src = "| 名 🙂 | B |\n| --- | --- |\n| 值 |\n";
        let disk_src = "| 甲 | 乙 |\n| --- | --- |\n| 1 |\n";
        let (_temp, root, rec_dir, doc_id, mut rt) = boot_after_delay_workbench(
            &[("open.md", open_src), ("disk.md", disk_src)],
            "open.md",
            true,
        );
        rt.state
            .set_projection(pica_editor::ProjectionPolicy::LiveWysiwyg);
        rt.state
            .windows
            .get_mut(crate::state::MAIN_WINDOW_KEY)
            .expect("win")
            .sub
            .problems
            .notify_document_changed(Some(doc_id), &rt.state.workspace);
        rt.frame(1.0 / 60.0);

        // 1. Editor inline QuickFix notifies autosave & recovery.
        let pane_id = rt.state.windows[crate::state::MAIN_WINDOW_KEY]
            .active_pane_id(doc_id)
            .expect("pane");
        let fixed = crate::workbench_chrome::apply_editor_quickfix_popover(
            &mut rt.state,
            crate::state::MAIN_WINDOW_KEY,
            doc_id,
            pane_id,
            0,
            0,
        );
        assert!(matches!(fixed, Some(Ok(_))));
        let expected_open = "| 名 🙂 | B |\n| --- | --- |\n| 值 | |\n";
        assert_autosave_and_recovery_flush(
            &mut rt,
            &root,
            &rec_dir,
            "open.md",
            doc_id,
            expected_open,
        );

        // 2. Problems panel QuickFix on a closed disk-only file saves directly to disk
        //    WITHOUT scheduling open-doc autosave or recovery!
        {
            let ws = &rt.state.workspace;
            let w = rt
                .state
                .windows
                .get_mut(crate::state::MAIN_WINDOW_KEY)
                .expect("win");
            w.sub.problems.scan_workspace(ws);
        }
        let scan_deadline = Instant::now() + Duration::from_secs(5);
        while rt.state.windows[crate::state::MAIN_WINDOW_KEY]
            .sub
            .problems
            .workspace_report()
            .is_none()
            && Instant::now() < scan_deadline
        {
            rt.frame(1.0 / 60.0);
            std::thread::sleep(Duration::from_millis(10));
        }
        let disk_idx = rt.state.windows[crate::state::MAIN_WINDOW_KEY]
            .sub
            .problems
            .workspace_report()
            .expect("report")
            .files
            .iter()
            .position(|f| f.path.as_str() == "disk.md")
            .expect("disk.md in report");
        rt.update(|s, tx| {
            crate::workbench_host::dispatch_problems_command(
                s,
                crate::state::MAIN_WINDOW_KEY,
                crate::problems::ProblemsCommand::ApplyQuickFix {
                    file_index: disk_idx,
                    diagnostic_index: 0,
                    action_index: 0,
                },
                tx,
            );
        });
        assert_eq!(
            std::fs::read_to_string(root.join("disk.md")).expect("disk fixed"),
            "| 甲 | 乙 |\n| --- | --- |\n| 1 | |\n"
        );
        assert!(
            !rt.state.windows[crate::state::MAIN_WINDOW_KEY]
                .sub
                .autosave
                .has_any_pending(),
            "disk-only QuickFix must not schedule spurious open-doc autosave"
        );
        assert!(
            !rt.state.windows[crate::state::MAIN_WINDOW_KEY]
                .sub
                .recovery
                .has_any_pending(),
            "disk-only QuickFix must not schedule spurious open-doc recovery"
        );

        // 3. Problems panel QuickFix on an OPEN clean document DOES schedule autosave & recovery.
        let open_broken = "| A | B |\n| --- | --- |\n| 1 |\n";
        let (_t2, root2, rec_dir2, doc_id2, mut rt2) =
            boot_after_delay_workbench(&[("open2.md", open_broken)], "open2.md", true);
        {
            let ws = &rt2.state.workspace;
            let w = rt2
                .state
                .windows
                .get_mut(crate::state::MAIN_WINDOW_KEY)
                .expect("win");
            w.sub.problems.scan_workspace(ws);
        }
        let scan_deadline = Instant::now() + Duration::from_secs(5);
        while rt2.state.windows[crate::state::MAIN_WINDOW_KEY]
            .sub
            .problems
            .workspace_report()
            .is_none()
            && Instant::now() < scan_deadline
        {
            rt2.frame(1.0 / 60.0);
            std::thread::sleep(Duration::from_millis(10));
        }
        let open2_idx = rt2.state.windows[crate::state::MAIN_WINDOW_KEY]
            .sub
            .problems
            .workspace_report()
            .expect("report")
            .files
            .iter()
            .position(|f| f.path.as_str() == "open2.md")
            .expect("open2.md in report");
        rt2.update(|s, tx| {
            crate::workbench_host::dispatch_problems_command(
                s,
                crate::state::MAIN_WINDOW_KEY,
                crate::problems::ProblemsCommand::ApplyQuickFix {
                    file_index: open2_idx,
                    diagnostic_index: 0,
                    action_index: 0,
                },
                tx,
            );
        });
        assert_autosave_and_recovery_flush(
            &mut rt2,
            &root2,
            &rec_dir2,
            "open2.md",
            doc_id2,
            "| A | B |\n| --- | --- |\n| 1 | |\n",
        );
    }

    #[test]
    fn issue_445_feishu_apply_pulled_text_triggers_autosave_recovery_and_skips_noop() {
        let initial = "# 本地草稿\n";
        let pulled = "# 飞书同步内容 🙂\n";
        let (_temp, root, rec_dir, doc_id, mut rt) =
            boot_after_delay_workbench(&[("feishu.md", initial)], "feishu.md", true);

        // No-op ApplyPulledText on clean doc with identical text must not schedule autosave/recovery.
        rt.update(|s, tx| {
            crate::workbench_host::dispatch_feishu_action(
                s,
                crate::state::MAIN_WINDOW_KEY,
                crate::feishu_panel::FeishuHostAction::ApplyPulledText {
                    path: "feishu.md".to_owned(),
                    text: initial.to_owned(),
                },
                tx,
            );
        });
        assert!(
            !rt.state.windows[crate::state::MAIN_WINDOW_KEY]
                .sub
                .autosave
                .has_pending(doc_id)
        );
        assert!(
            !rt.state.windows[crate::state::MAIN_WINDOW_KEY]
                .sub
                .recovery
                .has_pending(doc_id)
        );

        // Actual pulled text mutation triggers autosave, recovery, and preview tab promotion.
        rt.update(|s, tx| {
            crate::workbench_host::dispatch_feishu_action(
                s,
                crate::state::MAIN_WINDOW_KEY,
                crate::feishu_panel::FeishuHostAction::ApplyPulledText {
                    path: "feishu.md".to_owned(),
                    text: pulled.to_owned(),
                },
                tx,
            );
        });
        assert!(
            !rt.state.windows[crate::state::MAIN_WINDOW_KEY]
                .sub
                .dock
                .active()
                .expect("dock")
                .is_preview(&crate::dock::PaneTab::Document(doc_id))
        );
        assert_autosave_and_recovery_flush(&mut rt, &root, &rec_dir, "feishu.md", doc_id, pulled);
    }

    #[test]
    fn keyboard_and_command_palette_save_are_non_blocking_under_slow_disk_and_history() {
        let dir = tempfile::tempdir().expect("dir");
        let ws_dir = dir.path().join("ws");
        let hist_dir = dir.path().join("hist");
        std::fs::create_dir(&ws_dir).expect("mkdir");
        std::fs::write(ws_dir.join("note.md"), "initial\n").expect("write");

        let mut state = crate::state::WorkbenchState::open_for_tests(&ws_dir).expect("open");
        let doc_id = state.open_markdown("note.md").expect("open doc");
        // Replace with disk-backed LocalHistoryStore + controlled 150ms delays on both
        // disk SaveFlow and history worker to prove UI handlers & poll never block.
        let hist = crate::local_history::LocalHistoryStore::new_with_cache_dir(hist_dir, None);
        hist.stats()
            .write_delay_ms
            .store(150, std::sync::atomic::Ordering::Relaxed);
        let win = state
            .windows
            .get_mut(crate::state::MAIN_WINDOW_KEY)
            .expect("main window");
        win.sub.local_history = hist;
        win.sub.save_flow.set_write_delay_ms(150);

        // 1. Editor keyboard Cmd/Ctrl+S returns immediately while disk write is in flight.
        assert!(state.insert_text("kbd "));
        let mut tx = rune::Tx::default();
        let save_key = rune::KeyEvent {
            key: rune::Key::Command('s'),
            mods: rune::Mods::default(),
        };
        let t_kbd = Instant::now();
        assert!(crate::input::key(&mut state, &save_key, &mut tx));
        let kbd_elapsed = t_kbd.elapsed();
        assert!(
            kbd_elapsed < Duration::from_millis(50),
            "Cmd/Ctrl+S must return immediately without blocking on slow disk: {kbd_elapsed:?}"
        );
        assert!(
            state.windows[crate::state::MAIN_WINDOW_KEY]
                .sub
                .save_flow
                .is_saving(doc_id),
            "Cmd/Ctrl+S must run through non-blocking SaveFlow"
        );

        // Wait for background disk save to finish, then verify poll_all completion callback
        // itself returns immediately without blocking on the 150ms history worker delay!
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut completion_dt = None;
        while Instant::now() < deadline {
            let t_poll = Instant::now();
            crate::workbench_host::poll_all(
                &mut state,
                crate::state::MAIN_WINDOW_KEY,
                0.0,
                &mut tx,
            );
            let dt = t_poll.elapsed();
            if !state.windows[crate::state::MAIN_WINDOW_KEY]
                .sub
                .save_flow
                .is_saving(doc_id)
            {
                completion_dt = Some(dt);
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let completion_dt = completion_dt.expect("async keyboard save must complete");
        assert!(
            completion_dt < Duration::from_millis(50),
            "save completion callback must NOT block on history serialization/disk write: {completion_dt:?}"
        );
        assert_eq!(
            std::fs::read_to_string(ws_dir.join("note.md")).expect("read"),
            "kbd initial\n"
        );
        assert_eq!(state.status(), Some("Saved note.md"));

        // 2. Command Palette Save also returns immediately via SaveFlow.
        assert!(state.insert_text("pal "));
        let t_pal = Instant::now();
        assert_eq!(
            crate::commands::execute(&mut state, &mut tx, crate::commands::CommandId::Save),
            None
        );
        let pal_elapsed = t_pal.elapsed();
        assert!(
            pal_elapsed < Duration::from_millis(50),
            "Command Palette Save must return immediately without blocking on slow disk: {pal_elapsed:?}"
        );
        assert!(
            state.windows[crate::state::MAIN_WINDOW_KEY]
                .sub
                .save_flow
                .is_saving(doc_id),
            "Command Palette Save must run through non-blocking SaveFlow"
        );

        let deadline2 = Instant::now() + Duration::from_secs(5);
        while state.windows[crate::state::MAIN_WINDOW_KEY]
            .sub
            .save_flow
            .is_saving(doc_id)
            && Instant::now() < deadline2
        {
            crate::workbench_host::poll_all(
                &mut state,
                crate::state::MAIN_WINDOW_KEY,
                0.0,
                &mut tx,
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            std::fs::read_to_string(ws_dir.join("note.md")).expect("read"),
            "kbd pal initial\n"
        );

        // Flush background FIFO history worker and confirm both saved versions persisted in order.
        state
            .windows
            .get_mut(crate::state::MAIN_WINDOW_KEY)
            .expect("main")
            .sub
            .local_history
            .flush_for_test();
        let snaps = state.windows[crate::state::MAIN_WINDOW_KEY]
            .sub
            .local_history
            .snapshots("note.md");
        assert_eq!(snaps.len(), 2);
        assert_eq!(snaps[0].content, "kbd pal initial\n");
        assert_eq!(snaps[1].content, "kbd initial\n");

        // 3. Revision superseded semantics: editing while a save is in flight produces
        //    SaveOutcome::Superseded and keeps the document dirty.
        let gate = Arc::new(std::sync::Barrier::new(2));
        let win_mut = state
            .windows
            .get_mut(crate::state::MAIN_WINDOW_KEY)
            .expect("main");
        win_mut.sub.save_flow.set_write_delay_ms(0);
        win_mut
            .sub
            .save_flow
            .set_write_gate(Some(Arc::clone(&gate)));
        assert!(state.insert_text("revA "));
        crate::workbench_host::save_active_document_with_feedback(
            &mut state,
            crate::state::MAIN_WINDOW_KEY,
            &mut tx,
        );
        assert!(
            state.windows[crate::state::MAIN_WINDOW_KEY]
                .sub
                .save_flow
                .is_saving(doc_id)
        );
        // Mutate document while worker is paused at barrier.
        assert!(state.insert_text("revB "));
        gate.wait();
        state
            .windows
            .get_mut(crate::state::MAIN_WINDOW_KEY)
            .expect("main")
            .sub
            .save_flow
            .set_write_gate(None);
        let deadline3 = Instant::now() + Duration::from_secs(5);
        while state.windows[crate::state::MAIN_WINDOW_KEY]
            .sub
            .save_flow
            .is_saving(doc_id)
            && Instant::now() < deadline3
        {
            crate::workbench_host::poll_all(
                &mut state,
                crate::state::MAIN_WINDOW_KEY,
                0.0,
                &mut tx,
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(
            state.workspace.document(doc_id).expect("doc").is_dirty(),
            "superseded save must leave newer revision dirty"
        );
    }
}
