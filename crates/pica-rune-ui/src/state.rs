//! Headless editing state for the Rune workbench.
//!
//! Pica's workspace, document sessions and panes own the text, history,
//! selections and composition ranges. Rune receives only derived snapshots;
//! its widgets are never a second editable document buffer.

use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;
use std::ops::{Deref, DerefMut, Range};
use std::path::Path;

use pica_buffer::{
    BufferOffset, Revision, Selection, SelectionSet, TextSource, Timestamp, Transaction,
};
use pica_editor::{
    Direction, DocumentSession, PaneId, PaneState, ProjectionPolicy, SessionError,
    ViewportProjection, caret_step, commands,
};
use pica_workbench::{TabStrip, WorkspacePane, WorkspacePaneError};

pub(crate) const MAIN_WINDOW_KEY: &str = "main";
use pica_workspace::{
    DocumentId, WorkspaceConfig, WorkspaceError, WorkspacePath, WorkspaceSession,
};

use crate::commands::Palette;
use crate::find::{FindPanel, FindStep};
use crate::navigation::Navigation;
use crate::search_host::SearchHost;
use crate::workspace_search::OpenRequest;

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
    /// A host-side operation failed without a domain error.
    Host(String),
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
            Self::Host(message) => formatter.write_str(message),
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
            Self::NotMarkdown { .. } | Self::Host(_) | Self::UnsavedChanges { .. } => None,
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

/// UI-local state for one native window over the shared workspace.
pub(crate) struct WindowState {
    pub(crate) pane: WorkspacePane,
    pub(crate) navigation: Navigation,
    pub(crate) find: FindPanel,
    pub(crate) palette: Palette,
    pub(crate) vertical_goal: Option<crate::editor_motion::VerticalGoal>,
    /// The remembered visual column of consecutive Up/Down presses: the
    /// window-x coordinate the caret occupied when the column was captured,
    /// and the caret it belongs to (stale after any other caret move).
    pub(crate) visual_goal: Option<(f32, pica_buffer::BufferOffset)>,
    composition: Option<Composition>,
    pub(crate) status: Option<String>,
    pub(crate) notice: Option<String>,
    pub(crate) next_window: u64,
    /// Whether the workspace search section is visible in this window's sidebar.
    pub(crate) search_open: bool,
    /// This window's search/outline tasks and their background scheduling.
    pub(crate) search_host: SearchHost,
    /// This window's settings draft; the shared session holds at most one
    /// preview and this window's drop releases only its own.
    pub(crate) settings_panel: crate::settings::SettingsPanel,
    /// The drag anchor of an in-progress pointer selection: `Some` only
    /// between a primary press that hit a document leaf and the next press.
    /// The anchor itself lives in the pane's selection; this is the
    /// drag-active marker that keeps a drag starting on empty paper from
    /// extending a stale selection.
    pub(crate) pointer_anchor: Option<pica_buffer::BufferOffset>,
}

impl WindowState {
    fn new(
        workspace: &WorkspaceSession,
        key: &str,
        settings: crate::settings::SharedSettings,
    ) -> Result<Self, WorkbenchError> {
        Ok(Self {
            pane: WorkspacePane::new(),
            navigation: Navigation::new(workspace)?,
            find: FindPanel::new(),
            palette: Palette::default(),
            vertical_goal: None,
            visual_goal: None,
            composition: None,
            status: None,
            notice: None,
            next_window: 1,
            search_open: false,
            search_host: SearchHost::new(),
            settings_panel: crate::settings::SettingsPanel::new(key, settings),
            pointer_anchor: None,
        })
    }
}

/// The open workspace and its Markdown document tabs.
///
/// Document text remains owned by each workspace `DocumentSession`. Snapshots
/// returned by this type are derived for painting and are not editable state.
pub struct WorkbenchState {
    pub(crate) workspace: WorkspaceSession,
    pub(crate) windows: BTreeMap<String, WindowState>,
    next_timestamp: u64,
    /// The waker from `AppSpec::setup`, shared by every window's search host.
    /// `None` until startup installs it; workers then still report on the next
    /// frame, just not promptly.
    search_waker: Option<rune::Waker>,
    /// The one settings session shared by every window's panel. Only its
    /// `save` persists; previews apply in memory across all windows.
    settings: crate::settings::SharedSettings,
}

