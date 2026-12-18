//! Pointer clicks, context menus, hover-expand, and Tree/DrillDown keyboard navigation.

use pica_settings::FileOpenGesture;
use pica_workspace::{EntryKind, WorkspacePath, WorkspaceSession};
use rune::{Key, KeyEvent, Mods, PointerPress, TextEdit};

use crate::files_panel::{
    ContextMenuState, FilesAction, FilesNavMode, FilesPanel, Nav, nav_down, nav_end, nav_home,
    nav_left, nav_right, nav_up, row_key,
};

impl FilesPanel {
    /// Expands or collapses `dir` and updates row visibility marks.
    pub(crate) fn toggle_directory(&mut self, dir: &WorkspacePath, session: &WorkspaceSession) {
        self.context_menu = None;
        self.select_path(dir);
        self.tree.toggle(dir, session);
        self.rebuild_row_hidden(session);
    }

    /// Advances hover-to-expand on a collapsed folder during an internal drag.
    pub(crate) fn poll_hover_expand(&mut self, now_secs: f64, session: &WorkspaceSession) -> bool {
        let Some((dir, due)) = self.hover_expand.as_ref() else {
            return false;
        };
        if now_secs < *due {
            return false;
        }
        let dir = dir.clone();
        self.hover_expand = None;
        if !self.tree.is_expanded(&dir) {
            self.tree.toggle(&dir, session);
            self.rebuild_row_hidden(session);
            true
        } else {
            false
        }
    }

    /// Handles a pointer click on the row matching `path`.
    pub(crate) fn click_row(
        &mut self,
        path: &WorkspacePath,
        click_count: usize,
        gesture: FileOpenGesture,
        session: &WorkspaceSession,
    ) -> Option<FilesAction> {
        let open_action: Option<fn(String) -> FilesAction> = match (gesture, click_count) {
            (FileOpenGesture::Preview, 1) => Some(FilesAction::PreviewFile),
            (FileOpenGesture::Preview | FileOpenGesture::DoubleClick, 2)
            | (FileOpenGesture::SingleClick, 1) => Some(FilesAction::OpenFile),
            _ => None,
        };
        self.select_or_open(path, open_action, click_count == 1, session)
    }

    /// Activates `path` via keyboard (`Enter`): in Tree mode opens folders in the
    /// main pane (matching clicking the folder name, #543/#544) and opens files.
    pub(crate) fn activate_row(
        &mut self,
        path: &WorkspacePath,
        session: &WorkspaceSession,
    ) -> Option<FilesAction> {
        let kind = self.kind_of(path)?;
        if kind == EntryKind::Directory {
            self.select_or_open(path, None, true, session)
        } else {
            self.select_or_open(path, Some(FilesAction::OpenFile), false, session)
        }
    }

    /// Opens the right-click context menu for a specific row.
    pub(crate) fn open_row_context_menu(&mut self, path: &WorkspacePath, point: PointerPress) {
        let Some(kind) = self.kind_of(path) else {
            return;
        };
        let directory = if kind == EntryKind::Directory {
            Some(path.clone())
        } else {
            path.parent()
        };
        self.selected = Some(path.clone());
        self.selected_kind = Some(kind);
        self.workspace_menu_open = false;
        self.context_menu = Some(ContextMenuState {
            point,
            entry: Some(path.clone()),
            entry_kind: Some(kind),
            directory,
        });
    }

    /// Opens the right-click context menu on blank space (focused directory or workspace root).
    pub(crate) fn open_root_context_menu(&mut self, point: PointerPress) {
        let dir = if self.nav_mode == FilesNavMode::DrillDown {
            self.focused_dir.clone()
        } else {
            None
        };
        self.selected = None;
        self.selected_kind = None;
        self.workspace_menu_open = false;
        self.context_menu = Some(ContextMenuState {
            point,
            entry: None,
            entry_kind: None,
            directory: dir,
        });
    }

    /// Closes any open context or toolbar menu.
    pub(crate) fn close_menus(&mut self) {
        self.context_menu = None;
        self.workspace_menu_open = false;
    }

    /// Closes any active modal dialog without mutating the filesystem.
    pub(crate) fn close_dialog(&mut self) {
        self.dialog = None;
        self.dialog_input = TextEdit::new("");
    }

