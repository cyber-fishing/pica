//! Batch export runner: one-time runtime/ledger setup, bounded concurrent
//! execution with progress channel forwarding, manifest persistence, and atomic
//! staging publish.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError, mpsc};
use std::time::Instant;

use pica_workspace::{AssetLedger, AssetProvenance, MANAGED_MEDIA_DIR};

use crate::environment::{ExportEnvironment, require_ready};
use crate::error::ExportError;
use crate::pandoc::CancelToken;
use crate::portable::{SharedAssets, create_staging_dir};

use super::convert::{ItemOutcome, RunContext, run_single_item};
use super::links::build_folded_map;
use super::media_store::SharedBatchMedia;
use super::plan::plan_batch_export;
use super::report::{
    BATCH_MANIFEST_VERSION, BatchExportItem, BatchExportProgress, BatchExportReport,
    BatchExportSummary, BatchItemStatus, BatchManifest, BatchStage, ManifestEntry,
};
use super::safety::publish_batch_stage;
use super::{BatchExportRequest, FailurePolicy};

/// Executes a batch export end-to-end: preflight planning, one-time runtime &
/// ledger initialization, bounded concurrent conversion into a sibling staging
/// directory, manifest persistence, and atomic publish.
///
/// # Errors
///
/// Returns [`ExportError`] for preflight failures (invalid args, sandbox
/// escape, unsafe output directory, flat collision, strict broken links),
/// missing bundled runtime for non-Markdown formats, cancellation, or staging
/// publish I/O errors. Per-note conversion failures are recorded inside the
/// returned [`BatchExportReport`] according to [`FailurePolicy`].
pub fn run_batch_export(
    req: &BatchExportRequest,
    environment: &dyn ExportEnvironment,
    cancel: &CancelToken,
    progress: &mut dyn FnMut(BatchExportProgress),
) -> Result<BatchExportReport, ExportError> {
    let started = Instant::now();
    if cancel.is_cancelled() {
        return Err(ExportError::Cancelled);
    }
    progress(BatchExportProgress {
        stage: BatchStage::Planning,
        done: 0,
        total: 0,
        current_source: None,
    });

    let plan = plan_batch_export(req, environment)?;
    if cancel.is_cancelled() {
        return Err(ExportError::Cancelled);
    }

    let runtime_status = if req.format.needs_runtime() {
        let status = environment.status();
        require_ready(&status)?;
        Some(status)
    } else {
        None
    };
    let ready_runtime = runtime_status.as_ref().and_then(|s| s.ready());

    // One-time `.pica-assets/ledger.json` load for the entire batch.
    let ledger = AssetLedger::load(&plan.workspace_root.join(MANAGED_MEDIA_DIR));
    let ledger_by_rel: BTreeMap<String, AssetProvenance> = ledger
        .entries
        .values()
        .map(|e| (e.relative_path.clone(), e.clone()))
        .collect();

    let stage = create_staging_dir(&req.output_dir, true)?;
    let shared_media =
        SharedBatchMedia::new(req, &plan.workspace_root, stage.path(), &ledger_by_rel)?;
    let shared_pandoc_assets = SharedAssets::new(&plan.workspace_root);
    let folded_map = build_folded_map(&plan.target_map);

    let total = plan.details.len();
    progress(BatchExportProgress {
        stage: BatchStage::Exporting,
        done: 0,
        total,
        current_source: None,
    });

    let ctx = RunContext {
        req,
        plan: &plan,
        environment,
        runtime: ready_runtime,
        cancel,
        stage_root: stage.path(),
        shared_media: &shared_media,
        shared_pandoc_assets: &shared_pandoc_assets,
        folded_map: &folded_map,
    };

    let outcomes = execute_items(&ctx, progress)?;
    if cancel.is_cancelled() {
        return Err(ExportError::Cancelled);
    }

    let mut items = Vec::with_capacity(total);
    let mut manifest_entries = BTreeMap::new();
    let mut exported = 0_usize;
    let mut skipped = 0_usize;
    let mut failed = 0_usize;
    let mut total_bytes = 0_u64;

    for (idx, detail) in plan.details.iter().enumerate() {
        match outcomes[idx].as_ref() {
            Some(ItemOutcome::Exported {
                bytes,
                assets_used,
                output_sha256,
            }) => {
                exported += 1;
                total_bytes += *bytes;
                items.push(BatchExportItem {
                    source: detail.source_rel.clone(),
                    output: detail.output_rel.clone(),
                    status: BatchItemStatus::Exported,
                    bytes: *bytes,
                    assets: assets_used.len(),
                    warnings: detail.warnings.clone(),
                    error: None,
                });
                manifest_entries.insert(
                    detail.source_rel.clone(),
                    ManifestEntry {
                        source: detail.source_rel.clone(),
                        output: detail.output_rel.clone(),
                        input_digest: detail.input_digest.clone(),
                        output_sha256: output_sha256.clone(),
                        bytes: *bytes,
                        assets: assets_used.clone(),
                    },
                );
            }
            Some(ItemOutcome::IncrementalSkipped {
                bytes,
                assets_used,
                output_sha256,
            }) => {
                skipped += 1;
                total_bytes += *bytes;
                items.push(BatchExportItem {
                    source: detail.source_rel.clone(),
                    output: detail.output_rel.clone(),
                    status: BatchItemStatus::Skipped,
                    bytes: *bytes,
                    assets: assets_used.len(),
                    warnings: detail.warnings.clone(),
                    error: None,
                });
                manifest_entries.insert(
                    detail.source_rel.clone(),
                    ManifestEntry {
                        source: detail.source_rel.clone(),
                        output: detail.output_rel.clone(),
                        input_digest: detail.input_digest.clone(),
                        output_sha256: output_sha256.clone(),
                        bytes: *bytes,
                        assets: assets_used.clone(),
                    },
                );
            }
            Some(ItemOutcome::Failed { message }) => {
                failed += 1;
                items.push(BatchExportItem {
                    source: detail.source_rel.clone(),
                    output: detail.output_rel.clone(),
                    status: BatchItemStatus::Failed,
                    bytes: 0,
                    assets: 0,
                    warnings: detail.warnings.clone(),
                    error: Some(message.clone()),
                });
            }
            None => {
                skipped += 1;
                items.push(BatchExportItem {
                    source: detail.source_rel.clone(),
                    output: detail.output_rel.clone(),
                    status: BatchItemStatus::Skipped,
                    bytes: 0,
                    assets: 0,
                    warnings: detail.warnings.clone(),
                    error: None,
                });
            }
        }
    }

    let assets_copied = shared_media.newly_copied_count();
    let aborted_fail_fast = req.failure_policy == FailurePolicy::FailFast && failed > 0;

    if !aborted_fail_fast {
        progress(BatchExportProgress {
            stage: BatchStage::Publishing,
            done: total,
            total,
            current_source: None,
        });
        let manifest = BatchManifest {
            version: BATCH_MANIFEST_VERSION,
            format: req.format.name().to_owned(),
            runtime_fingerprint: plan.runtime_fingerprint.clone(),
            options_digest: plan.options_digest.clone(),
            entries: manifest_entries,
        };
        manifest.write(stage.path())?;
        publish_batch_stage(stage.path(), &req.output_dir, plan.existing_dir)?;
    }

    progress(BatchExportProgress {
        stage: BatchStage::Completed,
        done: total,
        total,
        current_source: None,
    });

    Ok(BatchExportReport {
        mode: "batch".to_owned(),
        format: req.format.name().to_owned(),
        output_dir: req.output_dir.display().to_string(),
        dry_run: false,
        runtime: plan.runtime,
        summary: BatchExportSummary {
            total,
            exported,
            skipped,
            failed,
            assets_copied,
            total_bytes,
            duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        },
        items,
        warnings: plan.warnings,
    })
}

