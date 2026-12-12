//! A move can be interrupted after committing the new note. Prefer keeping
//! two copies to deleting a changed note or a resource without a verified copy.

use super::{NoteHandoffPlan, io::verify_existing_asset};
use crate::asset::{AssetLedger, ledger_lock};
use crate::{MANAGED_MEDIA_DIR, RecoveryBase, WorkspaceConfig, WorkspaceError, sandbox};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub(super) fn unchanged_path(root: &Path, rel: &str) -> Result<PathBuf, WorkspaceError> {
    let path = sandbox::resolve(root, rel)?;
    let actual = sandbox::check_real(root, &path, Path::new(rel))?;
    if actual != root.join(path.as_str()) {
        return Err(WorkspaceError::DiskChanged { path: rel.into() });
    }
    Ok(actual)
}

pub(super) fn verify_note(
    root: &Path,
    rel: &str,
    expected_path: &Path,
    expected: RecoveryBase,
) -> Result<(), WorkspaceError> {
    let path = unchanged_path(root, rel)?;
    if path != expected_path {
        return Err(WorkspaceError::DiskChanged { path });
    }
    let (file, meta) = crate::disk::open_regular(&path, &path)?;
    if meta.len() != expected.len
        || !expected
            .matches_reader(file)
            .map_err(|err| WorkspaceError::from_io(&path, err))?
    {
        return Err(WorkspaceError::DiskChanged { path });
    }
    Ok(())
}

pub(super) fn remove_verified_source(
    plan: &NoteHandoffPlan,
    target_root: &Path,
    target_rel: &str,
    target_path: &Path,
    target_base: RecoveryBase,
) -> Result<(), WorkspaceError> {
    let source_base = plan
        .source_base
        .ok_or_else(|| WorkspaceError::DiskChanged {
            path: plan.source_abs.clone(),
        })?;
    for asset in &plan.resources {
        let dest = unchanged_path(target_root, &asset.target_vault_rel)?;
        verify_existing_asset(&dest, asset.bytes, &asset.sha256)?;
        if asset.from_source_vault {
            let source = unchanged_path(&plan.source_root, &asset.source_rel)?;
            verify_existing_asset(&source, asset.bytes, &asset.sha256)?;
        }
    }
    verify_note(target_root, target_rel, target_path, target_base)?;
    verify_note(
        &plan.source_root,
        &plan.source_rel,
        &plan.source_abs,
        source_base,
    )?;
    std::fs::remove_file(&plan.source_abs)
        .map_err(|err| WorkspaceError::from_io(&plan.source_abs, err))
}

pub(super) fn cleanup_source_vault_orphans(
    plan: &NoteHandoffPlan,
    target_root: &Path,
    cleaned_source_orphans: &mut usize,
    warnings: &mut Vec<String>,
) {
    let source_root = &plan.source_root;
    let source_vault_abs = &source_root.join(MANAGED_MEDIA_DIR);
    let planned: BTreeMap<_, _> = plan
        .resources
        .iter()
        .map(|asset| (asset.target_vault_rel.as_str(), asset))
        .collect();
    let report = match crate::scan_media_vault(
        source_root,
        &WorkspaceConfig::default(),
        MANAGED_MEDIA_DIR,
        &[],
    ) {
        Ok(report) => report,
        Err(err) => {
            warnings.push(format!(
                "failed to audit source vault for orphan cleanup: {err}"
            ));
            return;
        }
    };

    let mut removed_ids = BTreeSet::new();
    for item in &report.items {
        let rel = &item.provenance.relative_path;
        let Some(target_rel) = plan.source_vault_asset_rels.get(rel) else {
            continue;
        };
        if !item.referenced_by.is_empty() {
            continue;
        }
        let Some(asset) = planned.get(target_rel.as_str()) else {
            continue;
        };
        let verified = || {
            let source = unchanged_path(source_root, rel)?;
            let target = unchanged_path(target_root, target_rel)?;
            verify_existing_asset(&target, asset.bytes, &asset.sha256)?;
            verify_existing_asset(&source, asset.bytes, &asset.sha256)?;
            Ok::<_, WorkspaceError>(source)
        };
        let removed = match verified() {
            Ok(source) => match trash::delete(&source) {
                Ok(()) => true,
                Err(err) => {
                    warnings.push(format!("kept source asset '{rel}': {err}"));
                    false
                }
            },
            Err(err) => {
                warnings.push(format!("kept changed source asset '{rel}': {err}"));
                false
            }
        };
        if removed {
            removed_ids.insert(item.provenance.asset_id.clone());
            *cleaned_source_orphans += 1;
        }
    }

    if !removed_ids.is_empty() {
        let _guard = ledger_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let result =
            AssetLedger::load_for_update(source_vault_abs).and_then(|(mut ledger, check)| {
                ledger.entries.retain(|id, entry| {
                    !removed_ids.contains(id)
                        || source_root
                            .join(&entry.relative_path)
                            .try_exists()
                            .unwrap_or(true)
                });
                check.save(&ledger)
            });
        if let Err(err) = result {
            warnings.push(format!(
                "failed to update source inbox ledger after orphan cleanup: {err}"
            ));
        }
    }
}