/// Read-only state selected by Rune's native window key.
pub(crate) struct WindowView<'a> {
    pub(crate) workspace: &'a WorkspaceSession,
    pub(crate) window: &'a WindowState,
}

/// A mutable window-local editing view over the one shared workspace.
pub(crate) struct WindowViewMut<'a> {
    pub(crate) workspace: &'a mut WorkspaceSession,
    pub(crate) window: &'a mut WindowState,
    next_timestamp: &'a mut u64,
}

/// Routes declarative Rune handlers to the window that emitted the event.
pub(crate) trait WindowHost: 'static {
    /// Returns the window selected by Rune, without rerouting unknown keys.
    fn view(&self, key: Option<&str>) -> Option<WindowView<'_>>;
    fn navigation_mut(&mut self, key: &str) -> Option<&mut Navigation>;
    fn find_mut(&mut self, key: &str) -> Option<&mut FindPanel>;
    fn palette_mut(&mut self, key: &str) -> Option<&mut Palette>;
    fn search_mut(&mut self, key: &str) -> Option<&mut crate::workspace_search::WorkspaceSearch>;
    fn settings_panel_mut(&mut self, key: &str) -> Option<&mut crate::settings::SettingsPanel>;
    fn command_effect(&mut self, effect: crate::commands::CommandEffect, tx: &mut rune::Tx);
    fn route<R>(
        &mut self,
        key: &str,
        operation: impl FnOnce(&mut WindowViewMut<'_>) -> R,
    ) -> Option<R>;

    fn event_key(tx: &rune::Tx) -> &str {
        tx.window_key().unwrap_or(MAIN_WINDOW_KEY)
    }
}

impl WindowHost for WorkbenchState {
    fn view(&self, key: Option<&str>) -> Option<WindowView<'_>> {
        let window = self.windows.get(key.unwrap_or(MAIN_WINDOW_KEY))?;
        Some(WindowView {
            workspace: &self.workspace,
            window,
        })
    }

    fn navigation_mut(&mut self, key: &str) -> Option<&mut Navigation> {
        Some(&mut self.windows.get_mut(key)?.navigation)
    }

    fn find_mut(&mut self, key: &str) -> Option<&mut FindPanel> {
        Some(&mut self.windows.get_mut(key)?.find)
    }

    fn palette_mut(&mut self, key: &str) -> Option<&mut Palette> {
        Some(&mut self.windows.get_mut(key)?.palette)
    }

    fn search_mut(&mut self, key: &str) -> Option<&mut crate::workspace_search::WorkspaceSearch> {
        Some(self.windows.get_mut(key)?.search_host.search_mut())
    }

    fn settings_panel_mut(&mut self, key: &str) -> Option<&mut crate::settings::SettingsPanel> {
        Some(&mut self.windows.get_mut(key)?.settings_panel)
    }

    fn command_effect(&mut self, effect: crate::commands::CommandEffect, tx: &mut rune::Tx) {
        use crate::commands::CommandEffect;

        let key = Self::event_key(tx).to_owned();
        match effect {
            CommandEffect::NewWindow => crate::window::open_workspace_window(self, tx),
            CommandEffect::Find => {
                self.route(&key, |window| window.window.find.open());
                tx.focus(crate::find::QUERY_KEY, false);
            }
            CommandEffect::Quit => {
                crate::window::request_workspace_quit(self, tx);
            }
            CommandEffect::WorkspaceSearch => {
                self.route(&key, |window| window.window.search_open = true);
                tx.focus(crate::workspace_search::SEARCH_FIELD_KEY, false);
            }
            CommandEffect::Settings => {
                self.route(&key, |window| {
                    window.window.settings_panel.set_open(true);
                });
            }
        }
    }

    fn route<R>(
        &mut self,
        key: &str,
        operation: impl FnOnce(&mut WindowViewMut<'_>) -> R,
    ) -> Option<R> {
        let window = self.windows.get_mut(key)?;
        Some(operation(&mut WindowViewMut {
            workspace: &mut self.workspace,
            window,
            next_timestamp: &mut self.next_timestamp,
        }))
    }
}

