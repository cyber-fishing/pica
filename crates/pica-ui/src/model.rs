//! The shared workspace entity the views read documents through.

use gpui::{Context, EventEmitter};
use pica_editor::{DocumentSession, PaneId, PaneState};
use pica_workspace::{DocumentId, WorkspaceSession};

/// What a [`WorkspaceModel`] announces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelEvent {
    /// The text of a document changed (commit, undo or redo, or any other
    /// mutation made through [`WorkspaceModel::update_document`]); every view
    /// of it must repaint.
    DocumentChanged(DocumentId),
}

/// A gpui entity owning the [`WorkspaceSession`].
///
/// The `Rope` inside the session stays the only copy of document text: views
/// read it through [`WorkspaceModel::document`] and never cache it.
pub struct WorkspaceModel {
    session: WorkspaceSession,
}

impl EventEmitter<ModelEvent> for WorkspaceModel {}

impl WorkspaceModel {
    /// Wraps an opened workspace.
    #[must_use]
    pub fn new(session: WorkspaceSession) -> Self {
        Self { session }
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
