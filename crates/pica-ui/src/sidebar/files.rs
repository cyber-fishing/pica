//! The Files panel: a lazy, virtualised folder tree.

use std::collections::HashSet;

use gpui::{
    Context, Entity, EventEmitter, IntoElement, ParentElement, Render, StatefulInteractiveElement,
    Styled, Subscription, Window, div, px, uniform_list,
};
use pica_workspace::{DocumentId, EntryKind, TreeEntry, WorkspacePath, WorkspaceSession};

use crate::model::WorkspaceModel;
use crate::shell::widgets::{dirty_dot, list_row};
use crate::theme::Theme;

/// One visible row of the tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeRow {
    /// The directory entry shown.
    pub entry: TreeEntry,
    /// Nesting depth; top-level entries are 0.
    pub depth: usize,
    /// Whether a directory is expanded.
    pub expanded: bool,
}

/// The expansion state of the folder tree and its flattened rows. Directories
/// are listed only when expanded; the expansion set survives refreshes.
#[derive(Debug, Default)]
pub struct FileTree {
    expanded: HashSet<WorkspacePath>,
    rows: Vec<TreeRow>,
}

impl FileTree {
    /// An empty tree; call [`FileTree::refresh`] to fill it.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The visible rows in display order.
    #[must_use]
    pub fn rows(&self) -> &[TreeRow] {
        &self.rows
    }

    /// Whether `dir` is expanded.
    #[must_use]
    pub fn is_expanded(&self, dir: &WorkspacePath) -> bool {
        self.expanded.contains(dir)
    }

    /// Expands or collapses `dir` and rebuilds the rows.
    pub fn toggle(&mut self, dir: &WorkspacePath, session: &WorkspaceSession) {
        if !self.expanded.remove(dir) {
            self.expanded.insert(dir.clone());
        }
        self.refresh(session);
    }

    /// Re-reads the root and every expanded directory. A directory that can
    /// no longer be listed (deleted, replaced) drops out of the expansion set;
    /// one hidden under a collapsed parent keeps its state.
    pub fn refresh(&mut self, session: &WorkspaceSession) {
        let mut rows = Vec::new();
        self.collect(session, None, 0, &mut rows);
        self.expanded
            .retain(|dir| session.list_dir(Some(dir)).is_ok());
        self.rows = rows;
    }

    fn collect(
        &self,
        session: &WorkspaceSession,
        dir: Option<&WorkspacePath>,
        depth: usize,
        rows: &mut Vec<TreeRow>,
    ) {
        let Ok(entries) = session.list_dir(dir) else {
            return;
        };
        for entry in entries {
            let expanded =
                entry.kind == EntryKind::Directory && self.expanded.contains(&entry.path);
            let path = entry.path.clone();
            rows.push(TreeRow {
                entry,
                depth,
                expanded,
            });
            if expanded {
                self.collect(session, Some(&path), depth + 1, rows);
            }
        }
    }
}

/// What the Files panel announces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FilesEvent {
    /// The user clicked a Markdown file.
    OpenFile(WorkspacePath),
}

/// The Files panel view.
pub struct FilesPanel {
    model: Entity<WorkspaceModel>,
    tree: FileTree,
    active: Option<DocumentId>,
    _model_changed: Subscription,
}

impl EventEmitter<FilesEvent> for FilesPanel {}

impl FilesPanel {
    /// Creates the panel for a workspace and lists its root.
    pub fn new(model: Entity<WorkspaceModel>, cx: &mut Context<Self>) -> Self {
        let model_changed = cx.observe(&model, |_, _, cx| cx.notify());
        let mut tree = FileTree::new();
        tree.refresh(model.read(cx).session());
        Self {
            model,
            tree,
            active: None,
            _model_changed: model_changed,
        }
    }

    /// The rows currently shown.
    #[must_use]
    pub fn rows(&self) -> &[TreeRow] {
        self.tree.rows()
    }

    /// Highlights the file of `doc`.
    pub fn set_active(&mut self, doc: Option<DocumentId>, cx: &mut Context<Self>) {
        if self.active != doc {
            self.active = doc;
            cx.notify();
        }
    }

    /// Re-reads the directories from disk.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.tree.refresh(self.model.read(cx).session());
        cx.notify();
    }

    /// Handles a click on row `index`: directories toggle, Markdown files are
    /// announced, other files do nothing.
    pub fn click_row(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(row) = self.tree.rows().get(index) else {
            return;
        };
        let path = row.entry.path.clone();
        match row.entry.kind {
            EntryKind::Directory => {
                self.tree.toggle(&path, self.model.read(cx).session());
                cx.notify();
            }
            EntryKind::Markdown => cx.emit(FilesEvent::OpenFile(path)),
            EntryKind::Other => {}
        }
    }
}