/// Common read-only queries used by both single and shared native windows.
pub(crate) trait WorkbenchRead {
    fn workspace(&self) -> &WorkspaceSession;
    fn window(&self) -> &WindowState;

    fn tabs(&self) -> &TabStrip<DocumentId> {
        self.window().pane.tabs()
    }
    fn active_document(&self) -> Option<DocumentId> {
        self.tabs().active()
    }
    fn document_path(&self, id: DocumentId) -> Option<&WorkspacePath> {
        self.workspace().document_path(id)
    }
    fn document_is_dirty(&self, id: DocumentId) -> Option<bool> {
        self.workspace().document(id).map(DocumentSession::is_dirty)
    }
    /// The live revision of an open document, for revision-freshness checks
    /// (outline tracking, search publication).
    fn document_revision(&self, id: DocumentId) -> Option<Revision> {
        self.workspace().document(id).map(DocumentSession::revision)
    }
    fn is_dirty(&self) -> bool {
        self.active_document()
            .and_then(|id| self.document_is_dirty(id))
            .unwrap_or(false)
    }
    fn document_and_pane(&self, id: DocumentId) -> Option<(&DocumentSession, &PaneState)> {
        let document = self.workspace().document(id)?;
        Some((document, document.pane(self.window().pane.pane(id)?)?))
    }
    fn projection(&self) -> Option<ProjectionPolicy> {
        self.document_and_pane(self.active_document()?)
            .map(|(_, pane)| pane.projection())
    }
    fn composition_text(&self) -> Option<&str> {
        self.window()
            .composition
            .as_ref()
            .map(|value| value.text.as_str())
    }
    fn status(&self) -> Option<&str> {
        self.window().status.as_deref()
    }
    #[cfg(test)]
    fn selected_text(&self) -> Option<String> {
        let (document, pane) = self.document_and_pane(self.active_document()?)?;
        let mut selected = String::new();
        for selection in pane.selections().iter() {
            if !selection.is_empty() {
                selected.push_str(&document.text().slice(selection.range()));
            }
        }
        (!selected.is_empty()).then_some(selected)
    }
    #[cfg(test)]
    fn document_text(&self, id: DocumentId) -> Option<String> {
        self.workspace()
            .document(id)
            .map(|document| document.text().to_string())
    }
    #[cfg(test)]
    fn document_saved_revision(&self, id: DocumentId) -> Option<Revision> {
        self.workspace()
            .document(id)
            .map(DocumentSession::saved_revision)
    }
    fn navigation(&self) -> &Navigation {
        &self.window().navigation
    }
}

impl WorkbenchRead for WindowView<'_> {
    fn workspace(&self) -> &WorkspaceSession {
        self.workspace
    }
    fn window(&self) -> &WindowState {
        self.window
    }
}

impl WorkbenchRead for WorkbenchState {
    fn workspace(&self) -> &WorkspaceSession {
        &self.workspace
    }
    fn window(&self) -> &WindowState {
        self.windows
            .get(MAIN_WINDOW_KEY)
            .unwrap_or_else(|| unreachable!("main window exists"))
    }
}

impl WorkbenchState {
    #[cfg(test)]
    pub(crate) fn route_open(
        &mut self,
        key: &str,
        relative: &str,
    ) -> Result<DocumentId, WorkbenchError> {
        self.route(key, |window| window.open_markdown(relative))
            .unwrap_or_else(|| {
                Err(WorkspaceError::InvalidPath {
                    path: relative.into(),
                    reason: "unknown Rune window",
                }
                .into())
            })
    }

    /// Opens a workspace rooted at an existing directory.
    ///
    /// # Errors
    ///
    /// Returns an error when the workspace root or its configuration cannot be
    /// loaded.
    pub fn open(root: impl AsRef<Path>) -> Result<Self, WorkbenchError> {
        Self::open_with_settings(root, crate::settings::user_settings())
    }

    /// Opens a workspace over an explicit settings session, so tests never
    /// touch the platform user configuration.
    #[cfg(test)]
    pub(crate) fn open_for_tests(root: impl AsRef<Path>) -> Result<Self, WorkbenchError> {
        Self::open_with_settings(root, crate::settings::in_memory_session())
    }

