//! `FilesPanel` state transitions, tree/drill-down navigation, dialogs, and mutations.

#[allow(unused_imports)]
use super::{view::*, *};

impl FilesPanel {
    /// Creates the Files panel and loads the workspace root and site marks.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn new(session: &WorkspaceSession, site_publishing_enabled: bool) -> Self {
        Self::new_with_gitignore(session, site_publishing_enabled, false)
    }

    /// Creates the Files panel with an explicit initial `.gitignore` display mode,
    /// avoiding a duplicate startup directory scan when restoring persisted sessions.
    #[must_use]
    pub(crate) fn new_with_gitignore(
        session: &WorkspaceSession,
        site_publishing_enabled: bool,
        show_gitignored: bool,
    ) -> Self {
        let mut tree = FilesTree::new();
        tree.show_gitignored = show_gitignored;
        tree.refresh(session);
        let site = if site_publishing_enabled {
            SiteMarks::load(session)
        } else {
            SiteMarks::default()
        };
        let mut panel = Self {
            tree,
            workspace_label: workspace_name(session.root()),
            active: None,
            selected: None,
            selected_kind: None,
            dirty_paths: HashSet::new(),
            site,
            site_enabled: site_publishing_enabled,
            row_hidden: HashMap::new(),
            context_menu: None,
            workspace_menu_open: false,
            dialog: None,
            dialog_input: TextEdit::new(""),
            drag_destination: None,
            hover_expand: None,
            error: None,
            nav_mode: FilesNavMode::Tree,
            focused_dir: None,
            scoped_entries: Vec::new(),
            note_titles: HashMap::new(),
            note_titles_rx: None,
            waker: None,
            quick_access_collapsed: false,
        };
        panel.sync_open_documents(session);
        panel.rebuild_row_hidden(session);
        panel
    }

    /// Installs the Rune [`rune::Waker`] so off-thread Markdown title probes wake `poll_all`.
    pub(crate) fn install_waker(&mut self, waker: rune::Waker) {
        self.waker = Some(waker);
    }

    /// Drains any completed off-thread Markdown note-title batch, returning `true` when changed.
    pub(crate) fn poll_note_titles(&mut self) -> bool {
        let Some(rx) = &self.note_titles_rx else {
            return false;
        };
        let Ok(batch) = rx.try_recv() else {
            return false;
        };
        self.note_titles_rx = None;
        let mut changed = false;
        for (rel, title) in batch {
            if self.note_titles.insert(rel, title.clone()) != Some(title) {
                changed = true;
            }
        }
        changed
    }

    /// Whether off-thread Markdown note-title probing has completed and drained.
    #[cfg(test)]
    #[must_use]
    pub(crate) const fn is_note_titles_settled(&self) -> bool {
        self.note_titles_rx.is_none()
    }

    /// Current Files sidebar navigation mode (`DrillDown` or `Tree`).
    #[cfg(test)]
    #[must_use]
    pub(crate) const fn nav_mode(&self) -> FilesNavMode {
        self.nav_mode
    }

    /// Switches between [`FilesNavMode::DrillDown`] and [`FilesNavMode::Tree`].
    pub(crate) fn set_nav_mode(&mut self, mode: FilesNavMode, session: &WorkspaceSession) {
        self.nav_mode = mode;
        if mode == FilesNavMode::DrillDown {
            self.reload_scoped_entries(session);
        }
    }

    /// Toggles between [`FilesNavMode::DrillDown`] and [`FilesNavMode::Tree`].
    pub(crate) fn toggle_nav_mode(&mut self, session: &WorkspaceSession) {
        let next = match self.nav_mode {
            FilesNavMode::DrillDown => FilesNavMode::Tree,
            FilesNavMode::Tree => FilesNavMode::DrillDown,
        };
        self.set_nav_mode(next, session);
    }

    /// Cached extracted H1/frontmatter title for a workspace-relative Markdown path.
    #[must_use]
    pub(crate) fn cached_note_title(&self, rel: &str) -> Option<&str> {
        self.note_titles.get(rel).and_then(|v| v.as_deref())
    }

    /// Drills into `dir` (`None` = workspace root) in [`FilesNavMode::DrillDown`].
    pub(crate) fn drill_into(&mut self, dir: Option<WorkspacePath>, session: &WorkspaceSession) {
        self.focused_dir = dir;
        self.close_menus();
        self.reload_scoped_entries(session);
    }

    /// Steps up to the parent directory in [`FilesNavMode::DrillDown`].
    pub(crate) fn drill_up(&mut self, session: &WorkspaceSession) {
        let parent = self.focused_dir.as_ref().and_then(WorkspacePath::parent);
        self.drill_into(parent, session);
    }

    /// Toggles whether the ★ Starred & Recent quick-access strip is collapsed.
    pub(crate) fn toggle_quick_access(&mut self) {
        self.quick_access_collapsed = !self.quick_access_collapsed;
    }

    fn reload_scoped_entries(&mut self, session: &WorkspaceSession) {
        let mut entries = session
            .list_dir_for_tree(self.focused_dir.as_ref(), self.tree.show_gitignored())
            .unwrap_or_default();
        // If focused_dir no longer exists, fall back cleanly to workspace root.
        if entries.is_empty()
            && self.focused_dir.is_some()
            && self
                .focused_dir
                .as_ref()
                .is_some_and(|p| !session.absolute(p).is_dir())
        {
            self.focused_dir = None;
            entries = session
                .list_dir_for_tree(None, self.tree.show_gitignored())
                .unwrap_or_default();
        }
        // Populate bounded H1/frontmatter title cache for visible Markdown children off-thread
        // in live UI windows (zero main-thread file opens!).
        let mut to_probe: Vec<(String, PathBuf)> = Vec::new();
        for entry in &entries {
            if entry.kind == EntryKind::Markdown && to_probe.len() < 120 {
                let key = entry.path.as_str().to_owned();
                if !self.note_titles.contains_key(&key) {
                    to_probe.push((key, session.absolute(&entry.path)));
                }
            }
        }
        if !to_probe.is_empty() {
            if self.waker.is_some() && !(cfg!(test) || rune::is_headless()) {
                for (key, _) in &to_probe {
                    self.note_titles.insert(key.clone(), None);
                }
                let (tx, rx) = std::sync::mpsc::channel();
                self.note_titles_rx = Some(rx);
                let waker = self.waker.clone();
                let _ = rune::task::spawn("pica-files-note-titles", move || {
                    let results: Vec<(String, Option<String>)> = to_probe
                        .into_iter()
                        .map(|(k, abs)| (k, read_markdown_head_title(&abs)))
                        .collect();
                    let _ = tx.send(results);
                    if let Some(w) = waker {
                        w();
                    }
                });
            } else {
                for (key, abs) in to_probe {
                    self.note_titles.insert(key, read_markdown_head_title(&abs));
                }
            }
        }
        self.scoped_entries = entries;
    }

    /// Underlying lazy flattened tree model.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn tree(&self) -> &FilesTree {
        &self.tree
    }

    /// Visible flattened tree rows.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn rows(&self) -> &[FilesTreeRow] {
        self.tree.rows()
    }

    /// Whether `dir` is currently expanded.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn is_expanded(&self, dir: &WorkspacePath) -> bool {
        self.tree.is_expanded(dir)
    }

    /// Whether `.gitignore`-matched entries are shown in the interactive tree.
    #[must_use]
    pub(crate) fn show_gitignored(&self) -> bool {
        self.tree.show_gitignored()
    }

    /// Currently selected workspace entry, if any.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn selected_path(&self) -> Option<&WorkspacePath> {
        self.selected.as_ref()
    }

    /// Active document path highlighted in the tree, if any.
    #[must_use]
    pub(crate) fn active_path(&self) -> Option<&WorkspacePath> {
        self.active.as_ref()
    }

    /// Active modal dialog, if open.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn dialog(&self) -> Option<&FilesDialog> {
        self.dialog.as_ref()
    }

    /// Current modal dialog input text (Create/Rename name or Move filter).
    #[cfg(test)]
    #[must_use]
    pub(crate) fn dialog_input_text(&self) -> &str {
        &self.dialog_input.text
    }

    /// Active context menu target, if open.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn context_menu(&self) -> Option<&ContextMenuState> {
        self.context_menu.as_ref()
    }

    /// Panel-level error banner text, if set.
    #[must_use]
    pub(crate) fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Banner text shown while `.pica-site.toml` fails to parse or cannot be read.
    #[must_use]
    pub(crate) fn site_config_error(&self) -> Option<String> {
        if !self.site_enabled {
            return None;
        }
        let message = self.site.error.clone()?;
        Some(i18n_text(
            "site_visibility.config_error",
            &[("message".to_owned(), message)],
            ".pica-site.toml cannot be read.",
        ))
    }

    /// Website-hidden reason cached for `path`, if hidden.
    #[must_use]
    pub(crate) fn site_reason(&self, path: &WorkspacePath) -> Option<&SiteReason> {
        self.row_hidden.get(path)
    }

    /// Syncs dirty flags and website-visibility marks against `session` and
    /// plugin activation state.
    pub(crate) fn sync_from_session(
        &mut self,
        session: &WorkspaceSession,
        site_publishing_enabled: bool,
    ) {
        let plugin_changed = self.site_enabled != site_publishing_enabled;
        self.site_enabled = site_publishing_enabled;
        if plugin_changed {
            self.reload_site_marks(session);
        }
        self.sync_open_documents(session);
        self.rebuild_row_hidden(session);
    }

    /// Highlights the active workspace file and selects it for `F2` rename.
    pub(crate) fn set_active(&mut self, path: Option<WorkspacePath>) {
        if let Some(p) = path.as_ref() {
            self.select_path(p);
        }
        self.active = path;
    }

    /// Highlights the active workspace file and, in [`FilesNavMode::DrillDown`],
    /// automatically scopes `focused_dir` to its parent folder so nested files
    /// opened via Quick Open, Breadcrumbs, or Search are immediately visible.
    pub(crate) fn set_active_in_session(
        &mut self,
        path: Option<WorkspacePath>,
        session: &WorkspaceSession,
    ) {
        if self.nav_mode == FilesNavMode::DrillDown
            && let Some(p) = path.as_ref()
        {
            let target_dir = p.parent();
            if self.focused_dir != target_dir {
                self.focused_dir = target_dir;
                self.reload_scoped_entries(session);
            }
        }
        self.set_active(path);
        self.rebuild_row_hidden(session);
    }

    /// Follows the active file: expands collapsed ancestors, selects it, and
    /// returns its visible row index so the host can scroll it into view.
    pub(crate) fn follow_active(
        &mut self,
        path: Option<&WorkspacePath>,
        session: &WorkspaceSession,
    ) -> Option<usize> {
        let path = path?;
        let index = self.tree.reveal_path(path, session)?;
        self.active = Some(path.clone());
        self.selected_kind = self.tree.rows().get(index).map(|row| row.entry.kind);
        self.selected = Some(path.clone());
        if self.nav_mode == FilesNavMode::DrillDown {
            let target_dir = if self.selected_kind == Some(EntryKind::Directory) {
                Some(path.clone())
            } else {
                path.parent()
            };
            if self.focused_dir != target_dir {
                self.focused_dir = target_dir;
                self.reload_scoped_entries(session);
            }
        }
        self.rebuild_row_hidden(session);
        Some(index)
    }

    /// Restores the `.gitignore` display preference without emitting an action.
    pub(crate) fn restore_gitignore_visibility(
        &mut self,
        show: bool,
        session: &WorkspaceSession,
    ) -> bool {
        let changed = self.tree.set_show_gitignored(show, session);
        if changed {
            if self.nav_mode == FilesNavMode::DrillDown {
                self.reload_scoped_entries(session);
            }
            self.rebuild_row_hidden(session);
        }
        changed
    }

    /// Toggles `.gitignore` entry visibility and returns the persistence action.
    pub(crate) fn toggle_gitignore_visibility(
        &mut self,
        session: &WorkspaceSession,
    ) -> Option<FilesAction> {
        let next = !self.tree.show_gitignored();
        if self.tree.set_show_gitignored(next, session) {
            if self.nav_mode == FilesNavMode::DrillDown {
                self.reload_scoped_entries(session);
            }
            self.rebuild_row_hidden(session);
            Some(FilesAction::GitIgnoreVisibilityChanged(next))
        } else {
            None
        }
    }

    /// Collapses every directory in the tree.
    pub(crate) fn collapse_all(&mut self, session: &WorkspaceSession) {
        self.tree.collapse_all(session);
        self.rebuild_row_hidden(session);
    }

    /// Re-reads the workspace tree, open dirty flags, and `.pica-site.toml`.
    pub(crate) fn refresh(&mut self, session: &WorkspaceSession) {
        self.workspace_label = workspace_name(session.root());
        self.tree.refresh(session);
        self.note_titles.clear();
        if self.nav_mode == FilesNavMode::DrillDown {
            self.reload_scoped_entries(session);
        }
        self.reload_site_marks(session);
        self.sync_open_documents(session);
        self.rebuild_row_hidden(session);
    }

    /// Applies an incremental watcher batch to the tree and site marks.
    pub(crate) fn refresh_changes(&mut self, changes: &FileChanges, session: &WorkspaceSession) {
        self.tree.apply_changes(changes, session);
        match changes {
            FileChanges::None => {}
            FileChanges::Rescan => self.note_titles.clear(),
            FileChanges::Paths(paths) => {
                for p in paths {
                    self.note_titles.remove(p.as_str());
                }
            }
        }
        if self.nav_mode == FilesNavMode::DrillDown {
            self.reload_scoped_entries(session);
        }
        self.reload_site_marks(session);
        self.sync_open_documents(session);
        self.rebuild_row_hidden(session);
    }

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

    /// Activates `path` via keyboard (`Enter`): toggles folders, opens files.
    pub(crate) fn activate_row(
        &mut self,
        path: &WorkspacePath,
        session: &WorkspaceSession,
    ) -> Option<FilesAction> {
        let kind = self.kind_of(path)?;
        if kind == EntryKind::Directory {
            self.toggle_directory(path, session);
            None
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

    // ── Create dialog ────────────────────────────────────────────────────────

    /// Opens the Create modal dialog inside `directory` (`None` = root).
    pub(crate) fn start_create(&mut self, kind: CreateKind, directory: Option<WorkspacePath>) {
        self.close_menus();
        self.error = None;
        self.dialog_input = TextEdit::new("");
        self.dialog = Some(FilesDialog::Create(CreateDialogState {
            kind,
            directory,
            error: None,
        }));
    }

    /// Opens the Create modal dialog using the current tree selection or focused drill-down folder.
    pub(crate) fn start_create_in_selection(&mut self, kind: CreateKind) {
        let directory = if self.nav_mode == FilesNavMode::DrillDown {
            self.focused_dir.clone()
        } else {
            self.selected.as_ref().and_then(|path| {
                if self.selected_kind == Some(EntryKind::Directory) {
                    Some(path.clone())
                } else {
                    path.parent()
                }
            })
        };
        self.start_create(kind, directory);
    }

    /// Validates and creates the entry in the active Create dialog.
    pub(crate) fn confirm_create(&mut self, session: &mut WorkspaceSession) -> Vec<FilesAction> {
        let Some(FilesDialog::Create(create)) = self.dialog.clone() else {
            return Vec::new();
        };
        let validated = match validated_name(&self.dialog_input.text, create.kind) {
            Ok(name) => name,
            Err(key) => {
                self.set_dialog_error(Some(tr(key)));
                return Vec::new();
            }
        };
        let relative = join_name(create.directory.as_ref(), &validated);
        let created = session.resolve(&relative).and_then(|path| {
            match create.kind {
                CreateKind::MarkdownFile => session.create_file(&path, "", false)?,
                CreateKind::Directory => session.create_dir(&path)?,
            }
            Ok(path)
        });
        let path = match created {
            Ok(path) => path,
            Err(error) => {
                self.set_dialog_error(Some(create_error(create.kind, &error)));
                return Vec::new();
            }
        };
        if let Some(dir) = create.directory.as_ref() {
            self.tree.expand_with_ancestors(dir);
        }
        if create.kind == CreateKind::Directory {
            self.tree.expand(path.clone());
        }
        self.tree.refresh(session);
        if self.nav_mode == FilesNavMode::DrillDown {
            self.reload_scoped_entries(session);
        }
        self.selected = Some(path.clone());
        self.selected_kind = Some(match create.kind {
            CreateKind::Directory => EntryKind::Directory,
            CreateKind::MarkdownFile => EntryKind::Markdown,
        });
        self.close_dialog();
        self.error = None;
        self.sync_open_documents(session);
        self.rebuild_row_hidden(session);
        let mut actions = vec![FilesAction::FilesMutated];
        if create.kind == CreateKind::MarkdownFile {
            actions.push(FilesAction::OpenFile(path.as_str().to_owned()));
        }
        actions
    }

    // ── Rename & incomplete scan confirmation ────────────────────────────────

    /// Starts renaming the selected row, or the active document (`F2` target).
    pub(crate) fn start_rename_selected(&mut self) {
        let target = self.selected.clone().or_else(|| self.active.clone());
        if let Some(path) = target {
            self.start_rename(path);
        }
    }

    /// Opens the Rename modal dialog with the Markdown stem pre-selected.
    pub(crate) fn start_rename(&mut self, from: WorkspacePath) {
        self.close_menus();
        self.error = None;
        self.select_path(&from);
        let mut edit = TextEdit::new(from.file_name());
        let sel = rename_selection(&from);
        edit.anchor = sel.start;
        edit.focus = sel.end;
        self.dialog_input = edit;
        self.dialog = Some(FilesDialog::Rename(RenameDialogState {
            from,
            extension_approved: None,
            error: None,
        }));
    }

    /// Non-blocking extension-change warning for the active Rename dialog.
    #[must_use]
    pub(crate) fn rename_warning(&self) -> Option<String> {
        let FilesDialog::Rename(rename) = self.dialog.as_ref()? else {
            return None;
        };
        markdown_extension_warning(&rename.from, &self.dialog_input.text)
    }

    /// Validates and commits the Rename dialog, enforcing the two-step
    /// extension-change warning and workspace-wide Markdown reference rewrite.
    pub(crate) fn confirm_rename(&mut self, session: &mut WorkspaceSession) -> Vec<FilesAction> {
        let Some(FilesDialog::Rename(rename)) = self.dialog.clone() else {
            return Vec::new();
        };
        if self.dialog_input.text == rename.from.file_name() {
            self.close_dialog();
            return Vec::new();
        }
        let name = match validated_entry_name(&self.dialog_input.text) {
            Ok(valid) => valid.to_owned(),
            Err(key) => {
                self.set_dialog_error(Some(tr(key)));
                return Vec::new();
            }
        };
        if markdown_extension_warning(&rename.from, &name).is_some()
            && rename.extension_approved.as_deref() != Some(name.as_str())
        {
            if let Some(FilesDialog::Rename(state)) = self.dialog.as_mut() {
                state.extension_approved = Some(name);
                state.error = None;
            }
            return Vec::new();
        }
        let relative = join_name(rename.from.parent().as_ref(), &name);
        match self.relocate_entry(session, &rename.from, &relative, false) {
            Ok(actions) => {
                if !matches!(self.dialog, Some(FilesDialog::IncompleteRename(_))) {
                    self.close_dialog();
                }
                actions
            }
            Err(error) => {
                self.set_dialog_error(Some(path_error(
                    "files.rename_failed",
                    "rename",
                    &rename.from,
                    &error,
                )));
                Vec::new()
            }
        }
    }

    /// Confirms the explicit Incomplete Scan dialog and proceeds with the
    /// rename using `RenameReferences::allow_incomplete`.
    pub(crate) fn confirm_incomplete_rename(
        &mut self,
        session: &mut WorkspaceSession,
    ) -> Vec<FilesAction> {
        let Some(FilesDialog::IncompleteRename(pending)) = self.dialog.take() else {
            return Vec::new();
        };
        self.dialog_input = TextEdit::new("");
        match self.relocate_entry(session, &pending.from, &pending.relative, true) {
            Ok(actions) => actions,
            Err(error) => {
                self.tree.refresh(session);
                if self.nav_mode == FilesNavMode::DrillDown {
                    self.reload_scoped_entries(session);
                }
                self.rebuild_row_hidden(session);
                let msg = path_error("files.move_failed", "move", &pending.from, &error);
                self.error = Some(msg.clone());
                vec![FilesAction::ShowNotice(msg)]
            }
        }
    }

    // ── Move-to-Folder dialog & DnD move / external import ───────────────────

    /// Opens the interactive Move-to-Folder modal picker for `from`.
    pub(crate) fn start_move_dialog(&mut self, from: WorkspacePath, session: &WorkspaceSession) {
        self.close_menus();
        self.error = None;
        self.select_path(&from);
        let options = collect_move_folders(session, self.tree.show_gitignored(), &from);
        let filtered: Vec<usize> = (0..options.len()).collect();
        let selected = filtered
            .iter()
            .position(|&idx| options[idx].refusal.is_none())
            .unwrap_or(0);
        self.dialog_input = TextEdit::new("");
        self.dialog = Some(FilesDialog::MoveToFolder(MoveDialogState {
            from,
            options,
            filtered,
            selected,
            error: None,
        }));
    }

    /// Re-filters destinations in the Move-to-Folder picker against `dialog_input`.
    pub(crate) fn update_move_filter(&mut self) {
        let Some(FilesDialog::MoveToFolder(state)) = self.dialog.as_mut() else {
            return;
        };
        let query = self.dialog_input.text.trim().to_lowercase();
        state.filtered = state
            .options
            .iter()
            .enumerate()
            .filter(|(_, opt)| query.is_empty() || opt.label.to_lowercase().contains(&query))
            .map(|(i, _)| i)
            .collect();
        state.selected = state
            .filtered
            .iter()
            .position(|&idx| state.options[idx].refusal.is_none())
            .unwrap_or(0);
        state.error = None;
    }

    /// Moves the Move-to-Folder picker selection up or down.
    pub(crate) fn step_move_selection(&mut self, delta: isize) {
        let Some(FilesDialog::MoveToFolder(state)) = self.dialog.as_mut() else {
            return;
        };
        if state.filtered.is_empty() {
            state.selected = 0;
            return;
        }
        let len = state.filtered.len() as isize;
        state.selected = (state.selected as isize + delta).rem_euclid(len) as usize;
        state.error = None;
    }

    /// Commits the highlighted destination in the Move-to-Folder picker.
    pub(crate) fn confirm_move_dialog(
        &mut self,
        session: &mut WorkspaceSession,
    ) -> Vec<FilesAction> {
        let Some(FilesDialog::MoveToFolder(state)) = self.dialog.clone() else {
            return Vec::new();
        };
        let Some(option) = state
            .filtered
            .get(state.selected)
            .and_then(|&idx| state.options.get(idx))
        else {
            return Vec::new();
        };
        if let Some(refusal) = option.refusal {
            self.set_dialog_error(Some(move_refusal_message(refusal)));
            return Vec::new();
        }
        self.close_dialog();
        self.move_entry(session, &state.from, option.target.as_ref())
    }

    /// Moves `from` into `target` (`None` = workspace root), validating via
    /// [`move_plan`] and rewriting workspace-wide Markdown references.
    pub(crate) fn move_entry(
        &mut self,
        session: &mut WorkspaceSession,
        from: &WorkspacePath,
        target: Option<&WorkspacePath>,
    ) -> Vec<FilesAction> {
        self.drag_destination = None;
        self.hover_expand = None;
        let relative = match move_plan(from, target) {
            Ok(rel) => rel,
            Err(refusal) => return vec![FilesAction::ShowNotice(move_refusal_message(refusal))],
        };
        if let Some(dir) = target {
            self.tree.expand_with_ancestors(dir);
        }
        match self.relocate_entry(session, from, &relative, false) {
            Ok(actions) => actions,
            Err(error) => {
                self.tree.refresh(session);
                if self.nav_mode == FilesNavMode::DrillDown {
                    self.reload_scoped_entries(session);
                }
                self.rebuild_row_hidden(session);
                let msg = path_error("files.move_failed", "move", from, &error);
                self.error = Some(msg.clone());
                vec![FilesAction::ShowNotice(msg)]
            }
        }
    }

    /// Imports external OS files/folders dropped onto `target` via `ImportPlan`.
    pub(crate) fn import_external(
        &mut self,
        session: &WorkspaceSession,
        sources: &[PathBuf],
        target: Option<&WorkspacePath>,
    ) -> Vec<FilesAction> {
        self.drag_destination = None;
        self.hover_expand = None;
        if sources.is_empty() {
            return Vec::new();
        }
        let outcome = session
            .plan_import(sources, target)
            .and_then(|plan| plan.run());
        if let Some(dir) = target {
            self.tree.expand_with_ancestors(dir);
        }
        self.tree.refresh(session);
        if self.nav_mode == FilesNavMode::DrillDown {
            self.reload_scoped_entries(session);
        }
        self.rebuild_row_hidden(session);
        match outcome {
            Ok(outcome) => {
                if let Some(first) = outcome.created.first() {
                    self.select_path(first);
                }
                self.error = None;
                let mut actions = vec![FilesAction::FilesMutated];
                if !outcome.skipped.is_empty() {
                    actions.push(FilesAction::ShowNotice(skipped_import_notice(
                        outcome.skipped.len(),
                    )));
                }
                actions
            }
            Err(WorkspaceError::Cancelled) => Vec::new(),
            Err(error) => {
                let msg = import_error(target, &error);
                self.error = Some(msg.clone());
                vec![FilesAction::ShowNotice(msg)]
            }
        }
    }

    // ── Move to Trash ────────────────────────────────────────────────────────

    /// Opens the Move-to-Trash confirmation dialog for `path`.
    pub(crate) fn start_delete(&mut self, path: WorkspacePath) {
        self.close_menus();
        self.error = None;
        self.dialog_input = TextEdit::new("");
        self.dialog = Some(FilesDialog::Delete(DeleteDialogState { path }));
    }

    /// Moves the confirmed entry to the system trash through `WorkspaceSession`.
    pub(crate) fn confirm_delete(&mut self, session: &mut WorkspaceSession) -> Vec<FilesAction> {
        let Some(FilesDialog::Delete(delete)) = self.dialog.clone() else {
            return Vec::new();
        };
        match session.delete(&delete.path) {
            Ok(()) => {
                if self
                    .selected
                    .as_ref()
                    .is_some_and(|sel| sel.rebase(&delete.path, &delete.path).is_some())
                {
                    self.selected = None;
                    self.selected_kind = None;
                }
                self.close_dialog();
                self.tree.refresh(session);
                self.note_titles.remove(delete.path.as_str());
                if self.nav_mode == FilesNavMode::DrillDown {
                    self.reload_scoped_entries(session);
                }
                self.reload_site_marks(session);
                self.sync_open_documents(session);
                self.rebuild_row_hidden(session);
                self.error = None;
                vec![FilesAction::FilesMutated]
            }
            Err(error) => {
                let msg = path_error("files.delete_failed", "delete", &delete.path, &error);
                self.close_dialog();
                self.error = Some(msg.clone());
                vec![FilesAction::ShowNotice(msg)]
            }
        }
    }

    // ── Website visibility toggle ────────────────────────────────────────────

    /// Hides or shows `path` on the published website via `.pica-site.toml`.
    pub(crate) fn toggle_site_visibility(
        &mut self,
        session: &WorkspaceSession,
        path: &WorkspacePath,
        kind: EntryKind,
    ) -> Vec<FilesAction> {
        if !self.site_enabled || !matches!(kind, EntryKind::Markdown | EntryKind::Directory) {
            return Vec::new();
        }
        let reason = self.compute_site_reason(session, path, kind);
        if let Some(blocker) = reason.as_ref().and_then(SiteReason::blocker) {
            return vec![FilesAction::ShowNotice(blocker)];
        }
        let hide = reason.is_none();
        match session.set_site_hidden(path, kind == EntryKind::Directory, hide) {
            Ok(list) => {
                self.site.list = list;
                self.site.error = None;
                self.error = None;
                self.rebuild_row_hidden(session);
                vec![
                    FilesAction::ToggleSiteVisibility(path.as_str().to_owned()),
                    FilesAction::FilesMutated,
                ]
            }
            Err(error) => {
                let message = i18n_text(
                    "site_visibility.write_failed",
                    &[("message".to_owned(), error.to_string())],
                    "The website list could not be saved.",
                );
                self.error = Some(message.clone());
                vec![FilesAction::ShowNotice(message)]
            }
        }
    }

    // ── Live dialog validation ───────────────────────────────────────────────

    /// Live-validates the active Create/Rename/Move dialog after text changes.
    /// Whether a Files modal dialog (New File, New Folder, Rename, Delete) is open.
    #[must_use]
    pub(crate) fn has_active_dialog(&self) -> bool {
        self.dialog.is_some()
    }

    pub(crate) fn validate_active_dialog(&mut self, session: &WorkspaceSession) {
        match self.dialog.clone() {
            Some(FilesDialog::Create(create)) => {
                let err = validated_name(&self.dialog_input.text, create.kind)
                    .map_err(tr)
                    .and_then(|name| {
                        let rel = join_name(create.directory.as_ref(), &name);
                        session
                            .resolve(&rel)
                            .and_then(|p| session.check_create(&p))
                            .map_err(|e| create_error(create.kind, &e))
                    })
                    .err();
                self.set_dialog_error(err);
            }
            Some(FilesDialog::Rename(rename)) => {
                let err = if self.dialog_input.text == rename.from.file_name() {
                    None
                } else {
                    validated_entry_name(&self.dialog_input.text)
                        .map_err(tr)
                        .and_then(|name| {
                            let rel = join_name(rename.from.parent().as_ref(), name);
                            session
                                .resolve(&rel)
                                .and_then(|p| session.check_rename(&rename.from, &p))
                                .map_err(|e| {
                                    path_error("files.rename_failed", "rename", &rename.from, &e)
                                })
                        })
                        .err()
                };
                if let Some(FilesDialog::Rename(state)) = self.dialog.as_mut() {
                    if state.extension_approved.as_deref() != Some(self.dialog_input.text.trim()) {
                        state.extension_approved = None;
                    }
                    state.error = err;
                }
            }
            Some(FilesDialog::MoveToFolder(_)) => self.update_move_filter(),
            _ => {}
        }
    }

    // ── Internal helpers ─────────────────────────────────────────────────────

    fn relocate_entry(
        &mut self,
        session: &mut WorkspaceSession,
        from: &WorkspacePath,
        relative: &str,
        allow_incomplete: bool,
    ) -> Result<Vec<FilesAction>, WorkspaceError> {
        let to = session.resolve(relative)?;
        session.check_rename(from, &to)?;
        let plan = session.plan_rename_references(from, &to)?;
        let plan = if allow_incomplete {
            plan.allow_incomplete()
        } else {
            plan
        };
        match session.apply_rename_references(plan) {
            Ok(changed_documents) => {
                self.tree.path_renamed(from, &to, session);
                self.note_titles.remove(from.as_str());
                self.note_titles.remove(to.as_str());
                if self.nav_mode == FilesNavMode::DrillDown {
                    if let Some(fd) = self.focused_dir.take() {
                        self.focused_dir = Some(fd.rebase(from, &to).unwrap_or(fd));
                    }
                    self.reload_scoped_entries(session);
                }
                self.selected = self
                    .selected
                    .take()
                    .map(|p| p.rebase(from, &to).unwrap_or(p));
                self.active = self.active.take().map(|p| p.rebase(from, &to).unwrap_or(p));
                self.select_path(&to);
                self.reload_site_marks(session);
                self.sync_open_documents(session);
                self.rebuild_row_hidden(session);
                self.error = None;
                Ok(vec![
                    FilesAction::Renamed {
                        from: from.as_str().to_owned(),
                        to: to.as_str().to_owned(),
                        changed_documents,
                    },
                    FilesAction::FilesMutated,
                ])
            }
            Err(WorkspaceError::IncompleteRenamePlan { skipped }) => {
                self.dialog_input = TextEdit::new("");
                self.dialog = Some(FilesDialog::IncompleteRename(IncompleteRenameState {
                    from: from.clone(),
                    relative: relative.to_owned(),
                    skipped,
                }));
                Ok(Vec::new())
            }
            Err(error) => Err(error),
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

    pub(super) fn select_path(&mut self, path: &WorkspacePath) {
        self.selected_kind = self.kind_of(path);
        self.selected = Some(path.clone());
    }

    fn kind_of(&self, path: &WorkspacePath) -> Option<EntryKind> {
        self.scoped_entries
            .iter()
            .find(|e| &e.path == path)
            .map(|e| e.kind)
            .or_else(|| {
                self.tree
                    .rows()
                    .iter()
                    .find(|row| &row.entry.path == path)
                    .map(|row| row.entry.kind)
            })
    }

    fn selected_index(&self) -> Option<usize> {
        self.selected.as_ref().and_then(|s| self.tree.row_index(s))
    }

    fn selected_visible_path(&self) -> Option<WorkspacePath> {
        let index = self.selected_index()?;
        self.tree.rows().get(index).map(|r| r.entry.path.clone())
    }

    fn set_dialog_error(&mut self, error: Option<String>) {
        match self.dialog.as_mut() {
            Some(FilesDialog::Create(s)) => s.error = error,
            Some(FilesDialog::Rename(s)) => s.error = error,
            Some(FilesDialog::MoveToFolder(s)) => s.error = error,
            _ => {}
        }
    }

    fn reload_site_marks(&mut self, session: &WorkspaceSession) {
        self.site = if self.site_enabled {
            SiteMarks::load(session)
        } else {
            SiteMarks::default()
        };
    }

    pub(crate) fn sync_open_documents(&mut self, session: &WorkspaceSession) {
        self.dirty_paths.clear();
        for (id, path) in session.open_documents() {
            if session.document(id).is_some_and(|doc| doc.is_dirty()) {
                self.dirty_paths.insert(path.clone());
            }
        }
    }

    fn compute_site_reason(
        &mut self,
        session: &WorkspaceSession,
        path: &WorkspacePath,
        kind: EntryKind,
    ) -> Option<SiteReason> {
        if !self.site_enabled {
            return None;
        }
        let front_matter = if kind == EntryKind::Markdown {
            session
                .open_documents()
                .find(|(_, p)| *p == path)
                .and_then(|(id, _)| session.document(id))
                .map(|doc| page_hidden_by_front_matter(doc.syntax(), doc.text()))
                .unwrap_or_else(|| {
                    *self
                        .site
                        .front_matter
                        .entry(path.clone())
                        .or_insert_with(|| session.front_matter_hides(path))
                })
        } else {
            false
        };
        SiteReason::of(&self.site.list, path.as_str(), front_matter)
    }

    fn rebuild_row_hidden(&mut self, session: &WorkspaceSession) {
        self.row_hidden.clear();
        if !self.site_enabled {
            return;
        }
        let open_fm: HashMap<WorkspacePath, bool> = session
            .open_documents()
            .filter_map(|(id, path)| {
                let doc = session.document(id)?;
                Some((
                    path.clone(),
                    page_hidden_by_front_matter(doc.syntax(), doc.text()),
                ))
            })
            .collect();
        let mut entries: Vec<(WorkspacePath, EntryKind)> = self
            .tree
            .rows()
            .iter()
            .map(|r| (r.entry.path.clone(), r.entry.kind))
            .collect();
        for entry in &self.scoped_entries {
            if !entries.iter().any(|(p, _)| p == &entry.path) {
                entries.push((entry.path.clone(), entry.kind));
            }
        }
        for (path, kind) in entries {
            let front_matter = if kind == EntryKind::Markdown {
                open_fm.get(&path).copied().unwrap_or_else(|| {
                    *self
                        .site
                        .front_matter
                        .entry(path.clone())
                        .or_insert_with(|| session.front_matter_hides(&path))
                })
            } else {
                false
            };
            if let Some(reason) = SiteReason::of(&self.site.list, path.as_str(), front_matter) {
                self.row_hidden.insert(path, reason);
            }
        }
    }
}

pub(super) fn collect_move_folders(
    session: &WorkspaceSession,
    show_gitignored: bool,
    from: &WorkspacePath,
) -> Vec<MoveFolderOption> {
    let mut out = vec![MoveFolderOption {
        target: None,
        label: tr("files.workspace_root"),
        refusal: move_plan(from, None).err(),
    }];
    let mut stack: Vec<Option<WorkspacePath>> = vec![None];
    while let Some(dir) = stack.pop() {
        if out.len() >= MAX_MOVE_FOLDERS {
            break;
        }
        let Ok(entries) = session.list_dir_for_tree(dir.as_ref(), show_gitignored) else {
            continue;
        };
        let mut subdirs = Vec::new();
        for entry in entries {
            if entry.kind != EntryKind::Directory {
                continue;
            }
            let refusal = move_plan(from, Some(&entry.path)).err();
            let path = entry.path;
            out.push(MoveFolderOption {
                label: path.as_str().to_owned(),
                refusal,
                target: Some(path.clone()),
            });
            if !matches!(refusal, Some(MoveRefusal::Itself | MoveRefusal::Descendant))
                && out.len() < MAX_MOVE_FOLDERS
            {
                subdirs.push(Some(path));
            }
        }
        for sub in subdirs.into_iter().rev() {
            stack.push(sub);
        }
    }
    out
}

pub(super) fn read_markdown_head_title(path: &Path) -> Option<String> {
    use std::io::Read as _;
    let mut file = std::fs::File::open(path).ok()?;
    let mut buf = [0u8; 2048];
    let n = file.read(&mut buf).ok()?;
    let head = String::from_utf8_lossy(&buf[..n]);
    pica_workspace::extract_markdown_title(&head)
}
