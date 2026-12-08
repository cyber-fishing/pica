//! Headless editing state for the Rune workbench.
//!
//! Pica's workspace, document sessions and panes own the text, history,
//! selections and composition ranges. Rune receives only derived snapshots;
//! its widgets are never a second editable document buffer.

use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;
use std::ops::Range;
use std::path::Path;

#[cfg(test)]
use pica_buffer::Revision;
use pica_buffer::{BufferOffset, Selection, SelectionSet, TextSource, Timestamp, Transaction};
use pica_editor::{
    Direction, DocumentSession, PaneId, PaneState, ProjectionPolicy, SessionError,
    ViewportProjection, caret_step, commands,
};
use pica_workbench::TabStrip;
use pica_workspace::{
    DocumentId, WorkspaceConfig, WorkspaceError, WorkspacePath, WorkspaceSession,
};

use crate::navigation::Navigation;

/// A workspace operation that the Rune workbench could not complete.
#[derive(Debug)]
pub enum WorkbenchError {
    /// The workspace rejected or failed the operation.
    Workspace(WorkspaceError),
    /// The document session rejected an edit or history operation.
    Session(SessionError),
    /// The resolved workspace path does not name a Markdown document.
    NotMarkdown {
        /// The normalized workspace-relative path.
        path: WorkspacePath,
    },
    /// Closing would discard unsaved edits.
    UnsavedChanges {
        /// The normalized workspace-relative path.
        path: WorkspacePath,
    },
}

impl fmt::Display for WorkbenchError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Workspace(error) => error.fmt(formatter),
            Self::Session(error) => error.fmt(formatter),
            Self::NotMarkdown { path } => {
                write!(formatter, "not a Markdown document: {path}")
            }
            Self::UnsavedChanges { path } => {
                write!(formatter, "save changes before closing: {path}")
            }
        }
    }
}

impl Error for WorkbenchError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Workspace(error) => Some(error),
            Self::Session(error) => Some(error),
            Self::NotMarkdown { .. } | Self::UnsavedChanges { .. } => None,
        }
    }
}

impl From<WorkspaceError> for WorkbenchError {
    fn from(error: WorkspaceError) -> Self {
        Self::Workspace(error)
    }
}

impl From<SessionError> for WorkbenchError {
    fn from(error: SessionError) -> Self {
        Self::Session(error)
    }
}

/// Ephemeral IME composition for one active pane.
struct Composition {
    document: DocumentId,
    pane: PaneId,
    text: String,
}

