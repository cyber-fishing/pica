//! Flattens repository paths into the visible rows of a folder tree.

use std::collections::{BTreeMap, BTreeSet};

/// Rows shown at once; beyond this the view asks the user to filter.
pub(super) const MAX_TREE_ROWS: usize = 400;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct TreeRow {
    /// Full repository path.
    pub path: String,
    /// What the row displays.
    pub name: String,
    pub depth: usize,
    /// `Some(expanded)` for a folder, `None` for a file.
    pub folder: Option<bool>,
}

#[derive(Default)]
struct Node<'a> {
    folders: BTreeMap<&'a str, Node<'a>>,
    files: Vec<(&'a str, &'a str)>,
}

/// Returns the visible rows and how many more were cut off. With a `filter`,
/// matching files are listed flat with their full path.
pub(super) fn visible_rows<'a>(
    paths: impl Iterator<Item = &'a str>,
    expanded: &BTreeSet<String>,
    filter: &str,
) -> (Vec<TreeRow>, usize) {
    let filter = filter.trim().to_lowercase();
    let mut rows = Vec::new();
    if filter.is_empty() {
        let mut root = Node::default();
        for path in paths {
            let mut node = &mut root;
            let mut rest = path;
            while let Some((folder, tail)) = rest.split_once('/') {
                node = node.folders.entry(folder).or_default();
                rest = tail;
            }
            node.files.push((rest, path));
        }
        push_rows(&root, "", 0, expanded, &mut rows);
    } else {
        rows.extend(
            paths
                .filter(|path| path.to_lowercase().contains(&filter))
                .map(|path| TreeRow {
                    path: path.to_owned(),
                    name: path.to_owned(),
                    depth: 0,
                    folder: None,
                }),
        );
    }
    let hidden = rows.len().saturating_sub(MAX_TREE_ROWS);
    rows.truncate(MAX_TREE_ROWS);
    (rows, hidden)
}

fn push_rows(
    node: &Node<'_>,
    parent: &str,
    depth: usize,
    expanded: &BTreeSet<String>,
    rows: &mut Vec<TreeRow>,
) {
    for (name, child) in &node.folders {
        let path = if parent.is_empty() {
            (*name).to_owned()
        } else {
            format!("{parent}/{name}")
        };
        let open = expanded.contains(&path);
        rows.push(TreeRow {
            path: path.clone(),
            name: (*name).to_owned(),
            depth,
            folder: Some(open),
        });
        if open {
            push_rows(child, &path, depth + 1, expanded, rows);
        }
    }
    for (name, path) in &node.files {
        rows.push(TreeRow {
            path: (*path).to_owned(),
            name: (*name).to_owned(),
            depth,
            folder: None,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PATHS: [&str; 4] = ["README.md", "笔记/日记/一.md", "笔记/😀.md", "a.md"];

    fn names(expanded: &[&str], filter: &str) -> Vec<(String, usize)> {
        let expanded = expanded.iter().map(|s| (*s).to_owned()).collect();
        visible_rows(PATHS.into_iter(), &expanded, filter)
            .0
            .into_iter()
            .map(|row| (row.name, row.depth))
            .collect()
    }

    #[test]
    fn folders_come_first_and_open_level_by_level() {
        let row = |name: &str, depth| (name.to_owned(), depth);
        assert_eq!(
            names(&[], ""),
            [row("笔记", 0), row("README.md", 0), row("a.md", 0)]
        );
        assert_eq!(
            names(&["笔记"], ""),
            [
                row("笔记", 0),
                row("日记", 1),
                row("😀.md", 1),
                row("README.md", 0),
                row("a.md", 0)
            ]
        );
    }

    #[test]
    fn filtering_finds_files_in_closed_folders_and_reports_the_overflow() {
        assert_eq!(names(&[], "日记"), [("笔记/日记/一.md".to_owned(), 0)]);
        let many: Vec<String> = (0..MAX_TREE_ROWS + 3).map(|i| format!("{i}.md")).collect();
        let (rows, hidden) = visible_rows(many.iter().map(String::as_str), &BTreeSet::new(), "");
        assert_eq!((rows.len(), hidden), (MAX_TREE_ROWS, 3));
    }
}
