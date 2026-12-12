use std::path::{Path, PathBuf};

use super::cleanup::{
    cleanup_source_vault_orphans, remove_verified_source, unchanged_path, verify_note,
};
use super::io::{
    commit_target_note_noclobber, create_dir_all_tracked, materialize_asset_noclobber,
    verify_existing_asset,
};
use super::paths::{blocking_issue_to_error, normalize_rel_path_lexical};
use super::plan::plan_note_handoff;
use super::{
    HandoffStage, HandoffStageHook, NoteHandoffOptions, NoteHandoffPlan, NoteMigrationReport,
    TargetCollisionPolicy,
};
use crate::asset::{AssetKind, AssetLedger, AssetProvenance, MEDIA_LEDGER_FILE, ledger_lock};
use crate::error::WorkspaceError;
use crate::{MANAGED_MEDIA_DIR, sandbox};

/// Commits a validated [`NoteHandoffPlan`] using the crash-safe order:
/// `Assets → Target Ledger → Atomic No-Clobber Target Note → Source Cleanup`.
///
/// # Errors
///
/// Refuses to write if `plan` has any [`NoteHandoffPlan::blocking_issues`], and
/// rolls back newly created target artifacts (never deleting pre-existing shared
/// target assets or the source note) if any commit step fails.
pub fn commit_note_handoff(plan: &NoteHandoffPlan) -> Result<NoteMigrationReport, WorkspaceError> {
    commit_note_handoff_with_hooks(plan, None)
}