/// The open workspace and its Markdown document tabs.
///
/// Document text remains owned by each workspace `DocumentSession`. Snapshots
/// returned by this type are derived for painting and are not editable state.
pub struct WorkbenchState {
    workspace: WorkspaceSession,
    tabs: TabStrip<DocumentId>,
    panes: BTreeMap<DocumentId, PaneId>,
    navigation: Navigation,
    composition: Option<Composition>,
    status: Option<String>,
    next_timestamp: u64,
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
        let mut state = Self {
            workspace,
            tabs: TabStrip::new(),
            panes: BTreeMap::new(),
            navigation: Navigation::empty(),
            composition: None,
            status: None,
            next_timestamp: 0,
        };
        state.refresh_navigation()?;
        Ok(state)
    }

    /// Returns the Rune-native file navigation state.
    #[must_use]
    pub fn navigation(&self) -> &Navigation {
        &self.navigation
    }

    /// Returns the mutable path-filter state. It is chrome, not document text.
    pub fn navigation_mut(&mut self) -> &mut Navigation {
        &mut self.navigation
    }

    /// Refreshes the file listing while retaining the quick-open query.
    ///
    /// # Errors
    /// Returns a workspace listing failure and keeps the previous snapshot.
    pub fn refresh_navigation(&mut self) -> Result<(), WorkbenchError> {
        let files = self.workspace.markdown_files().inspect_err(|error| {
            self.status = Some(format!("could not list Markdown files: {error}"));
        })?;
        self.navigation.replace_files(files);
        Ok(())
    }

    /// Records a shell operation failure in the visible status area.
    pub fn report(&mut self, error: WorkbenchError) {
        self.status = Some(error.to_string());
    }

    /// Returns the underlying workspace for read-only file and document queries.
    #[cfg(test)]
    #[must_use]
    pub fn workspace(&self) -> &WorkspaceSession {
        &self.workspace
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
        if self.panes.contains_key(&id) {
            self.cancel_composition();
            self.tabs.open(id);
            self.status = None;
            return Ok(id);
        }
        let document = self
            .workspace
            .document_mut(id)
            .ok_or(WorkspaceError::UnknownDocument(id))?;
        let pane = document.attach_pane();
        if let Some(state) = document.pane_mut(pane) {
            state.set_projection(ProjectionPolicy::RawSource);
        }
        self.panes.insert(id, pane);
        self.cancel_composition();
        self.tabs.open(id);
        self.status = None;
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
    /// Any composition belongs to the previous pane and is cancelled.
    pub fn activate(&mut self, id: DocumentId) -> bool {
        let known = self.tabs.contains(id);
        if known && self.active_document() != Some(id) {
            self.cancel_composition();
        }
        self.tabs.activate(id)
    }

    /// Closes a tab and returns the active document afterwards.
    ///
    /// Closing the active tab selects its right neighbour, or its left
    /// neighbour when there is no right neighbour. A dirty document remains
    /// open and returns [`WorkbenchError::UnsavedChanges`]. Closing an unknown
    /// tab is an idempotent no-op.
    ///
    /// # Errors
    ///
    /// Returns an error when the document has unsaved changes.
    pub fn close(&mut self, id: DocumentId) -> Result<Option<DocumentId>, WorkbenchError> {
        if !self.tabs.contains(id) {
            return Ok(self.active_document());
        }
        if self.document_is_dirty(id).unwrap_or(false)
            && let Some(path) = self.document_path(id).cloned()
        {
            let error = WorkbenchError::UnsavedChanges { path };
            self.status = Some(error.to_string());
            return Err(error);
        }

        self.cancel_composition();
        let active = self.tabs.close(id);
        if let Some(pane) = self.panes.remove(&id)
            && let Some(document) = self.workspace.document_mut(id)
        {
            document.detach_pane(pane);
        }
        drop(self.workspace.close_document(id));
        debug_assert!(self.document_and_pane(id).is_none());
        self.status = None;
        Ok(active)
    }

    /// Returns a document's normalized workspace-relative path.
    #[must_use]
    pub fn document_path(&self, id: DocumentId) -> Option<&WorkspacePath> {
        self.workspace.document_path(id)
    }

    /// Returns a read-only text snapshot of a document's current session.
    #[cfg(test)]
    #[must_use]
    pub fn document_text(&self, id: DocumentId) -> Option<String> {
        self.workspace
            .document(id)
            .map(|document| document.text().to_string())
    }

    /// Returns a document session's current revision.
    #[cfg(test)]
    #[must_use]
    pub fn document_revision(&self, id: DocumentId) -> Option<Revision> {
        self.workspace
            .document(id)
            .map(|document| document.revision())
    }

    /// Returns whether a document differs from its last saved revision.
    #[must_use]
    pub fn document_is_dirty(&self, id: DocumentId) -> Option<bool> {
        self.workspace.document(id).map(DocumentSession::is_dirty)
    }

    /// Returns the active document's dirty state, or `false` with no active tab.
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.active_document()
            .and_then(|id| self.document_is_dirty(id))
            .unwrap_or(false)
    }

    /// Returns the revision at which a document was last saved.
    #[cfg(test)]
    #[must_use]
    pub fn document_saved_revision(&self, id: DocumentId) -> Option<Revision> {
        self.workspace
            .document(id)
            .map(DocumentSession::saved_revision)
    }

    /// Saves the active document atomically through the workspace.
    ///
    /// With no active document this is a successful no-op. A successful save
    /// clears the previous status; a failure remains visible in [`Self::status`].
    ///
    /// # Errors
    ///
    /// Returns the workspace error when the file cannot be saved.
    pub fn save_active(&mut self) -> Result<(), WorkbenchError> {
        let Some(id) = self.active_document() else {
            return Ok(());
        };
        if let Err(error) = self.workspace.save_document(id) {
            self.status = Some(format!("could not save {}: {error}", self.path_text(id)));
            return Err(error.into());
        }
        self.status = Some(format!("Saved {}", self.path_text(id)));
        Ok(())
    }

    /// Returns the last user-visible status or error message.
    #[must_use]
    pub fn status(&self) -> Option<&str> {
        self.status.as_deref()
    }

    /// Clears the current status or error message.
    #[cfg(test)]
    pub fn clear_status(&mut self) {
        self.status = None;
    }

    /// Inserts plain text at the active pane's selections.
    ///
    /// An empty string deletes the selections, which is the editing half of
    /// cut; clipboard ownership belongs to the Rune integration. Ordinary text
    /// entry cancels any composition. Returns `false` without an active pane,
    /// when no edit applies, or on a failed commit. Commit errors are also
    /// available from [`Self::status`].
    pub fn insert_text(&mut self, text: &str) -> bool {
        self.ime_cancel();
        self.edit(|document, pane| commands::insert_text(document, pane, text))
    }

    /// Applies Pica's Enter command to the active pane.
    pub fn enter(&mut self) -> bool {
        self.edit(commands::enter)
    }

    /// Applies Pica's structure-aware Backspace command to the active pane.
    pub fn backspace(&mut self) -> bool {
        self.edit(commands::backspace)
    }

    /// Applies Pica's forward Delete command to the active pane.
    pub fn delete_forward(&mut self) -> bool {
        self.edit(commands::delete_forward)
    }

    /// Undoes the active document's last undo step. `false` means no-op or failure.
    pub fn undo(&mut self) -> bool {
        self.ime_cancel();
        self.history(DocumentSession::undo)
    }

    /// Redoes the active document's last undone step. `false` means no-op or failure.
    pub fn redo(&mut self) -> bool {
        self.ime_cancel();
        self.history(DocumentSession::redo)
    }

    /// Moves the active pane's carets by one grapheme in the display projection.
    /// With `extend`, selection anchors remain fixed.
    pub fn move_caret(&mut self, direction: Direction, extend: bool) -> bool {
        let Some(id) = self.active_document() else {
            return false;
        };
        self.ime_cancel();
        let Some((document, pane)) = self.document_and_pane(id) else {
            return false;
        };
        let projection = ViewportProjection::new(
            document.text(),
            document.syntax(),
            pane.projection(),
            &pane
                .selections()
                .iter()
                .map(Selection::range)
                .collect::<Vec<_>>(),
            None,
        );
        let selections = pane.selections().clone();
        let mut moved = Vec::with_capacity(selections.selections().len());
        for selection in selections.iter() {
            let head = if !extend && !selection.is_empty() {
                match direction {
                    Direction::Left => selection.start(),
                    Direction::Right => selection.end(),
                }
            } else {
                caret_step(document.text(), &projection, selection.head, direction)
            };
            moved.push(if extend {
                Selection::new(selection.anchor, head)
            } else {
                Selection::caret(head)
            });
        }
        let primary = moved[selections.primary_index()];
        let others = moved
            .into_iter()
            .enumerate()
            .filter_map(|(index, selection)| {
                (index != selections.primary_index()).then_some(selection)
            });
        let moved = SelectionSet::new(primary, others);
        let changed = moved != selections;
        if changed && let Some(pane) = self.active_pane_mut(id) {
            pane.set_selections(moved);
        }
        changed
    }

    /// Selects the active document's full buffer.
    pub fn select_all(&mut self) -> bool {
        let Some(id) = self.active_document() else {
            return false;
        };
        if self.composition.is_some() {
            self.ime_cancel();
        }
        let Some(document) = self.workspace.document(id) else {
            return false;
        };
        self.select_buffer_range(BufferOffset::ZERO..document.text().end(), false)
    }

    /// Sets the active pane's selection in UTF-8 buffer coordinates.
    ///
    /// With `extend`, the current primary anchor is retained and `range.end`
    /// becomes the new head. Otherwise `range` is selected from start to end.
    /// Invalid UTF-8 boundaries or offsets are rejected without mutation.
    pub fn select_buffer_range(&mut self, range: Range<BufferOffset>, extend: bool) -> bool {
        let Some(id) = self.active_document() else {
            return false;
        };
        self.ime_cancel();
        let Some((document, pane)) = self.document_and_pane(id) else {
            return false;
        };
        let selection = if extend {
            Selection::new(pane.selections().primary().anchor, range.end)
        } else {
            Selection::new(range.start, range.end)
        };
        let selections = SelectionSet::single(selection);
        if selections.check(document.text()).is_err() {
            return false;
        }
        let changed = pane.selections() != &selections;
        if changed && let Some(pane) = self.active_pane_mut(id) {
            pane.set_selections(selections);
        }
        changed
    }

    /// Returns the concatenated non-empty selections of the active pane.
    #[must_use]
    pub fn selected_text(&self) -> Option<String> {
        let (document, pane) = self.document_and_pane(self.active_document()?)?;
        let mut selected = String::new();
        for selection in pane.selections().iter() {
            if !selection.is_empty() {
                selected.push_str(&document.text().slice(selection.range()));
            }
        }
        (!selected.is_empty()).then_some(selected)
    }

    /// Deletes the active selections. The caller owns the clipboard.
    pub fn cut_selection(&mut self) -> bool {
        self.insert_text("")
    }

    /// Switches the active pane's projection without changing its selections.
    /// Any transient composition is cancelled at this view boundary.
    pub fn set_projection(&mut self, policy: ProjectionPolicy) -> bool {
        let Some(id) = self.active_document() else {
            return false;
        };
        self.ime_cancel();
        let Some(pane) = self.active_pane_mut(id) else {
            return false;
        };
        let changed = pane.projection() != policy;
        pane.set_projection(policy);
        changed
    }

    /// Returns the active pane's display projection.
    #[must_use]
    pub fn projection(&self) -> Option<ProjectionPolicy> {
        self.document_and_pane(self.active_document()?)
            .map(|(_, pane)| pane.projection())
    }

    /// Updates ephemeral IME preedit without modifying the document's Rope.
    ///
    /// The marked range is the selection active when composition begins.
    /// While it is active Pica's structural commands are frozen. Empty preedit
    /// cancels the composition. Selection changes are also composition boundaries.
    pub fn ime_preedit(&mut self, text: String) {
        if text.is_empty() {
            self.ime_cancel();
            return;
        }
        let Some(id) = self.active_document() else {
            return;
        };
        let Some(&pane_id) = self.panes.get(&id) else {
            return;
        };
        let range = match &self.composition {
            Some(composition) if composition.document == id && composition.pane == pane_id => self
                .workspace
                .document(id)
                .and_then(|document| document.pane(pane_id))
                .and_then(PaneState::marked_range),
            _ => {
                self.cancel_composition();
                self.document_and_pane(id)
                    .map(|(_, pane)| pane.selections().primary().range())
            }
        };
        let Some(range) = range else {
            return;
        };
        if let Some(pane) = self.active_pane_mut(id) {
            pane.set_marked_range(Some(range));
        }
        self.composition = Some(Composition {
            document: id,
            pane: pane_id,
            text,
        });
    }

    /// Cancels ephemeral IME preedit without modifying document text.
    pub fn ime_cancel(&mut self) {
        self.cancel_composition();
    }

    /// Commits IME text exactly once through Pica's plain insert command.
    ///
    /// The preedit and marked range are cleared before the commit. Empty IME
    /// text deletes the range selected for composition, as the core command
    /// specifies; an empty caret-only commit is a no-op.
    pub fn ime_commit(&mut self, text: String) -> bool {
        self.ime_cancel();
        self.insert_text(&text)
    }

    /// Returns ephemeral IME composition text, or `None` when not composing.
    #[must_use]
    pub fn composition_text(&self) -> Option<&str> {
        self.composition
            .as_ref()
            .map(|composition| composition.text.as_str())
    }

    /// Returns the shared session and pane owned for a document tab.
    #[must_use]
    pub fn document_and_pane(&self, id: DocumentId) -> Option<(&DocumentSession, &PaneState)> {
        let document = self.workspace.document(id)?;
        let pane = document.pane(*self.panes.get(&id)?)?;
        Some((document, pane))
    }

    fn edit(
        &mut self,
        command: impl FnOnce(&DocumentSession, &PaneState) -> Option<Transaction>,
    ) -> bool {
        let Some(id) = self.active_document() else {
            return false;
        };
        let Some(&pane_id) = self.panes.get(&id) else {
            return false;
        };
        let timestamp = self.timestamp();
        let Some(document) = self.workspace.document_mut(id) else {
            self.record_session_error(SessionError::UnknownPane(pane_id));
            return false;
        };
        if document.pane(pane_id).is_none() {
            self.record_session_error(SessionError::UnknownPane(pane_id));
            return false;
        }
        let expected = document.revision();
        let Some(pane) = document.pane(pane_id) else {
            return false;
        };
        let Some(transaction) = command(document, pane) else {
            return false;
        };
        match document.commit(Some(pane_id), &transaction, Some(expected), timestamp) {
            Ok(_) => {
                self.status = None;
                true
            }
            Err(error) => {
                self.status = Some(format!("could not edit {}: {error}", self.path_text(id)));
                false
            }
        }
    }

    fn history(
        &mut self,
        operation: fn(
            &mut DocumentSession,
            Option<PaneId>,
        ) -> Result<Option<pica_editor::DocumentChange>, SessionError>,
    ) -> bool {
        let Some(id) = self.active_document() else {
            return false;
        };
        let Some(&pane) = self.panes.get(&id) else {
            return false;
        };
        let Some(document) = self.workspace.document_mut(id) else {
            self.record_session_error(SessionError::UnknownPane(pane));
            return false;
        };
        match operation(document, Some(pane)) {
            Ok(Some(_)) => {
                self.status = None;
                true
            }
            Ok(None) => false,
            Err(error) => {
                self.status = Some(error.to_string());
                false
            }
        }
    }

    fn active_pane_mut(&mut self, id: DocumentId) -> Option<&mut PaneState> {
        let pane = *self.panes.get(&id)?;
        self.workspace.document_mut(id)?.pane_mut(pane)
    }

    fn cancel_composition(&mut self) {
        let Some(composition) = self.composition.take() else {
            return;
        };
        if let Some(pane) = self
            .workspace
            .document_mut(composition.document)
            .and_then(|document| document.pane_mut(composition.pane))
        {
            pane.set_marked_range(None);
        }
    }

    fn timestamp(&mut self) -> Timestamp {
        let timestamp = Timestamp::from_millis(self.next_timestamp);
        self.next_timestamp = self.next_timestamp.checked_add(1).unwrap_or(1);
        timestamp
    }

    fn record_session_error(&mut self, error: SessionError) {
        self.status = Some(error.to_string());
    }

    fn path_text(&self, id: DocumentId) -> String {
        self.document_path(id)
            .map_or_else(|| "document".to_owned(), ToString::to_string)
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
        assert_eq!(state.close(second).unwrap(), Some(third));
        assert_eq!(state.tabs().tabs(), &[first, third]);
        assert!(state.workspace().document(first).is_some());
        assert!(state.workspace().document(second).is_none());
        assert!(state.workspace().document(third).is_some());

        assert_eq!(state.close(third).unwrap(), Some(first));
        assert_eq!(state.close(third).unwrap(), Some(first));
        assert!(state.workspace().document(first).is_some());
        assert_eq!(state.close(first).unwrap(), None);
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

        assert_eq!(state.close(first).unwrap(), Some(second));
        assert_eq!(state.active_document(), Some(second));
        assert_eq!(state.tabs().tabs(), &[second]);
        assert!(state.workspace().document(first).is_none());
        assert!(state.workspace().document(second).is_some());
    }

    #[test]
    fn insertion_enter_and_both_deletions_edit_the_real_session() {
        let (temp, mut state) = workspace();
        write(&temp, "note.md", "");
        let id = state.open_markdown("note.md").unwrap();
        assert_eq!(state.projection(), Some(ProjectionPolicy::RawSource));
        assert!(!state.insert_text(""));
        assert!(state.insert_text("a"));
        assert!(state.enter());
        assert!(state.insert_text("bc"));
        assert_eq!(state.document_text(id).as_deref(), Some("a\nbc"));
        assert!(state.backspace());
        assert_eq!(state.document_text(id).as_deref(), Some("a\nb"));
        assert!(state.move_caret(Direction::Left, false));
        assert!(state.delete_forward());
        assert_eq!(state.document_text(id).as_deref(), Some("a\n"));
        assert!(state.backspace());
        assert_eq!(state.document_text(id).as_deref(), Some("a"));
        assert!(!state.delete_forward());
        assert!(state.is_dirty());
        assert_ne!(state.document_revision(id), Some(Revision::default()));
    }

    #[test]
    fn cjk_and_emoji_move_and_select_by_grapheme() {
        let (temp, mut state) = workspace();
        write(
            &temp,
            "graphemes.md",
            "中👨\u{200d}👩\u{200d}👧\u{200d}👦e\u{301}🙂",
        );
        let id = state.open_markdown("graphemes.md").unwrap();
        let mut ends = Vec::new();
        for _ in 0..4 {
            assert!(state.move_caret(Direction::Right, true));
            let (_, pane) = state.document_and_pane(id).unwrap();
            ends.push(pane.selections().primary().head.get());
        }
        assert_eq!(ends, vec![3, 28, 31, 35]);
        assert_eq!(
            state.selected_text().as_deref(),
            Some("中👨\u{200d}👩\u{200d}👧\u{200d}👦e\u{301}🙂")
        );
        assert!(!state.move_caret(Direction::Right, true));
        assert!(state.move_caret(Direction::Left, false));
        assert_eq!(state.selected_text(), None);
        assert!(state.select_buffer_range(BufferOffset::new(28)..BufferOffset::new(35), false,));
        assert_eq!(state.selected_text().as_deref(), Some("e\u{301}🙂"));
        assert!(state.backspace());
        assert_eq!(
            state.document_text(id).as_deref(),
            Some("中👨\u{200d}👩\u{200d}👧\u{200d}👦")
        );
        assert!(!state.select_buffer_range(BufferOffset::new(1)..BufferOffset::new(2), false));
    }

    #[test]
    fn selection_and_cut_use_core_commands() {
        let (temp, mut state) = workspace();
        write(&temp, "cut.md", "你好🙂");
        let id = state.open_markdown("cut.md").unwrap();
        assert_eq!(state.selected_text(), None);
        assert!(!state.cut_selection());
        assert!(state.select_buffer_range(BufferOffset::new(3)..BufferOffset::new(10), false,));
        assert_eq!(state.selected_text().as_deref(), Some("好🙂"));
        assert!(state.cut_selection());
        assert_eq!(state.document_text(id).as_deref(), Some("你"));
        assert!(state.select_all());
        assert_eq!(state.selected_text().as_deref(), Some("你"));
        assert!(state.insert_text("完成"));
        assert_eq!(state.document_text(id).as_deref(), Some("完成"));
    }

    #[test]
    fn crlf_is_preserved_by_enter_and_atomic_save() {
        let (temp, mut state) = workspace();
        write(&temp, "windows.md", "前\r\n后\r\n");
        let id = state.open_markdown("windows.md").unwrap();
        assert!(state.move_caret(Direction::Right, false));
        assert!(state.enter());
        assert_eq!(state.document_text(id).as_deref(), Some("前\r\n\r\n后\r\n"));
        state.save_active().unwrap();
        assert!(!state.document_is_dirty(id).unwrap());
        assert_eq!(
            state.document_saved_revision(id),
            state.document_revision(id)
        );
        assert_eq!(
            fs::read_to_string(temp.path().join("workspace/windows.md")).unwrap(),
            "前\r\n\r\n后\r\n"
        );
        assert_eq!(state.status(), Some("Saved windows.md"));
        state.clear_status();
        assert_eq!(state.status(), None);
    }

    #[test]
    fn undo_and_redo_are_bound_to_the_active_session() {
        let (temp, mut state) = workspace();
        write(&temp, "history.md", "");
        let id = state.open_markdown("history.md").unwrap();
        assert!(!state.undo());
        assert!(state.insert_text("first"));
        assert!(state.undo());
        assert_eq!(state.document_text(id).as_deref(), Some(""));
        assert!(state.redo());
        assert_eq!(state.document_text(id).as_deref(), Some("first"));
        assert!(state.undo());
        assert!(state.redo());
        assert_eq!(state.document_text(id).as_deref(), Some("first"));
    }

    #[test]
    fn every_tab_has_an_independent_pane_selection_and_projection() {
        let (temp, mut state) = workspace();
        write(&temp, "first.md", "first🙂");
        write(&temp, "second.md", "second");
        let first = state.open_markdown("first.md").unwrap();
        assert!(state.select_all());
        assert!(state.set_projection(ProjectionPolicy::LiveWysiwyg));
        let second = state.open_markdown("second.md").unwrap();
        assert!(state.move_caret(Direction::Right, false));
        assert!(state.insert_text("S"));
        assert_eq!(state.document_text(second).as_deref(), Some("sSecond"));
        assert_eq!(state.document_text(first).as_deref(), Some("first🙂"));
        assert!(state.activate(first));
        assert_eq!(state.selected_text().as_deref(), Some("first🙂"));
        assert_eq!(state.projection(), Some(ProjectionPolicy::LiveWysiwyg));
        assert_eq!(
            state
                .workspace()
                .document(first)
                .unwrap()
                .pane_ids()
                .count(),
            1
        );
        assert_eq!(
            state
                .workspace()
                .document(second)
                .unwrap()
                .pane_ids()
                .count(),
            1
        );
        assert!(state.activate(second));
        assert_eq!(state.projection(), Some(ProjectionPolicy::RawSource));
        assert_eq!(state.selected_text(), None);
    }

    #[test]
    fn save_failure_preserves_dirty_text_and_reports_the_error() {
        let (temp, mut state) = workspace();
        write(&temp, "failure.md", "saved");
        let id = state.open_markdown("failure.md").unwrap();
        assert!(state.insert_text("draft"));
        fs::remove_file(temp.path().join("workspace/failure.md")).unwrap();
        let error = state.save_active().unwrap_err();
        assert!(matches!(
            error,
            WorkbenchError::Workspace(WorkspaceError::DiskChanged { .. })
        ));
        assert!(
            state
                .status()
                .is_some_and(|status| status.contains("could not save failure.md"))
        );
        assert!(state.is_dirty());
        assert_eq!(state.document_text(id).as_deref(), Some("draftsaved"));
        assert!(state.close(id).is_err());
    }

    #[test]
    fn dirty_close_is_refused_until_save() {
        let (temp, mut state) = workspace();
        write(&temp, "dirty.md", "saved");
        let id = state.open_markdown("dirty.md").unwrap();
        assert!(state.insert_text("draft"));
        let error = state.close(id).unwrap_err();
        assert!(matches!(
            error,
            WorkbenchError::UnsavedChanges { ref path } if path.as_str() == "dirty.md"
        ));
        assert_eq!(error.to_string(), "save changes before closing: dirty.md");
        assert_eq!(
            state.status(),
            Some("save changes before closing: dirty.md")
        );
        assert_eq!(state.active_document(), Some(id));
        assert_eq!(
            state.workspace().document(id).unwrap().pane_ids().count(),
            1
        );
        state.save_active().unwrap();
        assert_eq!(state.status(), Some("Saved dirty.md"));
        assert_eq!(state.close(id).unwrap(), None);
        assert!(state.workspace().document(id).is_none());
        assert!(state.panes.is_empty());
        assert_eq!(state.status(), None);
        state.save_active().unwrap();
        assert_eq!(state.status(), None);
    }

    #[test]
    fn ime_preedit_does_not_mutate_rope_and_commit_happens_once() {
        let (temp, mut state) = workspace();
        write(&temp, "ime.md", "你🙂");
        let id = state.open_markdown("ime.md").unwrap();
        let original = state.document_revision(id).unwrap();
        assert!(state.select_buffer_range(BufferOffset::new(3)..BufferOffset::new(7), false,));
        state.ime_preedit("好".to_owned());
        assert_eq!(state.composition_text(), Some("好"));
        assert_eq!(state.document_text(id).as_deref(), Some("你🙂"));
        assert_eq!(state.document_revision(id), Some(original));
        assert!(!state.is_dirty());
        let (_, pane) = state.document_and_pane(id).unwrap();
        assert_eq!(
            pane.marked_range(),
            Some(BufferOffset::new(3)..BufferOffset::new(7))
        );
        state.ime_preedit("好的".to_owned());
        assert_eq!(state.composition_text(), Some("好的"));
        assert_eq!(state.document_revision(id), Some(original));
        assert!(!state.enter());
        assert!(!state.backspace());
        assert!(!state.delete_forward());
        assert!(state.ime_commit("好🙂".to_owned()));
        assert_eq!(state.document_text(id).as_deref(), Some("你好🙂"));
        assert_eq!(state.composition_text(), None);
        assert_eq!(state.document_and_pane(id).unwrap().1.marked_range(), None);
        assert!(!state.ime_commit(String::new()));
        assert_eq!(state.document_text(id).as_deref(), Some("你好🙂"));
    }

    #[test]
    fn composition_is_isolated_and_cancelled_by_tab_changes_and_close() {
        let (temp, mut state) = workspace();
        write(&temp, "first.md", "first");
        write(&temp, "second.md", "second");
        let first = state.open_markdown("first.md").unwrap();
        let second = state.open_markdown("second.md").unwrap();
        assert!(state.activate(first));
        state.ime_preedit("一".to_owned());
        assert!(state.activate(second));
        assert_eq!(state.composition_text(), None);
        assert_eq!(
            state.document_and_pane(first).unwrap().1.marked_range(),
            None
        );
        assert_eq!(
            state.document_and_pane(second).unwrap().1.marked_range(),
            None
        );
        state.ime_preedit("二".to_owned());
        state.ime_preedit(String::new());
        assert_eq!(state.composition_text(), None);
        assert_eq!(
            state.document_and_pane(second).unwrap().1.marked_range(),
            None
        );
        assert_eq!(state.document_text(second).as_deref(), Some("second"));
        state.ime_preedit("三".to_owned());
        assert_eq!(state.close(second).unwrap(), Some(first));
        assert_eq!(state.composition_text(), None);
        assert_eq!(state.document_text(second), None);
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
