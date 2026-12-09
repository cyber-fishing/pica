//! Non-blocking atomic save flow, autosave controller, crash-recovery draft
//! writer, session state restore/persistence, and `AppState` recents.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use pica_buffer::Revision;
use pica_settings::{
    AppState, AutoSaveMode, FilesSettings, MarkdownViewMode, PaneSession, PdfPosition, PdfZoom,
    RecentEntry, RecentKind, ResourcePosition, SessionState, SettingsError, TabSession,
    TextPosition, ViewPosition, WindowFrame, session_path,
};
use pica_workbench::session_cap::{MAX_RESTORED_TABS, tabs_to_restore};
use pica_workspace::{
    DocumentId, RecoveryDraft, RecoveryReport, RecoveryStore, SaveOutcome, SaveReceipt,
    WorkspaceError, WorkspacePath, WorkspaceSession,
};
use rune::Waker;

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
        }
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
        let _ = rune::task::spawn("pica-save-document", move || {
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
}

/// Debounced crash-recovery draft controller backed by [`RecoveryStore`].
pub(crate) struct RecoveryController {
    dir: Option<PathBuf>,
    store: Option<RecoveryStore>,
    pending: BTreeMap<DocumentId, Instant>,
    startup_report: Option<RecoveryReport>,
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
        }
    }

    /// Creates a recovery controller backed by `dir` and scans for existing drafts.
    #[must_use]
    pub(crate) fn open(dir: PathBuf) -> Self {
        let store = RecoveryStore::new(dir.clone());
        let report = store.scan().ok();
        Self {
            dir: Some(dir),
            store: Some(store),
            pending: BTreeMap::new(),
            startup_report: report,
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

    /// Flushes due recovery snapshots onto background workers.
    pub(crate) fn flush_due(&mut self, workspace: &WorkspaceSession, now: Instant) -> usize {
        let (Some(store), Some(dir)) = (&self.store, &self.dir) else {
            return 0;
        };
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
                let _ = store.discard(workspace.root(), &rel);
                continue;
            }
            let updated_at_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
            if let Ok(Some(draft)) = RecoveryDraft::capture(workspace, id, updated_at_ms) {
                let root = dir.clone();
                let _ = rune::task::spawn("pica-recovery-write", move || {
                    let _ = RecoveryStore::new(root).save(&draft);
                });
                flushed += 1;
            }
        }
        flushed
    }

    /// Discards the recovery draft for `path` after a clean save or user discard.
    pub(crate) fn discard(&mut self, workspace_root: &Path, path: &WorkspacePath) {
        if let Some(store) = &self.store {
            let _ = store.discard(workspace_root, path);
        }
        if let Some(report) = &mut self.startup_report {
            report
                .drafts
                .retain(|draft| draft.workspace != workspace_root || draft.path != *path);
        }
    }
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
        }
    }

    /// Loads per-workspace `SessionState` and global `AppState` for `workspace_root`.
    #[must_use]
    pub(crate) fn load_for_workspace(
        config_dir: &Path,
        workspace_root: &Path,
        suspended: bool,
    ) -> (Self, SessionState) {
        let session_file = session_path(config_dir, workspace_root);
        let state_file = config_dir.join("state.toml");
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
        };
        (controller, session)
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

    /// Persists `session` immediately.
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

    /// Records a recently opened file or workspace folder and persists `AppState`.
    pub(crate) fn record_recent(&mut self, path: PathBuf, kind: RecentKind) {
        self.app_state.push_recent(path, kind);
        self.save_app_state();
    }

    /// Forgets one entry from recent history.
    pub(crate) fn forget_recent(&mut self, path: &Path) {
        self.app_state.forget_recent(path);
        self.save_app_state();
    }

    /// Clears all recent history.
    pub(crate) fn clear_recents(&mut self) {
        self.app_state.clear_recents();
        self.save_app_state();
    }

    /// Recent entries list.
    #[must_use]
    pub(crate) fn recents(&self) -> &[RecentEntry] {
        self.app_state.recents()
    }

    /// Saves global `AppState` (window frame + recents).
    pub(crate) fn save_app_state(&self) {
        if let Some(path) = &self.state_file {
            let _ = self.app_state.save(path);
        }
    }

    /// Updates remembered window frame bounds in `AppState`.
    pub(crate) fn set_window_frame(&mut self, frame: WindowFrame) {
        self.app_state.window = Some(frame);
        self.save_app_state();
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
    live: bool,
) -> ViewPosition {
    ViewPosition::Text(TextPosition {
        anchor: anchor as u64,
        head: head as u64,
        scroll_offset: scroll_offset as u64,
        scroll_y,
        markdown_view: Some(if live {
            MarkdownViewMode::Live
        } else {
            MarkdownViewMode::Source
        }),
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
        assert!(!session_path(dir.path(), &root).exists());
    }
}