/// Like [`commit_note_handoff`], invoking `hook` before each mutating stage so
/// callers and tests can observe progress or deterministically inject failures.
///
/// # Errors
///
/// As [`commit_note_handoff`].
pub fn commit_note_handoff_with_hooks(
    plan: &NoteHandoffPlan,
    hook: Option<HandoffStageHook<'_>>,
) -> Result<NoteMigrationReport, WorkspaceError> {
    if let Some(first_issue) = plan.blocking_issues.first() {
        return Err(blocking_issue_to_error(first_issue));
    }

    if plan.remove_source
        && let Some(base) = plan.source_base
    {
        verify_note(&plan.source_root, &plan.source_rel, &plan.source_abs, base)?;
    }
    let mut rollback = CommitRollback::new(plan.target_root.join(MANAGED_MEDIA_DIR));

    if !plan.target_root.exists() {
        create_dir_all_tracked(&plan.target_root, &mut rollback.created_dirs)?;
    }
    let canonical_target_root = std::fs::canonicalize(&plan.target_root)
        .map_err(|source| WorkspaceError::from_io(&plan.target_root, source))?;
    let target_vault_abs = canonical_target_root.join(MANAGED_MEDIA_DIR);
    rollback.target_vault_abs = target_vault_abs.clone();

    let initial_target_wp = sandbox::resolve(&canonical_target_root, &plan.initial_target_rel)?;
    unchanged_path(&canonical_target_root, initial_target_wp.as_str())?;

    // Stage A: Materialize all non-deduplicated target assets FIRST.
    let mut migrated_media = 0usize;
    let mut deduplicated_media = 0usize;
    let mut migrated_files = 0usize;
    let mut deduplicated_files = 0usize;
    let mut pending_provenance: Vec<AssetProvenance> = Vec::with_capacity(plan.resources.len());

    for (index, res) in plan.resources.iter().enumerate() {
        let dest_wp = match sandbox::resolve(&canonical_target_root, &res.target_vault_rel) {
            Ok(wp) => wp,
            Err(err) => {
                rollback.rollback();
                return Err(err);
            }
        };
        let dest_abs = match unchanged_path(&canonical_target_root, dest_wp.as_str()) {
            Ok(abs) => abs,
            Err(err) => {
                rollback.rollback();
                return Err(err);
            }
        };

        let copy_outcome = match std::fs::metadata(&dest_abs) {
            Ok(_) => verify_existing_asset(&dest_abs, res.bytes, &res.sha256).map(|()| true),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                if let Err(io_err) = invoke_hook(
                    hook,
                    &HandoffStage::CopyAsset {
                        target_rel: res.target_vault_rel.clone(),
                        index,
                    },
                ) {
                    Err(WorkspaceError::from_io(&dest_abs, io_err))
                } else {
                    materialize_asset_noclobber(
                        &canonical_target_root,
                        &dest_wp,
                        res,
                        &mut rollback,
                    )
                }
            }
            Err(err) => Err(WorkspaceError::from_io(&dest_abs, err)),
        };

        let reused = match copy_outcome {
            Ok(reused) => reused,
            Err(err) => {
                rollback.rollback();
                return Err(err);
            }
        };

        match res.kind {
            AssetKind::Image | AssetKind::Audio | AssetKind::Video => {
                if reused {
                    deduplicated_media += 1;
                } else {
                    migrated_media += 1;
                }
                deduplicated_media += res.extra_duplicate_sources;
            }
            AssetKind::File => {
                if reused {
                    deduplicated_files += 1;
                } else {
                    migrated_files += 1;
                }
                deduplicated_files += res.extra_duplicate_sources;
            }
        }

        pending_provenance.push(AssetProvenance {
            asset_id: format!("sha256:{}", res.sha256),
            relative_path: res.target_vault_rel.clone(),
            kind: res.kind,
            bytes: res.bytes,
            dimensions: res.dimensions,
            imported_at_secs: res.imported_at_secs,
            origin: res.origin,
            original_name: res.original_name.clone(),
            first_inserted_in: Some(initial_target_wp.as_str().to_owned()),
            public_urls: res.public_urls.clone(),
        });
    }

    // Stage B: Persist target `.pica-assets/ledger.json` SECOND (before target note).
    if !pending_provenance.is_empty() {
        let ledger_path = target_vault_abs.join(MEDIA_LEDGER_FILE);
        if let Err(io_err) = invoke_hook(hook, &HandoffStage::CommitLedger) {
            rollback.rollback();
            return Err(WorkspaceError::from_io(&ledger_path, io_err));
        }
        let ledger_result = (|| {
            let _guard = ledger_lock()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            unchanged_path(&canonical_target_root, MANAGED_MEDIA_DIR)?;
            let (mut ledger, check) = AssetLedger::load_for_update(&target_vault_abs)?;
            rollback.ledger_existed_before = check.existed();
            for prov in pending_provenance {
                let id = prov.asset_id.clone();
                let previous = ledger.entries.get(&id).cloned();
                ledger.upsert(prov);
                if let Some(current) = ledger.entries.get(&id)
                    && previous.as_ref() != Some(current)
                {
                    rollback.touched_ledger_entries.push(LedgerChange {
                        previous,
                        written: current.clone(),
                    });
                }
            }
            if rollback.touched_ledger_entries.is_empty() {
                return Ok(());
            }
            check.save(&ledger)
        })();
        if let Err(err) = ledger_result {
            rollback.rollback();
            return Err(err);
        }
        rollback.ledger_committed = !rollback.touched_ledger_entries.is_empty();
    }

    // Stage C: Atomically commit target Markdown note THIRD with no-clobber semantics.
    let target_parent_abs = if plan.target_dir.is_empty() {
        canonical_target_root.clone()
    } else {
        let dir_wp = match sandbox::resolve(&canonical_target_root, &plan.target_dir) {
            Ok(wp) => wp,
            Err(err) => {
                rollback.rollback();
                return Err(err);
            }
        };
        match unchanged_path(&canonical_target_root, dir_wp.as_str()) {
            Ok(abs) => abs,
            Err(err) => {
                rollback.rollback();
                return Err(err);
            }
        }
    };
    if !target_parent_abs.exists()
        && let Err(err) = create_dir_all_tracked(&target_parent_abs, &mut rollback.created_dirs)
    {
        rollback.rollback();
        return Err(err);
    }

    if let Err(io_err) = invoke_hook(
        hook,
        &HandoffStage::CommitTargetNote {
            target_rel: initial_target_wp.as_str().to_owned(),
        },
    ) {
        let initial_abs = target_parent_abs.join(initial_target_wp.file_name());
        rollback.rollback();
        return Err(WorkspaceError::from_io(&initial_abs, io_err));
    }

    let (final_target_wp, final_target_abs, target_base, rewritten_links) =
        match commit_target_note_noclobber(plan, &canonical_target_root, &initial_target_wp) {
            Ok(committed) => committed,
            Err(err) => {
                rollback.rollback();
                return Err(err);
            }
        };

    // If a concurrent writer claimed `initial_target_wp` under `AutoSuffix`,
    // update `first_inserted_in` for newly inserted entries to the actual final path.
    if final_target_wp != initial_target_wp && rollback.ledger_committed {
        let patch_result = patch_ledger_first_inserted_in(
            &target_vault_abs,
            &rollback.touched_ledger_entries,
            final_target_wp.as_str(),
        );
        if let Err(err) = patch_result {
            if verify_note(
                &canonical_target_root,
                final_target_wp.as_str(),
                &final_target_abs,
                target_base,
            )
            .is_ok()
                && std::fs::remove_file(&final_target_abs).is_ok()
            {
                rollback.rollback();
            }
            return Err(err);
        }
    }

    // Another process can replace a file immediately after creation. Do
    // not roll back over its edits or remove assets its new note may use.
    rollback.disarm();
    verify_note(
        &canonical_target_root,
        final_target_wp.as_str(),
        &final_target_abs,
        target_base,
    )?;

    // Stage D: Source cleanup LAST, surfacing any failure as an explicit warning.
    let mut removed_source = false;
    let mut cleaned_source_orphans = 0usize;
    let mut warnings: Vec<String> = Vec::new();

    if plan.remove_source && plan.source_root != canonical_target_root {
        if let Err(io_err) = invoke_hook(hook, &HandoffStage::DeleteSourceNote) {
            warnings.push(format!(
                "failed to remove source note `{}`: {io_err}",
                plan.source_rel
            ));
        } else {
            match remove_verified_source(
                plan,
                &canonical_target_root,
                final_target_wp.as_str(),
                &final_target_abs,
                target_base,
            ) {
                Ok(()) => removed_source = true,
                Err(err) => warnings.push(format!(
                    "kept source note '{}' because the move could not be verified: {err}",
                    plan.source_rel
                )),
            }
        }

        let source_vault_abs = plan.source_root.join(MANAGED_MEDIA_DIR);
        if removed_source
            && plan.clean_source_vault
            && !plan.source_vault_asset_rels.is_empty()
            && source_vault_abs.is_dir()
        {
            if let Err(io_err) = invoke_hook(hook, &HandoffStage::CleanupSourceOrphans) {
                warnings.push(format!(
                    "failed to clean orphaned source vault assets: {io_err}"
                ));
            } else {
                if let Err(err) = verify_note(
                    &canonical_target_root,
                    final_target_wp.as_str(),
                    &final_target_abs,
                    target_base,
                ) {
                    warnings.push(format!(
                        "kept source assets because target note changed: {err}"
                    ));
                } else {
                    cleanup_source_vault_orphans(
                        plan,
                        &canonical_target_root,
                        &mut cleaned_source_orphans,
                        &mut warnings,
                    );
                }
            }
        }
    }

    let source_cleanup_warning = (!warnings.is_empty()).then(|| warnings.join("; "));

    Ok(NoteMigrationReport {
        target_rel_path: final_target_wp.as_str().to_owned(),
        target_abs_path: final_target_abs,
        migrated_media,
        deduplicated_media,
        migrated_files,
        deduplicated_files,
        rewritten_links,
        cleaned_source_orphans,
        removed_source,
        source_cleanup_warning,
    })
}

