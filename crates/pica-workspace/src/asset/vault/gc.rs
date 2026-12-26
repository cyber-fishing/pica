//! Orphan media garbage collection with stale-ledger reconciliation and
//! per-file concurrent-modification isolation.

use std::collections::BTreeSet;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::{
    AssetLedger, hash_file_sha256, ledger_lock, now_unix_secs, scan_media_vault_internal,
    visit_vault_files,
};
use crate::error::WorkspaceError;
use crate::path::WorkspacePath;
use crate::sandbox;
use crate::session::WorkspaceConfig;

/// Summary returned by [`gc_media_vault`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaGcReport {
    /// Whether this run only previewed removals without deleting files.
    pub dry_run: bool,
    /// Number of orphan files deleted (or eligible in dry-run).
    pub removed_files: usize,
    /// Total bytes reclaimed (or reclaimable in dry-run).
    pub reclaimed_bytes: u64,
    /// Unreferenced files skipped because they were newer than `min_age_secs`.
    pub skipped_recent: usize,
    /// Unreferenced files skipped because they changed concurrently or failed verification during GC.
    #[serde(default)]
    pub skipped_changed: usize,
    /// Remaining live media files in the vault.
    pub kept_files: usize,
    /// Workspace-relative paths removed (or eligible in dry-run).
    pub removed_paths: Vec<String>,
    /// Workspace-relative paths skipped due to concurrent disk changes during GC.
    #[serde(default)]
    pub skipped_paths: Vec<String>,
}

/// Garbage-collects unreferenced orphan media files from `vault_dir` that are
/// older than `min_age_secs`, and compacts `ledger.json` atomically.
///
/// - Automatic background GC passes `min_age_secs = DEFAULT_AUTO_GC_GRACE_SECS` (24h).
/// - User-initiated manual GC passes `min_age_secs = 0` (while still protecting
///   any assets referenced by unsaved `open_documents`).
///
/// # Errors
///
/// Returns [`WorkspaceError`] when scanning or Trash removal fails.
pub fn gc_media_vault(
    workspace_root: &Path,
    config: &WorkspaceConfig,
    vault_dir: &str,
    open_documents: &[(WorkspacePath, String)],
    min_age_secs: u64,
    dry_run: bool,
) -> Result<MediaGcReport, WorkspaceError> {
    gc_with_trash(
        workspace_root,
        config,
        vault_dir,
        open_documents,
        min_age_secs,
        dry_run,
        trash_file,
    )
}

fn trash_file(path: &Path) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        use trash::macos::{DeleteMethod, TrashContextExtMacos};
        let mut ctx = trash::TrashContext::default();
        ctx.set_delete_method(DeleteMethod::NsFileManager);
        ctx.delete(path).map_err(std::io::Error::other)
    }
    #[cfg(not(target_os = "macos"))]
    {
        trash::delete(path).map_err(std::io::Error::other)
    }
}

