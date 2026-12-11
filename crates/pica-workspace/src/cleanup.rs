//! Safe workspace empty-folder scanner and pruner.
//!
//! Identifies and removes empty directories inside a Pica workspace — including
//! nested empty directory chains (e.g. `archive/2024/empty/`) and directories
//! containing only OS metadata clutter (`.DS_Store`, `Thumbs.db`, `desktop.ini`,
//! and macOS AppleDouble `._*` files).
//!
//! Safety guarantees:
//! - Never deletes the workspace root itself.
//! - Never touches or descends into hidden dot-directories (`.git`, `.pica-*`,
//!   `.obsidian`, `.vscode`, etc.) or build/dependency folders (`node_modules`,
//!   `target`).
//! - Never follows symlinks (any directory containing a symlink is considered
//!   non-empty).
//! - Re-verifies emptiness right before removing each directory bottom-up so
//!   concurrent file writes are never lost.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::WorkspaceError;

pub use crate::sidecar::{
    OrphanedSidecarPlan, OrphanedSidecarReport, clean_orphaned_sidecars, scan_orphaned_sidecars,
};

/// Read-only preview returned by [`scan_empty_dirs`] before mutating disk.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmptyDirsPlan {
    /// All empty directories strictly inside the workspace root (sorted
    /// workspace-relative forward-slash paths).
    pub empty_dirs: Vec<String>,
    /// Outermost empty directory roots (e.g. `["archive"]` when `archive/2024/jan`
    /// is an entire empty tree), useful for concise UI summaries.
    pub top_level_empty_dirs: Vec<String>,
    /// Total count of OS metadata junk files (`.DS_Store`, `Thumbs.db`,
    /// `desktop.ini`, `._*`) inside `empty_dirs`.
    pub junk_files_count: usize,
}

impl EmptyDirsPlan {
    /// True when the workspace has no empty directories to clean up.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.empty_dirs.is_empty()
    }
}

/// Summary returned by [`prune_empty_dirs`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmptyDirsReport {
    /// Whether this run only previewed removals without touching disk.
    pub dry_run: bool,
    /// Workspace-relative paths of directories removed (or eligible in dry-run).
    pub removed_dirs: Vec<String>,
    /// Number of OS metadata junk files stripped from removed empty directories.
    pub removed_junk_files: usize,
    /// Non-fatal warnings encountered while pruning individual directories.
    pub warnings: Vec<String>,
}

/// Scans `workspace_root` without modifying disk and reports every empty
/// directory (including nested empty chains and folders containing only OS
/// metadata clutter like `.DS_Store`).
///
/// # Errors
///
/// Returns [`WorkspaceError`] if `workspace_root` cannot be canonicalized.
pub fn scan_empty_dirs(workspace_root: &Path) -> Result<EmptyDirsPlan, WorkspaceError> {
    let root = std::fs::canonicalize(workspace_root)
        .map_err(|error| WorkspaceError::from_io(workspace_root, error))?;
    let mut empty_abs: Vec<PathBuf> = Vec::new();
    let mut top_level_abs: Vec<PathBuf> = Vec::new();
    let mut junk_files_count = 0usize;

    inspect_root_children(
        &root,
        &mut empty_abs,
        &mut top_level_abs,
        &mut junk_files_count,
    );

    let mut empty_dirs: Vec<String> = empty_abs
        .iter()
        .filter_map(|p| rel_forward_slash(&root, p))
        .collect();
    empty_dirs.sort();

    let mut top_level_empty_dirs: Vec<String> = top_level_abs
        .iter()
        .filter_map(|p| rel_forward_slash(&root, p))
        .collect();
    top_level_empty_dirs.sort();

    Ok(EmptyDirsPlan {
        empty_dirs,
        top_level_empty_dirs,
        junk_files_count,
    })
}