/// Runs the complete `Plan → Commit → Source Cleanup` Workspace handoff flow.
///
/// # Errors
///
/// Returns [`WorkspaceError`] on preflight rejection or commit failure (with
/// rollback of newly created target artifacts and zero loss of the source note).
pub fn handoff_note_to_workspace(
    options: &NoteHandoffOptions,
) -> Result<NoteMigrationReport, WorkspaceError> {
    handoff_note_to_workspace_with_hooks(options, None)
}

/// Like [`handoff_note_to_workspace`], invoking `hook` before each mutating
/// commit and cleanup stage.
///
/// # Errors
///
/// As [`handoff_note_to_workspace`].
pub fn handoff_note_to_workspace_with_hooks(
    options: &NoteHandoffOptions,
    hook: Option<HandoffStageHook<'_>>,
) -> Result<NoteMigrationReport, WorkspaceError> {
    let plan = plan_note_handoff(options)?;
    commit_note_handoff_with_hooks(&plan, hook)
}

/// Migrates one Markdown note together with every referenced local media file
/// and attachment into `target_root/<target_rel>`.
///
/// This backward-compatible entry point delegates directly to the crash-safe
/// `Plan → Commit → Source Cleanup` engine with
/// [`TargetCollisionPolicy::FailIfExists`]. For automatic atomic suffixing on
/// collision, prefer [`handoff_note_to_workspace`].
///
/// # Errors
///
/// Returns [`WorkspaceError`] if source/target paths are invalid, the target
/// file already exists, any local reference fails preflight, asset import or
/// ledger update fails, or writing the destination note fails.
pub fn migrate_note_to_workspace_with_options(
    source_root: &Path,
    source_rel: &str,
    markdown_override: Option<&str>,
    target_root: &Path,
    target_rel: &str,
    remove_source: bool,
    clean_source_vault: bool,
) -> Result<NoteMigrationReport, WorkspaceError> {
    let normalized_target = if target_root.is_dir() {
        let canonical_target_root = std::fs::canonicalize(target_root)
            .map_err(|source| WorkspaceError::from_io(target_root, source))?;
        sandbox::resolve(&canonical_target_root, target_rel)?
            .as_str()
            .to_owned()
    } else {
        normalize_rel_path_lexical(target_rel)?
    };
    let (target_dir, desired_filename) = match normalized_target.rsplit_once('/') {
        Some((dir, file)) => (dir.to_owned(), file.to_owned()),
        None => (String::new(), normalized_target),
    };

    let options = NoteHandoffOptions {
        source_root: source_root.to_path_buf(),
        source_rel: source_rel.to_owned(),
        markdown_override: markdown_override.map(str::to_owned),
        target_root: target_root.to_path_buf(),
        target_dir,
        desired_filename,
        collision_policy: TargetCollisionPolicy::FailIfExists,
        remove_source,
        clean_source_vault,
    };
    handoff_note_to_workspace(&options)
}