    /// Opens a workspace over a settings session backed by one explicit file,
    /// so save-persistence tests verify the durable write without touching the
    /// platform user configuration.
    #[cfg(test)]
    pub(crate) fn open_with_settings_for_tests(
        root: impl AsRef<Path>,
        settings: crate::settings::SharedSettings,
    ) -> Result<Self, WorkbenchError> {
        Self::open_with_settings(root, settings)
    }

    fn open_with_settings(
        root: impl AsRef<Path>,
        settings: crate::settings::SharedSettings,
    ) -> Result<Self, WorkbenchError> {
        let workspace = WorkspaceSession::open(root.as_ref(), WorkspaceConfig::default())?;
        let window = WindowState::new(&workspace, MAIN_WINDOW_KEY, settings.clone())?;
        Ok(Self {
            workspace,
            windows: BTreeMap::from([(MAIN_WINDOW_KEY.to_owned(), window)]),
            next_timestamp: 0,
            search_waker: None,
            settings,
        })
    }

    pub(crate) fn add_window(&mut self, key: &str) -> Result<(), WorkbenchError> {
        if self.windows.contains_key(key) {
            return Ok(());
        }
        let settings = self.settings.clone();
        self.windows.insert(
            key.to_owned(),
            WindowState::new(&self.workspace, key, settings)?,
        );
        if let Some(waker) = self.search_waker.clone()
            && let Some(window) = self.windows.get_mut(key)
        {
            window.search_host.install_waker(waker);
        }
        Ok(())
    }

    pub(crate) fn allocate_window_key(&mut self, source: &str) -> String {
        let mut id = self
            .windows
            .values()
            .map(|window| window.next_window)
            .max()
            .unwrap_or(1);
        let key = loop {
            let key = format!("workspace-{id}");
            if !self.windows.contains_key(&key) {
                break key;
            }
            id += 1;
        };
        if let Some(window) = self.windows.get_mut(source) {
            window.next_window = id + 1;
        }
        key
    }

    /// Detaches only the closing window's panes and releases its unused documents.
    pub(crate) fn remove_window(&mut self, key: &str) {
        if key != MAIN_WINDOW_KEY
            && let Some(mut window) = self.windows.remove(key)
        {
            window.pane.detach_all(&mut self.workspace);
        }
    }

    pub(crate) fn window_is_dirty(&self, key: &str) -> Option<bool> {
        let view = self.view(Some(key))?;
        Some(
            view.tabs()
                .tabs()
                .iter()
                .copied()
                .any(|id| view.document_is_dirty(id).unwrap_or(false)),
        )
    }

    /// Checks every window before an application-level quit.
    /// Focuses the first dirty tab in this window and explains a refused close.
    pub(crate) fn refuse_unsaved_close(&mut self, key: &str) -> bool {
        let Some(dirty) = self.view(Some(key)).map(|view| {
            view.tabs()
                .tabs()
                .iter()
                .copied()
                .filter(|&id| view.document_is_dirty(id).unwrap_or(false))
                .collect::<Vec<_>>()
        }) else {
            return false;
        };
        if dirty.is_empty() {
            self.route(key, |window| window.window.notice = None);
            return false;
        }
        let paths = dirty
            .iter()
            .filter_map(|&id| self.document_path(id))
            .map(|path| path.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        self.route(key, |window| {
            window.activate(dirty[0]);
            window.window.notice = Some(format!(
                "Save unsaved changes in {paths} before closing this window."
            ));
        });
        true
    }

    /// Checks every window before closing the primary host, which ends the app.
    /// Returns the window that needs its unsaved changes saved first.
    pub(crate) fn refuse_unsaved_workspace_close(&mut self) -> Option<String> {
        let key = self
            .windows
            .keys()
            .find(|key| self.window_is_dirty(key).unwrap_or(false))
            .cloned()?;
        self.refuse_unsaved_close(&key);
        Some(key)
    }

    fn main(&mut self) -> WindowViewMut<'_> {
        let Self {
            workspace,
            windows,
            next_timestamp,
            search_waker: _,
            settings: _,
        } = self;
        WindowViewMut {
            workspace,
            window: windows
                .get_mut(MAIN_WINDOW_KEY)
                .unwrap_or_else(|| unreachable!("main window exists")),
            next_timestamp,
        }
    }

