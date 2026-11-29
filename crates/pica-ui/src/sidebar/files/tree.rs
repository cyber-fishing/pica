//! The flattened folder tree model behind the Files panel.

use std::collections::{HashMap, HashSet};

use pica_workspace::{EntryKind, FileChanges, TreeEntry, WorkspacePath, WorkspaceSession};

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

/// Directory listings by directory (`None` is the root).
type Listings = HashMap<Option<WorkspacePath>, Vec<TreeEntry>>;

/// The expansion state of the folder tree and its flattened rows. Directories
/// are listed only when expanded; the expansion set survives refreshes.
///
/// Listings are cached per directory, so a change under one directory re-reads
/// only that directory ([`FileTree::apply_changes`]); every other refresh
/// starts from a clean cache.
#[derive(Debug, Default)]
pub struct FileTree {
    expanded: HashSet<WorkspacePath>,
    listings: Listings,
    rows: Vec<TreeRow>,
    show_gitignored: bool,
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

    /// Whether the interactive tree displays entries matched by Git ignore rules.
    #[must_use]
    pub fn show_gitignored(&self) -> bool {
        self.show_gitignored
    }

    /// Changes only the interactive directory listing and returns whether it
    /// changed. The default listed-document set and its access gates are not
    /// affected. Expanded directories are re-read lazily from their listings.
    pub fn set_show_gitignored(&mut self, show: bool, session: &WorkspaceSession) -> bool {
        if self.show_gitignored == show {
            return false;
        }
        self.show_gitignored = show;
        self.refresh(session);
        true
    }

    /// Whether `dir` is expanded.
    #[must_use]
    pub fn is_expanded(&self, dir: &WorkspacePath) -> bool {
        self.expanded.contains(dir)
    }

    /// Expands or collapses `dir` and rebuilds the rows. A directory being
    /// expanded is listed afresh; the others come from the cache.
    pub fn toggle(&mut self, dir: &WorkspacePath, session: &WorkspaceSession) {
        if self.expanded.remove(dir) {
            self.rebuild(session);
        } else {
            self.expanded.insert(dir.clone());
            self.listings.remove(&Some(dir.clone()));
            self.rebuild(session);
        }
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
        self.listings.clear();
        self.rebuild(session);
        self.expanded.retain(|dir| {
            session
                .list_dir_for_tree(Some(dir), self.show_gitignored)
                .is_ok()
        });
    }

    /// Applies one watcher batch: only the directories holding a changed
    /// path, and the changed directories themselves, are listed again. A
    /// rescan request refreshes everything. Directories that can no longer be
    /// listed drop out of the expansion set together with everything below.
    pub fn apply_changes(&mut self, changes: &FileChanges, session: &WorkspaceSession) {
        let FileChanges::Paths(paths) = changes else {
            if *changes == FileChanges::Rescan {
                self.refresh(session);
            }
            return;
        };
        self.listings.retain(|dir, _| {
            let holds_change = paths.iter().any(|changed| changed.parent() == *dir);
            let inside_change = dir.as_ref().is_some_and(|dir| changes.affects(dir));
            !holds_change && !inside_change
        });
        let gone: Vec<WorkspacePath> = self
            .expanded
            .iter()
            .filter(|dir| {
                changes.affects(dir)
                    && session
                        .list_dir_for_tree(Some(dir), self.show_gitignored)
                        .is_err()
            })
            .cloned()
            .collect();
        self.expanded
            .retain(|dir| !gone.iter().any(|gone| dir.rebase(gone, gone).is_some()));
        self.rebuild(session);
    }

    /// Flattens the expanded directories into rows, listing only those the
    /// cache lacks.
    fn rebuild(&mut self, session: &WorkspaceSession) {
        let mut rows = Vec::new();
        collect(
            &self.expanded,
            &mut self.listings,
            session,
            self.show_gitignored,
            None,
            0,
            &mut rows,
        );
        self.rows = rows;
    }
}

