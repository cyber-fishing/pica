//! Scanner and cleaner for orphaned `.pica-meta/` and `.pica-comments/`
//! sidecar entries whose target `.md` documents no longer exist.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::WorkspaceError;
use crate::sandbox;
use crate::sidecar::comments::DocumentCommentsFile;
use crate::sidecar::hlc::write_sidecar_atomic;
use crate::sidecar::presentation::MetaShardFile;
use crate::sidecar::{SIDECAR_COMMENTS_DIR, SIDECAR_META_DIR};

/// Read-only preview returned by [`scan_orphaned_sidecars`] before mutating disk.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrphanedSidecarPlan {
    /// Sorted workspace-relative paths of deleted documents still referenced in `.pica-meta/`.
    pub orphaned_meta_docs: Vec<String>,
    /// Sorted workspace-relative paths of deleted documents still referenced in `.pica-comments/`.
    pub orphaned_comment_docs: Vec<String>,
    /// Count of per-device `.pica-meta` document entries that would be removed.
    pub orphaned_meta_entries: usize,
    /// Count of per-device `.pica-comments` JSON files that would be removed.
    pub orphaned_comment_files: usize,
}

impl OrphanedSidecarPlan {
    /// True when no orphaned sidecar metadata or comment files were found.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.orphaned_meta_entries == 0 && self.orphaned_comment_files == 0
    }
}

/// Summary returned by [`clean_orphaned_sidecars`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrphanedSidecarReport {
    /// Whether this run only previewed removals without touching disk.
    pub dry_run: bool,
    /// Sorted workspace-relative paths of deleted documents cleaned from `.pica-meta/`.
    pub removed_meta_docs: Vec<String>,
    /// Sorted workspace-relative paths of deleted documents cleaned from `.pica-comments/`.
    pub removed_comment_docs: Vec<String>,
    /// Count of per-device `.pica-meta` document entries removed (or eligible in dry-run).
    pub removed_meta_entries: usize,
    /// Count of `.pica-meta` shard files deleted after becoming empty.
    pub removed_empty_shard_files: usize,
    /// Count of per-device `.pica-comments` JSON files removed (or eligible in dry-run).
    pub removed_comment_files: usize,
    /// Non-fatal warnings encountered while scanning or cleaning individual files.
    pub warnings: Vec<String>,
}

/// Scans `.pica-meta/` and `.pica-comments/` inside `workspace_root` without
/// mutating disk and reports entries targeting deleted/missing documents.
///
/// # Errors
///
/// Returns [`WorkspaceError`] if `workspace_root` cannot be canonicalized or is
/// not a directory.
pub fn scan_orphaned_sidecars(
    workspace_root: &Path,
) -> Result<OrphanedSidecarPlan, WorkspaceError> {
    let report = clean_orphaned_sidecars(workspace_root, true)?;
    Ok(OrphanedSidecarPlan {
        orphaned_meta_docs: report.removed_meta_docs,
        orphaned_comment_docs: report.removed_comment_docs,
        orphaned_meta_entries: report.removed_meta_entries,
        orphaned_comment_files: report.removed_comment_files,
    })
}

/// Identifies and removes sidecar records in `.pica-meta/` and
/// `.pica-comments/` pointing to deleted `.md` documents.
///
/// When `dry_run` is `true`, touches ZERO files on disk and returns the exact
/// entries that would be removed.
///
/// # Errors
///
/// Returns [`WorkspaceError`] if `workspace_root` cannot be canonicalized or is
/// not a directory.
pub fn clean_orphaned_sidecars(
    workspace_root: &Path,
    dry_run: bool,
) -> Result<OrphanedSidecarReport, WorkspaceError> {
    let root = std::fs::canonicalize(workspace_root)
        .map_err(|error| WorkspaceError::from_io(workspace_root, error))?;
    if !root.is_dir() {
        return Err(WorkspaceError::NotAFile { path: root });
    }

    let mut meta_docs: BTreeSet<String> = BTreeSet::new();
    let mut comment_docs: BTreeSet<String> = BTreeSet::new();
    let mut removed_meta_entries = 0_usize;
    let mut removed_empty_shard_files = 0_usize;
    let mut removed_comment_files = 0_usize;
    let mut warnings = Vec::new();

    clean_meta_dir(
        &root,
        dry_run,
        &mut meta_docs,
        &mut removed_meta_entries,
        &mut removed_empty_shard_files,
        &mut warnings,
    );
    clean_comments_dir(
        &root,
        dry_run,
        &mut comment_docs,
        &mut removed_comment_files,
        &mut warnings,
    );

    Ok(OrphanedSidecarReport {
        dry_run,
        removed_meta_docs: meta_docs.into_iter().collect(),
        removed_comment_docs: comment_docs.into_iter().collect(),
        removed_meta_entries,
        removed_empty_shard_files,
        removed_comment_files,
        warnings,
    })
}

