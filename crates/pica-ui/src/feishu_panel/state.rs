use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use pica_buffer::Revision;
use pica_lark::docx::{
    DocxPlan, DocxPull, DocxPush, FirstLink, ImportProgress, ImportedDoc, Keep, WriteOutcome,
};
use pica_lark::{
    CancelToken, ContentHash, LarkError, LocalSnapshot, RemoteKind, SyncGate, SyncRecord,
};
use pica_workspace::{DocumentId, MediaFiles, WorkspacePath, WorkspaceSession};
use rune::{TextEdit, Waker};

use crate::async_slot::{TaskSlot, WakerSlot};
use crate::diff_ui::{DiffLayoutMode, VirtualDiffState};

use super::helpers::{link_store, store_path};
use super::types::{CreateDestination, FeishuLinkStatus, FeishuModal, RemoteState, ReviewKind};

// ---------------------------------------------------------------------------
// 5. FeishuHostState (Modal + Background Jobs + Link Status Cache)
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
pub(super) struct SharedProgress(Arc<Mutex<Option<ImportProgress>>>);

impl SharedProgress {
    pub(super) fn publish(&self, progress: ImportProgress) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(progress);
    }

    pub(super) fn take(&self) -> Option<ImportProgress> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take()
    }
}

pub(super) struct ActiveJob {
    pub(super) cancel: CancelToken,
    pub(super) progress: SharedProgress,
}

pub(super) struct LinkedTarget {
    pub(super) record: SyncRecord,
    pub(super) path: WorkspacePath,
    pub(super) document: DocumentId,
    pub(super) local: LocalSnapshot,
    pub(super) files: MediaFiles,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PendingModalAction {
    SubmitUrl,
    ConfirmImport,
    FirstLinkChoice { keep_remote: bool },
    CreatePreview,
    ConfirmCreate,
    ConfirmReview,
    ApplyConflict(Option<Keep>),
}

pub(super) enum WorkerOutcome {
    Imported {
        imported: ImportedDoc,
        directory: Option<WorkspacePath>,
    },
    PreparedLink {
        link: FirstLink,
        path: WorkspacePath,
        document: DocumentId,
    },
    FetchedFirstLinkMedia {
        link: Arc<FirstLink>,
        path: WorkspacePath,
        document: DocumentId,
    },
    FetchedDiff {
        path: WorkspacePath,
        remote_title: String,
        local: String,
        remote: String,
    },
    PlannedSync {
        record: SyncRecord,
        path: WorkspacePath,
        document: DocumentId,
        plan: DocxPlan,
    },
    PreparedPush {
        push: DocxPush,
        base_content: String,
        path: WorkspacePath,
        document: DocumentId,
    },
    RecheckedPull {
        pull: Arc<DocxPull>,
        path: WorkspacePath,
        document: DocumentId,
    },
    WrittenDoc {
        outcome: WriteOutcome,
        path: WorkspacePath,
        document: DocumentId,
        done_key: &'static str,
    },
}

/// Manages active Feishu modal state, cancellable background `lark-cli` jobs,
/// and the per-workspace link status cache.
pub(crate) struct FeishuHostState {
    pub(super) store_root: Option<PathBuf>,
    pub(super) gate: Arc<SyncGate>,
    pub(super) modal: Option<FeishuModal>,
    pub(super) url_edit: TextEdit,
    pub(super) parent_edit: TextEdit,
    pub(super) diff_state: VirtualDiffState,
    pub(super) active_job: Option<ActiveJob>,
    pub(super) waker: WakerSlot,
    pub(super) job_task: TaskSlot<Result<WorkerOutcome, LarkError>>,
    pub(super) pending_action: Option<PendingModalAction>,
    pub(super) links: HashMap<WorkspacePath, ContentHash>,
    pub(super) links_task: TaskSlot<Vec<(String, ContentHash)>>,
    pub(super) remote_states: HashMap<WorkspacePath, RemoteState>,
    pub(super) local_cache: RefCell<Option<(DocumentId, Revision, bool)>>,
}

impl Default for FeishuHostState {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for FeishuHostState {
    fn drop(&mut self) {
        if let Some(job) = self.active_job.take() {
            job.cancel.cancel();
        }
    }
}

impl FeishuHostState {
    /// Creates an idle Feishu host using the user's private data store.
    #[must_use]
    pub(crate) fn new() -> Self {
        let waker = WakerSlot::new();
        Self {
            store_root: None,
            gate: Arc::new(SyncGate::new()),
            modal: None,
            url_edit: TextEdit::default(),
            parent_edit: TextEdit::default(),
            diff_state: VirtualDiffState::default(),
            active_job: None,
            job_task: TaskSlot::with_waker(waker.clone()),
            links_task: TaskSlot::with_waker(waker.clone()),
            waker,
            pending_action: None,
            links: HashMap::new(),
            remote_states: HashMap::new(),
            local_cache: RefCell::new(None),
        }
    }

