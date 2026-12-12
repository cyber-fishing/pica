//! Safe disposal of already-imported scattered originals and bottom-up pruning
//! of newly emptied media directories.

use crate::WorkspacePath;
use crate::asset::references::collect_workspace_media_references;
use crate::asset::vault::hash_file_sha256;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use super::plan::{inspect_legacy_asset_dir, is_legacy_asset_dir_name};
use super::{AnalyzedWorkspace, CollectDisposition, CollectProgress, MediaCollectReport};
use crate::cleanup::{is_skipped_dir_name, strip_os_junk_if_otherwise_empty};
use crate::sandbox;

/// Applies `disposition` (`TrashOriginals` or `RemoveOriginals`) to already-imported
/// scattered originals and removes newly emptied subdirectories bottom-up strictly
/// inside `workspace_root` (stripping OS junk like `.DS_Store` and cleaning pure-media
/// legacy asset directories such as `assets/`), while protecting any files in
/// `protected_rel_paths` (e.g. conflicted or still-open notes) and inspecting
/// `extra_legacy_dirs`.
///
/// Called automatically for closed notes inside [`super::collect_scattered_media`],
/// and called by the desktop host for `pending_open_originals` only after the
/// open-note `DocumentSession` transactions apply without conflict.
///
/// Returns `(cleaned_originals, removed_empty_dirs, warnings)`.
#[must_use]
pub fn finalize_collected_originals_with_protected(
    workspace_root: &Path,
    source_rel_paths: &[String],
    protected_rel_paths: &[String],
    extra_legacy_dirs: &[String],
    disposition: CollectDisposition,
) -> (usize, usize, Vec<String>) {
    finalize(
        workspace_root,
        source_rel_paths,
        protected_rel_paths,
        extra_legacy_dirs,
        disposition,
        None,
    )
}

type Copies = BTreeMap<String, (WorkspacePath, String)>;

impl MediaCollectReport {
    /// Finalize deferred imports after applying and saving open-note edits.
    /// Both the original and its managed copy must still match the import.
    pub fn finalize_pending(&mut self, root: &Path, protected: &[String]) {
        let pending = std::mem::take(&mut self.pending_open_originals);
        let (cleaned, dirs, warnings) = finalize(
            root,
            &pending,
            protected,
            &[],
            self.disposition,
            Some(&self.copies),
        );
        self.copies.clear();
        self.cleaned_originals = self.cleaned_originals.saturating_add(cleaned);
        self.removed_empty_dirs = self.removed_empty_dirs.saturating_add(dirs);
        self.warnings.extend(warnings);
    }
}

