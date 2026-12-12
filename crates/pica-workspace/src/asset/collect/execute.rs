//! Parallel streaming media import, atomic CST span rewriting, and original
//! file cleanup orchestration for scattered media consolidation.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::File;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use pica_buffer::BufferMetadata;
use pica_media::copy_hashed;
use sha2::{Digest, Sha256};

use super::finalize::{clean_collected_originals, clean_leftover_legacy_dirs};
use super::plan::analyze_scattered_media;
use super::{
    AnalyzedNote, AnalyzedWorkspace, CollectDisposition, CollectProgress, MediaCollectReport,
    NoteSource, RewrittenOpenNote,
};
use crate::asset::kind::AssetKind;
use crate::asset::vault::{AssetLedger, AssetOrigin, AssetProvenance, ledger_lock, now_unix_secs};
use crate::error::WorkspaceError;
use crate::link_scan::apply_span_replacements;
use crate::path::WorkspacePath;
use crate::session::WorkspaceConfig;
use crate::uri::encode_markdown_path;
use crate::{atomic, sandbox};

struct ImportedSources {
    by_source: HashMap<String, WorkspacePath>,
    ordered: Vec<String>,
}

struct HashedMediaJob {
    source_rel: String,
    real_path: PathBuf,
    kind: AssetKind,
    bytes: u64,
    ext: &'static str,
    first_doc: String,
    digest: String,
}

/// Consolidates scattered images, audio, and video referenced by Markdown notes
/// into `vault_dir` (`.pica-assets/{images,audio,video}/`), records provenance
/// in `ledger.json`, losslessly rewrites every referencing note via CST spans,
/// and applies `disposition` (`TrashOriginals`, `KeepOriginals`, or `RemoveOriginals`).
///
/// Notes listed in `open_documents` are NOT modified directly on disk; their
/// rewritten text is returned in [`MediaCollectReport::updated_open_notes`] so
/// the desktop host can apply them through undoable `DocumentSession` transactions.
///
/// # Errors
///
/// Returns [`WorkspaceError`] when workspace validation or atomic writes fail.
pub fn collect_scattered_media(
    workspace_root: &Path,
    config: &WorkspaceConfig,
    vault_dir: &str,
    open_documents: &[(WorkspacePath, String)],
    disposition: CollectDisposition,
    dry_run: bool,
) -> Result<MediaCollectReport, WorkspaceError> {
    collect_scattered_media_with_progress(
        workspace_root,
        config,
        vault_dir,
        open_documents,
        disposition,
        dry_run,
        |_| {},
    )
}

/// Like [`collect_scattered_media`], streaming [`CollectProgress`] updates as
/// notes are scanned, media files are hashed/deduplicated in parallel without
/// full raster pixel decompression, links are rewritten, and originals cleaned.
///
/// # Errors
///
/// Returns [`WorkspaceError`] when workspace validation or atomic writes fail.
pub fn collect_scattered_media_with_progress<F>(
    workspace_root: &Path,
    config: &WorkspaceConfig,
    vault_dir: &str,
    open_documents: &[(WorkspacePath, String)],
    disposition: CollectDisposition,
    dry_run: bool,
    on_progress: F,
) -> Result<MediaCollectReport, WorkspaceError>
where
    F: Fn(CollectProgress) + Sync,
{
    let analyzed = analyze_scattered_media(
        workspace_root,
        config,
        vault_dir,
        open_documents,
        true,
        &on_progress,
    )?;
    let mut report = MediaCollectReport {
        dry_run,
        disposition,
        ..MediaCollectReport::default()
    };

    if !analyzed.plan.has_cleanup_work() {
        return Ok(report);
    }

    if dry_run {
        fill_dry_run_report(&analyzed, &mut report);
        return Ok(report);
    }

    // Fast path: all Markdown links already point into `.pica-assets/`, only leftover
    // empty / unreferenced-only legacy asset directories (e.g. `assets/` with `.DS_Store`) remain.
    if analyzed.sources.is_empty() {
        clean_leftover_legacy_dirs(&analyzed, disposition, &on_progress, &mut report);
        return Ok(report);
    }

    let imported = import_scattered_sources(&analyzed, &on_progress, &mut report)?;
    if imported.by_source.is_empty() {
        return Ok(report);
    }

    let (failed_sources, open_referenced_sources) = rewrite_affected_notes(
        &analyzed.root,
        analyzed.notes,
        &imported.by_source,
        &on_progress,
        &mut report,
    );

    if disposition != CollectDisposition::KeepOriginals {
        clean_collected_originals(
            &analyzed.root,
            &analyzed.plan.legacy_asset_dirs,
            analyzed.plan.unreferenced_asset_files,
            analyzed.protected_by_hidden_notes,
            imported.ordered,
            &failed_sources,
            &open_referenced_sources,
            disposition,
            &on_progress,
            &mut report,
        );
    }

    let pending: BTreeSet<_> = report.pending_open_originals.iter().collect();
    report.copies.retain(|path, _| pending.contains(path));
    Ok(report)
}

