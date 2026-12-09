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

    #[test]
    fn detach_pane_keeps_the_shared_document_open_until_the_caller_releases_it() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("note.md"), "hello🙂").unwrap();
        let mut workspace = WorkspaceSession::open(temp.path(), Default::default()).unwrap();
        let mut first = WorkspacePane::new();
        let mut second = WorkspacePane::new();
        let id = first.open_markdown(&mut workspace, "note.md").unwrap();
        assert_eq!(second.open_markdown(&mut workspace, "note.md").unwrap(), id);
        let first_pane = first.pane(id).unwrap();
        let second_pane = second.pane(id).unwrap();
        assert_ne!(first_pane, second_pane);

        // Two windows hold panes: this is not the last one, and detaching
        // releases only the caller's tab and pane.
        assert!(!WorkspacePane::is_last_pane(&workspace, id));
        first.detach_pane(&mut workspace, id);
        assert!(first.tabs().tabs().is_empty());
        assert!(first.tabs().active().is_none());
        assert_eq!(first.pane(id), None);
        assert_eq!(second.tabs().tabs(), &[id]);
        assert_eq!(second.pane(id), Some(second_pane));
        let document = workspace.document(id).unwrap();
        assert_eq!(document.pane_ids().collect::<Vec<_>>(), vec![second_pane]);
        assert!(document.pane(first_pane).is_none());
        assert_eq!(document.text().to_string(), "hello🙂");

        // The caller saw `is_last_pane` before detaching the last pane; the
        // detach itself must not release the document behind its back.
        assert!(WorkspacePane::is_last_pane(&workspace, id));
        second.detach_pane(&mut workspace, id);
        assert!(workspace.document(id).is_some());
        assert_eq!(workspace.document(id).unwrap().pane_ids().count(), 0);
        assert!(second.tabs().tabs().is_empty());
        assert!(second.tabs().active().is_none());
        assert!(!WorkspacePane::is_last_pane(&workspace, id));

        // The release condition is the caller's, and reopening after it loads
        // a fresh session under a new id rather than reviving the old one.
        drop(workspace.close_document(id));
        assert!(workspace.document(id).is_none());
        let reopened = first.open_markdown(&mut workspace, "note.md").unwrap();
        assert_ne!(reopened, id);
        assert_eq!(workspace.document(reopened).unwrap().pane_ids().count(), 1);
    }

    #[test]
    fn detach_pane_for_a_document_this_window_does_not_hold_changes_nothing() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("note.md"), "original").unwrap();
        fs::write(temp.path().join("other.md"), "other").unwrap();
        let mut workspace = WorkspaceSession::open(temp.path(), Default::default()).unwrap();
        let mut owner = WorkspacePane::new();
        let mut peer = WorkspacePane::new();
        let id = owner.open_markdown(&mut workspace, "note.md").unwrap();
        let owner_pane = owner.pane(id).unwrap();
        let other = peer.open_markdown(&mut workspace, "other.md").unwrap();

        peer.detach_pane(&mut workspace, id);
        assert_eq!(peer.tabs().tabs(), &[other]);
        assert_eq!(peer.tabs().active(), Some(other));
        assert_eq!(peer.pane(id), None);
        assert_eq!(owner.tabs().tabs(), &[id]);
        assert_eq!(owner.pane(id), Some(owner_pane));
        let document = workspace.document(id).unwrap();
        assert_eq!(document.pane_ids().collect::<Vec<_>>(), vec![owner_pane]);
        assert_eq!(workspace.document(other).unwrap().pane_ids().count(), 1);
    }

    #[test]
    fn detach_pane_after_an_external_release_cleans_local_state() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("note.md"), "original").unwrap();
        let mut workspace = WorkspaceSession::open(temp.path(), Default::default()).unwrap();
        let mut window = WorkspacePane::new();
        let id = window.open_markdown(&mut workspace, "note.md").unwrap();
        drop(workspace.close_document(id));
        assert!(workspace.document(id).is_none());

        window.detach_pane(&mut workspace, id);
        assert!(window.tabs().tabs().is_empty());
        assert!(window.tabs().active().is_none());
        assert_eq!(window.pane(id), None);
        assert!(workspace.document(id).is_none());
    }

    #[test]
    fn detach_all_releases_only_documents_no_other_window_shows() {
        let temp = tempfile::tempdir().unwrap();
        for (name, text) in [("a.md", "a"), ("b.md", "b"), ("c.md", "c")] {
            fs::write(temp.path().join(name), text).unwrap();
        }
        let mut workspace = WorkspaceSession::open(temp.path(), Default::default()).unwrap();
        let mut first = WorkspacePane::new();
        let mut second = WorkspacePane::new();
        let shared = first.open_markdown(&mut workspace, "a.md").unwrap();
        let exclusive = first.open_markdown(&mut workspace, "c.md").unwrap();
        assert_eq!(
            second.open_markdown(&mut workspace, "a.md").unwrap(),
            shared
        );
        let peer_only = second.open_markdown(&mut workspace, "b.md").unwrap();

        first.detach_all(&mut workspace);
        assert!(first.tabs().tabs().is_empty());
        assert_eq!(first.pane(shared), None);
        assert_eq!(first.pane(exclusive), None);
        assert!(workspace.document(exclusive).is_none());
        let document = workspace.document(shared).unwrap();
        assert_eq!(
            document.pane_ids().collect::<Vec<_>>(),
            vec![second.pane(shared).unwrap()]
        );
        assert_eq!(workspace.document(peer_only).unwrap().pane_ids().count(), 1);

        second.detach_all(&mut workspace);
        assert!(second.tabs().tabs().is_empty());
        assert!(workspace.document(shared).is_none());
        assert!(workspace.document(peer_only).is_none());
    }

    #[test]
    fn reopening_after_detach_attaches_a_fresh_pane_to_the_shared_session() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("note.md"), "original").unwrap();
        let mut workspace = WorkspaceSession::open(temp.path(), Default::default()).unwrap();
        let mut first = WorkspacePane::new();
        let mut second = WorkspacePane::new();
        let id = first.open_markdown(&mut workspace, "note.md").unwrap();
        assert_eq!(second.open_markdown(&mut workspace, "note.md").unwrap(), id);
        let peer_pane = second.pane(id).unwrap();
        let pane = first.pane(id).unwrap();

        first.detach_pane(&mut workspace, id);
        let reopened = first.open_markdown(&mut workspace, "note.md").unwrap();
        assert_eq!(reopened, id);
        let fresh = first.pane(reopened).unwrap();
        assert_ne!(fresh, pane);
        assert_eq!(
            workspace
                .document(id)
                .unwrap()
                .pane_ids()
                .collect::<Vec<_>>()
                .into_iter()
                .collect::<std::collections::BTreeSet<_>>(),
            [peer_pane, fresh].into_iter().collect()
        );
        assert_eq!(second.pane(id), Some(peer_pane));
        assert_eq!(first.tabs().tabs(), &[id]);
    }
}
