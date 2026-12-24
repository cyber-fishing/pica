//! Cross-scan `(mtime, size)` diagnostic cache with a reverse local-asset
//! dependency table.
//!
//! Clean, unopened disk files reuse cached [`DiagnosticSet`] results across
//! whole-workspace scans whenever their `(mtime, size, config, lint)` stamp is
//! unchanged **and** every local link/image target they reference still has
//! the same on-disk metadata stamp. Whenever a local image or note is deleted,
//! moved, or created, the reverse dependency table invalidates all citing
//! Markdown files so `VMD203` never misses a broken (or newly repaired) link.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::SystemTime;

use pica_markdown::{DiagnosticSet, LintConfig};

use crate::path::WorkspacePath;
use crate::recovery::RecoveryBase;
use crate::registry::{FileId, file_id};
use crate::sandbox;
use crate::session::WorkspaceConfig;

/// Lightweight metadata stamp of a referenced local asset (image/audio/video/doc).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AssetStamp {
    pub(crate) exists: bool,
    pub(crate) is_file: bool,
    pub(crate) modified: Option<SystemTime>,
    pub(crate) len: u64,
}

impl AssetStamp {
    /// Probes one workspace-relative target through the workspace sandbox.
    #[must_use]
    pub(crate) fn probe(root: &Path, target: &WorkspacePath) -> Self {
        let Ok(real) = sandbox::check_real(root, target, Path::new(target.as_str())) else {
            return Self {
                exists: false,
                is_file: false,
                modified: None,
                len: 0,
            };
        };
        match std::fs::metadata(&real) {
            Ok(meta) => Self {
                exists: true,
                is_file: meta.is_file(),
                modified: meta.modified().ok(),
                len: meta.len(),
            },
            Err(_) => Self {
                exists: false,
                is_file: false,
                modified: None,
                len: 0,
            },
        }
    }
}

/// Stamp uniquely identifying an unopened disk Markdown file's inputs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DiskFileStamp {
    pub(crate) modified: Option<SystemTime>,
    pub(crate) len: u64,
    pub(crate) file_id: Option<FileId>,
    pub(crate) config: WorkspaceConfig,
    pub(crate) lint: LintConfig,
}

impl DiskFileStamp {
    #[must_use]
    pub(crate) fn from_metadata(
        metadata: &std::fs::Metadata,
        config: WorkspaceConfig,
        lint: &LintConfig,
    ) -> Self {
        Self {
            modified: metadata.modified().ok(),
            len: metadata.len(),
            file_id: file_id(metadata),
            config,
            lint: lint.clone(),
        }
    }
}

/// Input bundle for inserting a freshly scanned file into [`WorkspaceDiagnosticsCache`].
pub(crate) struct CacheInsertEntry {
    pub(crate) path: WorkspacePath,
    pub(crate) stamp: DiskFileStamp,
    pub(crate) source: RecoveryBase,
    pub(crate) diagnostics: DiagnosticSet,
    pub(crate) local_deps: Vec<WorkspacePath>,
}

/// Cached diagnostics for one unopened disk Markdown file.
#[derive(Clone, Debug)]
pub(crate) struct CachedDiagnosticEntry {
    pub(crate) stamp: DiskFileStamp,
    pub(crate) source: RecoveryBase,
    pub(crate) diagnostics: DiagnosticSet,
    pub(crate) local_deps: Vec<(WorkspacePath, AssetStamp)>,
}

/// Activity counters and size metrics of a [`WorkspaceDiagnosticsCache`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WorkspaceDiagnosticsCacheStats {
    /// Disk files served directly from cache without re-reading or reparsing.
    pub hits: u64,
    /// Disk files that required reading and analysing.
    pub misses: u64,
    /// Number of Markdown entries invalidated due to referenced asset changes.
    pub asset_invalidations: u64,
    /// Currently cached Markdown files.
    pub entries: usize,
    /// Distinct local target paths tracked in the reverse dependency table.
    pub reverse_dep_targets: usize,
}