pub(in crate::asset) fn gc_with_trash(
    workspace_root: &Path,
    config: &WorkspaceConfig,
    vault_dir: &str,
    open_documents: &[(WorkspacePath, String)],
    min_age_secs: u64,
    dry_run: bool,
    move_to_trash: impl Fn(&Path) -> std::io::Result<()>,
) -> Result<MediaGcReport, WorkspaceError> {
    let (report, unreadable_notes) = scan_media_vault_internal(
        workspace_root,
        config,
        vault_dir,
        open_documents,
        !dry_run,
        true,
    )?;
    let root = std::fs::canonicalize(workspace_root)
        .map_err(|error| WorkspaceError::from_io(workspace_root, error))?;
    if !unreadable_notes.is_empty() {
        return Err(WorkspaceError::from_io(
            root.join(&unreadable_notes[0]),
            std::io::Error::other(format!(
                "refusing media vault GC because {} Markdown note(s) could not be read",
                unreadable_notes.len()
            )),
        ));
    }
    let vault_path = sandbox::resolve(&root, vault_dir)?;
    let vault_abs = sandbox::check_real(&root, &vault_path, Path::new(vault_path.as_str()))?;
    let now_secs = now_unix_secs();

    let mut gc = MediaGcReport {
        dry_run,
        ..MediaGcReport::default()
    };
    let mut removed_ids = BTreeSet::new();
    let mut removed_paths_set = BTreeSet::new();
    let mut trash_error = None;

    for item in &report.items {
        if !item.referenced_by.is_empty() {
            gc.kept_files += 1;
            continue;
        }
        let age_secs = now_secs.saturating_sub(item.modified_secs);
        if min_age_secs > 0 && age_secs < min_age_secs {
            gc.skipped_recent += 1;
            gc.kept_files += 1;
            continue;
        }
        if !dry_run {
            let verified = (|| {
                let target_wp = sandbox::resolve(&root, &item.provenance.relative_path).ok()?;
                let real =
                    sandbox::check_real(&root, &target_wp, Path::new(target_wp.as_str())).ok()?;
                // Never permanently unlink on a failed Trash operation. A moved,
                // symlinked, or concurrently modified file must survive this GC pass.
                let expected = target_wp
                    .components()
                    .fold(root.clone(), |acc, part| acc.join(part));
                if real != expected
                    || !real.starts_with(&vault_abs)
                    || !real.is_file()
                    || !hash_file_sha256(&real).is_ok_and(|digest| {
                        item.provenance.asset_id.strip_prefix("sha256:") == Some(digest.as_str())
                    })
                {
                    return None;
                }
                Some(real)
            })();
            let Some(real) = verified else {
                gc.skipped_changed += 1;
                gc.kept_files += 1;
                gc.skipped_paths.push(item.provenance.relative_path.clone());
                continue;
            };
            if let Err(error) = move_to_trash(&real) {
                trash_error = Some(WorkspaceError::from_io(&real, error));
                break;
            }
        }
        removed_ids.insert(item.provenance.asset_id.clone());
        removed_paths_set.insert(item.provenance.relative_path.clone());
        gc.removed_files += 1;
        gc.reclaimed_bytes = gc.reclaimed_bytes.saturating_add(item.provenance.bytes);
        gc.removed_paths.push(item.provenance.relative_path.clone());
    }

    if !dry_run && vault_abs.is_dir() && !removed_ids.is_empty() {
        let _guard = ledger_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (mut ledger, check) = AssetLedger::load_for_update(&vault_abs)?;
        ledger.entries.retain(|id, entry| {
            (!removed_ids.contains(id) && !removed_paths_set.contains(&entry.relative_path))
                || entry
                    .relative_path
                    .split('/')
                    .fold(root.clone(), |acc, part| acc.join(part))
                    .try_exists()
                    .unwrap_or(true)
        });
        check.save(&ledger)?;
    }

    if let Some(error) = trash_error {
        return Err(error);
    }

    Ok(gc)
}

/// Cheap startup check. Leave the Markdown corpus untouched if there is
/// no asset old enough to leave the automatic cleanup grace period.
///
/// # Errors
///
/// Returns a workspace error if the vault directory cannot be resolved.
pub fn media_gc_due(
    workspace_root: &Path,
    vault_dir: &str,
    min_age_secs: u64,
) -> Result<bool, WorkspaceError> {
    let root = std::fs::canonicalize(workspace_root)
        .map_err(|err| WorkspaceError::from_io(workspace_root, err))?;
    let vault = sandbox::resolve(&root, vault_dir)?;
    let dir = sandbox::check_real(&root, &vault, Path::new(vault.as_str()))?;
    let now = now_unix_secs();
    Ok(dir == root.join(vault.as_str())
        && visit_vault_files(&root, &dir, &mut |_, _, _, modified| {
            now.saturating_sub(modified) >= min_age_secs
        }))
}