fn fill_dry_run_report(analyzed: &AnalyzedWorkspace, report: &mut MediaCollectReport) {
    report.collected_files = analyzed.plan.total_files;
    report.total_bytes = analyzed.plan.total_bytes;
    report.rewritten_notes = analyzed.plan.affected_notes.len();
    report.rewritten_links = analyzed.notes.iter().map(|n| n.hits.len()).sum();
    report.images = analyzed.plan.images;
    report.audio = analyzed.plan.audio;
    report.video = analyzed.plan.video;
    report.removed_empty_dirs = analyzed.plan.legacy_asset_dirs.len();
}

fn import_scattered_sources<F>(
    analyzed: &AnalyzedWorkspace,
    on_progress: &F,
    report: &mut MediaCollectReport,
) -> Result<ImportedSources, WorkspaceError>
where
    F: Fn(CollectProgress) + Sync,
{
    let vault_wp = sandbox::resolve(&analyzed.root, &analyzed.vault_prefix)?;
    let vault_abs = sandbox::check_real(&analyzed.root, &vault_wp, Path::new(vault_wp.as_str()))?;
    let is_managed = crate::is_managed_media_rel(vault_wp.as_str());

    // Pre-create categorized subdirectories once so parallel workers never race on mkdir.
    for kind in [AssetKind::Image, AssetKind::Audio, AssetKind::Video] {
        let dir = if is_managed {
            vault_abs.join(kind.vault_subdir())
        } else {
            vault_abs.clone()
        };
        std::fs::create_dir_all(&dir).map_err(|e| WorkspaceError::from_io(&dir, e))?;
    }

    let hashed = hash_sources_in_parallel(analyzed, on_progress);
    let total_files = hashed.len();

    // Materialize unique blobs into `.pica-assets/{images,audio,video}/` and batch
    // ONE single locked `ledger.json` load + save instead of N atomic writes.
    let mut imported_map: HashMap<String, WorkspacePath> = HashMap::new();
    let mut imported_sources = Vec::new();
    let mut pending_provenance: Vec<AssetProvenance> = Vec::new();
    let mut verified_targets = BTreeSet::new();
    let import_ts = now_unix_secs();

    for (idx, item) in hashed.into_iter().enumerate() {
        match item {
            Ok(HashedMediaJob {
                source_rel,
                real_path,
                kind,
                bytes,
                ext,
                first_doc,
                digest,
            }) => {
                let target_wp = if is_managed {
                    vault_wp
                        .join(kind.vault_subdir())
                        .join(&format!("pica-{}.{ext}", &digest[..32]))
                } else {
                    vault_wp.join(&format!("pica-{}.{ext}", &digest[..32]))
                };
                let target_real =
                    sandbox::check_real(&analyzed.root, &target_wp, Path::new(target_wp.as_str()));
                let copy_res = target_real.and_then(|dest| {
                    if verified_targets.contains(&target_wp) {
                        return Ok(true);
                    }
                    if dest.exists() {
                        // A same-sized file at a content address can be corrupt.
                        if dest.is_file() && hash_file_streaming(&dest, kind)? == digest {
                            return Ok(true);
                        }
                        return Err(WorkspaceError::DiskChanged { path: dest });
                    }
                    stream_copy_atomic(&real_path, &dest, bytes, &digest).map(|()| false)
                });
                match copy_res {
                    Ok(reused) => {
                        report.collected_files += 1;
                        report.total_bytes = report.total_bytes.saturating_add(bytes);
                        if reused {
                            report.deduplicated_files += 1;
                        }
                        match kind {
                            AssetKind::Image => report.images += 1,
                            AssetKind::Audio => report.audio += 1,
                            AssetKind::Video => report.video += 1,
                            AssetKind::File => {}
                        }
                        if is_managed {
                            pending_provenance.push(AssetProvenance {
                                asset_id: format!("sha256:{digest}"),
                                relative_path: target_wp.as_str().to_owned(),
                                kind,
                                bytes,
                                dimensions: None,
                                imported_at_secs: import_ts,
                                origin: AssetOrigin::ExternalImport,
                                original_name: Some(source_rel.clone()),
                                first_inserted_in: Some(first_doc),
                                public_urls: BTreeMap::new(),
                            });
                        }
                        verified_targets.insert(target_wp.clone());
                        if report.disposition != CollectDisposition::KeepOriginals {
                            report
                                .copies
                                .insert(source_rel.clone(), (target_wp.clone(), digest));
                        }
                        imported_map.insert(source_rel.clone(), target_wp);
                        imported_sources.push(source_rel.clone());
                    }
                    Err(err) => {
                        report.warnings.push(format!("{source_rel}: {err}"));
                    }
                }
                on_progress(CollectProgress::Importing {
                    done_files: idx + 1,
                    total_files,
                    deduplicated: report.deduplicated_files,
                    current_file: source_rel,
                });
            }
            Err(warn) => {
                report.warnings.push(warn);
            }
        }
    }

    if is_managed && !pending_provenance.is_empty() {
        let _guard = ledger_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut ledger = AssetLedger::load(&vault_abs);
        for record in pending_provenance {
            ledger.upsert(record);
        }
        if let Err(err) = ledger.save(&vault_abs) {
            report.warnings.push(format!("save ledger.json: {err}"));
        }
    }

    Ok(ImportedSources {
        by_source: imported_map,
        ordered: imported_sources,
    })
}