impl Render for FilesPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.tree.rows().len();
        div().size_full().child(
            uniform_list(
                "files",
                count,
                cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                    let theme = Theme::current(cx);
                    let model = this.model.read(cx);
                    let active_path = this
                        .active
                        .and_then(|doc| model.session().document_path(doc));
                    let rows: Vec<_> = range
                        .filter_map(|index| this.tree.rows().get(index).map(|row| (index, row)))
                        .map(|(index, row)| {
                            let open = model
                                .session()
                                .find_open(&row.entry.path)
                                .and_then(|doc| model.document(doc));
                            let dirty = open.is_some_and(|document| document.is_dirty());
                            let is_active = active_path == Some(&row.entry.path);
                            let glyph = match (row.entry.kind, row.expanded) {
                                (EntryKind::Directory, true) => "▾",
                                (EntryKind::Directory, false) => "▸",
                                _ => " ",
                            };
                            let muted = row.entry.kind == EntryKind::Other;
                            list_row(("file-row", index), &theme, is_active)
                                .pl(px(theme.shell.panel_padding
                                    + row.depth as f32 * theme.shell.indent_step))
                                .text_color(if muted { theme.text_muted } else { theme.text })
                                .child(glyph)
                                .child(div().flex_1().truncate().child(row.entry.name.clone()))
                                .children(dirty.then(|| dirty_dot(&theme)))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.click_row(index, cx);
                                }))
                        })
                        .collect();
                    rows
                }),
            )
            .size_full(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pica_workspace::WorkspaceConfig;

    fn workspace() -> (tempfile::TempDir, WorkspaceSession) {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::create_dir_all(dir.path().join("notes/deep")).expect("dirs");
        std::fs::write(dir.path().join("a.md"), "# a").expect("file");
        std::fs::write(dir.path().join("notes/b.md"), "# b").expect("file");
        std::fs::write(dir.path().join("notes/deep/c.md"), "# c").expect("file");
        let session =
            WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).expect("workspace");
        (dir, session)
    }

    fn names(tree: &FileTree) -> Vec<(String, usize)> {
        tree.rows()
            .iter()
            .map(|row| (row.entry.name.clone(), row.depth))
            .collect()
    }

    #[test]
    fn only_the_root_is_listed_until_a_directory_expands() {
        let (_dir, session) = workspace();
        let mut tree = FileTree::new();
        tree.refresh(&session);
        assert_eq!(names(&tree), [("notes".into(), 0), ("a.md".into(), 0)]);
    }

    #[test]
    fn expanding_lists_children_and_collapsing_hides_them() {
        let (_dir, session) = workspace();
        let mut tree = FileTree::new();
        tree.refresh(&session);
        let notes = tree.rows()[0].entry.path.clone();
        tree.toggle(&notes, &session);
        assert_eq!(
            names(&tree),
            [
                ("notes".into(), 0),
                ("deep".into(), 1),
                ("b.md".into(), 1),
                ("a.md".into(), 0)
            ]
        );
        assert!(tree.rows()[0].expanded);
        tree.toggle(&notes, &session);
        assert_eq!(tree.rows().len(), 2);
    }

    #[test]
    fn expansion_survives_a_refresh_and_nested_state_is_kept() {
        let (dir, session) = workspace();
        let mut tree = FileTree::new();
        tree.refresh(&session);
        let notes = tree.rows()[0].entry.path.clone();
        tree.toggle(&notes, &session);
        let deep = tree.rows()[1].entry.path.clone();
        tree.toggle(&deep, &session);
        std::fs::write(dir.path().join("notes/new.md"), "# n").expect("file");
        tree.refresh(&session);
        let listed = names(&tree);
        assert!(listed.contains(&("c.md".into(), 2)), "{listed:?}");
        assert!(listed.contains(&("new.md".into(), 1)), "{listed:?}");
    }

    #[test]
    fn a_deleted_expanded_directory_drops_out() {
        let (dir, session) = workspace();
        let mut tree = FileTree::new();
        tree.refresh(&session);
        let notes = tree.rows()[0].entry.path.clone();
        tree.toggle(&notes, &session);
        std::fs::remove_dir_all(dir.path().join("notes")).expect("remove");
        tree.refresh(&session);
        assert_eq!(names(&tree), [("a.md".into(), 0)]);
        assert!(!tree.is_expanded(&notes));
    }
}