    /// Handles a tree keyboard event (`Up`/`Down`/`Left`/`Right`/`Home`/`End`/
    /// `Enter`/`F2`/`Delete`/`Mod+Backspace`/`Escape`).
    ///
    /// Returns `(consumed, actions, scroll_to_row_key)`.
    pub(crate) fn handle_key(
        &mut self,
        event: &KeyEvent,
        gesture: FileOpenGesture,
        session: &WorkspaceSession,
    ) -> (bool, Vec<FilesAction>, Option<String>) {
        if self.dialog.is_some() {
            return (false, Vec::new(), None);
        }
        let plain = event.mods == Mods::default();
        let mod_backspace = event.key == Key::Backspace
            && (event.mods.cmd || event.mods.ctrl)
            && !event.mods.alt
            && !event.mods.shift;

        if self.nav_mode == FilesNavMode::DrillDown {
            return self.handle_key_drill_down(event, plain, mod_backspace, gesture, session);
        }

        match &event.key {
            Key::Up if plain => self.step_nav(
                nav_up(self.tree.rows(), self.selected_index()),
                true,
                gesture,
                session,
            ),
            Key::Down if plain => self.step_nav(
                nav_down(self.tree.rows(), self.selected_index()),
                true,
                gesture,
                session,
            ),
            Key::Left if plain => self.step_nav(
                nav_left(self.tree.rows(), self.selected_index()),
                false,
                gesture,
                session,
            ),
            Key::Right if plain => self.step_nav(
                nav_right(self.tree.rows(), self.selected_index()),
                false,
                gesture,
                session,
            ),
            Key::Home if plain => self.step_nav(nav_home(self.tree.rows()), true, gesture, session),
            Key::End if plain => self.step_nav(nav_end(self.tree.rows()), true, gesture, session),
            Key::Enter if plain => {
                if let Some(path) = self.selected_visible_path() {
                    let action = self.activate_row(&path, session);
                    (true, action.into_iter().collect(), None)
                } else {
                    (false, Vec::new(), None)
                }
            }
            Key::Function(2) if plain => {
                if self.selected.is_some() || self.active.is_some() {
                    self.start_rename_selected();
                    (true, Vec::new(), None)
                } else {
                    (false, Vec::new(), None)
                }
            }
            Key::Delete | Key::Backspace
                if (event.key == Key::Delete && plain) || mod_backspace =>
            {
                if let Some(path) = self.selected_visible_path() {
                    self.start_delete(path);
                    (true, Vec::new(), None)
                } else {
                    (false, Vec::new(), None)
                }
            }
            Key::Escape if plain => {
                if self.context_menu.is_some() || self.workspace_menu_open || self.error.is_some() {
                    self.close_menus();
                    self.error = None;
                    (true, Vec::new(), None)
                } else {
                    (false, Vec::new(), None)
                }
            }
            _ => (false, Vec::new(), None),
        }
    }

