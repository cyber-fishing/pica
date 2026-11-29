//! The checkbox tree behind "Manage…": every Markdown document and its
//! folders, and which of them the website shows. Plain data, no window.

use std::collections::{BTreeSet, HashSet};

use pica_workspace::{HiddenBy, SiteVisibility};

/// One line of the tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ManageRow {
    /// The workspace-relative path, `/`-separated.
    pub(crate) path: String,
    /// The last path component.
    pub(crate) name: String,
    /// How many folders it is inside.
    pub(crate) depth: usize,
    /// Whether it is a folder.
    pub(crate) folder: bool,
}

/// What a checkbox shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Check {
    /// The website shows it (every document inside, for a folder).
    Shown,
    /// The website leaves it out.
    Hidden,
    /// A folder with both.
    Mixed,
}

/// Why a checkbox cannot be changed here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Lock {
    /// The document's front matter says `publish: false` or `draft: true`.
    FrontMatter,
    /// A folder above it is hidden; the folder path is given.
    Folder(String),
}

/// The documents and folders of a workspace with a working copy of the
/// visibility list.
#[derive(Clone, Debug)]
pub(crate) struct ManageTree {
    rows: Vec<ManageRow>,
    visibility: SiteVisibility,
    front: HashSet<String>,
}

impl ManageTree {
    /// The tree of `files` (workspace-relative Markdown paths), where `front`
    /// holds those whose front matter hides them.
    pub(crate) fn new(
        files: &[String],
        visibility: SiteVisibility,
        front: HashSet<String>,
    ) -> Self {
        let mut paths: BTreeSet<Vec<&str>> = BTreeSet::new();
        for file in files {
            let parts: Vec<&str> = file.split('/').collect();
            for end in 1..=parts.len() {
                paths.insert(parts[..end].to_vec());
            }
        }
        let rows = paths
            .into_iter()
            .map(|parts| {
                let path = parts.join("/");
                ManageRow {
                    folder: files
                        .iter()
                        .any(|file| file.starts_with(&format!("{path}/"))),
                    name: parts.last().copied().unwrap_or_default().to_owned(),
                    depth: parts.len() - 1,
                    path,
                }
            })
            .collect();
        Self {
            rows,
            visibility,
            front,
        }
    }

    /// The lines, folders before what they hold.
    pub(crate) fn rows(&self) -> &[ManageRow] {
        &self.rows
    }

    /// The working copy of the list, to write.
    pub(crate) fn visibility(&self) -> &SiteVisibility {
        &self.visibility
    }

