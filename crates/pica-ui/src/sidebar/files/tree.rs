//! The flattened folder tree model behind the Files panel.

use std::collections::HashSet;

use pica_workspace::{EntryKind, TreeEntry, WorkspacePath, WorkspaceSession};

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

    /// Marks `dir` expanded without rebuilding the rows; call
    /// [`FileTree::refresh`] afterwards.
    pub(super) fn expand(&mut self, dir: WorkspacePath) {
        self.expanded.insert(dir);
    }

    /// Expands the ancestors of `path` that are collapsed, leaving every
    /// other directory as it is, and returns the row of `path` when it is
    /// listed.
    pub(super) fn reveal(
        &mut self,
        path: &WorkspacePath,
        session: &WorkspaceSession,
    ) -> Option<usize> {
        let mut ancestors = Vec::new();
        let mut parent = path.parent();
        while let Some(directory) = parent {
            parent = directory.parent();
            ancestors.push(directory);
        }
        let collapsed: Vec<WorkspacePath> = ancestors
            .into_iter()
            .filter(|directory| !self.expanded.contains(directory))
            .collect();
        if !collapsed.is_empty() {
            self.expanded.extend(collapsed);
            self.refresh(session);
        }
        self.rows.iter().position(|row| &row.entry.path == path)
    }

    /// Collapses every directory and rebuilds the visible root rows. Hidden
    /// descendants do not retain expansion state for a later reveal.
    pub fn collapse_all(&mut self, session: &WorkspaceSession) {
        self.expanded.clear();
        self.refresh(session);
    }

    /// Re-reads the tree after renaming `from` to `to`, preserving expansion
    /// for the directory itself and all of its descendants.
    pub fn path_renamed(
        &mut self,
        from: &WorkspacePath,
        to: &WorkspacePath,
        session: &WorkspaceSession,
    ) {
        self.expanded = std::mem::take(&mut self.expanded)
            .into_iter()
            .map(|path| path.rebase(from, to).unwrap_or(path))
            .collect();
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
    fn collapse_all_hides_descendants_and_clears_nested_expansion() {
        let (_dir, session) = workspace();
        let mut tree = FileTree::new();
        tree.refresh(&session);
        let notes = tree.rows()[0].entry.path.clone();
        tree.toggle(&notes, &session);
        let deep = tree.rows()[1].entry.path.clone();
        tree.toggle(&deep, &session);
        assert!(tree.is_expanded(&notes));
        assert!(tree.is_expanded(&deep));

        tree.collapse_all(&session);
        assert_eq!(names(&tree), [("notes".into(), 0), ("a.md".into(), 0)]);
        assert!(!tree.is_expanded(&notes));
        assert!(!tree.is_expanded(&deep));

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
        assert!(!tree.is_expanded(&deep));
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
    fn renaming_an_expanded_directory_rebases_all_expansion_state() {
        let (_dir, mut session) = workspace();
        let mut tree = FileTree::new();
        tree.refresh(&session);
        let notes = tree.rows()[0].entry.path.clone();
        tree.toggle(&notes, &session);
        let deep = tree.rows()[1].entry.path.clone();
        tree.toggle(&deep, &session);
        let renamed = session.resolve("新 notes").expect("rename target");
        session.rename(&notes, &renamed).expect("rename");

        tree.path_renamed(&notes, &renamed, &session);
        assert_eq!(
            names(&tree),
            [
                ("新 notes".into(), 0),
                ("deep".into(), 1),
                ("c.md".into(), 2),
                ("b.md".into(), 1),
                ("a.md".into(), 0),
            ]
        );
        assert!(tree.is_expanded(&renamed));
        let deep = session.resolve("新 notes/deep").expect("new deep");
        assert!(tree.is_expanded(&deep));
    }

    #[test]
    fn revealing_a_nested_file_expands_only_its_ancestors() {
        let (_dir, session) = workspace();
        let mut tree = FileTree::new();
        tree.refresh(&session);
        let target = session.resolve("notes/deep/c.md").expect("path");
        let row = tree.reveal(&target, &session).expect("row");
        assert_eq!(tree.rows()[row].entry.name, "c.md");
        assert!(tree.is_expanded(&session.resolve("notes").expect("notes")));
        assert!(tree.is_expanded(&session.resolve("notes/deep").expect("deep")));
        let again = tree.reveal(&target, &session);
        assert_eq!(again, Some(row));
    }

    #[test]
    fn revealing_keeps_what_the_user_expanded() {
        let (_dir, session) = workspace();
        let mut tree = FileTree::new();
        tree.refresh(&session);
        let notes = session.resolve("notes").expect("notes");
        tree.toggle(&notes, &session);
        let deep = session.resolve("notes/deep").expect("deep");
        tree.toggle(&deep, &session);
        let b = session.resolve("notes/b.md").expect("b");
        tree.reveal(&b, &session).expect("row");
        assert!(tree.is_expanded(&deep));
    }

    #[test]
    fn a_top_level_or_unlisted_path_expands_nothing() {
        let (_dir, session) = workspace();
        let mut tree = FileTree::new();
        tree.refresh(&session);
        let a = session.resolve("a.md").expect("a");
        assert_eq!(tree.reveal(&a, &session), Some(1));
        let missing = session.resolve("nothing/x.md").expect("path");
        assert_eq!(tree.reveal(&missing, &session), None);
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
