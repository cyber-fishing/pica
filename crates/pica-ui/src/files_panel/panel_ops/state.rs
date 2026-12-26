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
    FilesAction, FilesDialog, FilesPanel, FilesTree, SiteMarks, SiteReason, workspace_name,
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
            note_titles: NoteTitleCache::new(),
            waker: None,
            quick_access_collapsed: false,
        };
        panel.sync_open_documents(session);
        panel.refresh_note_titles(session);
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

    /// Cached extracted H1/frontmatter title for a workspace-relative Markdown path.
    #[must_use]
    pub(crate) fn cached_note_title(&self, rel: &str) -> Option<&str> {
        self.note_titles.get(rel)
    }

    /// Target directory acted on by the sidebar's visible `[Gallery]` button (#543).
    #[must_use]
    pub(crate) fn target_gallery_dir(&self) -> Option<WorkspacePath> {
        match self.selected_kind {
            Some(EntryKind::Directory) => self.selected.clone(),
            _ => self.selected.as_ref().and_then(WorkspacePath::parent),
        }
    }

    /// Synchronizes the sidebar selection to `folder` after explicit main-pane
    /// folder navigation, expanding only ancestors without collapsing unrelated branches (#544).
    pub(crate) fn sync_active_folder(
        &mut self,
        folder: Option<&WorkspacePath>,
        session: &WorkspaceSession,
    ) {
        if let Some(dir) = folder {
            let _ = self.tree.reveal_path(dir, session);
            self.selected = Some(dir.clone());
            self.selected_kind = Some(EntryKind::Directory);
            self.refresh_note_titles(session);
            self.rebuild_row_hidden(session);
        } else {
            self.selected = None;
            self.selected_kind = None;
        }
    }

    /// Toggles whether the ★ Starred & Recent quick-access strip is collapsed.
    pub(crate) fn toggle_quick_access(&mut self) {
        self.quick_access_collapsed = !self.quick_access_collapsed;
    }

    pub(super) fn refresh_note_titles(&mut self, session: &WorkspaceSession) {
        let entries: Vec<_> = self.tree.rows().iter().map(|r| r.entry.clone()).collect();
        self.note_titles
            .refresh_visible(&entries, session, self.waker.as_ref());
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

    /// Highlights the active workspace file and selects it for `F2` rename.
    pub(crate) fn set_active_in_session(
        &mut self,
        path: Option<WorkspacePath>,
        session: &WorkspaceSession,
    ) {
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
        self.refresh_note_titles(session);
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
            self.refresh_note_titles(session);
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
            self.refresh_note_titles(session);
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
        self.refresh_note_titles(session);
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
        self.refresh_note_titles(session);
        if self.site_enabled {
            self.refresh_site_marks_for_changes(changes, session);
        }
        self.sync_open_documents(session);
        self.rebuild_row_hidden(session);
    }

    pub(in crate::files_panel) fn select_path(&mut self, path: &WorkspacePath) {
        self.selected_kind = self.kind_of(path);
        self.selected = Some(path.clone());
    }

    pub(super) fn kind_of(&self, path: &WorkspacePath) -> Option<EntryKind> {
        self.tree
            .rows()
            .iter()
            .find(|row| &row.entry.path == path)
            .map(|row| row.entry.kind)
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

    pub(in crate::files_panel) fn refresh_site_marks_for_changes(
        &mut self,
        changes: &FileChanges,
        session: &WorkspaceSession,
    ) {
        match changes {
            FileChanges::None => {}
            FileChanges::Rescan => self.reload_site_marks(session),
            FileChanges::Paths(paths) => {
                if paths
                    .iter()
                    .any(|p| p.as_str() == pica_workspace::SITE_CONFIG_FILE)
                {
                    self.site.reload_config(session);
                }
                self.site.front_matter.retain(|cached, _| {
                    !paths.iter().any(|p| {
                        cached == p
                            || cached
                                .as_str()
                                .strip_prefix(p.as_str())
                                .is_some_and(|rest| rest.starts_with('/'))
                    })
                });
            }
        }
    }

    pub(crate) fn sync_open_documents(&mut self, session: &WorkspaceSession) {
        self.dirty_paths.clear();
        for (id, path) in session.open_documents() {
            if session.document(id).is_some_and(|doc| doc.is_dirty()) {
                self.dirty_paths.insert(path.clone());
            }
        }
    }

    pub(in crate::files_panel) fn compute_site_reason(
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
        let entries: Vec<(WorkspacePath, EntryKind)> = self
            .tree
            .rows()
            .iter()
            .map(|r| (r.entry.path.clone(), r.entry.kind))
            .collect();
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

pub(super) fn format_workspace_error(error: &pica_workspace::WorkspaceError) -> String {
    match error {
        pica_workspace::WorkspaceError::DocumentOpen { .. } => {
            crate::i18n::tr("files.err_document_open")
        }
        other => other.to_string(),
    }
}
