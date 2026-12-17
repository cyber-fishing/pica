//! Workspace switching, multi-window management, and `WindowViewMut` deref/read impls.

#[cfg(test)]
use std::ops::Range;
use std::ops::{Deref, DerefMut};
use std::path::Path;

#[cfg(test)]
use pica_buffer::BufferOffset;
use pica_editor::DocumentSession;
#[cfg(test)]
use pica_editor::ProjectionPolicy;
use pica_workspace::{DocumentId, WorkspaceSession};

use super::MAIN_WINDOW_KEY;
use super::host::*;
use super::open::*;
use super::types::*;

impl WorkbenchState {
    /// Switches the active workspace directory cleanly when no unsaved edits exist.
    pub(crate) fn switch_workspace(&mut self, folder: &Path) -> Result<(), WorkbenchError> {
        if let Some((_id, path)) = self.workspace.open_documents().find_map(|(id, path)| {
            self.workspace
                .document(id)
                .is_some_and(DocumentSession::is_dirty)
                .then(|| (id, path.clone()))
        }) {
            return Err(WorkbenchError::UnsavedChanges { path });
        }
        self.force_switch_workspace(folder)
    }

    /// Switches the active workspace directory unconditionally (after dirty prompt resolution).
    pub(crate) fn force_switch_workspace(&mut self, folder: &Path) -> Result<(), WorkbenchError> {
        self.force_switch_workspace_with_mode(
            folder,
            crate::workbench_host::WindowSessionMode::Workspace,
            true,
            None,
        )
    }

    /// Switches the active workspace root with an explicit [`crate::workbench_host::WindowSessionMode`],
    /// controlling whether the folder or a standalone file is recorded in user recents.
    pub(crate) fn force_switch_workspace_with_mode(
        &mut self,
        folder: &Path,
        mode: crate::workbench_host::WindowSessionMode,
        record_folder_recent: bool,
        record_file_recent: Option<std::path::PathBuf>,
    ) -> Result<(), WorkbenchError> {
        let applied = self.settings.borrow().applied_snapshot();
        let _ = self
            .app
            .save_flow
            .wait_for_documents(&mut self.workspace, &[]);
        let mut next_workspace = open_live_workspace(folder, &applied, true)?;
        if let Some(waker) = self.search_waker.as_ref() {
            next_workspace.set_watch_waker(waker.clone());
        }
        if let Some(placeholder) = self.welcome_placeholder.take() {
            let _ = std::fs::remove_dir_all(placeholder);
        }
        self.workspace = next_workspace;
        self.has_workspace = true;
        if mode.is_workspace() {
            self.workspace_pool
                .insert(self.workspace.root().to_path_buf());
        }
        let ws_root = self.workspace.root().to_path_buf();
        let isolated = self.isolated;
        self.rebuild_windows_for_workspace(mode, |next_win, auxiliary| {
            if !isolated && !auxiliary {
                if record_folder_recent {
                    next_win
                        .sub
                        .session_persistence
                        .record_recent(ws_root.clone(), pica_settings::RecentKind::Folder);
                }
                if let Some(file_path) = record_file_recent.as_ref() {
                    next_win
                        .sub
                        .session_persistence
                        .record_recent(file_path.clone(), pica_settings::RecentKind::File);
                }
            }
        })?;
        self.publish_host_event(
            "workspace_changed",
            serde_json::json!({ "has_workspace": true }),
        );
        Ok(())
    }

    /// Returns the window to the Workspace Launcher (Welcome) screen.
    pub(crate) fn return_to_launcher(&mut self) -> Result<(), WorkbenchError> {
        let placeholder = create_welcome_placeholder_dir();
        let applied = self.settings.borrow().applied_snapshot();
        let _ = self
            .app
            .save_flow
            .wait_for_documents(&mut self.workspace, &[]);
        let next_workspace = open_live_workspace(&placeholder, &applied, false)?;
        if let Some(old_placeholder) = self.welcome_placeholder.replace(placeholder) {
            let _ = std::fs::remove_dir_all(old_placeholder);
        }
        self.workspace = next_workspace;
        self.has_workspace = false;
        let isolated = self.isolated;
        self.rebuild_windows_for_workspace(
            crate::workbench_host::WindowSessionMode::Workspace,
            |next_win, _| {
                if !isolated {
                    next_win.sub.session_persistence =
                        crate::persistence::SessionPersistence::load_user_welcome();
                    next_win.sub.pending_startup_session = None;
                }
            },
        )?;
        self.publish_host_event(
            "workspace_changed",
            serde_json::json!({ "has_workspace": false }),
        );
        Ok(())
    }