    fn handle_key_drill_down(
        &mut self,
        event: &KeyEvent,
        plain: bool,
        mod_backspace: bool,
        gesture: FileOpenGesture,
        session: &WorkspaceSession,
    ) -> (bool, Vec<FilesAction>, Option<String>) {
        let cur_idx = self.selected.as_ref().and_then(|sel| {
            self.scoped_entries
                .iter()
                .position(|entry| &entry.path == sel)
        });
        let select_scoped =
            |this: &mut Self, idx: usize| -> (bool, Vec<FilesAction>, Option<String>) {
                let Some(entry) = this.scoped_entries.get(idx).cloned() else {
                    return (false, Vec::new(), None);
                };
                this.selected = Some(entry.path.clone());
                this.selected_kind = Some(entry.kind);
                this.close_menus();
                let rk = row_key(&entry.path);
                let mut actions = Vec::new();
                if gesture == FileOpenGesture::Preview && entry.kind != EntryKind::Directory {
                    actions.push(FilesAction::PreviewFile(entry.path.as_str().to_owned()));
                }
                (true, actions, Some(rk))
            };

        match &event.key {
            Key::Up if plain => {
                if self.scoped_entries.is_empty() {
                    return (false, Vec::new(), None);
                }
                let next = match cur_idx {
                    Some(i) => i.saturating_sub(1),
                    None => self.scoped_entries.len() - 1,
                };
                select_scoped(self, next)
            }
            Key::Down if plain => {
                if self.scoped_entries.is_empty() {
                    return (false, Vec::new(), None);
                }
                let next = match cur_idx {
                    Some(i) => (i + 1).min(self.scoped_entries.len() - 1),
                    None => 0,
                };
                select_scoped(self, next)
            }
            Key::Home if plain => {
                if self.scoped_entries.is_empty() {
                    (false, Vec::new(), None)
                } else {
                    select_scoped(self, 0)
                }
            }
            Key::End if plain => {
                if self.scoped_entries.is_empty() {
                    (false, Vec::new(), None)
                } else {
                    select_scoped(self, self.scoped_entries.len() - 1)
                }
            }
            Key::Right if plain => {
                if let Some(idx) = cur_idx
                    && let Some(entry) = self.scoped_entries.get(idx).cloned()
                    && entry.kind == EntryKind::Directory
                {
                    self.drill_into(Some(entry.path), session);
                    if let Some(first) = self.scoped_entries.first().cloned() {
                        self.selected = Some(first.path.clone());
                        self.selected_kind = Some(first.kind);
                        return (true, Vec::new(), Some(row_key(&first.path)));
                    }
                    return (true, Vec::new(), None);
                }
                (false, Vec::new(), None)
            }
            Key::Left | Key::Backspace if plain && !mod_backspace => {
                if let Some(prev_dir) = self.focused_dir.clone() {
                    self.drill_up(session);
                    self.selected = Some(prev_dir.clone());
                    self.selected_kind = Some(EntryKind::Directory);
                    (true, Vec::new(), Some(row_key(&prev_dir)))
                } else {
                    (false, Vec::new(), None)
                }
            }
            Key::Enter if plain => {
                if let Some(idx) = cur_idx
                    && let Some(entry) = self.scoped_entries.get(idx).cloned()
                {
                    if entry.kind == EntryKind::Directory {
                        self.drill_into(Some(entry.path), session);
                        if let Some(first) = self.scoped_entries.first().cloned() {
                            self.selected = Some(first.path.clone());
                            self.selected_kind = Some(first.kind);
                        }
                        (true, Vec::new(), None)
                    } else {
                        (
                            true,
                            vec![FilesAction::OpenFile(entry.path.as_str().to_owned())],
                            None,
                        )
                    }
                } else {
                    (false, Vec::new(), None)
                }
            }
            Key::Function(2) if plain => {
                if self.selected.is_some() || self.active.is_some() {
                    self.start_rename_selected();
                    (true, Vec::new(), None)
                } else {
                    (false, Vec::new(), None)
                }
            }
            Key::Delete | Key::Backspace
                if (event.key == Key::Delete && plain) || mod_backspace =>
            {
                if let Some(idx) = cur_idx
                    && let Some(entry) = self.scoped_entries.get(idx).cloned()
                {
                    self.start_delete(entry.path);
                    (true, Vec::new(), None)
                } else {
                    (false, Vec::new(), None)
                }
            }
            Key::Escape if plain => {
                if self.context_menu.is_some() || self.workspace_menu_open || self.error.is_some() {
                    self.close_menus();
                    self.error = None;
                    (true, Vec::new(), None)
                } else {
                    (false, Vec::new(), None)
                }
            }
            _ => (false, Vec::new(), None),
        }
    }

    fn step_nav(
        &mut self,
        step: Nav,
        preview: bool,
        gesture: FileOpenGesture,
        session: &WorkspaceSession,
    ) -> (bool, Vec<FilesAction>, Option<String>) {
        self.close_menus();
        match step {
            Nav::Select(index) => {
                let Some(row) = self.tree.rows().get(index).cloned() else {
                    return (false, Vec::new(), None);
                };
                self.select_path(&row.entry.path);
                let mut actions = Vec::new();
                if preview
                    && gesture == FileOpenGesture::Preview
                    && row.entry.kind != EntryKind::Directory
                {
                    actions.push(FilesAction::PreviewFile(row.entry.path.as_str().to_owned()));
                }
                (true, actions, Some(row.row_key))
            }
            Nav::Toggle(index) => {
                let Some(path) = self.tree.rows().get(index).map(|r| r.entry.path.clone()) else {
                    return (false, Vec::new(), None);
                };
                self.tree.toggle(&path, session);
                self.rebuild_row_hidden(session);
                (true, Vec::new(), None)
            }
            Nav::Stay => (true, Vec::new(), None),
        }
    }

    fn select_or_open(
        &mut self,
        path: &WorkspacePath,
        open_file: Option<fn(String) -> FilesAction>,
        browse_folder: bool,
        session: &WorkspaceSession,
    ) -> Option<FilesAction> {
        let row = self
            .tree
            .rows()
            .iter()
            .find(|r| &r.entry.path == path)?
            .clone();
        self.selected = Some(row.entry.path.clone());
        self.selected_kind = Some(row.entry.kind);
        self.close_menus();
        match row.entry.kind {
            EntryKind::Directory if browse_folder => {
                if !row.expanded {
                    self.tree.toggle(&row.entry.path, session);
                    self.rebuild_row_hidden(session);
                }
                Some(FilesAction::OpenFolderBrowser(Some(
                    row.entry.path.as_str().to_owned(),
                )))
            }
            EntryKind::Markdown | EntryKind::Pdf | EntryKind::Other => {
                open_file.map(|make| make(row.entry.path.as_str().to_owned()))
            }
            EntryKind::Directory => None,
        }
    }
}
