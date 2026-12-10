//! Lossless CST Media Consolidation: collects scattered images, audio, and video
//! referenced by Markdown notes into the unified categorized media vault
//! (`.pica-assets/{images,audio,video}/`), records unique SHA-256 provenance in
//! `ledger.json`, rewrites every referencing note cleanly via CST byte spans,
//! and safely trashes (or keeps) the original scattered files.
//!
//! Zero regex: walks `pica_markdown::SyntaxTree` directly, skipping code fences,
//! indented code blocks, and inline code spans.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::File;
use std::ops::Range;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use pica_buffer::{BufferMetadata, Rope};
use pica_markdown::cst::{child_of_kind, has_token, link_target, text_without_prefixes};
use pica_markdown::{DialectFlags, RedNode, SyntaxKind, SyntaxTree, TokenKind, unescape};
use pica_media::{MediaProbe, copy_hashed, probe_reader};
use serde::{Deserialize, Serialize};

use super::kind::{AssetKind, stored_extension};
use super::vault::{AssetLedger, AssetOrigin, AssetProvenance, now_unix_secs};
use crate::error::WorkspaceError;
use crate::path::WorkspacePath;
use crate::session::WorkspaceConfig;
use crate::uri::{decode_link_component_lossy, encode_markdown_path};
use crate::{atomic, sandbox, tree};

/// Live stage-by-stage progress emitted during [`collect_scattered_media_with_progress`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CollectProgress {
    /// Walking Markdown CSTs to locate scattered media references.
    Scanning {
        /// Number of notes scanned so far.
        done_notes: usize,
        /// Total Markdown notes to inspect.
        total_notes: usize,
    },
    /// Hashing, deduplicating, and copying scattered media into `.pica-assets/`.
    Importing {
        /// Number of media files processed so far.
        done_files: usize,
        /// Total distinct scattered media files to consolidate.
        total_files: usize,
        /// Number of files deduplicated against existing vault hashes so far.
        deduplicated: usize,
        /// Workspace-relative path of the file currently being processed.
        current_file: String,
    },
    /// Losslessly rewriting Markdown/HTML link destination spans.
    Rewriting {
        /// Number of notes rewritten so far.
        done_notes: usize,
        /// Total notes requiring link updates.
        total_notes: usize,
    },
    /// Moving processed originals to Trash (or removing) and pruning empty folders.
    Cleaning {
        /// Number of original files cleaned so far.
        done_files: usize,
        /// Total eligible original files to dispose.
        total_files: usize,
    },
}

impl CollectProgress {
    /// Smooth monotonic completion ratio in `0.0..=1.0` for UI progress bars.
    #[must_use]
    pub fn fraction(&self) -> f32 {
        let ratio = |done: usize, total: usize| -> f32 {
            if total == 0 {
                1.0
            } else {
                (done as f32 / total as f32).clamp(0.0, 1.0)
            }
        };
        match *self {
            Self::Scanning {
                done_notes,
                total_notes,
            } => 0.18 * ratio(done_notes, total_notes),
            Self::Importing {
                done_files,
                total_files,
                ..
            } => 0.18 + 0.58 * ratio(done_files, total_files),
            Self::Rewriting {
                done_notes,
                total_notes,
            } => 0.76 + 0.16 * ratio(done_notes, total_notes),
            Self::Cleaning {
                done_files,
                total_files,
            } => 0.92 + 0.08 * ratio(done_files, total_files),
        }
    }
}

/// What to do with original scattered media files after they have been safely
/// imported into `.pica-assets/` and all referencing notes have been updated.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CollectDisposition {
    /// Move collected originals into the OS Trash / Recycle Bin (recommended, reversible).
    #[default]
    TrashOriginals,
    /// Leave original scattered files untouched on disk (copy-only migration).
    KeepOriginals,
    /// Permanently remove collected originals after every referencing note succeeds.
    RemoveOriginals,
}

/// One scattered media file found outside the managed media vault.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScatteredMediaItem {
    /// Normalized workspace-relative path of the scattered file (e.g. `"ch01/fig.png"`).
    pub source_path: String,
    /// Content-probed media category (`image`, `audio`, or `video`).
    pub kind: AssetKind,
    /// File size on disk in bytes.
    pub bytes: u64,
    /// Sorted workspace-relative Markdown note paths referencing this file.
    pub referenced_by: Vec<String>,
}

/// Read-only preview returned by [`plan_media_collection`] before mutating anything.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaCollectPlan {
    /// Target managed vault directory (e.g. `".pica-assets"`).
    pub vault_dir: String,
    /// Total distinct scattered media files eligible for consolidation.
    pub total_files: usize,
    /// Total byte size across all scattered media files.
    pub total_bytes: u64,
    /// Number of scattered images.
    pub images: usize,
    /// Number of scattered audio files.
    pub audio: usize,
    /// Number of scattered video files.
    pub video: usize,
    /// Sorted list of Markdown notes whose links will be rewritten.
    pub affected_notes: Vec<String>,
    /// Detailed per-file consolidation preview.
    pub items: Vec<ScatteredMediaItem>,
    /// Legacy media-only directories (e.g. `assets/`, `images/`, `*.assets/`)
    /// that contain only media files and/or OS junk and can be removed cleanly.
    #[serde(default)]
    pub legacy_asset_dirs: Vec<String>,
    /// Unreferenced leftover media files inside `legacy_asset_dirs` that will
    /// be moved to Trash / removed alongside those legacy directories.
    #[serde(default)]
    pub unreferenced_asset_files: usize,
}