/// Removes all empty directories inside `workspace_root` bottom-up, stripping
/// OS metadata junk files (`.DS_Store`, `Thumbs.db`, `desktop.ini`, `._*`) only
/// inside directories confirmed to contain no real files or subdirectories.
///
/// When `dry_run` is `true`, touches ZERO files on disk and returns the exact
/// list of directories that would be removed.
///
/// # Errors
///
/// Returns [`WorkspaceError`] if `workspace_root` cannot be canonicalized.
pub fn prune_empty_dirs(
    workspace_root: &Path,
    dry_run: bool,
) -> Result<EmptyDirsReport, WorkspaceError> {
    let root = std::fs::canonicalize(workspace_root)
        .map_err(|error| WorkspaceError::from_io(workspace_root, error))?;
    let mut empty_abs: Vec<PathBuf> = Vec::new();
    let mut top_level_abs: Vec<PathBuf> = Vec::new();
    let mut scanned_junk = 0usize;

    inspect_root_children(&root, &mut empty_abs, &mut top_level_abs, &mut scanned_junk);

    if dry_run {
        let mut removed_dirs: Vec<String> = empty_abs
            .iter()
            .filter_map(|p| rel_forward_slash(&root, p))
            .collect();
        removed_dirs.sort();
        return Ok(EmptyDirsReport {
            dry_run: true,
            removed_dirs,
            removed_junk_files: scanned_junk,
            warnings: Vec::new(),
        });
    }

    // Sort deepest paths first so nested empty trees collapse bottom-up cleanly.
    empty_abs.sort_by_key(|p| std::cmp::Reverse(p.components().count()));

    let mut removed_dirs: Vec<String> = Vec::new();
    let mut removed_junk_files = 0usize;
    let mut warnings: Vec<String> = Vec::new();
    let mut seen: BTreeSet<PathBuf> = BTreeSet::new();

    for dir in empty_abs {
        if !seen.insert(dir.clone()) || dir == root || !dir.starts_with(&root) {
            continue;
        }
        let Some(rel) = rel_forward_slash(&root, &dir) else {
            continue;
        };
        let Some(junk_files) = collect_junk_only_entries(&dir) else {
            // A real file or subdirectory appeared concurrently — skip safely.
            continue;
        };
        let mut junk_failed = false;
        for junk in junk_files {
            match std::fs::remove_file(&junk) {
                Ok(()) => removed_junk_files += 1,
                Err(err) => {
                    junk_failed = true;
                    warnings.push(format!("{rel}: {err}"));
                    break;
                }
            }
        }
        if junk_failed {
            continue;
        }
        match std::fs::remove_dir(&dir) {
            Ok(()) => removed_dirs.push(rel),
            Err(err) => warnings.push(format!("{rel}: {err}")),
        }
    }

    removed_dirs.sort();
    Ok(EmptyDirsReport {
        dry_run: false,
        removed_dirs,
        removed_junk_files,
        warnings,
    })
}

fn inspect_root_children(
    root: &Path,
    empty_out: &mut Vec<PathBuf>,
    top_level_out: &mut Vec<PathBuf>,
    junk_count: &mut usize,
) {
    let Ok(rd) = std::fs::read_dir(root) else {
        return;
    };
    for entry in rd.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() || !ft.is_dir() {
            continue;
        }
        let name = entry.file_name();
        let name_s = name.to_string_lossy();
        if is_skipped_dir_name(&name_s) {
            continue;
        }
        let path = entry.path();
        if inspect_subtree(&path, empty_out, top_level_out, junk_count) {
            top_level_out.push(path);
        }
    }
}

/// Returns `true` when `dir` (and its entire subtree) contains zero real files,
/// zero symlinks, and zero skipped/protected directories.
fn inspect_subtree(
    dir: &Path,
    empty_out: &mut Vec<PathBuf>,
    top_level_out: &mut Vec<PathBuf>,
    junk_count: &mut usize,
) -> bool {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return false;
    };
    let mut dir_is_empty = true;
    let mut local_junk = 0usize;
    let mut empty_children: Vec<PathBuf> = Vec::new();

    for entry in rd {
        let Ok(entry) = entry else {
            dir_is_empty = false;
            continue;
        };
        let Ok(ft) = entry.file_type() else {
            dir_is_empty = false;
            continue;
        };
        let name = entry.file_name();
        let name_s = name.to_string_lossy();
        if ft.is_symlink() {
            dir_is_empty = false;
            continue;
        }
        if ft.is_dir() {
            if is_skipped_dir_name(&name_s) {
                dir_is_empty = false;
                continue;
            }
            let child_path = entry.path();
            if inspect_subtree(&child_path, empty_out, top_level_out, junk_count) {
                empty_children.push(child_path);
            } else {
                dir_is_empty = false;
            }
        } else if ft.is_file() && is_os_junk_name(&name_s) {
            local_junk += 1;
        } else {
            dir_is_empty = false;
        }
    }

    if dir_is_empty {
        *junk_count += local_junk;
        empty_out.push(dir.to_path_buf());
        true
    } else {
        // `dir` stays alive, so any empty child subtrees are outermost removable roots.
        top_level_out.extend(empty_children);
        false
    }
}

/// Re-reads `dir` immediately before deletion; returns `Some(junk_files)` ONLY
/// if `dir` currently holds zero subdirectories, zero symlinks, and zero real files.
fn collect_junk_only_entries(dir: &Path) -> Option<Vec<PathBuf>> {
    let rd = std::fs::read_dir(dir).ok()?;
    let mut junk = Vec::new();
    for entry in rd {
        let entry = entry.ok()?;
        let ft = entry.file_type().ok()?;
        let name = entry.file_name();
        let name_s = name.to_string_lossy();
        if ft.is_file() && is_os_junk_name(&name_s) {
            junk.push(entry.path());
        } else {
            return None;
        }
    }
    Some(junk)
}

