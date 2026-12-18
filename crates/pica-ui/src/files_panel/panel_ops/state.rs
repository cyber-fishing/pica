//! `FilesPanel` construction, mode/folder synchronization, dirty/site-mark caches, and accessors.

use std::collections::{HashMap, HashSet};

use pica_workspace::{
    EntryKind, FileChanges, WorkspacePath, WorkspaceSession, page_hidden_by_front_matter,
};
use rune::TextEdit;

use crate::files_panel::note_titles::NoteTitleCache;
#[cfg(test)]
use crate::files_panel::{ContextMenuState, FilesTreeRow};
use crate::files_panel::{
    FilesAction, FilesDialog, FilesNavMode, FilesPanel, FilesTree, SiteMarks, SiteReason,
    workspace_name,
};
use crate::i18n::tr_fmt;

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
            note_titles: NoteTitleCache::new(),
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
        self.note_titles.poll()
    }

    /// Whether off-thread Markdown note-title probing has completed and drained.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn is_note_titles_settled(&self) -> bool {
        self.note_titles.is_settled()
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
        self.note_titles.get(rel)
    }

    /// Currently focused directory in [`FilesNavMode::DrillDown`] (`None` = root).
    #[cfg(test)]
    #[must_use]
    pub(crate) fn focused_dir(&self) -> Option<&WorkspacePath> {
        self.focused_dir.as_ref()
    }

    /// Target directory acted on by the sidebar's visible `[Gallery]` button (#543).
    #[must_use]
    pub(crate) fn target_gallery_dir(&self) -> Option<WorkspacePath> {
        match self.nav_mode {
            FilesNavMode::DrillDown => self.focused_dir.clone(),
            FilesNavMode::Tree => match self.selected_kind {
                Some(EntryKind::Directory) => self.selected.clone(),
                _ => self.selected.as_ref().and_then(WorkspacePath::parent),
            },
        }
    }

    /// Synchronizes the sidebar scope/selection to `folder` after explicit main-pane
    /// folder navigation, expanding only ancestors without collapsing unrelated branches (#544).
    pub(crate) fn sync_active_folder(
        &mut self,
        folder: Option<&WorkspacePath>,
        session: &WorkspaceSession,
    ) {
        match self.nav_mode {
            FilesNavMode::DrillDown => {
                let target = folder.cloned();
                if self.focused_dir != target {
                    self.focused_dir = target;
                    self.reload_scoped_entries(session);
                    self.rebuild_row_hidden(session);
                }
            }
            FilesNavMode::Tree => {
                if let Some(dir) = folder {
                    let _ = self.tree.reveal_path(dir, session);
                    self.selected = Some(dir.clone());
                    self.selected_kind = Some(EntryKind::Directory);
                    self.rebuild_row_hidden(session);
                } else {
                    self.selected = None;
                    self.selected_kind = None;
                }
            }
        }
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

    pub(super) fn reload_scoped_entries(&mut self, session: &WorkspaceSession) {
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
        self.note_titles
            .refresh_visible(&entries, session, self.waker.as_ref());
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
        Some(tr_fmt!("site_visibility.config_error", message => message))
    }

    /// Website-hidden reason cached for `path`, if hidden.
    #[must_use]
    pub(crate) fn site_reason(&self, path: &WorkspacePath) -> Option<&SiteReason> {
        self.row_hidden.get(path)
    }

    /// Whether a Files modal dialog (New File, New Folder, Rename, Delete) is open.
    #[must_use]
    pub(crate) fn has_active_dialog(&self) -> bool {
        self.dialog.is_some()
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
        self.note_titles.mark_all_stale();
        if self.nav_mode == FilesNavMode::DrillDown {
            self.reload_scoped_entries(session);
        }
        if self.site_enabled {
            self.reload_site_marks(session);
        }
        self.sync_open_documents(session);
        self.rebuild_row_hidden(session);
    }

    /// Applies an incremental watcher batch to the tree and site marks.
    pub(crate) fn refresh_changes(&mut self, changes: &FileChanges, session: &WorkspaceSession) {
        self.tree.apply_changes(changes, session);
        self.note_titles.mark_changes_stale(changes);
        if self.nav_mode == FilesNavMode::DrillDown {
            self.reload_scoped_entries(session);
        }
        if self.site_enabled {
            self.reload_site_marks(session);
        }
        self.sync_open_documents(session);
        self.rebuild_row_hidden(session);
    }

    pub(in crate::files_panel) fn select_path(&mut self, path: &WorkspacePath) {
        self.selected_kind = self.kind_of(path);
        self.selected = Some(path.clone());
    }

    pub(super) fn kind_of(&self, path: &WorkspacePath) -> Option<EntryKind> {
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

    pub(super) fn selected_index(&self) -> Option<usize> {
        self.selected.as_ref().and_then(|s| self.tree.row_index(s))
    }

    pub(super) fn selected_visible_path(&self) -> Option<WorkspacePath> {
        let index = self.selected_index()?;
        self.tree.rows().get(index).map(|r| r.entry.path.clone())
    }

    pub(super) fn set_dialog_error(&mut self, error: Option<String>) {
        match self.dialog.as_mut() {
            Some(FilesDialog::Create(s)) => s.error = error,
            Some(FilesDialog::Rename(s)) => s.error = error,
            Some(FilesDialog::MoveToFolder(s)) => s.error = error,
            _ => {}
        }
    }

    pub(super) fn reload_site_marks(&mut self, session: &WorkspaceSession) {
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

    pub(super) fn compute_site_reason(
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

    pub(super) fn rebuild_row_hidden(&mut self, session: &WorkspaceSession) {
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