    /// Opens a path through the main window's workspace pane.
    ///
    /// # Errors
    /// Returns sandbox, document identity, I/O or Markdown-type errors.
    pub fn open_markdown(&mut self, relative: &str) -> Result<DocumentId, WorkbenchError> {
        self.main().open_markdown(relative)
    }
}

#[cfg(test)]
impl WorkbenchState {
    fn test_main(&mut self) -> WindowViewMut<'_> {
        self.main()
    }

    fn test_read(&self) -> WindowView<'_> {
        WindowView {
            workspace: &self.workspace,
            window: WorkbenchRead::window(self),
        }
    }

    pub(crate) fn tabs(&self) -> &TabStrip<DocumentId> {
        WorkbenchRead::tabs(self)
    }
    pub(crate) fn active_document(&self) -> Option<DocumentId> {
        WorkbenchRead::active_document(self)
    }
    pub(crate) fn document_path(&self, id: DocumentId) -> Option<&WorkspacePath> {
        WorkbenchRead::document_path(self, id)
    }
    pub(crate) fn document_is_dirty(&self, id: DocumentId) -> Option<bool> {
        WorkbenchRead::document_is_dirty(self, id)
    }
    pub(crate) fn is_dirty(&self) -> bool {
        WorkbenchRead::is_dirty(self)
    }
    pub(crate) fn document_and_pane(
        &self,
        id: DocumentId,
    ) -> Option<(&DocumentSession, &PaneState)> {
        WorkbenchRead::document_and_pane(self, id)
    }
    pub(crate) fn projection(&self) -> Option<ProjectionPolicy> {
        WorkbenchRead::projection(self)
    }
    pub(crate) fn composition_text(&self) -> Option<&str> {
        WorkbenchRead::composition_text(self)
    }
    pub(crate) fn status(&self) -> Option<&str> {
        WorkbenchRead::status(self)
    }
    pub(crate) fn activate(&mut self, id: DocumentId) -> bool {
        self.test_main().activate(id)
    }
    pub(crate) fn close(&mut self, id: DocumentId) -> Result<Option<DocumentId>, WorkbenchError> {
        self.test_main().close(id)
    }
    pub(crate) fn save_active(&mut self) -> Result<(), WorkbenchError> {
        self.test_main().save_active()
    }
    pub(crate) fn clear_status(&mut self) {
        self.test_main().clear_status();
    }
    pub(crate) fn insert_text(&mut self, text: &str) -> bool {
        self.test_main().insert_text(text)
    }
    pub(crate) fn enter(&mut self) -> bool {
        self.test_main().enter()
    }
    pub(crate) fn backspace(&mut self) -> bool {
        self.test_main().backspace()
    }
    pub(crate) fn delete_forward(&mut self) -> bool {
        self.test_main().delete_forward()
    }
    pub(crate) fn undo(&mut self) -> bool {
        self.test_main().undo()
    }
    pub(crate) fn redo(&mut self) -> bool {
        self.test_main().redo()
    }
    pub(crate) fn move_caret(&mut self, direction: Direction, extend: bool) -> bool {
        self.test_main().move_caret(direction, extend)
    }
    pub(crate) fn select_all(&mut self) -> bool {
        self.test_main().select_all()
    }
    pub(crate) fn select_buffer_range(&mut self, range: Range<BufferOffset>, extend: bool) -> bool {
        self.test_main().select_buffer_range(range, extend)
    }
    pub(crate) fn selected_text(&self) -> Option<String> {
        self.test_read().selected_text()
    }
    pub(crate) fn cut_selection(&mut self) -> bool {
        self.test_main().cut_selection()
    }
    pub(crate) fn set_projection(&mut self, policy: ProjectionPolicy) -> bool {
        self.test_main().set_projection(policy)
    }
    pub(crate) fn ime_preedit(&mut self, text: String) {
        self.test_main().ime_preedit(text);
    }
    pub(crate) fn ime_commit(&mut self, text: String) -> bool {
        self.test_main().ime_commit(text)
    }
    pub(crate) fn document_text(&self, id: DocumentId) -> Option<String> {
        self.test_read().document_text(id)
    }
    pub(crate) fn document_revision(&self, id: DocumentId) -> Option<Revision> {
        self.test_read().document_revision(id)
    }
    pub(crate) fn document_saved_revision(&self, id: DocumentId) -> Option<Revision> {
        self.test_read().document_saved_revision(id)
    }
}

