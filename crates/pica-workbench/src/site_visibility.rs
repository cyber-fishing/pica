//! Checkbox tree model for managing static-site document visibility (`.pica-site.toml`).

use std::collections::{BTreeSet, HashSet};

use pica_workspace::{HiddenBy, SiteVisibility};

/// One row of the visibility tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManageRow {
    /// Workspace-relative `/`-separated path.
    pub path: String,
    /// Last path component.
    pub name: String,
    /// Nesting depth (0 at workspace root).
    pub depth: usize,
    /// Whether this row is a folder.
    pub folder: bool,
}

/// Tri-state checkbox display for a visibility row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Check {
    /// Shown on the website (all changeable descendants shown for folders).
    Shown,
    /// Excluded from the website.
    Hidden,
    /// Folder containing both shown and hidden changeable documents.
    Mixed,
}

/// Reason a row cannot be toggled in `.pica-site.toml`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Lock {
    /// Hidden by the document's frontmatter (`publish: false` or `draft: true`).
    FrontMatter,
    /// Hidden because an ancestor folder is hidden.
    Folder(String),
}

fn descendant_ends(rows: &[ManageRow]) -> Vec<usize> {
    let mut ends = vec![0; rows.len()];
    let mut open: Vec<usize> = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        while let Some(&top) = open.last() {
            if row.path.starts_with(&format!("{}/", rows[top].path)) {
                break;
            }
            ends[top] = index;
            open.pop();
        }
        if row.folder {
            open.push(index);
        } else {
            ends[index] = index + 1;
        }
    }
    for top in open {
        ends[top] = rows.len();
    }
    ends
}

/// Interactive visibility tree over workspace Markdown documents and folders.
#[derive(Clone, Debug)]
pub struct ManageTree {
    rows: Vec<ManageRow>,
    ends: Vec<usize>,
    visibility: SiteVisibility,
    front: HashSet<String>,
}

impl ManageTree {
    /// Builds the tree for `files`, `visibility`, and frontmatter-hidden paths `front`.
    #[must_use]
    pub fn new(files: &[String], visibility: SiteVisibility, front: HashSet<String>) -> Self {
        let mut paths: BTreeSet<Vec<&str>> = BTreeSet::new();
        for file in files {
            let parts: Vec<&str> = file.split('/').collect();
            for end in 1..=parts.len() {
                paths.insert(parts[..end].to_vec());
            }
        }
        let folders: HashSet<String> = paths
            .iter()
            .filter(|parts| parts.len() > 1)
            .flat_map(|parts| (1..parts.len()).map(|end| parts[..end].join("/")))
            .collect();
        let rows: Vec<ManageRow> = paths
            .into_iter()
            .map(|parts| {
                let path = parts.join("/");
                ManageRow {
                    folder: folders.contains(&path),
                    name: parts.last().copied().unwrap_or_default().to_owned(),
                    depth: parts.len() - 1,
                    path,
                }
            })
            .collect();
        let ends = descendant_ends(&rows);
        Self {
            rows,
            ends,
            visibility,
            front,
        }
    }

    /// All flattened rows in display order.
    #[must_use]
    pub fn rows(&self) -> &[ManageRow] {
        &self.rows
    }

    /// Current working visibility configuration.
    #[must_use]
    pub fn visibility(&self) -> &SiteVisibility {
        &self.visibility
    }

    /// Checkbox state for row `index`.
    #[must_use]
    pub fn check(&self, index: usize) -> Check {
        let Some(row) = self.rows.get(index) else {
            return Check::Shown;
        };
        if !row.folder {
            return if self.file_hidden(&row.path) {
                Check::Hidden
            } else {
                Check::Shown
            };
        }
        if self.visibility.is_hidden(&row.path) {
            return Check::Hidden;
        }
        let files: Vec<bool> = self.rows[index + 1..self.ends[index]]
            .iter()
            .filter(|other| !other.folder && !self.front.contains(&other.path))
            .map(|other| self.visibility.is_hidden(&other.path))
            .collect();
        match (
            files.iter().all(|hidden| *hidden),
            files.iter().any(|hidden| *hidden),
        ) {
            (true, _) => Check::Hidden,
            (false, true) => Check::Mixed,
            (false, false) => Check::Shown,
        }
    }

    /// Lock reason for row `index`, or `None` if user-toggleable.
    #[must_use]
    pub fn lock(&self, index: usize) -> Option<Lock> {
        let row = self.rows.get(index)?;
        if !row.folder && self.front.contains(&row.path) {
            return Some(Lock::FrontMatter);
        }
        match self.visibility.hidden_by(&row.path)? {
            HiddenBy::Folder(folder) => Some(Lock::Folder(folder)),
            HiddenBy::Listed => None,
        }
    }

    /// Toggles row `index` if unlocked.
    pub fn toggle(&mut self, index: usize) {
        if self.lock(index).is_some() {
            return;
        }
        let Some(row) = self.rows.get(index) else {
            return;
        };
        let path = row.path.clone();
        match (row.folder, self.check(index)) {
            (true, Check::Shown) => self.visibility.set_folder_hidden(&path, true),
            (true, _) => self.visibility.show_all_under(&path),
            (false, check) => self
                .visibility
                .set_file_hidden(&path, check == Check::Shown),
        }
    }

    /// Total number of hidden documents.
    #[must_use]
    pub fn hidden_count(&self) -> usize {
        self.rows
            .iter()
            .filter(|row| !row.folder && self.file_hidden(&row.path))
            .count()
    }

    fn file_hidden(&self, path: &str) -> bool {
        self.front.contains(path) || self.visibility.is_hidden(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracks_mixed_folders_and_frontmatter_locks() {
        let files = vec![
            "a.md".to_owned(),
            "笔记/y.md".to_owned(),
            "笔记/周报 🙂.md".to_owned(),
        ];
        let mut tree = ManageTree::new(
            &files,
            SiteVisibility::parse("hidden = [\"笔记/y.md\"]").expect("parse"),
            HashSet::from(["a.md".to_owned()]),
        );
        let folder_idx = tree
            .rows()
            .iter()
            .position(|row| row.path == "笔记")
            .expect("folder");
        assert_eq!(tree.check(folder_idx), Check::Mixed);
        assert_eq!(tree.lock(0), Some(Lock::FrontMatter));
        assert_eq!(tree.hidden_count(), 2);
        tree.toggle(folder_idx);
        assert_eq!(tree.check(folder_idx), Check::Shown);
        assert_eq!(tree.hidden_count(), 1);
    }
}
