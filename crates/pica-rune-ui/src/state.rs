//! Headless state for the read-only Rune workbench.

use std::error::Error;
use std::fmt;
use std::path::Path;

use pica_buffer::Revision;
use pica_workbench::TabStrip;
use pica_workspace::{
    DocumentId, WorkspaceConfig, WorkspaceError, WorkspacePath, WorkspaceSession,
};

/// A workspace operation that the Rune workbench could not complete.
#[derive(Debug)]
pub enum WorkbenchError {
    /// The workspace rejected or failed the operation.
    Workspace(WorkspaceError),
    /// The resolved workspace path does not name a Markdown document.
    NotMarkdown {
        /// The normalized workspace-relative path.
        path: WorkspacePath,
    },
}

impl fmt::Display for WorkbenchError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Workspace(error) => error.fmt(formatter),
            Self::NotMarkdown { path } => {
                write!(formatter, "not a Markdown document: {path}")
            }
        }
    }
}

impl Error for WorkbenchError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Workspace(error) => Some(error),
            Self::NotMarkdown { .. } => None,
        }
    }
}

impl From<WorkspaceError> for WorkbenchError {
    fn from(error: WorkspaceError) -> Self {
        Self::Workspace(error)
    }
}

/// The open workspace and its Markdown document tabs.
///
/// Document text remains owned by each workspace `DocumentSession`. Snapshots
/// returned by this type are derived for painting and are not editable state.
pub struct WorkbenchState {
    workspace: WorkspaceSession,
    tabs: TabStrip<DocumentId>,
}

impl WorkbenchState {
    /// Opens a workspace rooted at an existing directory.
    ///
    /// # Errors
    ///
    /// Returns an error when the workspace root or its configuration cannot be
    /// loaded.
    pub fn open(root: impl AsRef<Path>) -> Result<Self, WorkbenchError> {
        let workspace = WorkspaceSession::open(root.as_ref(), WorkspaceConfig::default())?;
        Ok(Self {
            workspace,
            tabs: TabStrip::new(),
        })
    }

    /// Opens and activates a Markdown document inside the workspace.
    ///
    /// Reopening an already open document activates its existing tab.
    ///
    /// # Errors
    ///
    /// Returns an error when the path escapes the workspace, is not Markdown,
    /// or cannot be opened as a document.
    pub fn open_markdown(&mut self, relative: &str) -> Result<DocumentId, WorkbenchError> {
        let path = self.workspace.resolve(relative)?;
        if !path.is_markdown() {
            return Err(WorkbenchError::NotMarkdown { path });
        }
        let id = self.workspace.open_document(&path)?;
        self.tabs.open(id);
        Ok(id)
    }

    /// Returns the open tabs in display order together with the active tab.
    #[must_use]
    pub fn tabs(&self) -> &TabStrip<DocumentId> {
        &self.tabs
    }

    /// Returns the active document, if any tab is open.
    #[must_use]
    pub fn active_document(&self) -> Option<DocumentId> {
        self.tabs.active()
    }

    /// Activates an open document, returning `false` for an unknown tab.
    pub fn activate(&mut self, id: DocumentId) -> bool {
        self.tabs.activate(id)
    }

    /// Closes a tab and returns the active document afterwards.
    ///
    /// Closing the active tab selects its right neighbour, or its left
    /// neighbour when there is no right neighbour. The workspace document is
    /// released only when its tab was actually removed.
    pub fn close(&mut self, id: DocumentId) -> Option<DocumentId> {
        let was_open = self.tabs.contains(id);
        let active = self.tabs.close(id);
        if was_open && !self.tabs.contains(id) {
            let _ = self.workspace.close_document(id);
        }
        active
    }

    /// Returns a document's normalized workspace-relative path.
    #[must_use]
    pub fn document_path(&self, id: DocumentId) -> Option<&WorkspacePath> {
        self.workspace.document_path(id)
    }

    /// Returns a read-only text snapshot of a document's current session.
    #[must_use]
    pub fn document_text(&self, id: DocumentId) -> Option<String> {
        self.workspace
            .document(id)
            .map(|document| document.text().to_string())
    }

    /// Returns a document session's current revision.
    #[must_use]
    pub fn document_revision(&self, id: DocumentId) -> Option<Revision> {
        self.workspace
            .document(id)
            .map(|document| document.revision())
    }

    /// Returns the underlying workspace for read-only test assertions.
    #[cfg(test)]
    #[must_use]
    pub fn workspace(&self) -> &WorkspaceSession {
        &self.workspace
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::*;

    fn workspace() -> (TempDir, WorkbenchState) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("workspace");
        fs::create_dir(&root).unwrap();
        let state = WorkbenchState::open(&root).unwrap();
        (temp, state)
    }