    pub(super) fn rebuild_windows_for_workspace(
        &mut self,
        mode: crate::workbench_host::WindowSessionMode,
        configure: impl Fn(&mut WindowState, bool),
    ) -> Result<(), WorkbenchError> {
        self.app.islands.clear_all();
        self.app.inline_review = crate::agent_inline_review::InlineReviewStore::default();
        for w in self.windows.values_mut() {
            if let Some((_, frame)) = w.sub.pending_frame_save.take() {
                w.sub.session_persistence.set_window_frame(frame);
            }
            if let Some((_, size)) = w.sub.pending_notebook_size_save.take() {
                w.sub.session_persistence.set_notebook_window_size(size);
            }
            w.sub.session_persistence.flush_pending();
        }
        let keys: Vec<String> = self.windows.keys().cloned().collect();
        for key in keys {
            let (prev_profile, prev_wb_frame, prev_nb_size) = self
                .windows
                .get(&key)
                .map(|w| {
                    (
                        w.window_size_profile,
                        w.sub.session_persistence.app_state.window,
                        w.sub.session_persistence.notebook_window_size,
                    )
                })
                .unwrap_or((crate::window::WindowSizeProfile::Workbench, None, None));
            let auxiliary = key != MAIN_WINDOW_KEY;
            let mut next_win = WindowState::new_with_mode(
                &self.workspace,
                &key,
                self.settings.clone(),
                self.app.keybindings.clone(),
                self.isolated,
                auxiliary,
                mode.clone(),
            )?;
            next_win.window_size_profile = prev_profile;
            if let Some(previous) = self.windows.get(&key) {
                next_win.update_viewport(previous.sub.viewport_width, previous.sub.viewport_height);
            }
            configure(&mut next_win, auxiliary);
            if next_win.sub.session_persistence.app_state.window.is_none() {
                next_win.sub.session_persistence.app_state.window = prev_wb_frame;
            }
            if next_win
                .sub
                .session_persistence
                .notebook_window_size
                .is_none()
            {
                next_win.sub.session_persistence.notebook_window_size = prev_nb_size;
            }
            if let Some(waker) = self.search_waker.as_ref() {
                install_waker_on_window(&mut next_win, waker);
            }
            self.windows.insert(key, next_win);
        }
        Ok(())
    }

    pub(crate) fn add_window(&mut self, key: &str) -> Result<(), WorkbenchError> {
        if self.windows.contains_key(key) {
            return Ok(());
        }
        if !self.has_workspace {
            return Err(WorkbenchError::Host(
                "open a workspace folder before opening an auxiliary window".to_owned(),
            ));
        }
        let main_mode = self
            .windows
            .get(MAIN_WINDOW_KEY)
            .map(|w| w.sub.session_mode.clone())
            .unwrap_or(crate::workbench_host::WindowSessionMode::Workspace);
        if !main_mode.is_workspace() {
            return Err(WorkbenchError::Host(
                "auxiliary shared windows are only available in Workspace mode".to_owned(),
            ));
        }
        let settings = self.settings.clone();
        self.windows.insert(
            key.to_owned(),
            WindowState::new(
                &self.workspace,
                key,
                settings,
                self.app.keybindings.clone(),
                self.isolated,
                true,
            )?,
        );
        if let Some(waker) = self.search_waker.as_ref()
            && let Some(window) = self.windows.get_mut(key)
        {
            install_waker_on_window(window, waker);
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

    /// Returns `true` when `doc_id` is not held by any other open window besides `window_key` (#551).
    #[must_use]
    pub(crate) fn doc_only_in_window(&self, window_key: &str, doc_id: DocumentId) -> bool {
        !self.windows.iter().any(|(k, w)| {
            k != window_key
                && (w.pane.tabs().contains(doc_id)
                    || w.sub
                        .dock
                        .panes
                        .values()
                        .any(|p| p.contains(&crate::dock::PaneTab::Document(doc_id))))
        })
    }

    /// Detaches only the closing window's panes (including split panes) and releases unused documents.
    pub(crate) fn remove_window(&mut self, key: &str) {
        if key != MAIN_WINDOW_KEY
            && let Some(mut window) = self.windows.remove(key)
        {
            window.detach_extra_split_panes(&mut self.workspace);
            window.pane.detach_all(&mut self.workspace);
            self.app.islands.remove_window(key);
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

    pub(super) fn main(&mut self) -> WindowViewMut<'_> {
        let Self {
            workspace,
            has_workspace,
            welcome_placeholder: _,
            workspace_pool: _,
            windows,
            next_timestamp,
            search_waker: _,
            settings: _,
            isolated: _,
            app,
            clock_anchor: _,
            last_poll_clock: _,
        } = self;
        WindowViewMut {
            workspace,
            window: windows
                .get_mut(MAIN_WINDOW_KEY)
                .unwrap_or_else(|| unreachable!("main window exists")),
            has_workspace: *has_workspace,
            save_flow: &mut app.save_flow,
            next_timestamp,
            inline_review: Some(&mut app.inline_review),
            highlight: Some(&app.islands.highlight),
            g4: super::graph_bridge::G4TrackerMut {
                nodes: &mut app.doc_persistence_nodes,
                trace: &mut app.graph_trace,
            },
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
    pub(super) fn test_main(&mut self) -> WindowViewMut<'_> {
        self.main()
    }

    pub(crate) fn activate(&mut self, id: DocumentId) -> bool {
        self.test_main().activate(id)
    }
    pub(crate) fn save_active(&mut self) -> Result<(), WorkbenchError> {
        self.test_main().save_active()
    }
    pub(crate) fn insert_text(&mut self, text: &str) -> bool {
        self.test_main().insert_text(text)
    }
    pub(crate) fn undo(&mut self) -> bool {
        self.test_main().undo()
    }
    pub(crate) fn select_all(&mut self) -> bool {
        self.test_main().select_all()
    }
    pub(crate) fn select_buffer_range(&mut self, range: Range<BufferOffset>, extend: bool) -> bool {
        self.test_main().select_buffer_range(range, extend)
    }
    pub(crate) fn set_projection(&mut self, policy: ProjectionPolicy) -> bool {
        self.test_main().set_projection(policy)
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
    fn has_workspace(&self) -> bool {
        self.has_workspace
    }
}
