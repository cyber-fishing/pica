//! The `.gitignore`-aware file tree.

use std::ffi::OsString;
use std::fs::{FileType, Metadata};
use std::path::Path;
use std::sync::Arc;

use ignore::WalkBuilder;

use crate::error::WorkspaceError;
use crate::path::{WorkspacePath, is_markdown_name, is_pdf_name};
use crate::scan::ScanCancel;
use crate::session::{EntryKind, TreeEntry, WorkspaceConfig, shown};
use crate::visibility::{Visibility, is_sidecar_dir, is_workspace_cache};

/// Builds a walker over `root` that lists exactly what `visibility` admits.
///
/// The walk itself applies no ignore, hidden or global-git filter: the rules
/// live in [`Visibility`] only. Symbolic links are not followed.
fn walker(root: &Path, visibility: Arc<Visibility>, cancel: ScanCancel) -> WalkBuilder {
    let mut builder = WalkBuilder::new(root);
    builder
        .standard_filters(false)
        .follow_links(false)
        .filter_entry(move |entry| {
            !cancel.is_cancelled()
                && (entry.depth() == 0
                    || visibility.admits(
                        entry.path(),
                        entry.file_type().is_some_and(|kind| kind.is_dir()),
                    ))
        });
    builder
}

/// Classifies the entry at `path`, resolving symlinks. Returns `None` for
/// entries that must not appear: links leaving the workspace, dangling links
/// and special files.
fn classify(root: &Path, path: &Path, file_type: FileType, name: &str) -> Option<EntryKind> {
    let (is_dir, is_file) = if file_type.is_symlink() {
        let real = std::fs::canonicalize(path).ok()?;
        if !real.starts_with(root) || is_workspace_cache(root, &real) || is_sidecar_dir(root, &real)
        {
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
    } else if is_file && is_pdf_name(name) {
        Some(EntryKind::Pdf)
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
/// A directory that is itself not listed (hidden, ignored, `.git`, or inside
/// one) has no listed children. Entries that cannot be read, or whose names
/// are not UTF-8, are skipped.
pub(crate) fn list_dir(
    root: &Path,
    config: &WorkspaceConfig,
    dir: Option<&WorkspacePath>,
    real_dir: &Path,
    show_gitignored: bool,
) -> std::io::Result<Vec<TreeEntry>> {
    let visibility = Visibility::new(root, config).with_gitignored(show_gitignored);
    if !visibility.admits_chain(real_dir) {
        return Ok(Vec::new());
    }
    let children = std::fs::read_dir(real_dir)?;
    let mut entries: Vec<TreeEntry> = children
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let file_type = entry.file_type().ok()?;
            let path = entry.path();
            if !visibility.admits(&path, file_type.is_dir()) {
                return None;
            }
            let kind = classify(root, &path, file_type, &name)?;
            let path = match dir {
                Some(parent) => parent.join(&name),
                None => WorkspacePath::from_normalized(name.clone()),
            };
            Some(TreeEntry { path, name, kind })
        })
        .collect();
    entries.sort_by_cached_key(|entry| {
        (
            entry.kind != EntryKind::Directory,
            entry.name.to_lowercase(),
            entry.name.clone(),
        )
    });
    Ok(entries)
}

/// Every Markdown file in the workspace, sorted by path.
///
/// Symbolic links to directories are not descended; symbolic links to files
/// inside the workspace are included. Unreadable entries are skipped.
pub(crate) fn markdown_files(root: &Path, config: &WorkspaceConfig) -> Vec<WorkspacePath> {
    markdown_files_cancellable(root, config, &ScanCancel::new())
}

/// Every user Markdown file in `root`, including `.gitignore`-ignored and
/// dot-prefixed notes, while pruning `.git`, `.pica-*`, `node_modules`, and
/// `target` directories. Used by Media Vault reference auditing so ignored or
/// hidden notes always protect their media assets from orphan GC.
pub(crate) fn all_user_markdown_files(root: &Path) -> Result<Vec<WorkspacePath>, WorkspaceError> {
    let mut builder = WalkBuilder::new(root);
    builder
        .standard_filters(false)
        .follow_links(false)
        .filter_entry(|entry| {
            if entry.depth() == 0 || !entry.file_type().is_some_and(|ft| ft.is_dir()) {
                return true;
            }
            let Some(name) = entry.file_name().to_str() else {
                return false;
            };
            let lower = name.to_ascii_lowercase();
            !(name == ".git"
                || lower.starts_with(".pica-")
                || lower == "node_modules"
                || lower == "target")
        });
    let mut files = Vec::new();
    for result in builder.build() {
        // Silently flattening a failed walk makes inaccessible notes look
        // unreferenced. Cleanup may only proceed after a complete audit.
        let entry =
            result.map_err(|error| WorkspaceError::from_io(root, std::io::Error::other(error)))?;
        if entry.depth() == 0 {
            continue;
        }
        let Some(name) = entry
            .file_name()
            .to_str()
            .filter(|name| is_markdown_name(name))
        else {
            continue;
        };
        if entry
            .file_type()
            .and_then(|ft| classify(root, entry.path(), ft, name))
            != Some(EntryKind::Markdown)
        {
            continue;
        }
        let relative =
            entry
                .path()
                .strip_prefix(root)
                .map_err(|_| WorkspaceError::InvalidPath {
                    path: entry.path().to_owned(),
                    reason: "entry outside root",
                })?;
        let parts: Option<Vec<&str>> = relative
            .components()
            .map(|c| c.as_os_str().to_str())
            .collect();
        if let Some(parts) = parts {
            files.push(WorkspacePath::from_normalized(parts.join("/")));
        }
    }
    files.sort();
    Ok(files)
}

pub(crate) fn markdown_files_cancellable(
    root: &Path,
    config: &WorkspaceConfig,
    cancel: &ScanCancel,
) -> Vec<WorkspacePath> {
    files_of_kind(root, config, cancel, is_markdown_name, |kind| {
        kind == EntryKind::Markdown
    })
}

/// Every file in the default listed-document set, of any kind, sorted by
/// path: the files a page may link to and have published.
pub(crate) fn listed_files(root: &Path, config: &WorkspaceConfig) -> Vec<WorkspacePath> {
    listed_files_cancellable(root, config, &ScanCancel::new())
}

pub(crate) fn listed_files_cancellable(
    root: &Path,
    config: &WorkspaceConfig,
    cancel: &ScanCancel,
) -> Vec<WorkspacePath> {
    files_of_kind(
        root,
        config,
        cancel,
        |_| true,
        |kind| kind != EntryKind::Directory,
    )
}

/// The listed files whose name passes `name_ok` and whose kind passes
/// `wanted`. The name test runs first, so entries that cannot qualify (every
/// symbolic link among them) never reach the file system.
fn files_of_kind(
    root: &Path,
    config: &WorkspaceConfig,
    cancel: &ScanCancel,
    name_ok: impl Fn(&str) -> bool,
    wanted: impl Fn(EntryKind) -> bool,
) -> Vec<WorkspacePath> {
    let visibility = Arc::new(Visibility::new(root, config));
    let mut files: Vec<WorkspacePath> = walker(root, visibility, cancel.clone())
        .build()
        .take_while(|_| !cancel.is_cancelled())
        .flatten()
        .filter(|entry| entry.depth() > 0)
        .filter_map(|entry| {
            let name = entry.file_name().to_str()?;
            if !name_ok(name) || !wanted(classify(root, entry.path(), entry.file_type()?, name)?) {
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
    if cancel.is_cancelled() {
        return Vec::new();
    }
    files.sort();
    files
}

/// Whether `path` belongs to the default listed-document set: the path and
/// every directory above it must be admitted by the visibility rules, and an
/// existing entry must be one directory listing shows. A path that does not
/// exist yet is judged by the rules alone, as a file below directories.
///
/// A directory entry that is a symbolic link is never descended into by the
/// tree, so nothing below one is listed.
///
/// # Errors
///
/// Returns [`WorkspaceError::Io`] when the file system cannot be inspected.
pub(crate) fn is_listed(
    root: &Path,
    config: &WorkspaceConfig,
    path: &WorkspacePath,
) -> Result<bool, WorkspaceError> {
    admitted_path(root, path, &Visibility::new(root, config))
}

pub(crate) fn is_explicit_open_target(
    root: &Path,
    config: &WorkspaceConfig,
    path: &WorkspacePath,
    real: &Path,
) -> Result<bool, WorkspaceError> {
    let visibility = Visibility::new(root, config).with_gitignored(true);
    if !admitted_path(root, path, &visibility)? {
        return Ok(false);
    }
    let Ok(relative) = real.strip_prefix(root) else {
        return Ok(false);
    };
    if relative.components().any(|part| {
        let name = part.as_os_str().to_string_lossy();
        name.eq_ignore_ascii_case(".git") || name.to_ascii_lowercase().starts_with(".pica-")
    }) || path.components().any(|name| {
        name.eq_ignore_ascii_case(".git") || name.to_ascii_lowercase().starts_with(".pica-")
    }) {
        return Ok(false);
    }
    Ok(real.is_file()
        && visibility.admits(real, false)
        && real
            .parent()
            .is_some_and(|parent| visibility.admits_chain(parent)))
}

fn admitted_path(
    root: &Path,
    path: &WorkspacePath,
    visibility: &Visibility,
) -> Result<bool, WorkspaceError> {
    let names: Vec<&str> = path.components().collect();
    let mut current = root.to_path_buf();
    let mut exists = true;
    for (index, name) in names.iter().enumerate() {
        let last = index + 1 == names.len();
        let parent = current.clone();
        current.push(name);
        let mut is_dir = !last;
        let mut aliases = Vec::new();
        if exists {
            match std::fs::symlink_metadata(&current) {
                Ok(metadata) => {
                    if !last && !metadata.is_dir() {
                        return Ok(false);
                    }
                    is_dir = metadata.is_dir();
                    aliases = other_names(&parent, &current, name, &metadata);
                    if last && classify(root, &current, metadata.file_type(), name).is_none() {
                        return Ok(false);
                    }
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                    ) =>
                {
                    exists = false;
                }
                Err(error) => return Err(WorkspaceError::from_io(shown(path), error)),
            }
        }
        let listed = visibility.admits(&current, is_dir)
            && aliases
                .iter()
                .all(|alias| visibility.admits(&parent.join(alias), is_dir));
        if !listed {
            return Ok(false);
        }
    }
    Ok(true)
}

/// The other names under which `parent` holds the very entry `name` (case or
/// Unicode-normalisation variants on a file system that equates them, hard
/// links). The ignore rules must hold for each, or a differently spelled path
/// would slip past them.
///
/// Fast path avoids `O(M)` sibling `stat()` calls per file: on Linux
/// case-sensitive filesystems a regular file with `nlink <= 1` cannot have any
/// same-directory alias, and hard-link scans filter by `DirEntry::ino()` before
/// calling `metadata()`. On case-insensitive / normalizing filesystems (macOS,
/// Windows), canonicalization detects spelling variants without walking siblings.
fn other_names(parent: &Path, current: &Path, name: &str, metadata: &Metadata) -> Vec<OsString> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirEntryExt, MetadataExt};

        use crate::registry::file_id;

        let mut aliases = Vec::new();
        #[cfg(not(target_os = "linux"))]
        {
            if !metadata.file_type().is_symlink()
                && let Ok(canon) = std::fs::canonicalize(current)
                && let Some(canon_name) = canon.file_name()
                && canon_name != std::ffi::OsStr::new(name)
            {
                aliases.push(canon_name.to_os_string());
            }
        }
        #[cfg(target_os = "linux")]
        let _ = current;

        if metadata.is_file() && metadata.nlink() > 1 {
            let wanted = file_id(metadata);
            let target_ino = metadata.ino();
            if let Ok(children) = std::fs::read_dir(parent) {
                for child in children.flatten() {
                    let child_name = child.file_name();
                    if child_name == name || child.ino() != target_ino {
                        continue;
                    }
                    if let (Some(wanted_id), Ok(found)) = (wanted, child.metadata())
                        && file_id(&found) == Some(wanted_id)
                        && !aliases.contains(&child_name)
                    {
                        aliases.push(child_name);
                    }
                }
            }
        }
        aliases
    }
    #[cfg(not(unix))]
    {
        let _ = parent;
        if !metadata.file_type().is_symlink()
            && let Ok(canon) = std::fs::canonicalize(current)
            && let Some(canon_name) = canon.file_name()
            && canon_name != std::ffi::OsStr::new(name)
        {
            return vec![canon_name.to_os_string()];
        }
        Vec::new()
    }
}