fn finalize(
    workspace_root: &Path,
    source_rel_paths: &[String],
    protected_rel_paths: &[String],
    extra_legacy_dirs: &[String],
    disposition: CollectDisposition,
    copies: Option<&Copies>,
) -> (usize, usize, Vec<String>) {
    if disposition == CollectDisposition::KeepOriginals
        || (source_rel_paths.is_empty() && extra_legacy_dirs.is_empty())
    {
        return (0, 0, Vec::new());
    }
    let Ok(root) = std::fs::canonicalize(workspace_root) else {
        return (
            0,
            0,
            vec!["workspace root could not be resolved".to_owned()],
        );
    };

    let mut protected_real: BTreeSet<PathBuf> = BTreeSet::new();
    for rel in protected_rel_paths {
        if let Ok(wp) = sandbox::resolve(&root, rel)
            && let Ok(real) = sandbox::check_real(&root, &wp, Path::new(wp.as_str()))
        {
            protected_real.insert(real);
        }
    }

    // Links can appear during hashing or remain in frontmatter, HTML srcset,
    // private notes, or a dirty document's saved version. Fail closed on I/O errors.
    if !source_rel_paths.is_empty() {
        let (refs, unreadable) = collect_workspace_media_references(&root, &[], |_| true);
        if !unreadable.is_empty() {
            return (
                0,
                0,
                vec![format!("kept originals: could not read {}", unreadable[0])],
            );
        }
        for rel in refs.keys() {
            if let Ok(wp) = sandbox::resolve(&root, rel)
                && let Ok(real) = sandbox::check_real(&root, &wp, Path::new(rel))
            {
                protected_real.insert(real);
            }
        }
    }

    let mut cleaned = 0usize;
    let mut removed_empty_dirs = 0usize;
    let mut warnings = Vec::new();
    let mut candidate_dirs: BTreeSet<PathBuf> = BTreeSet::new();
    let mut legacy_candidates: BTreeSet<PathBuf> = BTreeSet::new();

    // 1. Batch-dispose all collected original files (single OS Trash call on macOS!).
    let mut to_dispose: Vec<(String, PathBuf)> = Vec::new();
    for source_rel in source_rel_paths {
        let Ok(wp) = sandbox::resolve(&root, source_rel) else {
            continue;
        };
        let Ok(real_path) = sandbox::check_real(&root, &wp, Path::new(wp.as_str())) else {
            continue;
        };
        if !real_path.is_file() || protected_real.contains(&real_path) {
            continue;
        }
        if let Some(copies) = copies {
            let matches = copies.get(source_rel).is_some_and(|(target, digest)| {
                let Ok(dest) = sandbox::check_real(&root, target, Path::new(target.as_str()))
                else {
                    return false;
                };
                real_path == root.join(source_rel)
                    && dest == root.join(target.as_str())
                    && dest != real_path
                    && dest.is_file()
                    && hash_file_sha256(&dest).as_ref().ok() == Some(digest)
                    && hash_file_sha256(&real_path).as_ref().ok() == Some(digest)
            });
            if !matches {
                warnings.push(format!(
                    "kept {source_rel}: original or imported copy changed"
                ));
                continue;
            }
        }
        to_dispose.push((source_rel.clone(), real_path));
    }

    let (batch_cleaned, disposed_paths, batch_warnings) =
        dispose_files_batch(&to_dispose, disposition);
    cleaned += batch_cleaned;
    warnings.extend(batch_warnings);
    for real_path in disposed_paths {
        if let Some(parent) = real_path.parent() {
            candidate_dirs.insert(parent.to_path_buf());
            // Track any enclosing legacy asset dir (e.g. `assets/` when removing `assets/img/a.png`).
            let mut ancestor = parent;
            while ancestor != root && ancestor.starts_with(&root) {
                if let Some(name) = ancestor.file_name().and_then(|n| n.to_str()) {
                    if is_skipped_dir_name(name) {
                        break;
                    }
                    if is_legacy_asset_dir_name(name) {
                        legacy_candidates.insert(ancestor.to_path_buf());
                    }
                }
                match ancestor.parent() {
                    Some(p) => ancestor = p,
                    None => break,
                }
            }
        }
    }

    for dir_rel in extra_legacy_dirs {
        if let Ok(wp) = sandbox::resolve(&root, dir_rel)
            && let Ok(real_dir) = sandbox::check_real(&root, &wp, Path::new(wp.as_str()))
            && real_dir.is_dir()
            && real_dir != root
            && real_dir.starts_with(&root)
        {
            legacy_candidates.insert(real_dir);
        }
    }

    // 2. For legacy asset directories (e.g. `assets/`, `images/`, `*.assets/`), NEVER
    //    dispose unreferenced user media files that were not imported into `.pica-assets/`.
    //    Only queue legacy directories and their nested subdirectories for bottom-up removal
    //    when zero unreferenced media files remain inside them (only OS junk / empty subdirs).
    for legacy_dir in &legacy_candidates {
        if let Some((media_files, subdirs)) = inspect_legacy_asset_dir(legacy_dir, &protected_real)
            && media_files.is_empty()
        {
            for sub in subdirs {
                candidate_dirs.insert(sub);
            }
            candidate_dirs.insert(legacy_dir.clone());
        }
    }

    // 3. Remove newly emptied directories bottom-up (strictly inside workspace root,
    //    never root/.git/.pica-*), automatically stripping OS junk files (`.DS_Store`,
    //    `Thumbs.db`, `desktop.ini`, `._*`) that otherwise block `remove_dir` on macOS.
    let mut dirs: Vec<PathBuf> = candidate_dirs.into_iter().collect();
    dirs.sort_by_key(|p| std::cmp::Reverse(p.components().count()));
    let mut already_removed: BTreeSet<PathBuf> = BTreeSet::new();
    for dir in dirs {
        let mut cur = dir;
        while cur != root && cur.starts_with(&root) {
            if already_removed.contains(&cur) {
                match cur.parent() {
                    Some(parent) => {
                        cur = parent.to_path_buf();
                        continue;
                    }
                    None => break,
                }
            }
            let name = cur.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            if name.is_empty() || is_skipped_dir_name(name) {
                break;
            }
            if !strip_os_junk_if_otherwise_empty(&cur) {
                break;
            }
            if std::fs::remove_dir(&cur).is_ok() {
                removed_empty_dirs += 1;
                already_removed.insert(cur.clone());
                match cur.parent() {
                    Some(parent) => cur = parent.to_path_buf(),
                    None => break,
                }
            } else {
                break;
            }
        }
    }

    (cleaned, removed_empty_dirs, warnings)
}

