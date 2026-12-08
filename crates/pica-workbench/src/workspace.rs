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
use std::path::Path;

/// A window or pane that shares a workspace but owns its tabs and selections.
pub struct WorkspacePane {
    pub(crate) tabs: TabStrip<DocumentId>,
    pub(crate) panes: BTreeMap<DocumentId, PaneId>,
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
        let id = workspace.open_document(&path)?;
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

/// A process-local collection of canonical folder workspaces.
///
/// Opening the same folder through a symlink shares its sessions; unrelated
/// roots have independent documents. This does not coordinate other processes.
#[derive(Default)]
pub struct WorkspaceRegistry {
    sessions: BTreeMap<std::path::PathBuf, WorkspaceSession>,
}

impl WorkspaceRegistry {
    /// Opens or reuses the canonical workspace at `root`.
    ///
    /// # Errors
    /// Returns the same root/configuration errors as `WorkspaceSession::open`.
    pub fn open(&mut self, root: &Path) -> Result<&mut WorkspaceSession, WorkspaceError> {
        let workspace = WorkspaceSession::open(root, Default::default())?;
        let root = workspace.root().to_owned();
        if !self.sessions.contains_key(&root) {
            self.sessions.insert(root.clone(), workspace);
        }
        self.sessions
            .get_mut(&root)
            .ok_or(WorkspaceError::NotFound { path: root })
    }

    /// An already opened canonical root, without filesystem I/O.
    #[must_use]
    pub fn get(&self, root: &Path) -> Option<&WorkspaceSession> {
        self.sessions.get(root)
    }

    /// An already opened canonical root for editing operations.
    #[must_use]
    pub fn get_mut(&mut self, root: &Path) -> Option<&mut WorkspaceSession> {
        self.sessions.get_mut(root)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pica_buffer::{BufferOffset, TextEdit, Timestamp, Transaction};
    use std::fs;

    #[test]
    fn same_file_shares_text_history_and_dirty_state_but_not_pane_selection() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("note.md"), "hello🙂").unwrap();
        let mut workspace = WorkspaceSession::open(temp.path(), Default::default()).unwrap();
        let mut first = WorkspacePane::new();
        let mut second = WorkspacePane::new();
        let first_id = first.open_markdown(&mut workspace, "note.md").unwrap();
        let second_id = second.open_markdown(&mut workspace, "./note.md").unwrap();
        assert_eq!(first_id, second_id);
        assert_ne!(first.pane(first_id), second.pane(first_id));
        assert_eq!(workspace.document(first_id).unwrap().pane_ids().count(), 2);

        let pane = first.pane(first_id).unwrap();
        workspace
            .document_mut(first_id)
            .unwrap()
            .commit(
                Some(pane),
                &Transaction::new(vec![TextEdit::insert(BufferOffset::ZERO, "中文 ")]),
                None,
                Timestamp::from_millis(1),
            )
            .unwrap();
        assert_eq!(
            workspace.document(first_id).unwrap().text().to_string(),
            "中文 hello🙂"
        );
        assert!(workspace.document(first_id).unwrap().is_dirty());
        assert_eq!(second.tabs().active(), Some(first_id));
        let peer_selection = workspace
            .document(first_id)
            .unwrap()
            .pane(second.pane(first_id).unwrap())
            .unwrap()
            .selections()
            .clone();
        workspace
            .document_mut(first_id)
            .unwrap()
            .pane_mut(pane)
            .unwrap()
            .set_selections(pica_buffer::SelectionSet::single(
                pica_buffer::Selection::new(BufferOffset::ZERO, BufferOffset::new(3)),
            ));
        assert_ne!(
            workspace
                .document(first_id)
                .unwrap()
                .pane(first.pane(first_id).unwrap())
                .unwrap()
                .selections(),
            workspace
                .document(first_id)
                .unwrap()
                .pane(second.pane(first_id).unwrap())
                .unwrap()
                .selections()
        );

        assert_eq!(
            workspace
                .document(first_id)
                .unwrap()
                .pane(second.pane(first_id).unwrap())
                .unwrap()
                .selections(),
            &peer_selection
        );
        assert_eq!(workspace.document(first_id).unwrap().pane_ids().count(), 2);

        first.detach(&mut workspace, first_id);
        assert!(workspace.document(first_id).is_some());
        assert_eq!(workspace.document(first_id).unwrap().pane_ids().count(), 1);
        second.detach(&mut workspace, first_id);
        assert!(workspace.document(first_id).is_none());
    }

    #[test]
    fn closing_an_unknown_tab_does_not_detach_a_peer() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("note.md"), "original").unwrap();
        let mut workspace = WorkspaceSession::open(temp.path(), Default::default()).unwrap();
        let mut owner = WorkspacePane::new();
        let mut empty = WorkspacePane::new();
        let id = owner.open_markdown(&mut workspace, "note.md").unwrap();
        empty.detach(&mut workspace, id);
        assert_eq!(workspace.document(id).unwrap().pane_ids().count(), 1);
        owner.detach_all(&mut workspace);
        assert!(workspace.document(id).is_none());
    }
}