fn collect(
    expanded: &HashSet<WorkspacePath>,
    listings: &mut Listings,
    session: &WorkspaceSession,
    show_gitignored: bool,
    dir: Option<&WorkspacePath>,
    depth: usize,
    rows: &mut Vec<TreeRow>,
) {
    let key = dir.cloned();
    if !listings.contains_key(&key) {
        let Ok(entries) = session.list_dir_for_tree(dir, show_gitignored) else {
            return;
        };
        listings.insert(key.clone(), entries);
    }
    let entries = listings.get(&key).cloned().unwrap_or_default();
    for entry in entries {
        let open = entry.kind == EntryKind::Directory && expanded.contains(&entry.path);
        let path = entry.path.clone();
        rows.push(TreeRow {
            entry,
            depth,
            expanded: open,
        });
        if open {
            collect(
                expanded,
                listings,
                session,
                show_gitignored,
                Some(&path),
                depth + 1,
                rows,
            );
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
    fn ignored_entries_are_lazy_and_the_display_switch_preserves_expansion() {
        let (dir, session) = workspace();
        std::fs::write(dir.path().join(".gitignore"), "build/\n*.log\n").expect("ignore");
        std::fs::create_dir_all(dir.path().join("build/deep")).expect("ignored dirs");
        std::fs::write(dir.path().join("build/隐藏 🙂.md"), "# hidden").expect("ignored file");
        std::fs::write(dir.path().join("debug.log"), "ignored").expect("ignored file");
        let mut tree = FileTree::new();
        tree.refresh(&session);
        assert_eq!(names(&tree), [("notes".into(), 0), ("a.md".into(), 0)]);

        assert!(tree.set_show_gitignored(true, &session));
        assert!(tree.show_gitignored());
        assert_eq!(
            names(&tree),
            [
                ("build".into(), 0),
                ("notes".into(), 0),
                ("a.md".into(), 0),
                ("debug.log".into(), 0)
            ]
        );
        assert!(
            !names(&tree).iter().any(|(name, _)| name == "隐藏 🙂.md"),
            "a collapsed ignored directory must not be read"
        );

        let build = session.resolve("build").expect("build");
        tree.toggle(&build, &session);
        tree.refresh(&session);
        assert!(tree.is_expanded(&build));
        assert!(names(&tree).contains(&("隐藏 🙂.md".into(), 1)));

        assert!(tree.set_show_gitignored(false, &session));
        assert!(!tree.show_gitignored());
        assert_eq!(names(&tree), [("notes".into(), 0), ("a.md".into(), 0)]);
        assert!(!tree.set_show_gitignored(false, &session));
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

    fn batch(session: &WorkspaceSession, paths: &[&str]) -> FileChanges {
        FileChanges::Paths(
            paths
                .iter()
                .map(|path| session.resolve(path).expect("path"))
                .collect(),
        )
    }

    #[test]
    fn a_change_relists_only_its_directory_and_keeps_the_rest_cached() {
        let (dir, session) = workspace();
        std::fs::create_dir_all(dir.path().join("笔记 🙂")).expect("dir");
        let mut tree = FileTree::new();
        tree.refresh(&session);
        let notes = session.resolve("notes").expect("notes");
        let cjk = session.resolve("笔记 🙂").expect("cjk");
        tree.toggle(&notes, &session);
        tree.toggle(&cjk, &session);
        // An unreported change proves which listings were re-read.
        std::fs::write(dir.path().join("notes/new.md"), "# n").expect("file");
        std::fs::write(dir.path().join("late.md"), "# l").expect("file");
        std::fs::write(dir.path().join("笔记 🙂/外部.md"), "# e").expect("file");

        tree.apply_changes(&batch(&session, &["笔记 🙂/外部.md"]), &session);
        let listed = names(&tree);
        assert!(listed.contains(&("外部.md".into(), 1)), "{listed:?}");
        assert!(
            !listed.iter().any(|(name, _)| name == "new.md"),
            "{listed:?}"
        );
        assert!(
            !listed.iter().any(|(name, _)| name == "late.md"),
            "{listed:?}"
        );

        tree.apply_changes(&batch(&session, &["notes/new.md"]), &session);
        assert!(names(&tree).contains(&("new.md".into(), 1)));
        tree.apply_changes(&FileChanges::Rescan, &session);
        assert!(names(&tree).contains(&("late.md".into(), 0)));
    }

    #[test]
    fn a_removed_directory_leaves_the_tree_with_its_expansion_state() {
        let (dir, session) = workspace();
        let mut tree = FileTree::new();
        tree.refresh(&session);
        let notes = session.resolve("notes").expect("notes");
        tree.toggle(&notes, &session);
        let deep = session.resolve("notes/deep").expect("deep");
        tree.toggle(&deep, &session);
        std::fs::remove_dir_all(dir.path().join("notes")).expect("remove");

        tree.apply_changes(&batch(&session, &["notes"]), &session);
        assert_eq!(names(&tree), [("a.md".into(), 0)]);
        assert!(!tree.is_expanded(&notes));
        assert!(!tree.is_expanded(&deep));

        std::fs::create_dir_all(dir.path().join("notes")).expect("recreate");
        std::fs::write(dir.path().join("notes/fresh.md"), "# f").expect("file");
        tree.apply_changes(&batch(&session, &["notes"]), &session);
        assert_eq!(names(&tree), [("notes".into(), 0), ("a.md".into(), 0)]);
    }

    #[test]
    fn no_changes_leave_the_rows_untouched() {
        let (_dir, session) = workspace();
        let mut tree = FileTree::new();
        tree.refresh(&session);
        let before = names(&tree);
        tree.apply_changes(&FileChanges::None, &session);
        assert_eq!(names(&tree), before);
    }
}