/// Removes OS junk files (`.DS_Store`, `Thumbs.db`, `desktop.ini`, `._*`) inside `dir`
/// ONLY when no other files, symlinks, or subdirectories exist in `dir`. Returns `true`
/// when `dir` is now completely empty and safe to pass to `std::fs::remove_dir`.
pub(crate) fn strip_os_junk_if_otherwise_empty(dir: &Path) -> bool {
    let Some(junk) = collect_junk_only_entries(dir) else {
        return false;
    };
    junk.into_iter()
        .all(|path| std::fs::remove_file(&path).is_ok())
}

pub(crate) fn is_os_junk_name(name: &str) -> bool {
    name.eq_ignore_ascii_case(".DS_Store")
        || name.eq_ignore_ascii_case("Thumbs.db")
        || name.eq_ignore_ascii_case("desktop.ini")
        || name.starts_with("._")
}

pub(crate) fn is_skipped_dir_name(name: &str) -> bool {
    name.starts_with('.')
        || name.eq_ignore_ascii_case("node_modules")
        || name.eq_ignore_ascii_case("target")
}

pub(crate) fn rel_forward_slash(root: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(root).ok()?;
    let joined = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/");
    (!joined.is_empty()).then_some(joined)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn scans_and_prunes_nested_empty_dirs_and_os_junk_while_protecting_notes_and_hidden_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();

        // 1. Nested empty chain with macOS `.DS_Store` and `._*` junk -> entire tree removable.
        std::fs::create_dir_all(root.join("archive/2024/jan")).unwrap();
        std::fs::write(root.join("archive/.DS_Store"), b"finder").unwrap();
        std::fs::write(root.join("archive/2024/jan/._meta"), b"appledouble").unwrap();

        // 2. Folder with a real Markdown note AND an empty child folder -> keep parent, remove child.
        std::fs::create_dir_all(root.join("notes/drafts")).unwrap();
        std::fs::write(root.join("notes/keep.md"), "# Keep\n").unwrap();
        std::fs::write(root.join("notes/drafts/Thumbs.db"), b"win").unwrap();

        // 3. Hidden / protected folders must NEVER be removed even when empty.
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::create_dir_all(root.join(".pica-assets/images")).unwrap();
        std::fs::create_dir_all(root.join(".vscode")).unwrap();
        std::fs::create_dir_all(root.join("node_modules/pkg")).unwrap();

        let plan = scan_empty_dirs(root).unwrap();
        assert!(!plan.is_empty());
        assert_eq!(
            plan.empty_dirs,
            vec![
                "archive",
                "archive/2024",
                "archive/2024/jan",
                "notes/drafts"
            ]
        );
        assert_eq!(plan.top_level_empty_dirs, vec!["archive", "notes/drafts"]);
        assert_eq!(plan.junk_files_count, 3);

        // Dry run must touch ZERO files or dirs on disk.
        let dry = prune_empty_dirs(root, true).unwrap();
        assert!(dry.dry_run);
        assert_eq!(dry.removed_dirs.len(), 4);
        assert_eq!(dry.removed_junk_files, 3);
        assert!(root.join("archive/2024/jan").is_dir());
        assert!(root.join("notes/drafts").is_dir());

        // Real prune removes nested empty trees & junk cleanly.
        let report = prune_empty_dirs(root, false).unwrap();
        assert!(!report.dry_run);
        assert!(report.warnings.is_empty());
        assert_eq!(
            report.removed_dirs,
            vec![
                "archive",
                "archive/2024",
                "archive/2024/jan",
                "notes/drafts"
            ]
        );
        assert_eq!(report.removed_junk_files, 3);
        assert!(!root.join("archive").exists());
        assert!(!root.join("notes/drafts").exists());

        // Protected dirs and real notes remain intact!
        assert!(root.join("notes/keep.md").is_file());
        assert!(root.join(".git").is_dir());
        assert!(root.join(".pica-assets/images").is_dir());
        assert!(root.join(".vscode").is_dir());
        assert!(root.join("node_modules/pkg").is_dir());

        // Re-scanning after cleanup reports clean workspace!
        let after = scan_empty_dirs(root).unwrap();
        assert!(after.is_empty());
        assert_eq!(after.junk_files_count, 0);
    }

    #[cfg(unix)]
    #[test]
    fn never_removes_directory_containing_symlink() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("real")).unwrap();
        std::fs::write(root.join("real/a.md"), "ok").unwrap();
        std::fs::create_dir_all(root.join("links")).unwrap();
        std::os::unix::fs::symlink(root.join("real/a.md"), root.join("links/a.md")).unwrap();

        let plan = scan_empty_dirs(root).unwrap();
        assert!(plan.is_empty());
        let report = prune_empty_dirs(root, false).unwrap();
        assert!(report.removed_dirs.is_empty());
        assert!(root.join("links/a.md").symlink_metadata().is_ok());
    }
}