fn hash_sources_in_parallel<F>(
    analyzed: &AnalyzedWorkspace,
    on_progress: &F,
) -> Vec<Result<HashedMediaJob, String>>
where
    F: Fn(CollectProgress) + Sync,
{
    let jobs: Vec<(String, PathBuf, AssetKind, u64, &'static str, String)> = analyzed
        .sources
        .iter()
        .map(|(source_rel, (real_path, kind, bytes, ext))| {
            let first_doc = analyzed
                .plan
                .items
                .binary_search_by(|item| item.source_path.cmp(source_rel))
                .ok()
                .and_then(|idx| analyzed.plan.items.get(idx))
                .and_then(|i| i.referenced_by.first())
                .cloned()
                .unwrap_or_else(|| "README.md".to_owned());
            (
                source_rel.clone(),
                real_path.clone(),
                *kind,
                *bytes,
                *ext,
                first_doc,
            )
        })
        .collect();

    let total_files = jobs.len();
    let hashed_done = AtomicUsize::new(0);
    let next_idx = AtomicUsize::new(0);
    let hashed_results: Mutex<Vec<Result<HashedMediaJob, String>>> =
        Mutex::new(Vec::with_capacity(total_files));

    let worker_count = std::thread::available_parallelism()
        .map(|n| n.get().clamp(1, 6))
        .unwrap_or(4)
        .min(total_files.max(1));

    on_progress(CollectProgress::Importing {
        done_files: 0,
        total_files,
        deduplicated: 0,
        current_file: jobs.first().map(|j| j.0.clone()).unwrap_or_default(),
    });

    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            let jobs_ref = &jobs;
            let next_ref = &next_idx;
            let done_ref = &hashed_done;
            let out_ref = &hashed_results;
            let progress_ref = on_progress;
            scope.spawn(move || {
                loop {
                    let i = next_ref.fetch_add(1, Ordering::Relaxed);
                    let Some((source_rel, real_path, kind, bytes, ext, first_doc)) =
                        jobs_ref.get(i)
                    else {
                        break;
                    };
                    let res = hash_file_streaming(real_path, *kind)
                        .map(|digest| HashedMediaJob {
                            source_rel: source_rel.clone(),
                            real_path: real_path.clone(),
                            kind: *kind,
                            bytes: *bytes,
                            ext,
                            first_doc: first_doc.clone(),
                            digest,
                        })
                        .map_err(|e| format!("{source_rel}: {e}"));
                    if let Ok(mut guard) = out_ref.lock() {
                        guard.push(res);
                    }
                    let done = done_ref.fetch_add(1, Ordering::Relaxed) + 1;
                    progress_ref(CollectProgress::Importing {
                        done_files: done / 2,
                        total_files,
                        deduplicated: 0,
                        current_file: source_rel.clone(),
                    });
                }
            });
        }
    });

    let mut hashed = hashed_results.into_inner().unwrap_or_default();
    hashed.sort_by(|a, b| {
        let ka = a.as_ref().map(|x| x.source_rel.as_str()).unwrap_or("");
        let kb = b.as_ref().map(|x| x.source_rel.as_str()).unwrap_or("");
        ka.cmp(kb)
    });
    hashed
}