#[derive(Default, Debug)]
struct CacheInner {
    entries: HashMap<WorkspacePath, CachedDiagnosticEntry>,
    /// `local_target_path -> set of markdown files referencing it`.
    reverse_deps: HashMap<WorkspacePath, HashSet<WorkspacePath>>,
    hits: u64,
    misses: u64,
    asset_invalidations: u64,
}

impl CacheInner {
    fn remove_markdown(&mut self, path: &WorkspacePath) -> bool {
        let Some(old) = self.entries.remove(path) else {
            return false;
        };
        for (dep, _) in old.local_deps {
            if let Some(citers) = self.reverse_deps.get_mut(&dep) {
                citers.remove(path);
                if citers.is_empty() {
                    self.reverse_deps.remove(&dep);
                }
            }
        }
        true
    }

    fn insert_markdown(&mut self, path: WorkspacePath, entry: CachedDiagnosticEntry) {
        self.remove_markdown(&path);
        for (dep, _) in &entry.local_deps {
            self.reverse_deps
                .entry(dep.clone())
                .or_default()
                .insert(path.clone());
        }
        self.entries.insert(path, entry);
    }

    fn invalidate_asset(&mut self, asset: &WorkspacePath) -> usize {
        let Some(citers) = self.reverse_deps.remove(asset) else {
            return 0;
        };
        let mut invalidated = 0usize;
        for doc in citers {
            if self.remove_markdown(&doc) {
                invalidated += 1;
            }
        }
        self.asset_invalidations = self.asset_invalidations.saturating_add(invalidated as u64);
        invalidated
    }
}

/// Thread-safe cross-scan cache shared between a [`crate::WorkspaceSession`]
/// and its background [`crate::WorkspaceDiagnosticsSnapshot`] scans.
#[derive(Clone, Debug, Default)]
pub struct WorkspaceDiagnosticsCache {
    inner: Arc<Mutex<CacheInner>>,
}

impl WorkspaceDiagnosticsCache {
    /// Creates an empty cross-scan diagnostics cache.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Snapshot of current hit/miss/invalidation statistics.
    #[must_use]
    pub fn stats(&self) -> WorkspaceDiagnosticsCacheStats {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        WorkspaceDiagnosticsCacheStats {
            hits: inner.hits,
            misses: inner.misses,
            asset_invalidations: inner.asset_invalidations,
            entries: inner.entries.len(),
            reverse_dep_targets: inner.reverse_deps.len(),
        }
    }

    /// Returns all Markdown files currently indexed as referencing `asset`.
    #[must_use]
    pub fn dependents_of(&self, asset: &WorkspacePath) -> Vec<WorkspacePath> {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let mut deps: Vec<WorkspacePath> = inner
            .reverse_deps
            .get(asset)
            .map(|set| set.iter().cloned().collect())
            .unwrap_or_default();
        deps.sort();
        deps
    }

    /// Invalidates cached diagnostics for one Markdown file.
    pub fn invalidate_markdown(&self, path: &WorkspacePath) {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.remove_markdown(path);
    }

    /// Invalidates every Markdown file referencing `asset` via the reverse
    /// dependency table, returning how many cached Markdown entries were evicted.
    pub fn invalidate_asset(&self, asset: &WorkspacePath) -> usize {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.invalidate_asset(asset)
    }

    /// Invalidates `path` both as a Markdown document and as a referenced asset
    /// (for example when a Markdown note linked by other notes is deleted or renamed).
    pub fn invalidate_path(&self, path: &WorkspacePath) {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.remove_markdown(path);
        inner.invalidate_asset(path);
    }