fn clean_meta_dir(
    root: &Path,
    dry_run: bool,
    meta_docs: &mut BTreeSet<String>,
    removed_entries: &mut usize,
    removed_empty_shards: &mut usize,
    warnings: &mut Vec<String>,
) {
    let meta_root = root.join(SIDECAR_META_DIR);
    for device_dir in list_safe_subdirs(root, &meta_root) {
        for shard_path in list_safe_json_files(root, &device_dir) {
            let bytes = match std::fs::read(&shard_path) {
                Ok(bytes) => bytes,
                Err(err) => {
                    warnings.push(format!("{}: {err}", shard_path.display()));
                    continue;
                }
            };
            let mut shard: MetaShardFile = match serde_json::from_slice(&bytes) {
                Ok(parsed) => parsed,
                Err(err) => {
                    warnings.push(format!("{}: invalid json: {err}", shard_path.display()));
                    continue;
                }
            };

            let orphaned: Vec<String> = shard
                .documents
                .keys()
                .filter(|rel| !document_exists_in_workspace(root, rel))
                .cloned()
                .collect();
            if orphaned.is_empty() {
                continue;
            }
            *removed_entries += orphaned.len();
            for doc in &orphaned {
                meta_docs.insert(doc.clone());
            }

            if dry_run {
                continue;
            }

            for doc in &orphaned {
                shard.documents.remove(doc);
            }
            if shard.documents.is_empty() {
                match std::fs::remove_file(&shard_path) {
                    Ok(()) => *removed_empty_shards += 1,
                    Err(err) => warnings.push(format!("{}: {err}", shard_path.display())),
                }
            } else {
                match serde_json::to_vec_pretty(&shard) {
                    Ok(encoded) => {
                        if let Err(err) = write_sidecar_atomic(root, &shard_path, &encoded) {
                            warnings.push(format!("{}: {err}", shard_path.display()));
                        }
                    }
                    Err(err) => warnings.push(format!("{}: {err}", shard_path.display())),
                }
            }
        }
        if !dry_run {
            let _ = remove_dir_if_empty(&device_dir);
        }
    }
}

fn clean_comments_dir(
    root: &Path,
    dry_run: bool,
    comment_docs: &mut BTreeSet<String>,
    removed_files: &mut usize,
    warnings: &mut Vec<String>,
) {
    let comments_root = root.join(SIDECAR_COMMENTS_DIR);
    for device_dir in list_safe_subdirs(root, &comments_root) {
        for file_path in list_safe_json_files(root, &device_dir) {
            let bytes = match std::fs::read(&file_path) {
                Ok(bytes) => bytes,
                Err(err) => {
                    warnings.push(format!("{}: {err}", file_path.display()));
                    continue;
                }
            };
            let parsed: DocumentCommentsFile = match serde_json::from_slice(&bytes) {
                Ok(file) => file,
                Err(err) => {
                    warnings.push(format!("{}: invalid json: {err}", file_path.display()));
                    continue;
                }
            };
            if document_exists_in_workspace(root, &parsed.doc_rel_path) {
                continue;
            }
            comment_docs.insert(parsed.doc_rel_path);
            *removed_files += 1;

            if !dry_run && let Err(err) = std::fs::remove_file(&file_path) {
                warnings.push(format!("{}: {err}", file_path.display()));
            }
        }
        if !dry_run {
            let _ = remove_dir_if_empty(&device_dir);
        }
    }
}

fn document_exists_in_workspace(root: &Path, doc_rel_path: &str) -> bool {
    let Ok(wp) = sandbox::resolve(root, doc_rel_path) else {
        return false;
    };
    let Ok(real) = sandbox::check_real(root, &wp, Path::new(doc_rel_path)) else {
        return false;
    };
    std::fs::metadata(&real).is_ok_and(|meta| meta.is_file())
}

fn list_safe_subdirs(root: &Path, parent: &Path) -> Vec<PathBuf> {
    let Ok(meta) = std::fs::symlink_metadata(parent) else {
        return Vec::new();
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Vec::new();
    }
    let Ok(rd) = std::fs::read_dir(parent) else {
        return Vec::new();
    };
    let mut dirs = Vec::new();
    for entry in rd.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() || !ft.is_dir() {
            continue;
        }
        let path = entry.path();
        if let Ok(canon) = std::fs::canonicalize(&path)
            && canon.starts_with(root)
        {
            dirs.push(path);
        }
    }
    dirs.sort();
    dirs
}

fn list_safe_json_files(root: &Path, dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files = Vec::new();
    for entry in rd.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() || !ft.is_file() {
            continue;
        }
        let name = entry.file_name();
        let name_s = name.to_string_lossy();
        if !name_s.ends_with(".json") || name_s.starts_with('.') {
            continue;
        }
        let path = entry.path();
        if let Ok(canon) = std::fs::canonicalize(&path)
            && canon.starts_with(root)
        {
            files.push(path);
        }
    }
    files.sort();
    files
}

fn remove_dir_if_empty(dir: &Path) -> std::io::Result<()> {
    let mut entries = std::fs::read_dir(dir)?;
    if entries.next().is_none() {
        std::fs::remove_dir(dir)?;
    }
    Ok(())
}