fn rewrite_affected_notes<F>(
    root: &Path,
    notes: Vec<AnalyzedNote>,
    imported_map: &HashMap<String, WorkspacePath>,
    on_progress: &F,
    report: &mut MediaCollectReport,
) -> (BTreeSet<String>, BTreeSet<String>)
where
    F: Fn(CollectProgress) + Sync,
{
    let total_rewrite_notes = notes.len();
    let mut failed_sources: BTreeSet<String> = BTreeSet::new();
    let mut open_referenced_sources: BTreeSet<String> = BTreeSet::new();

    for (note_idx, note) in notes.into_iter().enumerate() {
        on_progress(CollectProgress::Rewriting {
            done_notes: note_idx,
            total_notes: total_rewrite_notes,
        });
        let mut replacements: Vec<(Range<usize>, String)> = Vec::new();
        let mut note_sources: BTreeSet<String> = BTreeSet::new();

        for (range, source_rel, suffix) in note.hits {
            let Some(vault_target) = imported_map.get(&source_rel) else {
                continue;
            };
            let rel = note.path.relative_path_to(Some(vault_target));
            let encoded = encode_markdown_path(&rel);
            let rewritten = if suffix.is_empty() {
                encoded
            } else {
                format!("{encoded}{suffix}")
            };
            replacements.push((range, rewritten));
            note_sources.insert(source_rel);
        }

        if replacements.is_empty() {
            continue;
        }
        match note.source {
            NoteSource::Open(original) => {
                let (updated, count) = apply_span_replacements(&original, &mut replacements);
                if count != replacements.len() || updated == original {
                    failed_sources.extend(note_sources);
                    continue;
                }
                open_referenced_sources.extend(note_sources.iter().cloned());
                report.updated_open_notes.push(RewrittenOpenNote {
                    path: note.path,
                    expected_original: original,
                    updated_text: updated,
                    rewritten_links: count,
                    source_paths: note_sources.into_iter().collect(),
                });
            }
            NoteSource::Disk(digest) => {
                if let Err(err) = rewrite_closed_note(root, &note.path, digest, &mut replacements) {
                    failed_sources.extend(note_sources);
                    report.warnings.push(format!("{}: {err}", note.path));
                    continue;
                }
            }
        }
        report.rewritten_notes += 1;
        report.rewritten_links += replacements.len();
    }
    on_progress(CollectProgress::Rewriting {
        done_notes: total_rewrite_notes,
        total_notes: total_rewrite_notes,
    });
    (failed_sources, open_referenced_sources)
}

fn rewrite_closed_note(
    root: &Path,
    note: &WorkspacePath,
    digest: [u8; 32],
    replacements: &mut [(Range<usize>, String)],
) -> Result<(), WorkspaceError> {
    let shown = Path::new(note.as_str());
    let dest = sandbox::check_real(root, note, shown)?;
    let changed = || WorkspaceError::DiskChanged {
        path: shown.to_owned(),
    };
    let (bytes, _) = crate::disk::read_regular(&dest, shown)?;
    if <[u8; 32]>::from(Sha256::digest(&bytes)) != digest {
        return Err(changed());
    }
    let source = BufferMetadata::utf8_content(&bytes).map_err(|_| changed())?;
    let (mut updated, count) = apply_span_replacements(source, replacements);
    if count != replacements.len() || updated == source {
        return Err(changed());
    }
    if source.len() < bytes.len() {
        updated.insert(0, '\u{feff}');
    }
    atomic::write_atomic_checked(&dest, updated.as_bytes(), || {
        if sandbox::check_real(root, note, shown)? != dest
            || crate::disk::read_regular(&dest, shown)?.0 != bytes
        {
            return Err(changed());
        }
        Ok(())
    })
}

fn hash_file_streaming(real_path: &Path, kind: AssetKind) -> Result<String, WorkspaceError> {
    let mut file = File::open(real_path).map_err(|e| WorkspaceError::from_io(real_path, e))?;
    let outcome = copy_hashed(
        &mut file,
        &mut std::io::sink(),
        kind.max_bytes(),
        &|| false,
        &mut |_| {},
    )
    .map_err(|e| WorkspaceError::from_io(real_path, std::io::Error::other(e.to_string())))?;
    Ok(outcome.digest)
}

fn stream_copy_atomic(
    src: &Path,
    dest: &Path,
    bytes: u64,
    digest: &str,
) -> Result<(), WorkspaceError> {
    let Some(parent) = dest.parent() else {
        return Err(WorkspaceError::from_io(
            dest,
            std::io::Error::other("destination has no parent"),
        ));
    };
    let io = |err| WorkspaceError::from_io(dest, err);
    let (mut reader, _) = crate::disk::open_regular(src, src)?;
    let mut staged = tempfile::Builder::new()
        .prefix(".pica-collect-")
        .suffix(".tmp")
        .tempfile_in(parent)
        .map_err(io)?;
    let copied = copy_hashed(
        &mut reader,
        staged.as_file_mut(),
        bytes,
        &|| false,
        &mut |_| {},
    )
    .map_err(|err| WorkspaceError::from_io(src, std::io::Error::other(err.to_string())))?;
    if copied.bytes != bytes || copied.digest != digest {
        return Err(WorkspaceError::DiskChanged {
            path: src.to_owned(),
        });
    }
    staged.as_file().sync_all().map_err(io)?;
    staged
        .persist_noclobber(dest)
        .map_err(|err| io(err.error))?;
    Ok(())
}
