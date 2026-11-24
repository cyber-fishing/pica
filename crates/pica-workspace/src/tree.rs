//! The `.gitignore`-aware file tree.

use std::path::{Path, PathBuf};

use ignore::{DirEntry, WalkBuilder};

use crate::path::{WorkspacePath, is_markdown_name};
use crate::session::{EntryKind, TreeEntry, WorkspaceConfig};

/// Name of the version-control directory that is never listed.
const GIT_DIR: &str = ".git";

/// Builds a walker over `root` that applies the workspace's visibility rules.
///
/// Only `.gitignore` files inside the walked tree and `.git/info/exclude` are
/// consulted: no global gitignore, no `.ignore` files, no ignore files above
/// `root`, and no `.git` directory is required. Symbolic links are not followed.
fn walker(root: &Path, config: &WorkspaceConfig) -> WalkBuilder {
    let mut builder = WalkBuilder::new(root);
    builder
        .standard_filters(false)
        .hidden(!config.show_hidden)
        .git_ignore(config.respect_gitignore)
        .git_exclude(config.respect_gitignore)
        .require_git(false)
        .follow_links(false);
    builder
}

/// Classifies an entry, resolving symlinks. Returns `None` for entries that
/// must not appear: links leaving the workspace, dangling links and special files.
fn classify(root: &Path, entry: &DirEntry, name: &str) -> Option<EntryKind> {
    let file_type = entry.file_type()?;
    let (is_dir, is_file) = if file_type.is_symlink() {
        let real = std::fs::canonicalize(entry.path()).ok()?;
        if !real.starts_with(root) {
            return None;
        }
        let metadata = std::fs::metadata(&real).ok()?;
        (metadata.is_dir(), metadata.is_file())
    } else {
        (file_type.is_dir(), file_type.is_file())
    };
    if is_dir {
        Some(EntryKind::Directory)
    } else if is_file && is_markdown_name(name) {
        Some(EntryKind::Markdown)
    } else if is_file {
        Some(EntryKind::Other)
    } else {
        None
    }
}

/// Lists the children of `real_dir`, a canonical directory inside `root`.
/// `dir` is the same directory as a workspace path (`None` for the root) and
/// is used to address the children.
///
/// Directories come first, then files, each group sorted case-insensitively.
/// Entries that cannot be read, or whose names are not UTF-8, are skipped.
pub(crate) fn list_dir(
    root: &Path,
    config: &WorkspaceConfig,
    dir: Option<&WorkspacePath>,
    real_dir: &Path,
) -> Vec<TreeEntry> {
    let depth = real_dir
        .strip_prefix(root)
        .map_or(0, |relative| relative.components().count());
    let target: PathBuf = real_dir.to_path_buf();
    let mut builder = walker(root, config);
    builder
        .max_depth(Some(depth.saturating_add(1)))
        .filter_entry(move |entry| {
            if entry.depth() == 0 {
                return true;
            }
            if entry.file_name() == GIT_DIR {
                return false;
            }
            let path = entry.path();
            // Keep the chain of ancestors (so their ignore files apply) and
            // the target's direct children; prune everything else.
            path.parent() == Some(target.as_path()) || target.starts_with(path)
        });

    let mut entries: Vec<TreeEntry> = builder
        .build()
        .flatten()
        .filter(|entry| entry.path().parent() == Some(real_dir))
        .filter_map(|entry| {
            let name = entry.file_name().to_str()?.to_owned();
            let kind = classify(root, &entry, &name)?;
            let path = match dir {
                Some(parent) => parent.join(&name),
                None => WorkspacePath::from_normalized(name.clone()),
            };
            Some(TreeEntry { path, name, kind })
        })
        .collect();
    entries.sort_by(|a, b| {
        let a_file = a.kind != EntryKind::Directory;
        let b_file = b.kind != EntryKind::Directory;
        a_file
            .cmp(&b_file)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
    });
    entries
}

/// Every Markdown file in the workspace, sorted by path.
///
/// Symbolic links to directories are not descended; symbolic links to files
/// inside the workspace are included. Unreadable entries are skipped.
pub(crate) fn markdown_files(root: &Path, config: &WorkspaceConfig) -> Vec<WorkspacePath> {
    let mut builder = walker(root, config);
    builder.filter_entry(|entry| entry.depth() == 0 || entry.file_name() != GIT_DIR);
    let mut files: Vec<WorkspacePath> = builder
        .build()
        .flatten()
        .filter(|entry| entry.depth() > 0)
        .filter_map(|entry| {
            let name = entry.file_name().to_str()?;
            if !is_markdown_name(name) {
                return None;
            }
            if classify(root, &entry, name)? != EntryKind::Markdown {
                return None;
            }
            let relative = entry.path().strip_prefix(root).ok()?;
            let parts: Option<Vec<&str>> = relative
                .components()
                .map(|c| c.as_os_str().to_str())
                .collect();
            Some(WorkspacePath::from_normalized(parts?.join("/")))
        })
        .collect();
    files.sort();
    files
}