struct LedgerChange {
    previous: Option<AssetProvenance>,
    written: AssetProvenance,
}

pub(super) struct CommitRollback {
    target_vault_abs: PathBuf,
    pub(super) created_asset_files: Vec<(PathBuf, u64, String)>,
    pub(super) created_dirs: Vec<PathBuf>,
    ledger_committed: bool,
    ledger_existed_before: bool,
    touched_ledger_entries: Vec<LedgerChange>,
    armed: bool,
}

impl CommitRollback {
    fn new(target_vault_abs: PathBuf) -> Self {
        Self {
            target_vault_abs,
            created_asset_files: Vec::new(),
            created_dirs: Vec::new(),
            ledger_committed: false,
            ledger_existed_before: false,
            touched_ledger_entries: Vec::new(),
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }

    fn rollback(mut self) {
        if !self.armed {
            return;
        }
        self.armed = false;

        // If another writer has taken ownership of a row, keep its asset too.
        let mut claimed = std::collections::BTreeSet::new();
        if self.ledger_committed {
            let _guard = ledger_lock()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Ok((mut ledger, check)) = AssetLedger::load_for_update(&self.target_vault_abs)
            else {
                return;
            };
            let mut changed = false;
            for entry in self.touched_ledger_entries {
                let id = entry.written.asset_id.clone();
                if ledger.entries.get(&id) != Some(&entry.written) {
                    claimed.insert(id);
                    continue;
                }
                changed = true;
                if let Some(previous) = entry.previous {
                    ledger.entries.insert(id, previous);
                } else {
                    ledger.entries.remove(&id);
                }
            }
            if changed {
                let result = if !self.ledger_existed_before && ledger.entries.is_empty() {
                    check.remove()
                } else {
                    check.save(&ledger)
                };
                if result.is_err() {
                    return;
                }
            }
        }
        for (path, len, hash) in self.created_asset_files.into_iter().rev() {
            if !claimed.contains(&format!("sha256:{hash}"))
                && std::fs::canonicalize(&path).is_ok_and(|real| real == path)
                && verify_existing_asset(&path, len, &hash).is_ok()
            {
                let _ = std::fs::remove_file(&path);
            }
        }
        for dir in self.created_dirs.into_iter().rev() {
            if std::fs::canonicalize(&dir).is_ok_and(|real| real == dir) {
                let _ = std::fs::remove_dir(&dir);
            }
        }
    }
}

fn patch_ledger_first_inserted_in(
    target_vault_abs: &Path,
    touched: &[LedgerChange],
    final_target_rel: &str,
) -> Result<(), WorkspaceError> {
    let _guard = ledger_lock()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (mut ledger, check) = AssetLedger::load_for_update(target_vault_abs)?;
    let mut dirty = false;
    for change in touched {
        if change
            .previous
            .as_ref()
            .is_none_or(|old| old.first_inserted_in.is_none())
            && let Some(entry) = ledger.entries.get_mut(&change.written.asset_id)
            && *entry == change.written
        {
            entry.first_inserted_in = Some(final_target_rel.to_owned());
            dirty = true;
        }
    }
    if dirty {
        check.save(&ledger)?;
    }
    Ok(())
}

fn invoke_hook(
    hook: Option<HandoffStageHook<'_>>,
    stage: &HandoffStage,
) -> Result<(), std::io::Error> {
    if let Some(callback) = hook {
        callback(stage)?;
    }
    Ok(())
}