    /// The state of line `index`.
    pub(crate) fn check(&self, index: usize) -> Check {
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
        let below = format!("{}/", row.path);
        // A document hidden by its front matter cannot be changed here, so it
        // does not decide what the folder's box shows.
        let files: Vec<bool> = self
            .rows
            .iter()
            .filter(|other| !other.folder && other.path.starts_with(&below))
            .filter(|other| !self.front.contains(&other.path))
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

    /// Why line `index` cannot be changed, `None` when it can.
    pub(crate) fn lock(&self, index: usize) -> Option<Lock> {
        let row = self.rows.get(index)?;
        if !row.folder && self.front.contains(&row.path) {
            return Some(Lock::FrontMatter);
        }
        match self.visibility.hidden_by(&row.path)? {
            HiddenBy::Folder(folder) => Some(Lock::Folder(folder)),
            HiddenBy::Listed => None,
        }
    }

    /// Clicks line `index`: a document or a fully shown folder is hidden; a
    /// hidden or mixed folder is shown again with everything in it. A locked
    /// line does not change.
    pub(crate) fn toggle(&mut self, index: usize) {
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

    /// How many documents the website leaves out.
    pub(crate) fn hidden_count(&self) -> usize {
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

    fn build(config: &str, front: &[&str]) -> ManageTree {
        let files: Vec<String> = ["a.md", "笔记/周报 🙂.md", "笔记/深/x.md", "笔记/y.md"]
            .map(str::to_owned)
            .to_vec();
        ManageTree::new(
            &files,
            SiteVisibility::parse(config).expect("config"),
            front.iter().map(|path| (*path).to_owned()).collect(),
        )
    }

    fn index(tree: &ManageTree, path: &str) -> usize {
        tree.rows()
            .iter()
            .position(|row| row.path == path)
            .expect("row")
    }

    #[test]
    fn rows_list_folders_before_their_contents_with_depth() {
        let tree = build("", &[]);
        let shown: Vec<(&str, usize, bool)> = tree
            .rows()
            .iter()
            .map(|row| (row.path.as_str(), row.depth, row.folder))
            .collect();
        assert_eq!(
            shown,
            [
                ("a.md", 0, false),
                ("笔记", 0, true),
                ("笔记/y.md", 1, false),
                ("笔记/周报 🙂.md", 1, false),
                ("笔记/深", 1, true),
                ("笔记/深/x.md", 2, false),
            ]
        );
        assert_eq!(tree.rows()[1].name, "笔记");
    }

    #[test]
    fn a_folder_is_mixed_when_only_some_of_its_documents_are_hidden() {
        let tree = build("hidden = [\"笔记/y.md\"]", &[]);
        assert_eq!(tree.check(index(&tree, "笔记")), Check::Mixed);
        assert_eq!(tree.check(index(&tree, "笔记/深")), Check::Shown);
        assert_eq!(tree.hidden_count(), 1);
    }

    #[test]
    fn hiding_a_folder_locks_what_is_inside_it() {
        let mut tree = build("", &[]);
        let folder = index(&tree, "笔记");
        tree.toggle(folder);
        assert_eq!(tree.check(folder), Check::Hidden);
        let inner = index(&tree, "笔记/深/x.md");
        assert_eq!(tree.check(inner), Check::Hidden);
        assert_eq!(tree.lock(inner), Some(Lock::Folder("笔记".to_owned())));
        tree.toggle(inner);
        assert_eq!(tree.visibility().to_toml(), "hidden = [\n  \"笔记/\",\n]\n");
        assert_eq!(tree.hidden_count(), 3);
    }

    #[test]
    fn clicking_a_hidden_or_mixed_folder_shows_everything_in_it() {
        let mut tree = build("hidden = [\"笔记/\", \"笔记/y.md\", \"a.md\"]", &[]);
        tree.toggle(index(&tree, "笔记"));
        assert_eq!(tree.visibility().to_toml(), "hidden = [\n  \"a.md\",\n]\n");
        let mut mixed = build("hidden = [\"笔记/y.md\"]", &[]);
        mixed.toggle(index(&mixed, "笔记"));
        assert!(mixed.visibility().is_empty());
    }

    #[test]
    fn front_matter_hides_a_document_and_locks_its_checkbox() {
        let mut tree = build("", &["笔记/周报 🙂.md"]);
        let page = index(&tree, "笔记/周报 🙂.md");
        assert_eq!(tree.check(page), Check::Hidden);
        assert_eq!(tree.lock(page), Some(Lock::FrontMatter));
        tree.toggle(page);
        assert!(tree.visibility().is_empty());
        assert_eq!(tree.hidden_count(), 1);
    }

    #[test]
    fn a_draft_inside_a_folder_does_not_stop_the_folder_from_being_hidden() {
        let mut tree = build("", &["笔记/周报 🙂.md"]);
        let folder = index(&tree, "笔记");
        assert_eq!(tree.check(folder), Check::Shown);
        tree.toggle(folder);
        assert_eq!(tree.check(folder), Check::Hidden);
        assert_eq!(tree.visibility().to_toml(), "hidden = [\n  \"笔记/\",\n]\n");
    }

    #[test]
    fn a_document_toggles_in_and_out_of_the_list() {
        let mut tree = build("", &[]);
        let page = index(&tree, "a.md");
        tree.toggle(page);
        assert_eq!(tree.check(page), Check::Hidden);
        assert_eq!(tree.lock(page), None);
        tree.toggle(page);
        assert_eq!(tree.check(page), Check::Shown);
        assert!(tree.visibility().is_empty());
        tree.toggle(99);
        assert_eq!(tree.check(99), Check::Shown);
    }
}
