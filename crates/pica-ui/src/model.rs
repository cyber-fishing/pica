//! The shared workspace entity the views read documents through.

use std::collections::HashMap;

use gpui::{Context, EventEmitter};
use pica_buffer::Revision;
use pica_editor::{DocumentSession, PaneId, PaneState};
use pica_markdown::DiagnosticSet;
use pica_workspace::{AsyncDiagnostics, DocumentId, WorkspaceSession};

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
}

/// A gpui entity owning the [`WorkspaceSession`].
///
/// The `Rope` inside the session stays the only copy of document text: views
/// read it through [`WorkspaceModel::document`] and never cache it.
pub struct WorkspaceModel {
    session: WorkspaceSession,
    local_diagnostics: HashMap<DocumentId, (Revision, DiagnosticSet)>,
    analysis: HashMap<DocumentId, AsyncDiagnostics>,
    analysis_pending: HashMap<DocumentId, pica_buffer::Revision>,
}

impl EventEmitter<ModelEvent> for WorkspaceModel {}

impl WorkspaceModel {
    /// Wraps an opened workspace.
    #[must_use]
    pub fn new(session: WorkspaceSession) -> Self {
        Self {
            session,
            local_diagnostics: HashMap::new(),
            analysis: HashMap::new(),
            analysis_pending: HashMap::new(),
        }
    }

    /// The workspace, for file-tree style queries.
    #[must_use]
    pub fn session(&self) -> &WorkspaceSession {
        &self.session
    }

    /// The workspace for operations that open, close or save documents. Text
    /// changes must go through [`WorkspaceModel::update_document`] instead so
    /// views are told.
    pub fn session_mut(&mut self) -> &mut WorkspaceSession {
        &mut self.session
    }

    /// An open document.
    #[must_use]
    pub fn document(&self, id: DocumentId) -> Option<&DocumentSession> {
        self.session.document(id)
    }

    /// The complete diagnostics of an open document. Embedded-language parsing
    /// and local resource checks run on the background executor; only a result
    /// for the still-current revision is merged. Until then, the previous
    /// revision's result is not shown as if it belonged to the current text.
    pub fn diagnostics(&mut self, id: DocumentId, cx: &mut Context<Self>) -> Option<DiagnosticSet> {
        let revision = self.session.document(id)?.revision();
        let local = if let Some((_, cached)) = self
            .local_diagnostics
            .get(&id)
            .filter(|(cached, _)| *cached == revision)
        {
            cached.clone()
        } else {
            let document = self.session.document(id)?;
            let local = self.session.diagnostics(document);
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
        let Some(snapshot) = self.session.analysis_snapshot(id) else {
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

    /// Runs `edit` on an open document, then emits
    /// [`ModelEvent::DocumentChanged`] and notifies observers. Returns `None`
    /// (and emits nothing) when `id` is not open.
    pub fn update_document<R>(
        &mut self,
        id: DocumentId,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut DocumentSession) -> R,
    ) -> Option<R> {
        let result = edit(self.session.document_mut(id)?);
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
        let state = self.session.document_mut(id)?.pane_mut(pane)?;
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
        Some(edit(self.session.document_mut(id)?))
    }
}