pub(super) fn clean_leftover_legacy_dirs<F>(
    analyzed: &AnalyzedWorkspace,
    disposition: CollectDisposition,
    on_progress: &F,
    report: &mut MediaCollectReport,
) where
    F: Fn(CollectProgress) + Sync,
{
    if disposition == CollectDisposition::KeepOriginals
        || analyzed.plan.legacy_asset_dirs.is_empty()
    {
        return;
    }
    let total_leftover = analyzed
        .plan
        .unreferenced_asset_files
        .max(analyzed.plan.legacy_asset_dirs.len());
    on_progress(CollectProgress::Cleaning {
        done_files: 0,
        total_files: total_leftover,
    });
    let (cleaned, removed_dirs, warnings) = finalize_collected_originals_with_protected(
        &analyzed.root,
        &[],
        &[],
        &analyzed.plan.legacy_asset_dirs,
        disposition,
    );
    report.cleaned_originals = cleaned;
    report.removed_empty_dirs = removed_dirs;
    report.warnings.extend(warnings);
    on_progress(CollectProgress::Cleaning {
        done_files: total_leftover,
        total_files: total_leftover,
    });
}

#[allow(clippy::too_many_arguments)]
pub(super) fn clean_collected_originals<F>(
    root: &Path,
    legacy_asset_dirs: &[String],
    unreferenced_asset_files: usize,
    mut protected: Vec<String>,
    imported_sources: Vec<String>,
    failed_sources: &BTreeSet<String>,
    open_referenced_sources: &BTreeSet<String>,
    disposition: CollectDisposition,
    on_progress: &F,
    report: &mut MediaCollectReport,
) where
    F: Fn(CollectProgress) + Sync,
{
    let mut ready_now: Vec<String> = Vec::new();
    for source_rel in imported_sources {
        if failed_sources.contains(&source_rel) || protected.contains(&source_rel) {
            if !protected.contains(&source_rel) {
                protected.push(source_rel);
            }
            continue;
        }
        if open_referenced_sources.contains(&source_rel) {
            protected.push(source_rel.clone());
            report.pending_open_originals.push(source_rel);
        } else {
            ready_now.push(source_rel);
        }
    }
    let ready_total = ready_now.len().saturating_add(unreferenced_asset_files);
    on_progress(CollectProgress::Cleaning {
        done_files: 0,
        total_files: ready_total,
    });
    let (cleaned, removed_dirs, warnings) = finalize(
        root,
        &ready_now,
        &protected,
        legacy_asset_dirs,
        disposition,
        Some(&report.copies),
    );
    report.cleaned_originals = cleaned;
    report.removed_empty_dirs = removed_dirs;
    report.warnings.extend(warnings);
    on_progress(CollectProgress::Cleaning {
        done_files: ready_total,
        total_files: ready_total,
    });
}

fn dispose_files_batch(
    files: &[(String, PathBuf)],
    disposition: CollectDisposition,
) -> (usize, Vec<PathBuf>, Vec<String>) {
    if files.is_empty() || disposition == CollectDisposition::KeepOriginals {
        return (0, Vec::new(), Vec::new());
    }
    let mut cleaned = 0usize;
    let mut removed = Vec::with_capacity(files.len());
    let mut warnings = Vec::new();

    if disposition == CollectDisposition::TrashOriginals {
        let raw_paths: Vec<&Path> = files.iter().map(|(_, p)| p.as_path()).collect();
        if trash::delete_all(&raw_paths).is_ok() {
            for (_, p) in files {
                cleaned += 1;
                removed.push(p.clone());
            }
            return (cleaned, removed, warnings);
        }
        // Fallback per-file if batch Trash call encountered a partial failure.
        for (label, path) in files {
            if !path.exists() {
                cleaned += 1;
                removed.push(path.clone());
                continue;
            }
            match trash::delete(path) {
                Ok(()) => {
                    cleaned += 1;
                    removed.push(path.clone());
                }
                Err(err) => warnings.push(format!("keep original {label}: {err}")),
            }
        }
        return (cleaned, removed, warnings);
    }

    for (label, path) in files {
        match std::fs::remove_file(path) {
            Ok(()) => {
                cleaned += 1;
                removed.push(path.clone());
            }
            Err(err) => warnings.push(format!("keep original {label}: {err}")),
        }
    }
    (cleaned, removed, warnings)
}
