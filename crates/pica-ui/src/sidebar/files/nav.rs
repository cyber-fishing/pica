//! Pure keyboard navigation over the flattened rows of the tree.

use pica_workspace::EntryKind;

use super::TreeRow;

/// What a navigation key does to the tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Nav {
    /// Move the selection to this row.
    Select(usize),
    /// Expand or collapse the directory at this row.
    Toggle(usize),
    /// Nothing to do.
    Stay,
}

/// The row above `current`, or the last row when nothing is selected.
pub(super) fn up(rows: &[TreeRow], current: Option<usize>) -> Nav {
    match current {
        Some(0) => Nav::Stay,
        Some(index) => Nav::Select(index - 1),
        None => rows.len().checked_sub(1).map_or(Nav::Stay, Nav::Select),
    }
}

/// The row below `current`, or the first row when nothing is selected.
pub(super) fn down(rows: &[TreeRow], current: Option<usize>) -> Nav {
    match current {
        Some(index) if index + 1 < rows.len() => Nav::Select(index + 1),
        Some(_) => Nav::Stay,
        None if rows.is_empty() => Nav::Stay,
        None => Nav::Select(0),
    }
}

/// Collapses an expanded directory, otherwise goes to the parent row.
pub(super) fn left(rows: &[TreeRow], current: Option<usize>) -> Nav {
    let Some((index, row)) = current.and_then(|index| Some((index, rows.get(index)?))) else {
        return Nav::Stay;
    };
    if row.entry.kind == EntryKind::Directory && row.expanded {
        return Nav::Toggle(index);
    }
    rows[..index]
        .iter()
        .rposition(|candidate| candidate.depth < row.depth)
        .map_or(Nav::Stay, Nav::Select)
}

/// Expands a collapsed directory, otherwise goes to the first child.
pub(super) fn right(rows: &[TreeRow], current: Option<usize>) -> Nav {
    let Some((index, row)) = current.and_then(|index| Some((index, rows.get(index)?))) else {
        return Nav::Stay;
    };
    if row.entry.kind != EntryKind::Directory {
        return Nav::Stay;
    }
    if !row.expanded {
        return Nav::Toggle(index);
    }
    match rows.get(index + 1) {
        Some(next) if next.depth > row.depth => Nav::Select(index + 1),
        _ => Nav::Stay,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sidebar::files::FileTree;
    use pica_workspace::{WorkspaceConfig, WorkspaceSession};

    /// `项目 one/` (expanded) holds `深 dir/` (expanded, holds `c 🙂.md`) and
    /// `b.md`; then `empty/` (collapsed) and `a.md` at the root.
    fn tree() -> (tempfile::TempDir, FileTree) {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::create_dir_all(dir.path().join("项目 one/深 dir")).expect("dirs");
        std::fs::create_dir(dir.path().join("empty")).expect("dir");
        std::fs::write(dir.path().join("项目 one/深 dir/c 🙂.md"), "c").expect("file");
        std::fs::write(dir.path().join("项目 one/b.md"), "b").expect("file");
        std::fs::write(dir.path().join("a.md"), "a").expect("file");
        let session =
            WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).expect("workspace");
        let mut tree = FileTree::new();
        tree.refresh(&session);
        for name in ["项目 one", "项目 one/深 dir"] {
            let path = session.resolve(name).expect("path");
            tree.toggle(&path, &session);
        }
        (dir, tree)
    }

    fn names(tree: &FileTree) -> Vec<&str> {
        tree.rows()
            .iter()
            .map(|row| row.entry.name.as_str())
            .collect()
    }

    #[test]
    fn rows_are_flattened_in_display_order() {
        let (_dir, tree) = tree();
        assert_eq!(
            names(&tree),
            ["empty", "项目 one", "深 dir", "c 🙂.md", "b.md", "a.md"]
        );
    }

    #[test]
    fn up_and_down_clamp_and_start_from_the_ends() {
        let (_dir, tree) = tree();
        let rows = tree.rows();
        assert_eq!(down(rows, None), Nav::Select(0));
        assert_eq!(up(rows, None), Nav::Select(5));
        assert_eq!(down(rows, Some(2)), Nav::Select(3));
        assert_eq!(up(rows, Some(2)), Nav::Select(1));
        assert_eq!(up(rows, Some(0)), Nav::Stay);
        assert_eq!(down(rows, Some(5)), Nav::Stay);
        assert_eq!(down(&[], None), Nav::Stay);
        assert_eq!(up(&[], None), Nav::Stay);
    }

    #[test]
    fn left_collapses_an_open_directory_then_goes_to_the_parent() {
        let (_dir, tree) = tree();
        let rows = tree.rows();
        assert_eq!(left(rows, Some(1)), Nav::Toggle(1));
        assert_eq!(left(rows, Some(3)), Nav::Select(2));
        assert_eq!(left(rows, Some(4)), Nav::Select(1));
        assert_eq!(left(rows, Some(0)), Nav::Stay);
        assert_eq!(left(rows, Some(5)), Nav::Stay);
        assert_eq!(left(rows, None), Nav::Stay);
    }

    #[test]
    fn right_expands_a_closed_directory_then_enters_it() {
        let (_dir, tree) = tree();
        let rows = tree.rows();
        assert_eq!(right(rows, Some(0)), Nav::Toggle(0));
        assert_eq!(right(rows, Some(1)), Nav::Select(2));
        assert_eq!(right(rows, Some(3)), Nav::Stay);
        assert_eq!(right(rows, None), Nav::Stay);
    }
}
