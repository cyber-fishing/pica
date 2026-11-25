//! The shared workspace entity the views read documents through.

use std::collections::HashMap;

use gpui::{Context, EventEmitter};
use pica_buffer::{Revision, SelectionSet};
use pica_editor::{DocumentSession, PaneId, PaneState};
use pica_markdown::DiagnosticSet;
use pica_mcp::{
    LiveMessage, McpError, McpServer, ProposalId, ProposalOutcome, ProposalPreview, ServerConfig,
};
use pica_workspace::{AsyncDiagnostics, DocumentId, WorkspacePath, WorkspaceSession};

/// What a [`WorkspaceModel`] announces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelEvent {
    /// The text of a document changed (commit, undo or redo, or any other
    /// mutation made through [`WorkspaceModel::update_document`]); every view
    /// of it must repaint.
    DocumentChanged(DocumentId),
    /// A background embedded-language/resource analysis changed the diagnostics
    /// shown for the unchanged revision. Empty-to-empty completions do not emit.
    DiagnosticsChanged(DocumentId),
    /// The set of Agent proposals waiting for human review changed.
    ReviewChanged,
}

/// A gpui entity owning the [`WorkspaceSession`].
///
/// The `Rope` inside the session stays the only copy of document text: views
/// read it through [`WorkspaceModel::document`] and never cache it.
pub struct WorkspaceModel {
    server: McpServer,
    local_diagnostics: HashMap<DocumentId, (Revision, DiagnosticSet)>,
    analysis: HashMap<DocumentId, AsyncDiagnostics>,
    analysis_pending: HashMap<DocumentId, pica_buffer::Revision>,
}

struct LiveSnapshot {
    documents: HashMap<DocumentId, (Revision, WorkspacePath)>,
    proposals: Vec<ProposalId>,
}

impl EventEmitter<ModelEvent> for WorkspaceModel {}

impl WorkspaceModel {
    /// Wraps an opened workspace.
    #[must_use]
    pub fn new(session: WorkspaceSession) -> Self {
        Self::with_server(McpServer::new(session, ServerConfig::default()))
    }

    /// Wraps an explicitly configured server. The desktop uses this to expose
    /// the exact same open documents to local users and Live-Attached agents.
    #[must_use]
    pub fn with_server(mut server: McpServer) -> Self {
        server.enable_live();
        Self {
            server,
            local_diagnostics: HashMap::new(),
            analysis: HashMap::new(),
            analysis_pending: HashMap::new(),
        }
    }

    /// The workspace, for file-tree style queries.
    #[must_use]
    pub fn session(&self) -> &WorkspaceSession {
        self.server.workspace()
    }

    /// The workspace for operations that open, close or save documents. Text
    /// changes must go through [`WorkspaceModel::update_document`] instead so
    /// views are told.
    pub fn session_mut(&mut self) -> &mut WorkspaceSession {
        self.server.workspace_mut()
    }

    /// An open document.
    #[must_use]
    pub fn document(&self, id: DocumentId) -> Option<&DocumentSession> {
        self.server.workspace().document(id)
    }

    /// The complete diagnostics of an open document. Embedded-language parsing
    /// and local resource checks run on the background executor; only a result
    /// for the still-current revision is merged. Until then, the previous
    /// revision's result is not shown as if it belonged to the current text.
    pub fn diagnostics(&mut self, id: DocumentId, cx: &mut Context<Self>) -> Option<DiagnosticSet> {
        let revision = self.server.workspace().document(id)?.revision();
        let local = if let Some((_, cached)) = self
            .local_diagnostics
            .get(&id)
            .filter(|(cached, _)| *cached == revision)
        {
            cached.clone()
        } else {
            let document = self.server.workspace().document(id)?;
            let local = self.server.workspace().diagnostics(document);
            self.local_diagnostics.insert(id, (revision, local.clone()));
            local
        };
        self.ensure_analysis(id, cx);
        let analysis = self
            .analysis
            .get(&id)
            .filter(|result| result.revision == revision);
        Some(
            local
                .iter()
                .cloned()
                .chain(
                    analysis
                        .into_iter()
                        .flat_map(|result| result.diagnostics.iter().cloned()),
                )
                .collect(),
        )
    }