    /// Invalidates all cached entries and reverse-asset dependents affected by `changes`.
    pub fn invalidate_changes(&self, changes: &crate::FileChanges) {
        match changes {
            crate::FileChanges::None => {}
            crate::FileChanges::Rescan => self.clear(),
            crate::FileChanges::Paths(paths) => {
                let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
                let affected_assets: Vec<WorkspacePath> = inner
                    .reverse_deps
                    .keys()
                    .filter(|asset| changes.affects(asset))
                    .cloned()
                    .collect();
                for asset in affected_assets {
                    inner.invalidate_asset(&asset);
                }
                let affected_docs: Vec<WorkspacePath> = inner
                    .entries
                    .keys()
                    .filter(|doc| changes.affects(doc))
                    .cloned()
                    .collect();
                for doc in affected_docs {
                    inner.remove_markdown(&doc);
                }
                for path in paths {
                    inner.remove_markdown(path);
                    inner.invalidate_asset(path);
                }
            }
        }
    }

    /// Clears every cached file and reverse dependency edge.
    pub fn clear(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.entries.clear();
        inner.reverse_deps.clear();
    }

    /// Looks up a fresh cached result for a disk-only Markdown file.
    ///
    /// Returns `Some((source, diagnostics))` only when both the file's
    /// `(mtime, size, file_id, config, lint)` stamp **and** every recorded
    /// local resource dependency stamp match current disk state.
    pub(crate) fn try_get_fresh(
        &self,
        path: &WorkspacePath,
        stamp: &DiskFileStamp,
        root: &Path,
        asset_probes: &RwLock<HashMap<WorkspacePath, AssetStamp>>,
    ) -> Option<(RecoveryBase, DiagnosticSet)> {
        let candidate = {
            let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            inner
                .entries
                .get(path)
                .filter(|entry| entry.stamp == *stamp)
                .cloned()
        };
        let Some(entry) = candidate else {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            inner.misses = inner.misses.saturating_add(1);
            return None;
        };

        // Verify referenced local assets using the per-scan deduplicated stat cache.
        for (dep, expected_stamp) in &entry.local_deps {
            let current = probe_asset_dedup(root, dep, asset_probes);
            if current != *expected_stamp {
                let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
                inner.invalidate_asset(dep);
                inner.remove_markdown(path);
                inner.misses = inner.misses.saturating_add(1);
                return None;
            }
        }

        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.hits = inner.hits.saturating_add(1);
        Some((entry.source, entry.diagnostics))
    }

    /// Stores freshly computed diagnostics and updates the reverse asset table.
    pub(crate) fn insert(
        &self,
        item: CacheInsertEntry,
        root: &Path,
        asset_probes: &RwLock<HashMap<WorkspacePath, AssetStamp>>,
    ) {
        let stamped_deps: Vec<(WorkspacePath, AssetStamp)> = item
            .local_deps
            .into_iter()
            .map(|dep| {
                let st = probe_asset_dedup(root, &dep, asset_probes);
                (dep, st)
            })
            .collect();
        let entry = CachedDiagnosticEntry {
            stamp: item.stamp,
            source: item.source,
            diagnostics: item.diagnostics,
            local_deps: stamped_deps,
        };
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.insert_markdown(item.path, entry);
    }

    /// Drops cache entries for Markdown files no longer listed in the workspace.
    pub(crate) fn prune_absent(&self, present: &HashSet<WorkspacePath>) {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let absent: Vec<WorkspacePath> = inner
            .entries
            .keys()
            .filter(|path| !present.contains(*path))
            .cloned()
            .collect();
        for path in absent {
            inner.remove_markdown(&path);
        }
    }
}

fn probe_asset_dedup(
    root: &Path,
    target: &WorkspacePath,
    probes: &RwLock<HashMap<WorkspacePath, AssetStamp>>,
) -> AssetStamp {
    if let Some(&hit) = probes
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .get(target)
    {
        return hit;
    }
    let stamp = AssetStamp::probe(root, target);
    probes
        .write()
        .unwrap_or_else(PoisonError::into_inner)
        .entry(target.clone())
        .or_insert(stamp);
    stamp
}