fn execute_items(
    ctx: &RunContext<'_>,
    progress: &mut dyn FnMut(BatchExportProgress),
) -> Result<Vec<Option<ItemOutcome>>, ExportError> {
    let total = ctx.plan.details.len();
    if total == 0 {
        return Ok(Vec::new());
    }
    let workers = ctx.req.jobs.max(1).min(total);
    if workers == 1 {
        let mut outcomes: Vec<Option<ItemOutcome>> = (0..total).map(|_| None).collect();
        for (idx, detail) in ctx.plan.details.iter().enumerate() {
            if ctx.cancel.is_cancelled() {
                return Err(ExportError::Cancelled);
            }
            let outcome = run_single_item(ctx, detail)?;
            let is_fail = matches!(outcome, ItemOutcome::Failed { .. });
            outcomes[idx] = Some(outcome);
            progress(BatchExportProgress {
                stage: BatchStage::Exporting,
                done: idx + 1,
                total,
                current_source: Some(detail.source_rel.clone()),
            });
            if is_fail && ctx.req.failure_policy == FailurePolicy::FailFast {
                break;
            }
        }
        return Ok(outcomes);
    }

    let next_idx = AtomicUsize::new(0);
    let done_count = AtomicUsize::new(0);
    let abort = AtomicBool::new(false);
    let cancelled = AtomicBool::new(false);
    let outcomes: Mutex<Vec<Option<ItemOutcome>>> = Mutex::new((0..total).map(|_| None).collect());
    let (tx, rx) = mpsc::channel::<BatchExportProgress>();

    std::thread::scope(|scope| {
        for _ in 0..workers {
            let worker_tx = tx.clone();
            let next_idx_ref = &next_idx;
            let done_ref = &done_count;
            let abort_ref = &abort;
            let cancelled_ref = &cancelled;
            let outcomes_ref = &outcomes;
            scope.spawn(move || {
                loop {
                    if ctx.cancel.is_cancelled() {
                        cancelled_ref.store(true, Ordering::Release);
                        break;
                    }
                    if abort_ref.load(Ordering::Acquire) {
                        break;
                    }
                    let idx = next_idx_ref.fetch_add(1, Ordering::Relaxed);
                    if idx >= total {
                        break;
                    }
                    let detail = &ctx.plan.details[idx];
                    match run_single_item(ctx, detail) {
                        Ok(outcome) => {
                            let is_fail = matches!(outcome, ItemOutcome::Failed { .. });
                            outcomes_ref.lock().unwrap_or_else(PoisonError::into_inner)[idx] =
                                Some(outcome);
                            let done = done_ref.fetch_add(1, Ordering::AcqRel) + 1;
                            let _ = worker_tx.send(BatchExportProgress {
                                stage: BatchStage::Exporting,
                                done,
                                total,
                                current_source: Some(detail.source_rel.clone()),
                            });
                            if is_fail && ctx.req.failure_policy == FailurePolicy::FailFast {
                                abort_ref.store(true, Ordering::Release);
                                break;
                            }
                        }
                        Err(ExportError::Cancelled) => {
                            cancelled_ref.store(true, Ordering::Release);
                            break;
                        }
                        Err(err) => {
                            outcomes_ref.lock().unwrap_or_else(PoisonError::into_inner)[idx] =
                                Some(ItemOutcome::Failed {
                                    message: err.to_string(),
                                });
                            let done = done_ref.fetch_add(1, Ordering::AcqRel) + 1;
                            let _ = worker_tx.send(BatchExportProgress {
                                stage: BatchStage::Exporting,
                                done,
                                total,
                                current_source: Some(detail.source_rel.clone()),
                            });
                            if ctx.req.failure_policy == FailurePolicy::FailFast {
                                abort_ref.store(true, Ordering::Release);
                                break;
                            }
                        }
                    }
                }
            });
        }
        // Drop the main thread's sender so `rx` closes cleanly once all workers exit.
        drop(tx);
        for update in rx {
            progress(update);
        }
    });

    if cancelled.load(Ordering::Acquire) || ctx.cancel.is_cancelled() {
        return Err(ExportError::Cancelled);
    }
    Ok(outcomes
        .into_inner()
        .unwrap_or_else(PoisonError::into_inner))
}