impl MediaCollectPlan {
    /// True when no referenced scattered media exists outside the managed vault.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.total_files == 0
    }

    /// True when either referenced scattered media or leftover pure-media legacy
    /// asset directories (e.g. `assets/` with `.DS_Store` or unreferenced images)
    /// can be consolidated or cleaned up.
    #[must_use]
    pub fn has_cleanup_work(&self) -> bool {
        self.total_files > 0 || !self.legacy_asset_dirs.is_empty()
    }
}

/// Updated content for a Markdown document that is currently open in the editor,
/// returned so the desktop host applies it through a single undoable transaction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RewrittenOpenNote {
    /// Workspace-relative path of the open Markdown document.
    pub path: WorkspacePath,
    /// Exact original snapshot text that was analyzed (for conflict check before apply).
    pub expected_original: String,
    /// Losslessly rewritten Markdown text pointing into `.pica-assets/{images,audio,video}/`.
    pub updated_text: String,
    /// Number of link/embed destinations rewritten in this document.
    pub rewritten_links: usize,
    /// Workspace-relative paths of scattered media originals referenced by this note.
    pub source_paths: Vec<String>,
}

/// Result returned by [`collect_scattered_media`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaCollectReport {
    /// Whether this run only previewed consolidation without modifying disk.
    pub dry_run: bool,
    /// Disposition applied to original scattered files.
    pub disposition: CollectDisposition,
    /// Total distinct scattered source files consolidated into the vault.
    pub collected_files: usize,
    /// Number of scattered files whose SHA-256 content already existed in the vault.
    pub deduplicated_files: usize,
    /// Total bytes across all consolidated source files.
    pub total_bytes: u64,
    /// Number of Markdown notes rewritten (closed + open).
    pub rewritten_notes: usize,
    /// Total link/embed destinations rewritten across all notes.
    pub rewritten_links: usize,
    /// Number of original scattered files moved to Trash or removed.
    pub cleaned_originals: usize,
    /// Number of newly emptied old media directories removed.
    pub removed_empty_dirs: usize,
    /// Count of images consolidated.
    pub images: usize,
    /// Count of audio clips consolidated.
    pub audio: usize,
    /// Count of video clips consolidated.
    pub video: usize,
    /// Non-fatal warnings or files that could not be processed.
    pub warnings: Vec<String>,
    /// Rewritten texts for currently open editor buffers (applied via `DocumentSession`
    /// transaction by the desktop host; skipped in JSON serialization).
    #[serde(skip)]
    pub updated_open_notes: Vec<RewrittenOpenNote>,
    /// Originals referenced by at least one open editor buffer whose cleanup is
    /// deferred until the desktop host applies every referencing open-note transaction
    /// and calls [`finalize_collected_originals`].
    #[serde(skip)]
    pub pending_open_originals: Vec<String>,
}

pub(crate) struct DestinationSpan {
    pub(crate) byte_range: Range<usize>,
    pub(crate) decoded: String,
}

struct AnalyzedNote {
    path: WorkspacePath,
    is_open: bool,
    metadata: Option<BufferMetadata>,
    source_text: String,
    /// `(byte_range, target_source_rel_path, suffix)`
    hits: Vec<(Range<usize>, String, String)>,
}

struct AnalyzedWorkspace {
    root: PathBuf,
    vault_prefix: String,
    plan: MediaCollectPlan,
    /// `source_rel_path -> (canonical_real_path, AssetKind, bytes, stored_extension)`
    sources: BTreeMap<String, (PathBuf, AssetKind, u64, &'static str)>,
    notes: Vec<AnalyzedNote>,
    /// Source relative paths still referenced by `.gitignore`d or hidden notes that were not
    /// rewritten in `notes`, so their original files stay intact on disk.
    protected_by_hidden_notes: Vec<String>,
}

/// Scans every Markdown note in `workspace_root` via the lossless `pica-markdown`
/// CST and returns a read-only preview of all scattered images, audio, and video
/// referenced outside `vault_dir` (e.g. `.pica-assets`).
///
/// Touches ZERO files on disk.
///
/// # Errors
///
/// Returns [`WorkspaceError`] if `workspace_root` cannot be canonicalized or
/// `vault_dir` fails sandbox resolution.
pub fn plan_media_collection(
    workspace_root: &Path,
    config: &WorkspaceConfig,
    vault_dir: &str,
    open_documents: &[(WorkspacePath, String)],
) -> Result<MediaCollectPlan, WorkspaceError> {
    let analyzed =
        analyze_scattered_media(workspace_root, config, vault_dir, open_documents, &|_| {})?;
    Ok(analyzed.plan)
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
        report.collected_files = analyzed.plan.total_files;
        report.total_bytes = analyzed.plan.total_bytes;
        report.rewritten_notes = analyzed.plan.affected_notes.len();
        report.rewritten_links = analyzed.notes.iter().map(|n| n.hits.len()).sum();
        report.images = analyzed.plan.images;
        report.audio = analyzed.plan.audio;
        report.video = analyzed.plan.video;
        report.removed_empty_dirs = analyzed.plan.legacy_asset_dirs.len();
        return Ok(report);
    }

