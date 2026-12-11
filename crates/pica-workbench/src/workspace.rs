//! Shared workspace documents with independent per-window editing panes.
//!
//! This module owns no Rune/GPUI types, rendering, focus or clipboard state.
//! Window-local tab and selection state references the workspace's canonical
//! `DocumentSession`; a document is released only after its last pane detaches.

use pica_editor::{PaneId, ProjectionPolicy};
use pica_workspace::{DocumentId, WorkspaceError, WorkspacePath, WorkspaceSession};

use crate::TabStrip;
use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;

/// A window or pane that shares a workspace but owns its tabs and selections.
pub struct WorkspacePane {
    tabs: TabStrip<DocumentId>,
    panes: BTreeMap<DocumentId, PaneId>,
}

impl WorkspacePane {
    /// An empty window view over a workspace.
    #[must_use]
    pub fn new() -> Self {
        Self {
            tabs: TabStrip::new(),
            panes: BTreeMap::new(),
        }
    }

    /// Opens a Markdown file in this window, attaching a new independent pane.
    /// Reopening a path already present in this window activates its existing tab.
    ///
    /// # Errors
    /// Returns sandbox, file identity, I/O, decoding or Markdown-type errors.
    pub fn open_markdown(
        &mut self,
        workspace: &mut WorkspaceSession,
        relative: &str,
    ) -> Result<DocumentId, WorkspacePaneError> {
        let path = workspace.resolve(relative)?;
        if !path.is_markdown() {
            return Err(WorkspacePaneError::NotMarkdown { path });
        }
        self.open_resolved_document(workspace, &path)
            .map_err(WorkspacePaneError::Workspace)
    }

    /// Opens any UTF-8 text or source file in this window, attaching a new
    /// independent pane in [`ProjectionPolicy::RawSource`].
    /// Reopening a path already present in this window activates its existing tab.
    ///
    /// # Errors
    /// Returns sandbox, file identity, I/O or decoding errors.
    pub fn open_document(
        &mut self,
        workspace: &mut WorkspaceSession,
        relative: &str,
    ) -> Result<DocumentId, WorkspaceError> {
        let path = workspace.resolve(relative)?;
        self.open_resolved_document(workspace, &path)
    }

    /// Attaches a pane for an already-opened [`DocumentId`] (e.g. from [`WorkspaceSession::finish_open`]).
    ///
    /// # Errors
    /// Returns [`WorkspaceError::UnknownDocument`] when `id` is not registered in `workspace`.
    pub fn attach_open_document(
        &mut self,
        workspace: &mut WorkspaceSession,
        id: DocumentId,
    ) -> Result<DocumentId, WorkspaceError> {
        if self.panes.contains_key(&id) {
            self.tabs.open(id);
            return Ok(id);
        }
        let document = workspace
            .document_mut(id)
            .ok_or(WorkspaceError::UnknownDocument(id))?;
        let pane = document.attach_pane();
        if let Some(pane) = document.pane_mut(pane) {
            pane.set_projection(ProjectionPolicy::RawSource);
        }
        self.panes.insert(id, pane);
        self.tabs.open(id);
        Ok(id)
    }

    fn open_resolved_document(
        &mut self,
        workspace: &mut WorkspaceSession,
        path: &WorkspacePath,
    ) -> Result<DocumentId, WorkspaceError> {
        let id = workspace.open_document(path)?;
        self.attach_open_document(workspace, id)
    }

    /// Activates a document open in this window.
    pub fn activate(&mut self, id: DocumentId) -> bool {
        self.tabs.activate(id)
    }

    /// The ordered tabs and active tab of this window.
    #[must_use]
    pub fn tabs(&self) -> &TabStrip<DocumentId> {
        &self.tabs
    }

    /// The pane attached to a document in this window.
    #[must_use]
    pub fn pane(&self, id: DocumentId) -> Option<PaneId> {
        self.panes.get(&id).copied()
    }

    /// Rebinds `id` in this window to a surviving split pane's [`PaneId`].
    pub fn replace_pane_id(&mut self, id: DocumentId, pane: PaneId) {
        if self.panes.contains_key(&id) {
            self.panes.insert(id, pane);
        }
    }

    /// Detaches this window's pane for `id` without closing the shared document.
    /// The caller decides whether a dirty document may leave this window, and
    /// closes the document itself when [`Self::is_last_pane`] was `true` before
    /// the detach. A window that holds no pane for `id` changes nothing.
    pub fn detach_pane(&mut self, workspace: &mut WorkspaceSession, id: DocumentId) {
        self.tabs.close(id);
        if let Some(pane) = self.panes.remove(&id)
            && let Some(document) = workspace.document_mut(id)
        {
            document.detach_pane(pane);
        }
    }

    /// Whether `workspace` has exactly one attached pane for `id`, which is the
    /// registry's release condition once this window detaches its own pane.
    ///
    /// The count is document-wide: a caller may only treat `true` as "close the
    /// document after detaching" when it holds a pane for `id`. This is not a
    /// dirty check.
    #[must_use]
    pub fn is_last_pane(workspace: &WorkspaceSession, id: DocumentId) -> bool {
        workspace
            .document(id)
            .is_some_and(|document| document.pane_ids().count() == 1)
    }

    /// Closes this window's tab and pane, releasing the document only when no
    /// other window still has a pane attached. Dirty protection is a shell
    /// decision and is deliberately not hidden in this detach primitive.
    pub fn detach(&mut self, workspace: &mut WorkspaceSession, id: DocumentId) {
        self.tabs.close(id);
        let Some(pane) = self.panes.remove(&id) else {
            return;
        };
        if let Some(document) = workspace.document_mut(id) {
            document.detach_pane(pane);
            if document.pane_ids().next().is_none() {
                workspace.close_document(id);
            }
        }
    }

    /// Detaches every pane when a window goes away.
    pub fn detach_all(&mut self, workspace: &mut WorkspaceSession) {
        let documents = self.panes.keys().copied().collect::<Vec<_>>();
        for id in documents {
            self.detach(workspace, id);
        }
    }
}

impl Default for WorkspacePane {
    fn default() -> Self {
        Self::new()
    }
}

/// A requested window-local open cannot be completed.
#[derive(Debug)]
pub enum WorkspacePaneError {
    /// Workspace path, identity or file operation failure.
    Workspace(WorkspaceError),
    /// The normalized path is not a Markdown document.
    NotMarkdown {
        /// The workspace-relative path.
        path: WorkspacePath,
    },
}

impl fmt::Display for WorkspacePaneError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Workspace(error) => error.fmt(formatter),
            Self::NotMarkdown { path } => write!(formatter, "not a Markdown document: {path}"),
        }
    }
}

impl Error for WorkspacePaneError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Workspace(error) => Some(error),
            Self::NotMarkdown { .. } => None,
        }
    }
}

impl From<WorkspaceError> for WorkspacePaneError {
    fn from(error: WorkspaceError) -> Self {
        Self::Workspace(error)
    }
}

#[cfg(test)]
#[path = "workspace_tests.rs"]
mod tests;
