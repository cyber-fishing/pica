//! Multi-core parallel sharded workspace diagnostic scanner.
//!
//! Reads and analyses unopened disk Markdown files across worker threads while
//! reusing the `(mtime, size)` + reverse local-asset dependency cache, and
//! merges findings back in exact deterministic workspace path order.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, RwLock};

use pica_buffer::{BufferMetadata, Revision};
use pica_markdown::{LintConfig, SyntaxTree};

use crate::diagnostics::{WorkspaceDiagnosticFile, WorkspaceDiagnosticReport};
use crate::diagnostics_cache::{AssetStamp, DiskFileStamp, WorkspaceDiagnosticsCache};
use crate::path::WorkspacePath;
use crate::recovery::RecoveryBase;
use crate::registry::file_id;
use crate::resources::AnalysisSnapshot;
use crate::sandbox;
use crate::scan::{ScanCancel, ScanProgress};
use crate::snapshot::{OpenSnapshot, WorkspaceSnapshot, read_file};
use crate::tree;

enum ScanWorkItem {
    Open {
        index: usize,
        path: WorkspacePath,
        open: OpenSnapshot,
    },
    Disk {
        index: usize,
        path: WorkspacePath,
        real: PathBuf,
        stamp: DiskFileStamp,
    },
}

enum ScanItemOutcome {
    File(WorkspaceDiagnosticFile),
    Skipped(WorkspacePath),
    Cancelled,
}

fn work_item_index(item: &ScanWorkItem) -> usize {
    match item {
        ScanWorkItem::Open { index, .. } | ScanWorkItem::Disk { index, .. } => *index,
    }
}

pub(crate) fn scan_parallel(
    workspace: &WorkspaceSnapshot,
    lint: &LintConfig,
    cache: &WorkspaceDiagnosticsCache,
    cancel: &ScanCancel,
    mut progress: impl FnMut(ScanProgress) + Send,
) -> WorkspaceDiagnosticReport {
    if cancel.is_cancelled() {
        return WorkspaceDiagnosticReport {
            files: Vec::new(),
            skipped: Vec::new(),
            cancelled: true,
        };
    }
    progress(ScanProgress::Discovering);
    let paths = tree::markdown_files_cancellable(&workspace.root, &workspace.config, cancel);
    if cancel.is_cancelled() {
        return WorkspaceDiagnosticReport {
            files: Vec::new(),
            skipped: Vec::new(),
            cancelled: true,
        };
    }

    let mut work: Vec<ScanWorkItem> = Vec::with_capacity(paths.len());
    let mut skipped_early: Vec<(usize, WorkspacePath)> = Vec::new();
    let mut seen_paths = HashSet::with_capacity(paths.len());
    let mut seen_ids = HashSet::with_capacity(paths.len());
    let mut listed_set = HashSet::with_capacity(paths.len());

    for (index, path) in paths.into_iter().enumerate() {
        if cancel.is_cancelled() {
            return WorkspaceDiagnosticReport {
                files: Vec::new(),
                skipped: Vec::new(),
                cancelled: true,
            };
        }
        let shown = PathBuf::from(path.as_str());
        let Ok(real) = sandbox::check_real(&workspace.root, &path, &shown) else {
            skipped_early.push((index, path));
            continue;
        };
        let Ok(metadata) = std::fs::metadata(&real) else {
            skipped_early.push((index, path));
            continue;
        };
        let identity = file_id(&metadata);
        if !seen_paths.insert(real.clone()) || identity.is_some_and(|id| !seen_ids.insert(id)) {
            continue;
        }
        listed_set.insert(path.clone());
        if let Some(open) = workspace.find_open(&real, identity) {
            work.push(ScanWorkItem::Open {
                index,
                path,
                open: open.clone(),
            });
        } else {
            let stamp = DiskFileStamp::from_metadata(&metadata, workspace.config, lint);
            work.push(ScanWorkItem::Disk {
                index,
                path,
                real,
                stamp,
            });
        }
    }

    let total = work.len() + skipped_early.len();
    let done_counter = AtomicUsize::new(skipped_early.len());
    progress(ScanProgress::Files {
        done: skipped_early.len(),
        total,
    });

    let asset_probes: RwLock<HashMap<WorkspacePath, AssetStamp>> = RwLock::new(HashMap::new());
    let workers = if work.len() <= 4 {
        1
    } else {
        std::thread::available_parallelism()
            .map_or(4, std::num::NonZeroUsize::get)
            .clamp(1, 16)
            .min(work.len())
    };

    let mut indexed_results: Vec<(usize, ScanItemOutcome)> = Vec::with_capacity(work.len());
    if workers <= 1 {
        for item in &work {
            if cancel.is_cancelled() {
                break;
            }
            let index = work_item_index(item);
            let outcome = process_work_item(workspace, lint, cache, item, cancel, &asset_probes);
            indexed_results.push((index, outcome));
            let done = done_counter.fetch_add(1, Ordering::Relaxed) + 1;
            progress(ScanProgress::Files { done, total });
        }
    } else {
        let next_idx = AtomicUsize::new(0);
        let progress_gate = Mutex::new(&mut progress);
        let buckets: Vec<Vec<(usize, ScanItemOutcome)>> = std::thread::scope(|scope| {
            let mut handles = Vec::with_capacity(workers);
            for _ in 0..workers {
                handles.push(scope.spawn(|| {
                    let mut local = Vec::new();
                    loop {
                        if cancel.is_cancelled() {
                            break;
                        }
                        let slot = next_idx.fetch_add(1, Ordering::Relaxed);
                        let Some(item) = work.get(slot) else {
                            break;
                        };
                        let index = work_item_index(item);
                        let outcome =
                            process_work_item(workspace, lint, cache, item, cancel, &asset_probes);
                        local.push((index, outcome));
                        let done = done_counter.fetch_add(1, Ordering::Relaxed) + 1;
                        if (done.is_multiple_of(16) || done == total)
                            && let Ok(mut cb) = progress_gate.try_lock()
                        {
                            cb(ScanProgress::Files { done, total });
                        }
                    }
                    local
                }));
            }
            handles
                .into_iter()
                .map(|h| h.join().unwrap_or_default())
                .collect()
        });
        for bucket in buckets {
            indexed_results.extend(bucket);
        }
    }

    if !cancel.is_cancelled() {
        progress(ScanProgress::Files { done: total, total });
        cache.prune_absent(&listed_set);
    }

    for (idx, path) in skipped_early {
        indexed_results.push((idx, ScanItemOutcome::Skipped(path)));
    }
    indexed_results.sort_by_key(|(idx, _)| *idx);

    let mut files = Vec::with_capacity(indexed_results.len());
    let mut skipped = Vec::new();
    for (_, outcome) in indexed_results {
        match outcome {
            ScanItemOutcome::File(file) => files.push(file),
            ScanItemOutcome::Skipped(path) => skipped.push(path),
            ScanItemOutcome::Cancelled => {}
        }
    }

    WorkspaceDiagnosticReport {
        files,
        skipped,
        cancelled: cancel.is_cancelled(),
    }
}