    /// Creates a Feishu host backed by a custom private store root (for tests).
    #[must_use]
    pub(crate) fn with_store_root(root: impl Into<PathBuf>) -> Self {
        let mut host = Self::new();
        host.store_root = Some(root.into());
        host
    }

    /// Installs the Rune `Waker` so finished background jobs wake the UI loop.
    pub(crate) fn install_waker(&mut self, waker: Waker) {
        self.waker.install(waker);
    }

    /// Tears down modals, cancels running jobs, and clears cached link state
    /// when the `feishu` official plugin is disabled at runtime.
    pub(crate) fn disable_plugin(&mut self) {
        self.cancel_active_job();
        self.close_modal();
        self.links.clear();
        self.remote_states.clear();
        self.local_cache.replace(None);
    }

    /// Active modal dialog, if any.
    #[must_use]
    pub(crate) fn modal(&self) -> Option<&FeishuModal> {
        self.modal.as_ref()
    }

    /// Whether a background `lark-cli` job is currently running.
    #[must_use]
    pub(crate) fn is_busy(&self) -> bool {
        self.active_job.is_some()
    }

    /// Read-only access to the active [`VirtualDiffState`].
    #[must_use]
    pub(crate) fn diff_state(&self) -> &VirtualDiffState {
        &self.diff_state
    }

    /// Short URL / token input state for [`FeishuModal::UrlInput`].
    #[must_use]
    pub(crate) fn url_edit(&self) -> &TextEdit {
        &self.url_edit
    }

    /// Mutable short URL / token input state (never document storage).
    pub(crate) fn url_edit_mut(&mut self) -> &mut TextEdit {
        &mut self.url_edit
    }

    /// Short folder / Wiki parent input state for [`FeishuModal::Create`].
    #[must_use]
    pub(crate) fn parent_edit(&self) -> &TextEdit {
        &self.parent_edit
    }

    /// Mutable short folder / Wiki parent input state (never document storage).
    pub(crate) fn parent_edit_mut(&mut self) -> &mut TextEdit {
        &mut self.parent_edit
    }

    /// Closes the active modal, cancelling any running background job first.
    pub(crate) fn close_modal(&mut self) {
        if matches!(self.modal, Some(FeishuModal::Working { .. })) {
            self.cancel_active_job();
        }
        self.modal = None;
        self.pending_action = None;
        self.diff_state.set_files(Vec::new());
    }

    /// Requests cancellation of any in-flight `lark-cli` process.
    pub(crate) fn cancel_active_job(&mut self) {
        if let Some(job) = self.active_job.take() {
            job.cancel.cancel();
        }
        self.job_task.cancel();
        if matches!(self.modal, Some(FeishuModal::Working { .. })) {
            self.modal = None;
        }
    }

    /// Switches Unified vs Split layout on the active diff view.
    pub(crate) fn set_diff_mode(&mut self, mode: DiffLayoutMode) {
        self.diff_state.set_mode(mode);
    }

    /// Selects destination tab inside [`FeishuModal::Create`].
    pub(crate) fn set_create_destination(&mut self, destination: CreateDestination) {
        if let Some(FeishuModal::Create {
            destination: slot,
            error,
            ..
        }) = &mut self.modal
        {
            *slot = destination;
            *error = None;
        }
    }

    /// Returns from Step 2 (upload preview) to Step 1 (destination choice) in Create.
    pub(crate) fn back_to_create_destination(&mut self) {
        if let Some(FeishuModal::Create { upload, error, .. }) = &mut self.modal {
            *upload = None;
            *error = None;
        }
    }

    /// Toggles the fail-closed loss acknowledgment checkbox for a Push review.
    pub(crate) fn toggle_push_acknowledged(&mut self) {
        if let Some(FeishuModal::Review(ReviewKind::Push { acknowledged, .. })) = &mut self.modal {
            *acknowledged = !*acknowledged;
        }
    }

    /// Updates one conflict block's kept side inside [`FeishuModal::Conflict`].
    pub(crate) fn set_conflict_choice(&mut self, index: usize, keep: Keep) {
        if let Some(FeishuModal::Conflict(resolver)) = &mut self.modal {
            resolver.set_choice(index, keep);
        }
    }

