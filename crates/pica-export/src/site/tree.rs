//! The folder tree of a site: which pages and folders every folder holds,
//! built once from the output paths so the sidebar, the folder pages and the
//! summary agree.

use super::paths::folder_index;
use super::summary::Paper;

/// One page of the tree.
#[derive(Clone, Debug)]
pub(super) struct PageInfo {
    /// The site-relative output path.
    pub output: String,
    /// The card paper: title, excerpt, image.
    pub paper: Paper,
}

/// One folder of the tree; the root has an empty name and path.
#[derive(Clone, Debug, Default)]
pub(super) struct Folder {
    /// The last path component (`""` for the root).
    pub name: String,
    /// The site-relative folder path without a trailing `/`.
    pub path: String,
    /// The folders inside, by name.
    pub folders: Vec<Folder>,
    /// The pages directly inside, as indices into [`SiteTree::pages`], in
    /// output order.
    pub pages: Vec<usize>,
}

impl Folder {
    /// The folder's own contents page.
    pub(super) fn index(&self) -> String {
        folder_index(&self.path)
    }

    /// How many entries a folder card counts: folders and pages directly in it.
    pub(super) fn items(&self) -> usize {
        self.folders.len() + self.pages.len()
    }

    /// Whether `output` is this folder's page or lies below the folder.
    pub(super) fn holds(&self, output: &str) -> bool {
        self.path.is_empty()
            || output == self.index()
            || output.starts_with(&format!("{}/", self.path))
    }
}

/// The whole tree and its pages.
#[derive(Debug)]
pub(super) struct SiteTree {
    /// The pages in output order.
    pub pages: Vec<PageInfo>,
    /// The root folder.
    pub root: Folder,
}

impl SiteTree {
    /// The tree of `pages`, which must be in output order.
    pub(super) fn new(pages: Vec<PageInfo>) -> Self {
        let mut root = Folder::default();
        for (index, page) in pages.iter().enumerate() {
            let mut parts: Vec<&str> = page.output.split('/').collect();
            parts.pop();
            let mut folder = &mut root;
            for part in parts {
                folder = child(folder, part);
            }
            folder.pages.push(index);
        }
        sort(&mut root);
        Self { pages, root }
    }

    /// Every folder, the root first, then depth first in name order.
    pub(super) fn folders(&self) -> Vec<&Folder> {
        fn walk<'a>(folder: &'a Folder, out: &mut Vec<&'a Folder>) {
            out.push(folder);
            folder.folders.iter().for_each(|child| walk(child, out));
        }
        let mut out = Vec::new();
        walk(&self.root, &mut out);
        out
    }

    /// The folders from the root down to the one at `path`, root included.
    pub(super) fn chain(&self, path: &str) -> Vec<&Folder> {
        let mut chain = vec![&self.root];
        let mut folder = &self.root;
        for part in path.split('/').filter(|part| !part.is_empty()) {
            match folder.folders.iter().find(|child| child.name == part) {
                Some(next) => {
                    chain.push(next);
                    folder = next;
                }
                None => break,
            }
        }
        chain
    }

    /// Up to `limit` papers from `folder`: its own pages first, then its
    /// folders' pages depth first.
    pub(super) fn papers_in(&self, folder: &Folder, limit: usize) -> Vec<&PageInfo> {
        fn walk<'a>(
            tree: &'a SiteTree,
            folder: &Folder,
            limit: usize,
            out: &mut Vec<&'a PageInfo>,
        ) {
            for &index in &folder.pages {
                if out.len() == limit {
                    return;
                }
                out.push(&tree.pages[index]);
            }
            for child in &folder.folders {
                walk(tree, child, limit, out);
            }
        }
        let mut out = Vec::new();
        walk(self, folder, limit, &mut out);
        out
    }
}

fn child<'a>(folder: &'a mut Folder, name: &str) -> &'a mut Folder {
    let position = match folder.folders.iter().position(|child| child.name == name) {
        Some(position) => position,
        None => {
            let path = if folder.path.is_empty() {
                name.to_owned()
            } else {
                format!("{}/{name}", folder.path)
            };
            folder.folders.push(Folder {
                name: name.to_owned(),
                path,
                ..Folder::default()
            });
            folder.folders.len() - 1
        }
    };
    &mut folder.folders[position]
}

fn sort(folder: &mut Folder) {
    folder.folders.sort_by(|a, b| a.name.cmp(&b.name));
    folder.folders.iter_mut().for_each(sort);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(outputs: &[&str]) -> SiteTree {
        SiteTree::new(
            outputs
                .iter()
                .map(|output| PageInfo {
                    output: (*output).to_owned(),
                    paper: Paper {
                        title: (*output).to_owned(),
                        ..Paper::default()
                    },
                })
                .collect(),
        )
    }

    #[test]
    fn pages_land_in_nested_folders_in_name_order() {
        let tree = tree(&[
            "a.html",
            "笔记/周报.html",
            "笔记/深 层/🙂.html",
            "Blue/x.html",
        ]);
        assert_eq!(tree.root.pages, vec![0]);
        let names: Vec<&str> = tree.root.folders.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["Blue", "笔记"]);
        let notes = &tree.root.folders[1];
        assert_eq!(notes.path, "笔记");
        assert_eq!(notes.items(), 2);
        assert_eq!(notes.folders[0].path, "笔记/深 层");
        assert_eq!(notes.folders[0].index(), "笔记/深 层/index.html");
        let all: Vec<&str> = tree.folders().iter().map(|f| f.path.as_str()).collect();
        assert_eq!(all, ["", "Blue", "笔记", "笔记/深 层"]);
    }

    #[test]
    fn papers_come_from_the_folder_then_its_folders() {
        let tree = tree(&["n/sub/1.html", "n/2.html", "n/sub/3.html", "n/zz/4.html"]);
        let notes = &tree.root.folders[0];
        let titles: Vec<&str> = tree
            .papers_in(notes, 3)
            .iter()
            .map(|p| p.output.as_str())
            .collect();
        assert_eq!(titles, ["n/2.html", "n/sub/1.html", "n/sub/3.html"]);
    }

    #[test]
    fn the_chain_and_holds_follow_the_path() {
        let tree = tree(&["a/b/c.html"]);
        let chain: Vec<&str> = tree.chain("a/b").iter().map(|f| f.path.as_str()).collect();
        assert_eq!(chain, ["", "a", "a/b"]);
        let a = &tree.root.folders[0];
        assert!(a.holds("a/b/c.html"));
        assert!(a.holds("a/index.html"));
        assert!(!a.holds("ab/c.html"));
        assert!(tree.root.holds("anything.html"));
    }
}