    fn ensure_analysis(&mut self, id: DocumentId, cx: &mut Context<Self>) {
        let Some(snapshot) = self.server.workspace().analysis_snapshot(id) else {
            return;
        };
        let revision = snapshot.revision();
        if self.analysis_pending.get(&id) == Some(&revision)
            || self
                .analysis
                .get(&id)
                .is_some_and(|result| result.revision == revision)
        {
            return;
        }
        self.analysis_pending.insert(id, revision);
        cx.spawn(async move |this, cx| {
            let report = cx
                .background_executor()
                .spawn(async move { snapshot.check() })
                .await;
            this.update(cx, |model, cx| {
                if model.analysis_pending.get(&id) == Some(&revision) {
                    model.analysis_pending.remove(&id);
                }
                if model
                    .document(id)
                    .is_some_and(|doc| doc.revision() == report.revision)
                {
                    let changed = !report.diagnostics.is_empty()
                        || model
                            .analysis
                            .get(&id)
                            .is_some_and(|previous| !previous.diagnostics.is_empty());
                    model.analysis.insert(id, report);
                    if changed {
                        cx.emit(ModelEvent::DiagnosticsChanged(id));
                        cx.notify();
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    /// The shared MCP server and its proposal store. This is not exposed as an
    /// MCP method; accepting or rejecting remains a local human action.
    #[must_use]
    pub fn server(&self) -> &McpServer {
        &self.server
    }

    /// Handles one Live-Attached JSON-RPC message against the very session the
    /// editor displays, then announces every changed open document. The caller
    /// must be on the GPUI foreground thread; socket threads only carry bytes.
    /// This compatibility entry point uses one legacy client session.
    pub fn handle_live_message(&mut self, line: &str, cx: &mut Context<Self>) -> Option<String> {
        self.handle_live_session(0, line, cx)
    }

    /// Handles one message with independent per-client initialize/client-info
    /// state while sharing the exact workspace and review store.
    pub fn handle_live_session(
        &mut self,
        session: u64,
        line: &str,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let before = self.live_snapshot();
        let response = self.server.handle_live_message(session, line);
        self.broadcast_live(before, cx);
        response
    }

    /// Defers immutable, disk-scanning Live reads while preserving the same
    /// per-client lifecycle and broadcasting any foreground changes.
    pub fn defer_live_session(
        &mut self,
        session: u64,
        line: &str,
        cx: &mut Context<Self>,
    ) -> LiveMessage {
        let before = self.live_snapshot();
        let response = self.server.handle_live_message_deferred(session, line);
        self.broadcast_live(before, cx);
        response
    }

    /// Releases a disconnected client's lifecycle state without discarding any
    /// proposal that still awaits human review.
    pub fn end_live_session(&mut self, session: u64) {
        self.server.end_live_session(session);
    }

    /// Updates the Live-only active editor snapshot without touching text.
    pub fn set_live_editor(
        &mut self,
        document: DocumentId,
        selections: &SelectionSet,
        visible_lines: Option<std::ops::Range<u64>>,
    ) {
        self.server
            .set_live_editor(document, selections, visible_lines);
    }

    /// Clears the Live-only active editor snapshot.
    pub fn clear_live_editor(&mut self) {
        self.server.clear_live_editor();
    }

    /// Takes a validated navigation effect for the workbench to execute.
    pub fn take_reveal(&mut self) -> Option<pica_mcp::RevealRequest> {
        self.server.take_reveal()
    }

    /// Non-mutating, bounded previews for the human review UI.
    pub fn review_previews(&mut self) -> Vec<ProposalPreview> {
        self.server.review_previews()
    }

    /// Accepts one proposal through the server's revision/disk gate and then
    /// invalidates all affected editor panes. A post-commit save error remains
    /// a successful, dirty in-memory edit and is returned in the outcome.
    ///
    /// # Errors
    ///
    /// Returns the existing proposal/revision/disk failures without weakening
    /// the human-only review boundary.
    pub fn accept_proposal(
        &mut self,
        id: ProposalId,
        cx: &mut Context<Self>,
    ) -> Result<ProposalOutcome, McpError> {
        let before = self.live_snapshot();
        let result = self.server.accept_proposal(id);
        self.broadcast_live(before, cx);
        result
    }

    /// Rejects and removes a proposal without changing document text.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::ProposalNotFound`] when it was already resolved.
    pub fn reject_proposal(
        &mut self,
        id: ProposalId,
        cx: &mut Context<Self>,
    ) -> Result<(), McpError> {
        let before = self.live_snapshot();
        let result = self.server.reject_proposal(id);
        self.broadcast_live(before, cx);
        result
    }

    fn live_snapshot(&self) -> LiveSnapshot {
        let documents = self
            .server
            .workspace()
            .open_documents()
            .filter_map(|(id, path)| {
                self.server
                    .workspace()
                    .document(id)
                    .map(|document| (id, (document.revision(), path.clone())))
            })
            .collect();
        let proposals = self
            .server
            .proposals()
            .map(|proposal| proposal.id)
            .collect();
        LiveSnapshot {
            documents,
            proposals,
        }
    }

    fn broadcast_live(&mut self, before: LiveSnapshot, cx: &mut Context<Self>) {
        let after = self.live_snapshot();
        let mut changed = false;
        for (id, previous) in &before.documents {
            if after.documents.get(id) != Some(previous) {
                cx.emit(ModelEvent::DocumentChanged(*id));
                changed = true;
            }
        }
        for id in after.documents.keys() {
            if !before.documents.contains_key(id) {
                cx.emit(ModelEvent::DocumentChanged(*id));
                changed = true;
            }
        }
        if before.proposals != after.proposals {
            cx.emit(ModelEvent::ReviewChanged);
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }

    /// Restores a crash draft through the workspace recovery gate and announces
    /// the resulting dirty transaction to every attached pane.
    ///
    /// # Errors
    ///
    /// Returns recovery validation, disk-base or transaction failures. Nothing
    /// is saved automatically.
    pub fn restore_recovery(
        &mut self,
        store: &pica_workspace::RecoveryStore,
        draft: &pica_workspace::RecoveryDraft,
        cx: &mut Context<Self>,
    ) -> Result<DocumentId, pica_workspace::RecoveryError> {
        let id = store.restore(self.server.workspace_mut(), draft)?;
        cx.emit(ModelEvent::DocumentChanged(id));
        cx.notify();
        Ok(id)
    }

    /// Runs `edit` on an open document, then emits
    /// [`ModelEvent::DocumentChanged`] and notifies observers. Returns `None`
    /// (and emits nothing) when `id` is not open.
    pub fn update_document<R>(
        &mut self,
        id: DocumentId,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut DocumentSession) -> R,
    ) -> Option<R> {
        let result = edit(self.server.workspace_mut().document_mut(id)?);
        cx.emit(ModelEvent::DocumentChanged(id));
        cx.notify();
        Some(result)
    }

    /// Runs `edit` on one pane of a document without announcing anything:
    /// pane state (selections, scroll anchor, measured heights) belongs to its
    /// view, which repaints itself. `None` when the document or pane is gone.
    pub fn update_pane<R>(
        &mut self,
        id: DocumentId,
        pane: PaneId,
        edit: impl FnOnce(&mut PaneState) -> R,
    ) -> Option<R> {
        let state = self
            .server
            .workspace_mut()
            .document_mut(id)?
            .pane_mut(pane)?;
        Some(edit(state))
    }

    /// Runs `edit` on a document without announcing it, for view-side
    /// configuration that does not change text (attaching a pane, the height
    /// estimator).
    pub fn configure_document<R>(
        &mut self,
        id: DocumentId,
        edit: impl FnOnce(&mut DocumentSession) -> R,
    ) -> Option<R> {
        Some(edit(self.server.workspace_mut().document_mut(id)?))
    }
}