impl Deref for WindowViewMut<'_> {
    type Target = WindowState;
    fn deref(&self) -> &Self::Target {
        self.window
    }
}

impl DerefMut for WindowViewMut<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.window
    }
}

impl WorkbenchRead for WindowViewMut<'_> {
    fn workspace(&self) -> &WorkspaceSession {
        self.workspace
    }
    fn window(&self) -> &WindowState {
        self.window
    }
}

impl WindowViewMut<'_> {
    pub(crate) fn report(&mut self, error: WorkbenchError) {
        self.window.status = Some(error.to_string());
    }

    /// Opens and activates a Markdown document inside this window.
    /// Reopening an already open document activates its existing tab.
    ///
    /// # Errors
    ///
    /// Returns an error when the path escapes the workspace, is not Markdown,
    /// or cannot be opened as a document.
    pub fn open_markdown(&mut self, relative: &str) -> Result<DocumentId, WorkbenchError> {
        self.ime_cancel();
        self.window
            .pane
            .open_markdown(self.workspace, relative)
            .map_err(|error| match error {
                WorkspacePaneError::Workspace(error) => error.into(),
                WorkspacePaneError::NotMarkdown { path } => WorkbenchError::NotMarkdown { path },
            })
            .inspect(|_| self.window.status = None)
    }

    /// Opens a search hit or outline entry: activate its document and reveal
    /// the byte range it was captured at.
    ///
    /// The range was validated against the revision that produced it; the live
    /// document may have moved since, in which case the selection is rejected
    /// and the document simply opens with its caret untouched.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::open_markdown`].
    pub fn open_search_target(
        &mut self,
        request: &OpenRequest,
    ) -> Result<DocumentId, WorkbenchError> {
        let id = self.open_markdown(request.path.as_str())?;
        if let Some(range) = &request.range {
            self.select_buffer_range(range.clone(), false);
        }
        Ok(id)
    }

    /// Returns the active document, if any tab is open.
    #[must_use]
    pub fn active_document(&self) -> Option<DocumentId> {
        WorkbenchRead::active_document(self)
    }

    /// Activates an open document, returning `false` for an unknown tab.
    /// Any composition belongs to the previous pane and is cancelled.
    pub fn activate(&mut self, id: DocumentId) -> bool {
        let known = self.window.pane.tabs().contains(id);
        if known && self.window.pane.tabs().active() != Some(id) {
            self.ime_cancel();
        }
        self.window.pane.activate(id)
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
        if !self.window.pane.tabs().contains(id) {
            return Ok(self.window.pane.tabs().active());
        }
        if self.document_is_dirty(id).unwrap_or(false)
            && let Some(path) = self.document_path(id).cloned()
        {
            let error = WorkbenchError::UnsavedChanges { path };
            self.window.status = Some(error.to_string());
            return Err(error);
        }

        self.ime_cancel();
        let last = WorkspacePane::is_last_pane(self.workspace, id);
        self.window.pane.detach_pane(self.workspace, id);
        if last {
            drop(self.workspace.close_document(id));
        }
        let active = self.window.pane.tabs().active();
        debug_assert!(self.document_and_pane(id).is_none());
        self.window.status = None;
        Ok(active)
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
            self.window.status = Some(format!("could not save {}: {error}", self.path_text(id)));
            return Err(error.into());
        }
        self.window.status = Some(format!("Saved {}", self.path_text(id)));
        self.refresh_close_notice();
        Ok(())
    }

    /// Keeps a refused close's warning in sync with this window's remaining dirty tabs.
    fn refresh_close_notice(&mut self) {
        if self.window.notice.is_none() {
            return;
        }
        let paths = self
            .tabs()
            .tabs()
            .iter()
            .copied()
            .filter(|&id| self.document_is_dirty(id).unwrap_or(false))
            .map(|id| self.path_text(id))
            .collect::<Vec<_>>();
        self.window.notice = (!paths.is_empty()).then(|| {
            format!(
                "Save unsaved changes in {} before closing this window.",
                paths.join(", ")
            )
        });
    }

    /// Clears the current status or error message.
    #[cfg(test)]
    pub fn clear_status(&mut self) {
        self.window.status = None;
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
        if self.window.composition.is_some() {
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

    /// Searches the active document and selects the next match.
    pub fn find(&mut self, step: FindStep) -> bool {
        let Some(id) = self.active_document() else {
            return false;
        };
        self.ime_cancel();
        let Some(pane_id) = self.window.pane.pane(id) else {
            return false;
        };
        let Some(document) = self.workspace.document_mut(id) else {
            return false;
        };
        let text = document.text().clone();
        let revision = document.revision();
        let Some(pane) = document.pane_mut(pane_id) else {
            return false;
        };
        let range = match step {
            FindStep::Search => {
                self.window
                    .find
                    .search(pane, &text, revision, pane.selections().primary().head)
            }
            FindStep::Next => {
                self.window
                    .find
                    .next(pane, &text, revision, pane.selections().primary().end())
            }
            FindStep::Previous => self.window.find.previous(
                pane,
                &text,
                revision,
                pane.selections().primary().start(),
            ),
        };
        range.is_some_and(|range| self.select_buffer_range(range, false))
    }

    /// Applies a replacement transaction to the shared document with its revision guard.
    pub fn replace_match(&mut self, all: bool) -> bool {
        let Some(id) = self.active_document() else {
            return false;
        };
        self.ime_cancel();
        let timestamp = self.timestamp();
        let Some(pane_id) = self.window.pane.pane(id) else {
            return false;
        };
        let Some(document) = self.workspace.document_mut(id) else {
            return false;
        };
        let text = document.text().clone();
        let revision = document.revision();
        let Some(pane) = document.pane_mut(pane_id) else {
            return false;
        };
        let edit = if all {
            self.window.find.replace_all(pane, &text, revision)
        } else {
            self.window.find.replace(pane, &text, revision)
        };
        let Some(edit) = edit else {
            return false;
        };
        match document.commit(
            Some(pane_id),
            &edit.transaction,
            Some(edit.revision),
            timestamp,
        ) {
            Ok(_) => self.find(FindStep::Next),
            Err(error) => {
                self.record_session_error(error);
                false
            }
        }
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
        let Some(pane_id) = self.window.pane.pane(id) else {
            return;
        };
        let range = match &self.window.composition {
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
        self.window.composition = Some(Composition {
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
        self.window
            .composition
            .as_ref()
            .map(|composition| composition.text.as_str())
    }

    /// Returns the shared session and pane owned for a document tab.
    #[must_use]
    pub fn document_and_pane(&self, id: DocumentId) -> Option<(&DocumentSession, &PaneState)> {
        let document = self.workspace.document(id)?;
        let pane = document.pane(self.window.pane.pane(id)?)?;
        Some((document, pane))
    }

    fn edit(
        &mut self,
        command: impl FnOnce(&DocumentSession, &PaneState) -> Option<Transaction>,
    ) -> bool {
        let Some(id) = self.active_document() else {
            return false;
        };
        let Some(pane_id) = self.window.pane.pane(id) else {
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
                self.window.status = None;
                true
            }
            Err(error) => {
                self.window.status =
                    Some(format!("could not edit {}: {error}", self.path_text(id)));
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
        let Some(pane) = self.window.pane.pane(id) else {
            return false;
        };
        let Some(document) = self.workspace.document_mut(id) else {
            self.record_session_error(SessionError::UnknownPane(pane));
            return false;
        };
        match operation(document, Some(pane)) {
            Ok(Some(_)) => {
                self.window.status = None;
                true
            }
            Ok(None) => false,
            Err(error) => {
                self.window.status = Some(error.to_string());
                false
            }
        }
    }

    fn active_pane_mut(&mut self, id: DocumentId) -> Option<&mut PaneState> {
        let pane = self.window.pane.pane(id)?;
        self.workspace.document_mut(id)?.pane_mut(pane)
    }

    fn cancel_composition(&mut self) {
        let Some(composition) = self.window.composition.take() else {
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
        let timestamp = Timestamp::from_millis(*self.next_timestamp);
        *self.next_timestamp = self.next_timestamp.checked_add(1).unwrap_or(1);
        timestamp
    }

    fn record_session_error(&mut self, error: SessionError) {
        self.window.status = Some(error.to_string());
    }

    fn path_text(&self, id: DocumentId) -> String {
        self.document_path(id)
            .map_or_else(|| "document".to_owned(), ToString::to_string)
    }
}

/// Installs the `AppSpec::setup` waker into every window's search host and
/// keeps a copy for windows opened later.
///
/// Called once at startup; a worker that finishes afterwards wakes the UI
/// instead of waiting for the next input event.
pub(crate) fn setup(state: &mut WorkbenchState, waker: rune::Waker) {
    state.search_waker = Some(waker.clone());
    for window in state.windows.values_mut() {
        window.search_host.install_waker(waker.clone());
    }
}

/// Per-frame background maintenance for one Rune window: commit worker results
/// and keep the outline aligned with the window's active document.
///
/// Installed as `AppSpec::poll` for the primary window and as
/// `SharedWindowSpec::poll` for secondary ones; the emitting window is routed
/// by its key, so each window drains only its own search host. Returns whether
/// anything visible changed.
pub(crate) fn poll(state: &mut WorkbenchState, _now: f64, tx: &mut rune::Tx) -> bool {
    let key = WorkbenchState::event_key(tx).to_owned();
    state
        .route(&key, |window| {
            let mut changed = window.window.search_host.drain(window.workspace);
            let active = window
                .active_document()
                .and_then(|id| window.document_path(id))
                .cloned();
            let revision = window
                .active_document()
                .and_then(|id| window.document_revision(id));
            changed |= window.window.search_host.schedule_outline(
                window.workspace,
                active.as_ref(),
                revision,
            );
            changed
        })
        .unwrap_or(false)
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
        let state = WorkbenchState::open_for_tests(&root).unwrap();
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
        let second = state
            .main()
            .open_markdown("nested/second.markdown")
            .unwrap();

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
            state
                .main()
                .document_path(second)
                .map(WorkspacePath::as_str),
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
        assert!(
            state
                .main()
                .select_buffer_range(BufferOffset::new(28)..BufferOffset::new(35), false,)
        );
        assert_eq!(state.selected_text().as_deref(), Some("e\u{301}🙂"));
        assert!(state.backspace());
        assert_eq!(
            state.document_text(id).as_deref(),
            Some("中👨\u{200d}👩\u{200d}👧\u{200d}👦")
        );
        assert!(
            !state
                .main()
                .select_buffer_range(BufferOffset::new(1)..BufferOffset::new(2), false)
        );
    }

    #[test]
    fn selection_and_cut_use_core_commands() {
        let (temp, mut state) = workspace();
        write(&temp, "cut.md", "你好🙂");
        let id = state.open_markdown("cut.md").unwrap();
        assert_eq!(state.selected_text(), None);
        assert!(!state.cut_selection());
        assert!(
            state
                .main()
                .select_buffer_range(BufferOffset::new(3)..BufferOffset::new(10), false,)
        );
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
            state
                .main()
                .workspace()
                .document(id)
                .unwrap()
                .pane_ids()
                .count(),
            1
        );
        state.save_active().unwrap();
        assert_eq!(state.status(), Some("Saved dirty.md"));
        assert_eq!(state.close(id).unwrap(), None);
        assert!(state.workspace().document(id).is_none());
        assert!(state.tabs().tabs().is_empty());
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
        assert!(
            state
                .main()
                .select_buffer_range(BufferOffset::new(3)..BufferOffset::new(7), false,)
        );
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
            state
                .main()
                .document_and_pane(first)
                .unwrap()
                .1
                .marked_range(),
            None
        );
        assert_eq!(
            state
                .main()
                .document_and_pane(second)
                .unwrap()
                .1
                .marked_range(),
            None
        );
        state.ime_preedit("二".to_owned());
        state.ime_preedit(String::new());
        assert_eq!(state.composition_text(), None);
        assert_eq!(
            state
                .main()
                .document_and_pane(second)
                .unwrap()
                .1
                .marked_range(),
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