    fn write(temp: &TempDir, relative: &str, contents: &str) {
        let path = temp.path().join("workspace").join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, contents).unwrap();
    }

    #[test]
    fn opens_two_documents_and_preserves_cjk_emoji_and_crlf() {
        let (temp, mut state) = workspace();
        let first_text = "# 第一篇\r\n\r\n你好，Rune！🦀🙂\r\n";
        let second_text = "# Second\n\nNested 中文 🙂\n";
        write(&temp, "第一篇.md", first_text);
        write(&temp, "nested/second.markdown", second_text);

        let first = state.open_markdown("第一篇.md").unwrap();
        let second = state.open_markdown("nested/second.markdown").unwrap();

        assert_ne!(first, second);
        assert_eq!(state.tabs().tabs(), &[first, second]);
        assert_eq!(state.active_document(), Some(second));
        assert_eq!(state.document_text(first).as_deref(), Some(first_text));
        assert_eq!(state.document_text(second).as_deref(), Some(second_text));
        assert_eq!(
            state.document_path(first).map(WorkspacePath::as_str),
            Some("第一篇.md")
        );
        assert_eq!(
            state.document_path(second).map(WorkspacePath::as_str),
            Some("nested/second.markdown")
        );
        assert_eq!(
            state.document_revision(first),
            state
                .workspace()
                .document(first)
                .map(|document| document.revision())
        );
    }

    #[test]
    fn reopening_activates_without_duplicating_a_tab() {
        let (temp, mut state) = workspace();
        write(&temp, "first.md", "first");
        write(&temp, "second.md", "second");
        let first = state.open_markdown("first.md").unwrap();
        let second = state.open_markdown("second.md").unwrap();

        assert_eq!(state.open_markdown("./first.md").unwrap(), first);
        assert_eq!(state.tabs().tabs(), &[first, second]);
        assert_eq!(state.active_document(), Some(first));
        assert!(state.activate(second));
        assert_eq!(state.active_document(), Some(second));
    }

    #[test]
    fn close_selects_neighbours_and_releases_only_removed_documents() {
        let (temp, mut state) = workspace();
        write(&temp, "first.md", "first");
        write(&temp, "second.md", "second");
        write(&temp, "third.md", "third");
        let first = state.open_markdown("first.md").unwrap();
        let second = state.open_markdown("second.md").unwrap();
        let third = state.open_markdown("third.md").unwrap();

        assert!(state.activate(second));
        assert_eq!(state.close(second), Some(third));
        assert_eq!(state.tabs().tabs(), &[first, third]);
        assert!(state.workspace().document(first).is_some());
        assert!(state.workspace().document(second).is_none());
        assert!(state.workspace().document(third).is_some());

        assert_eq!(state.close(third), Some(first));
        assert_eq!(state.close(third), Some(first));
        assert!(state.workspace().document(first).is_some());
        assert_eq!(state.close(first), None);
        assert!(state.tabs().is_empty());
        assert!(state.workspace().document(first).is_none());
    }

    #[test]
    fn closing_a_non_active_tab_keeps_the_active_document() {
        let (temp, mut state) = workspace();
        write(&temp, "first.md", "first");
        write(&temp, "second.md", "second");
        let first = state.open_markdown("first.md").unwrap();
        let second = state.open_markdown("second.md").unwrap();

        assert_eq!(state.close(first), Some(second));
        assert_eq!(state.active_document(), Some(second));
        assert_eq!(state.tabs().tabs(), &[second]);
        assert!(state.workspace().document(first).is_none());
        assert!(state.workspace().document(second).is_some());
    }

    #[test]
    fn rejects_non_markdown_and_workspace_escape_without_opening_tabs() {
        let (temp, mut state) = workspace();
        write(&temp, "notes.txt", "plain text");
        fs::write(temp.path().join("outside.md"), "outside").unwrap();

        let error = state.open_markdown("notes.txt").unwrap_err();
        assert!(matches!(
            error,
            WorkbenchError::NotMarkdown { ref path } if path.as_str() == "notes.txt"
        ));
        assert_eq!(error.to_string(), "not a Markdown document: notes.txt");

        let error = state.open_markdown("../outside.md").unwrap_err();
        assert!(matches!(
            error,
            WorkbenchError::Workspace(WorkspaceError::OutsideWorkspace { .. })
        ));
        assert!(state.tabs().is_empty());
        assert_eq!(state.workspace().open_documents().count(), 0);
    }
}