    // Fast path: all Markdown links already point into `.pica-assets/`, only leftover
    // empty / unreferenced-only legacy asset directories (e.g. `assets/` with `.DS_Store`) remain.
    if analyzed.sources.is_empty() {
        if disposition != CollectDisposition::KeepOriginals
            && !analyzed.plan.legacy_asset_dirs.is_empty()
        {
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
        return Ok(report);
    }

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

    // 1. Hash all unique scattered media files in parallel (header-only validation,
    //    ZERO full raster pixel decompression!) and stream-copy unique blobs atomically.
    let jobs: Vec<(String, PathBuf, AssetKind, u64, &'static str, String)> = analyzed
        .sources
        .iter()
        .map(|(source_rel, (real_path, kind, bytes, ext))| {
            let first_doc = analyzed
                .plan
                .items
                .iter()
                .find(|i| i.source_path == *source_rel)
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

    struct HashedMediaJob {
        source_rel: String,
        real_path: PathBuf,
        kind: AssetKind,
        bytes: u64,
        ext: &'static str,
        first_doc: String,
        digest: String,
    }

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
            let progress_ref = &on_progress;
            scope.spawn(move || {
                loop {
                    let i = next_ref.fetch_add(1, Ordering::Relaxed);
                    let Some((source_rel, real_path, kind, bytes, ext, first_doc)) =
                        jobs_ref.get(i)
                    else {
                        break;
                    };
                    let res = hash_file_streaming(real_path, *kind).map(|digest| HashedMediaJob {
                        source_rel: source_rel.clone(),
                        real_path: real_path.clone(),
                        kind: *kind,
                        bytes: *bytes,
                        ext,
                        first_doc: first_doc.clone(),
                        digest,
                    });
                    let res = res.map_err(|e| format!("{source_rel}: {e}"));
                    if let Ok(mut guard) = out_ref.lock() {
                        guard.push(res);
                    }
                    let done = done_ref.fetch_add(1, Ordering::Relaxed) + 1;
                    // Report first half of importing progress during parallel hashing.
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

    // Materialize unique blobs into `.pica-assets/{images,audio,video}/` and batch
    // ONE single locked `ledger.json` load + save instead of N atomic writes!
    let mut imported_map: HashMap<String, WorkspacePath> = HashMap::new();
    let mut imported_sources: Vec<(String, PathBuf)> = Vec::new();
    let mut pending_provenance: Vec<AssetProvenance> = Vec::new();
    let mut seen_digests: BTreeSet<String> = BTreeSet::new();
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
                    let already_in_batch = !seen_digests.insert(digest.clone());
                    if already_in_batch {
                        return Ok(true);
                    }
                    if let Ok(meta) = std::fs::metadata(&dest)
                        && meta.is_file()
                        && meta.len() == bytes
                    {
                        return Ok(true);
                    }
                    stream_copy_atomic(&real_path, &dest).map(|()| false)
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
                        imported_map.insert(source_rel.clone(), target_wp);
                        imported_sources.push((source_rel.clone(), real_path));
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
        let _guard = super::vault::ledger_lock()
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

    if imported_map.is_empty() {
        return Ok(report);
    }

    // 2. Losslessly rewrite every affected Markdown note via exact CST destination spans.
    let total_rewrite_notes = analyzed.notes.len();
    let mut failed_sources: BTreeSet<String> = BTreeSet::new();
    let mut open_referenced_sources: BTreeSet<String> = BTreeSet::new();
    for (note_idx, note) in analyzed.notes.into_iter().enumerate() {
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
        let link_count = replacements.len();
        replacements.sort_by_key(|a| std::cmp::Reverse(a.0.start));
        let mut updated = note.source_text.clone();
        let mut last_start = usize::MAX;
        for (range, replacement) in replacements {
            if range.end <= last_start && range.end <= updated.len() && range.start <= range.end {
                updated.replace_range(range.clone(), &replacement);
                last_start = range.start;
            }
        }
        if updated == note.source_text {
            continue;
        }

        if note.is_open {
            for src in &note_sources {
                open_referenced_sources.insert(src.clone());
            }
            report.updated_open_notes.push(RewrittenOpenNote {
                path: note.path,
                expected_original: note.source_text,
                updated_text: updated,
                rewritten_links: link_count,
                source_paths: note_sources.into_iter().collect(),
            });
            report.rewritten_notes += 1;
            report.rewritten_links += link_count;
        } else {
            let encoded_bytes = match &note.metadata {
                Some(meta) => meta.encode(&Rope::from(updated.as_str())),
                None => updated.into_bytes(),
            };
            let real_note =
                sandbox::check_real(&analyzed.root, &note.path, Path::new(note.path.as_str()));
            match real_note.and_then(|dest| atomic::write_atomic(&dest, &encoded_bytes)) {
                Ok(()) => {
                    report.rewritten_notes += 1;
                    report.rewritten_links += link_count;
                }
                Err(err) => {
                    for src in note_sources {
                        failed_sources.insert(src);
                    }
                    report.warnings.push(format!("{}: {err}", note.path));
                }
            }
        }
    }
    on_progress(CollectProgress::Rewriting {
        done_notes: total_rewrite_notes,
        total_notes: total_rewrite_notes,
    });

    // 3. Apply original file disposition ONLY for sources whose referencing notes all succeeded.
    //    Originals referenced by open editor buffers are returned in `pending_open_originals`
    //    so the host trashes/removes them only after open-buffer transactions succeed!
    if disposition != CollectDisposition::KeepOriginals {
        let mut ready_now: Vec<String> = Vec::new();
        // Also protect any scattered source file still referenced by a `.gitignore`d or
        // hidden Markdown note that was not rewritten above, so hidden notes never break.
        let mut protected: Vec<String> = analyzed.protected_by_hidden_notes;
        for (source_rel, _) in imported_sources {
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
        let ready_total = ready_now
            .len()
            .saturating_add(analyzed.plan.unreferenced_asset_files);
        on_progress(CollectProgress::Cleaning {
            done_files: 0,
            total_files: ready_total,
        });
        let (cleaned, removed_dirs, warnings) = finalize_collected_originals_with_protected(
            &analyzed.root,
            &ready_now,
            &protected,
            &analyzed.plan.legacy_asset_dirs,
            disposition,
        );
        report.cleaned_originals = cleaned;
        report.removed_empty_dirs = removed_dirs;
        report.warnings.extend(warnings);
        on_progress(CollectProgress::Cleaning {
            done_files: ready_total,
            total_files: ready_total,
        });
    }

    Ok(report)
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

fn stream_copy_atomic(src: &Path, dest: &Path) -> Result<(), WorkspaceError> {
    static NEXT_TMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let Some(parent) = dest.parent() else {
        return Err(WorkspaceError::from_io(
            dest,
            std::io::Error::other("destination has no parent"),
        ));
    };
    let name = dest.file_name().and_then(|n| n.to_str()).unwrap_or("asset");
    let seq = NEXT_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(
        ".pica-collect-{}-{seq}-{name}.tmp",
        std::process::id()
    ));
    let mut reader = File::open(src).map_err(|e| WorkspaceError::from_io(src, e))?;
    let mut writer = File::create(&tmp).map_err(|e| WorkspaceError::from_io(&tmp, e))?;
    if let Err(err) = std::io::copy(&mut reader, &mut writer) {
        let _ = std::fs::remove_file(&tmp);
        return Err(WorkspaceError::from_io(&tmp, err));
    }
    if let Err(err) = writer.sync_all() {
        let _ = std::fs::remove_file(&tmp);
        return Err(WorkspaceError::from_io(&tmp, err));
    }
    drop(writer);
    if let Err(err) = std::fs::rename(&tmp, dest) {
        let _ = std::fs::remove_file(&tmp);
        return Err(WorkspaceError::from_io(dest, err));
    }
    Ok(())
}

/// Applies `disposition` (`TrashOriginals` or `RemoveOriginals`) to already-imported
/// scattered originals and removes newly emptied subdirectories bottom-up strictly
/// inside `workspace_root` (stripping OS junk like `.DS_Store` and cleaning pure-media
/// legacy asset directories such as `assets/`).
///
/// Called automatically for closed notes inside [`collect_scattered_media`], and
/// called by the desktop host for `pending_open_originals` only after the open-note
/// `DocumentSession` transactions apply without conflict.
///
/// Returns `(cleaned_originals, removed_empty_dirs, warnings)`.
#[must_use]
pub fn finalize_collected_originals(
    workspace_root: &Path,
    source_rel_paths: &[String],
    disposition: CollectDisposition,
) -> (usize, usize, Vec<String>) {
    finalize_collected_originals_with_protected(
        workspace_root,
        source_rel_paths,
        &[],
        &[],
        disposition,
    )
}

/// Like [`finalize_collected_originals`], additionally protecting any files in
/// `protected_rel_paths` (e.g. conflicted or still-open notes) and inspecting
/// `extra_legacy_dirs` (e.g. `assets/` folders containing only leftover media or `.DS_Store`).
#[must_use]
pub fn finalize_collected_originals_with_protected(
    workspace_root: &Path,
    source_rel_paths: &[String],
    protected_rel_paths: &[String],
    extra_legacy_dirs: &[String],
    disposition: CollectDisposition,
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
                    if is_protected_dir_name(name) {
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
            if name.is_empty() || is_protected_dir_name(name) {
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

fn is_os_junk_name(name: &str) -> bool {
    name.eq_ignore_ascii_case(".DS_Store")
        || name.eq_ignore_ascii_case("Thumbs.db")
        || name.eq_ignore_ascii_case("desktop.ini")
        || name.starts_with("._")
}

fn is_protected_dir_name(name: &str) -> bool {
    name.eq_ignore_ascii_case(".git")
        || name.to_ascii_lowercase().starts_with(".pica-")
        || name.eq_ignore_ascii_case("node_modules")
        || name.eq_ignore_ascii_case("target")
}

fn is_legacy_asset_dir_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "assets" | "asset" | "images" | "image" | "img" | "media" | "attachments" | "attachment"
    ) || lower.ends_with(".assets")
}

fn is_media_file_for_cleanup(path: &Path) -> bool {
    if crate::is_importable_media_path(path) {
        return true;
    }
    if let Some(ext) = path.extension().and_then(|e| e.to_str())
        && ext.eq_ignore_ascii_case("svg")
    {
        return true;
    }
    probe_importable_media(path).is_some()
}

/// Returns `Some((media_files, nested_subdirs))` ONLY when `dir` (recursively)
/// contains zero symlinks, zero protected files, and zero non-media/non-junk files.
fn inspect_legacy_asset_dir(
    dir: &Path,
    protected_real: &BTreeSet<PathBuf>,
) -> Option<(Vec<PathBuf>, Vec<PathBuf>)> {
    let mut media_files = Vec::new();
    let mut subdirs = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        let rd = std::fs::read_dir(&cur).ok()?;
        for entry in rd {
            let entry = entry.ok()?;
            let ft = entry.file_type().ok()?;
            if ft.is_symlink() {
                return None;
            }
            let path = entry.path();
            let name = entry.file_name();
            let name_s = name.to_string_lossy();
            if ft.is_dir() {
                if is_protected_dir_name(&name_s) {
                    return None;
                }
                subdirs.push(path.clone());
                stack.push(path);
            } else if ft.is_file() {
                if is_os_junk_name(&name_s) {
                    continue;
                }
                if protected_real.contains(&path) {
                    return None;
                }
                if is_media_file_for_cleanup(&path) {
                    media_files.push(path);
                } else {
                    // Contains a non-media document (e.g. `.md`, `.pdf`, code, config) -> never touch!
                    return None;
                }
            } else {
                return None;
            }
        }
    }
    Some((media_files, subdirs))
}

/// Removes OS junk files (`.DS_Store`, `Thumbs.db`, `desktop.ini`, `._*`) inside `dir`
/// ONLY when no other files or subdirectories exist in `dir`. Returns `true` when `dir`
/// is now completely empty and safe to pass to `std::fs::remove_dir`.
fn strip_os_junk_if_otherwise_empty(dir: &Path) -> bool {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return false;
    };
    let mut junk = Vec::new();
    for entry in rd {
        let Ok(entry) = entry else {
            return false;
        };
        let Ok(ft) = entry.file_type() else {
            return false;
        };
        let name = entry.file_name();
        let name_s = name.to_string_lossy();
        if ft.is_file() && is_os_junk_name(&name_s) {
            junk.push(entry.path());
        } else {
            return false;
        }
    }
    for path in junk {
        if std::fs::remove_file(&path).is_err() {
            return false;
        }
    }
    true
}

/// Walks the workspace looking for legacy media-only directories (such as `assets/`,
/// `images/`, `media/`, `*.assets/`) whose media files are 100% referenced & being
/// migrated into `.pica-assets/` (or already empty save for OS junk like `.DS_Store`).
/// Directories containing unreferenced user media files are NEVER auto-wiped.
fn discover_legacy_asset_dirs(
    root: &Path,
    vault_prefix: &str,
    referenced_sources: &BTreeMap<String, (PathBuf, AssetKind, u64, &'static str)>,
    protected_by_hidden_notes: &BTreeSet<String>,
) -> (Vec<String>, usize) {
    let referenced_real: BTreeSet<PathBuf> = referenced_sources
        .iter()
        .filter(|(rel, _)| !protected_by_hidden_notes.contains(*rel))
        .map(|(_, (real, _, _, _))| real.clone())
        .collect();
    let empty_protected: BTreeSet<PathBuf> = BTreeSet::new();
    let mut legacy_dirs: BTreeSet<String> = BTreeSet::new();
    let mut stack = vec![root.to_path_buf()];

    while let Some(cur) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&cur) else {
            continue;
        };
        for entry in rd.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() || !ft.is_dir() {
                continue;
            }
            let path = entry.path();
            let name = entry.file_name();
            let name_s = name.to_string_lossy();
            if is_protected_dir_name(&name_s) || name_s.starts_with('.') {
                continue;
            }
            let Ok(rel) = path.strip_prefix(root) else {
                continue;
            };
            let rel_str = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            if rel_str == vault_prefix
                || rel_str
                    .strip_prefix(vault_prefix)
                    .is_some_and(|rest| rest.starts_with('/'))
                || crate::is_managed_media_rel(&rel_str)
            {
                continue;
            }
            if is_legacy_asset_dir_name(&name_s) {
                if let Some((media_files, _)) = inspect_legacy_asset_dir(&path, &empty_protected)
                    && media_files.iter().all(|p| referenced_real.contains(p))
                {
                    legacy_dirs.insert(rel_str);
                }
                // Do not descend into a legacy asset dir again to avoid double-counting nested subdirs.
                continue;
            }
            stack.push(path);
        }
    }

    (legacy_dirs.into_iter().collect(), 0)
}

fn analyze_scattered_media(
    workspace_root: &Path,
    config: &WorkspaceConfig,
    vault_dir: &str,
    open_documents: &[(WorkspacePath, String)],
    on_progress: &dyn Fn(CollectProgress),
) -> Result<AnalyzedWorkspace, WorkspaceError> {
    let root = std::fs::canonicalize(workspace_root)
        .map_err(|error| WorkspaceError::from_io(workspace_root, error))?;
    let vault_path = sandbox::resolve(&root, vault_dir)?;
    let vault_prefix = vault_path.as_str().trim_end_matches('/').to_owned();

    let open_map: BTreeMap<String, &str> = open_documents
        .iter()
        .map(|(path, text)| (path.as_str().to_owned(), text.as_str()))
        .collect();

    let mut all_notes: BTreeSet<WorkspacePath> =
        tree::markdown_files(&root, config).into_iter().collect();
    for (path, _) in open_documents {
        all_notes.insert(path.clone());
    }

    let total_notes = all_notes.len();
    on_progress(CollectProgress::Scanning {
        done_notes: 0,
        total_notes,
    });

    let mut probe_cache: HashMap<PathBuf, Option<(AssetKind, u64, &'static str)>> = HashMap::new();
    let mut sources: BTreeMap<String, (PathBuf, AssetKind, u64, &'static str)> = BTreeMap::new();
    let mut refs_by_source: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut affected_notes: BTreeSet<String> = BTreeSet::new();
    let mut notes = Vec::new();

    for (note_idx, note) in all_notes.into_iter().enumerate() {
        if note_idx == 0 || (note_idx + 1) % 8 == 0 || note_idx + 1 == total_notes {
            on_progress(CollectProgress::Scanning {
                done_notes: note_idx + 1,
                total_notes,
            });
        }
        let is_open = open_map.contains_key(note.as_str());
        let (source_text, metadata) = if let Some(open_text) = open_map.get(note.as_str()) {
            ((*open_text).to_owned(), None)
        } else {
            let Ok(real) = sandbox::check_real(&root, &note, Path::new(note.as_str())) else {
                continue;
            };
            let Ok(bytes) = std::fs::read(&real) else {
                continue;
            };
            let Ok((decoded, meta)) = BufferMetadata::decode(&bytes) else {
                continue;
            };
            (decoded.to_string(), Some(meta))
        };

        // Fast skip: if the document contains neither `[` nor `<`, it cannot contain any
        // Markdown link/image/reference definition or HTML media tag!
        if !source_text.contains('[') && !source_text.contains('<') {
            continue;
        }

        let rope = Rope::from(source_text.as_str());
        let tree = SyntaxTree::parse(&rope, DialectFlags::pica());

        let mut spans = Vec::new();
        collect_destination_spans(&tree, &rope, &source_text, &mut spans);

        let mut hits = Vec::new();
        for span in spans {
            let Some((path_part, suffix_part)) = split_local_destination(&span.decoded) else {
                continue;
            };
            let Some(resolved_wp) = resolve_local_wp(&note, path_part) else {
                continue;
            };
            let rel_str = resolved_wp.as_str();
            // Already inside the managed vault -> nothing to consolidate!
            if rel_str == vault_prefix
                || rel_str
                    .strip_prefix(&vault_prefix)
                    .is_some_and(|rest| rest.starts_with('/'))
                || crate::is_managed_media_rel(rel_str)
            {
                continue;
            }
            let Ok(real) = sandbox::check_real(&root, &resolved_wp, Path::new(rel_str)) else {
                continue;
            };
            let probed = *probe_cache
                .entry(real.clone())
                .or_insert_with(|| probe_importable_media(&real));
            let Some((kind, bytes, ext)) = probed else {
                continue;
            };
            let canonical_rel = match real.strip_prefix(&root) {
                Ok(rel) => rel
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy())
                    .collect::<Vec<_>>()
                    .join("/"),
                Err(_) => continue,
            };
            if canonical_rel == vault_prefix
                || canonical_rel
                    .strip_prefix(&vault_prefix)
                    .is_some_and(|rest| rest.starts_with('/'))
                || crate::is_managed_media_rel(&canonical_rel)
            {
                continue;
            }

            sources
                .entry(canonical_rel.clone())
                .or_insert((real, kind, bytes, ext));
            refs_by_source
                .entry(canonical_rel.clone())
                .or_default()
                .insert(note.as_str().to_owned());
            affected_notes.insert(note.as_str().to_owned());
            hits.push((span.byte_range, canonical_rel, suffix_part.to_owned()));
        }

        if !hits.is_empty() {
            notes.push(AnalyzedNote {
                path: note,
                is_open,
                metadata,
                source_text,
                hits,
            });
        }
    }

    let scanned_note_set: BTreeSet<String> = tree::markdown_files(&root, config)
        .into_iter()
        .map(|p| p.as_str().to_owned())
        .chain(open_documents.iter().map(|(p, _)| p.as_str().to_owned()))
        .collect();
    let (all_refs, _unreadable) =
        super::vault::collect_workspace_media_references(&root, open_documents);
    let protected_hidden_set: BTreeSet<String> = sources
        .keys()
        .filter(|src_rel| {
            all_refs.get(*src_rel).is_some_and(|referrers| {
                referrers
                    .iter()
                    .any(|note_rel| !scanned_note_set.contains(note_rel))
            })
        })
        .cloned()
        .collect();

    let (legacy_asset_dirs, unreferenced_asset_files) =
        discover_legacy_asset_dirs(&root, &vault_prefix, &sources, &protected_hidden_set);
    let mut plan = MediaCollectPlan {
        vault_dir: vault_prefix.clone(),
        affected_notes: affected_notes.into_iter().collect(),
        legacy_asset_dirs,
        unreferenced_asset_files,
        ..MediaCollectPlan::default()
    };
    for (source_path, (_, kind, bytes, _)) in &sources {
        plan.total_files += 1;
        plan.total_bytes = plan.total_bytes.saturating_add(*bytes);
        match kind {
            AssetKind::Image => plan.images += 1,
            AssetKind::Audio => plan.audio += 1,
            AssetKind::Video => plan.video += 1,
        }
        let referenced_by = refs_by_source
            .get(source_path)
            .map(|set| set.iter().cloned().collect())
            .unwrap_or_default();
        plan.items.push(ScatteredMediaItem {
            source_path: source_path.clone(),
            kind: *kind,
            bytes: *bytes,
            referenced_by,
        });
    }

    Ok(AnalyzedWorkspace {
        root,
        vault_prefix,
        plan,
        sources,
        notes,
        protected_by_hidden_notes: protected_hidden_set.into_iter().collect(),
    })
}

fn probe_importable_media(real: &Path) -> Option<(AssetKind, u64, &'static str)> {
    let meta = std::fs::metadata(real).ok()?;
    if !meta.is_file() {
        return None;
    }
    let mut file = File::open(real).ok()?;
    let probe: MediaProbe = probe_reader(&mut file).ok()??;
    let kind = AssetKind::from(probe.kind);
    if meta.len() > kind.max_bytes() {
        return None;
    }
    let ext = stored_extension(&probe, real);
    Some((kind, meta.len(), ext))
}

pub(crate) fn collect_destination_spans(
    tree: &SyntaxTree,
    rope: &Rope,
    source_text: &str,
    out: &mut Vec<DestinationSpan>,
) {
    let mut stack = vec![tree.root()];
    while let Some(node) = stack.pop() {
        match node.kind() {
            SyntaxKind::InlineContent => {
                if has_token(&node, TokenKind::OpenBracket) || has_token(&node, TokenKind::LessThan)
                {
                    let resolved = tree.inline(rope, &node);
                    collect_inline_spans(rope, tree, source_text, &resolved, out);
                }
            }
            SyntaxKind::LinkReferenceDefinition => {
                if let Some(dest) = child_of_kind(&node, SyntaxKind::Destination) {
                    let raw = text_without_prefixes(rope, &dest);
                    let trimmed = raw
                        .strip_prefix('<')
                        .and_then(|inner| inner.strip_suffix('>'))
                        .unwrap_or(&raw);
                    push_markdown_span(&dest, source_text, unescape(trimmed), out);
                }
            }
            SyntaxKind::HtmlBlock => {
                let r = node.range();
                if let Some(raw) = source_text.get(r.start.get()..r.end.get()) {
                    collect_html_attr_spans(raw, r.start.get(), out);
                }
            }
            SyntaxKind::FencedCodeBlock | SyntaxKind::IndentedCodeBlock | SyntaxKind::CodeSpan => {}
            _ => stack.extend(node.child_nodes()),
        }
    }
}

fn collect_inline_spans(
    rope: &Rope,
    tree: &SyntaxTree,
    source_text: &str,
    root: &RedNode,
    out: &mut Vec<DestinationSpan>,
) {
    let mut stack = vec![root.clone()];
    while let Some(node) = stack.pop() {
        match node.kind() {
            SyntaxKind::Image | SyntaxKind::Link if has_token(&node, TokenKind::OpenParen) => {
                if let (Some(dest), Some(target)) = (
                    child_of_kind(&node, SyntaxKind::Destination),
                    link_target(rope, tree, &node),
                ) {
                    push_markdown_span(&dest, source_text, target.destination, out);
                }
            }
            SyntaxKind::InlineHtml => {
                let r = node.range();
                if let Some(raw) = source_text.get(r.start.get()..r.end.get()) {
                    collect_html_attr_spans(raw, r.start.get(), out);
                }
            }
            SyntaxKind::CodeSpan | SyntaxKind::Destination | SyntaxKind::Title => continue,
            _ => {}
        }
        stack.extend(node.child_nodes().filter(|child| {
            !matches!(
                child.kind(),
                SyntaxKind::Destination | SyntaxKind::Title | SyntaxKind::CodeSpan
            )
        }));
    }
}

fn push_markdown_span(
    dest: &RedNode,
    source_text: &str,
    decoded: String,
    out: &mut Vec<DestinationSpan>,
) {
    let r = dest.range();
    let mut start = r.start.get();
    let mut end = r.end.get();
    if let Some(slice) = source_text.get(start..end)
        && slice.starts_with('<')
        && slice.ends_with('>')
        && end - start >= 2
    {
        start += 1;
        end -= 1;
    }
    out.push(DestinationSpan {
        byte_range: start..end,
        decoded,
    });
}

fn collect_html_attr_spans(html: &str, base_offset: usize, out: &mut Vec<DestinationSpan>) {
    let bytes = html.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        let Some(close_rel) = bytes[i..].iter().position(|&b| b == b'>') else {
            break;
        };
        let tag_start = i + 1;
        let tag = &html[tag_start..i + close_rel];
        i += close_rel + 1;

        let leading_ws = tag.len() - tag.trim_start().len();
        let trimmed = &tag[leading_ws..];
        let name_len = trimmed
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .map(char::len_utf8)
            .sum::<usize>();
        let tag_name = trimmed[..name_len].to_ascii_lowercase();
        if !matches!(tag_name.as_str(), "img" | "video" | "audio" | "source") {
            continue;
        }
        let rest_offset = base_offset + tag_start + leading_ws + name_len;
        let rest = &trimmed[name_len..];
        for attr in ["src", "poster"] {
            if let Some((rel_range, val)) = find_html_attr_span(rest, attr) {
                out.push(DestinationSpan {
                    byte_range: (rest_offset + rel_range.start)..(rest_offset + rel_range.end),
                    decoded: val,
                });
            }
        }
    }
}

fn find_html_attr_span(attrs: &str, name: &str) -> Option<(Range<usize>, String)> {
    let lower = attrs.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let needle = name.as_bytes();
    let mut pos = 0;
    while pos + needle.len() < bytes.len() {
        let found = lower[pos..].find(name)?;
        let start = pos + found;
        let boundary_before = start == 0 || bytes[start - 1].is_ascii_whitespace();
        let after = start + needle.len();
        pos = after;
        if !boundary_before {
            continue;
        }
        let mut cursor = after;
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if cursor >= bytes.len() || bytes[cursor] != b'=' {
            continue;
        }
        cursor += 1;
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if cursor >= bytes.len() {
            return None;
        }
        let quote = bytes[cursor];
        if quote == b'"' || quote == b'\'' {
            let val_start = cursor + 1;
            let end_rel = attrs[val_start..].find(quote as char)?;
            let val_end = val_start + end_rel;
            return Some((
                val_start..val_end,
                attrs[val_start..val_end].trim().to_owned(),
            ));
        }
        let val_end = attrs[cursor..]
            .find(|c: char| c.is_ascii_whitespace() || c == '/')
            .map_or(attrs.len(), |off| cursor + off);
        return Some((cursor..val_end, attrs[cursor..val_end].trim().to_owned()));
    }
    None
}

pub(crate) fn split_local_destination(dest: &str) -> Option<(&str, &str)> {
    let trimmed = dest.trim();
    if trimmed.is_empty()
        || trimmed.contains("://")
        || trimmed.starts_with("//")
        || trimmed.starts_with('#')
        || trimmed.contains(['\\', '\0'])
    {
        return None;
    }
    let split_at = trimmed.find(['?', '#']).unwrap_or(trimmed.len());
    let path_part = &trimmed[..split_at];
    let suffix_part = &trimmed[split_at..];
    if path_part.is_empty() {
        return None;
    }
    let head = path_part
        .trim_start_matches('/')
        .split('/')
        .next()
        .unwrap_or("");
    if head.contains(':') {
        return None;
    }
    Some((path_part, suffix_part))
}

pub(crate) fn resolve_local_wp(note: &WorkspacePath, raw_path: &str) -> Option<WorkspacePath> {
    let decoded = decode_link_component_lossy(raw_path);
    let (mut parts, rel) = if let Some(from_root) = decoded.strip_prefix('/') {
        (Vec::new(), from_root)
    } else {
        let base: Vec<String> = note
            .parent()
            .map(|p| p.components().map(str::to_owned).collect())
            .unwrap_or_default();
        (base, decoded.as_str())
    };
    for component in Path::new(rel).components() {
        match component {
            Component::Normal(part) => parts.push(part.to_str()?.to_owned()),
            Component::CurDir => {}
            Component::ParentDir => {
                parts.pop()?;
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    (!parts.is_empty()).then(|| WorkspacePath::from_normalized(parts.join("/")))
}