    pub(super) fn queue_action(&mut self, action: PendingModalAction) {
        self.pending_action = Some(action);
    }

    /// Re-reads persisted Docx links for `workspace` on a background thread so
    /// startup `poll` never blocks on filesystem reads.
    pub(crate) fn reload_links_async(&mut self, workspace: &WorkspaceSession) {
        let store_root = self.store_root.clone();
        let ws_root = workspace.root().to_path_buf();
        self.links_task.spawn("pica-feishu-links", move || {
            let links_dir = store_path(store_root.as_deref()).join("links");
            if links_dir.is_dir() {
                let records = link_store(store_root.as_deref())
                    .and_then(|store| store.list())
                    .unwrap_or_default();
                let root = std::fs::canonicalize(&ws_root).unwrap_or(ws_root);
                records
                    .into_iter()
                    .filter(|rec| rec.remote_kind == RemoteKind::Docx && rec.workspace_root == root)
                    .filter_map(|rec| {
                        let rel = rec
                            .local_path
                            .strip_prefix(&root)
                            .ok()?
                            .to_str()?
                            .to_owned();
                        Some((rel, rec.base.content_hash))
                    })
                    .collect()
            } else {
                Vec::new()
            }
        });
    }

    /// Drains any completed background [`Self::reload_links_async`] result.
    pub(crate) fn poll_links(&mut self, workspace: &WorkspaceSession) -> bool {
        let Some(pairs) = self.links_task.poll() else {
            return false;
        };
        self.links = pairs
            .into_iter()
            .filter_map(|(rel, hash)| Some((workspace.resolve(&rel).ok()?, hash)))
            .collect();
        self.remote_states
            .retain(|path, _| self.links.contains_key(path));
        self.local_cache.replace(None);
        true
    }

    /// Re-reads persisted Docx links for `workspace` without creating an empty
    /// private store directory on first open.
    pub(crate) fn reload_links(&mut self, workspace: &WorkspaceSession) {
        let links_dir = store_path(self.store_root.as_deref()).join("links");
        let records = if links_dir.is_dir() {
            link_store(self.store_root.as_deref())
                .and_then(|store| store.list())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let root = std::fs::canonicalize(workspace.root()).unwrap_or_default();
        self.links = records
            .iter()
            .filter(|rec| rec.remote_kind == RemoteKind::Docx && rec.workspace_root == root)
            .filter_map(|rec| {
                let rel = rec.local_path.strip_prefix(&root).ok()?.to_str()?;
                Some((workspace.resolve(rel).ok()?, rec.base.content_hash.clone()))
            })
            .collect();
        self.remote_states
            .retain(|path, _| self.links.contains_key(path));
        self.local_cache.replace(None);
    }

    /// Records the remote state discovered during an explicit sync check.
    pub(crate) fn mark_remote_state(&mut self, path: &WorkspacePath, state: Option<RemoteState>) {
        match state {
            Some(remote) => {
                self.remote_states.insert(path.clone(), remote);
            }
            None => {
                self.remote_states.remove(path);
            }
        }
    }

    /// Computes the status-bar [`FeishuLinkStatus`] for `document`.
    #[must_use]
    pub(crate) fn link_status(
        &self,
        workspace: &WorkspaceSession,
        document: Option<DocumentId>,
    ) -> FeishuLinkStatus {
        let Some(doc_id) = document else {
            return FeishuLinkStatus::Unlinked;
        };
        let Some(path) = workspace.document_path(doc_id) else {
            return FeishuLinkStatus::Unlinked;
        };
        let Some(base_hash) = self.links.get(path) else {
            return FeishuLinkStatus::Unlinked;
        };
        if let Some(remote) = self.remote_states.get(path) {
            return match remote {
                RemoteState::Updated => FeishuLinkStatus::RemoteUpdated,
                RemoteState::Conflict => FeishuLinkStatus::Conflict,
            };
        }
        let Some(session) = workspace.document(doc_id) else {
            return FeishuLinkStatus::Synced;
        };
        let revision = session.revision();
        let cached = *self.local_cache.borrow();
        let changed = match cached {
            Some((id, at, changed)) if id == doc_id && at == revision => changed,
            _ => {
                let changed = ContentHash::from_rope(session.text()) != *base_hash;
                self.local_cache.replace(Some((doc_id, revision, changed)));
                changed
            }
        };
        if changed {
            FeishuLinkStatus::LocalChanges
        } else {
            FeishuLinkStatus::Synced
        }
    }
}