fn process_work_item(
    workspace: &WorkspaceSnapshot,
    lint: &LintConfig,
    cache: &WorkspaceDiagnosticsCache,
    item: &ScanWorkItem,
    cancel: &ScanCancel,
    asset_probes: &RwLock<HashMap<WorkspacePath, AssetStamp>>,
) -> ScanItemOutcome {
    if cancel.is_cancelled() {
        return ScanItemOutcome::Cancelled;
    }
    match item {
        ScanWorkItem::Open { path, open, .. } => {
            let source = RecoveryBase::of(&open.metadata.encode(&open.text), None);
            let Some((report, _deps)) = AnalysisSnapshot::from_parts(
                workspace.root.clone(),
                workspace.config,
                path.clone(),
                open.revision,
                open.text.clone(),
                open.syntax.clone(),
            )
            .check_cancellable_with_deps(lint, cancel) else {
                return ScanItemOutcome::Cancelled;
            };
            ScanItemOutcome::File(WorkspaceDiagnosticFile {
                path: path.clone(),
                document: Some(open.id),
                revision: open.revision,
                source,
                diagnostics: report.diagnostics,
            })
        }
        ScanWorkItem::Disk {
            path, real, stamp, ..
        } => {
            if let Some((source, diagnostics)) =
                cache.try_get_fresh(path, stamp, &workspace.root, asset_probes)
            {
                return ScanItemOutcome::File(WorkspaceDiagnosticFile {
                    path: path.clone(),
                    document: None,
                    revision: Revision::default(),
                    source,
                    diagnostics,
                });
            }
            let Some(bytes) = read_file(real, cancel) else {
                return if cancel.is_cancelled() {
                    ScanItemOutcome::Cancelled
                } else {
                    ScanItemOutcome::Skipped(path.clone())
                };
            };
            let Ok((text, _metadata)) = BufferMetadata::decode(&bytes) else {
                return ScanItemOutcome::Skipped(path.clone());
            };
            let source = RecoveryBase::of(&bytes, None);
            let syntax = SyntaxTree::parse(&text, workspace.config.dialect);
            let Some((report, deps)) = AnalysisSnapshot::from_parts(
                workspace.root.clone(),
                workspace.config,
                path.clone(),
                Revision::default(),
                text,
                syntax,
            )
            .check_cancellable_with_deps(lint, cancel) else {
                return ScanItemOutcome::Cancelled;
            };
            cache.insert(
                crate::diagnostics_cache::CacheInsertEntry {
                    path: path.clone(),
                    stamp: stamp.clone(),
                    source,
                    diagnostics: report.diagnostics.clone(),
                    local_deps: deps,
                },
                &workspace.root,
                asset_probes,
            );
            ScanItemOutcome::File(WorkspaceDiagnosticFile {
                path: path.clone(),
                document: None,
                revision: Revision::default(),
                source,
                diagnostics: report.diagnostics,
            })
        }
    }
}
