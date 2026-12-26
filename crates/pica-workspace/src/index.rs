//! Whole-workspace outlines, frontmatter and the relative-link graph.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use pica_buffer::{BufferMetadata, BufferOffset, Revision};
use pica_markdown::{OutlineItem, SyntaxTree, outline};
use serde_json::{Map, Value};

use crate::catalog::{
    CachedIndexPayload, CachedLink, CachedOutlineItem, CatalogEntry, FileStamp, WorkspaceCatalog,
    dialect_bits,
};
use crate::changes::{FileChanges, is_within};
use crate::path::WorkspacePath;
use crate::registry::file_id;
use crate::resources::{Target, TargetPathError, is_local, resolve_target, visit_written_targets};
use crate::sandbox;
use crate::scan::{ScanCancel, ScanProgress};
use crate::session::WorkspaceConfig;
use crate::snapshot::{SnapshotDocument, WorkspaceSnapshot, read_file};
use crate::text_stats::count_rope_stats;
use crate::tree;

/// Whether a local destination currently resolves to an existing target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkStatus {
    /// The sandboxed target exists.
    Valid,
    /// The normalized target is inside the workspace but does not exist.
    Missing,
    /// The destination has invalid encoding or leaves/cannot resolve inside the sandbox.
    Invalid,
}

/// One local inline link, image or reference-definition destination.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceLink {
    /// The document containing the destination.
    pub source: WorkspacePath,
    /// Markdown-unescaped destination, before percent decoding.
    pub destination: String,
    /// Exact destination contents without optional angle-bracket wrappers.
    pub raw: String,
    /// Full CST `Destination` range in `source`.
    pub span: Range<BufferOffset>,
    /// Destination contents range, excluding optional angle brackets.
    pub edit_span: Range<BufferOffset>,
    /// Decoded query/fragment including its leading `?` or `#`.
    pub suffix: String,
    /// Exact source spelling of `suffix`, retaining escapes and entities.
    pub raw_suffix: String,
    /// Lexically normalized target; `None` for malformed/outside paths.
    pub target: Option<WorkspacePath>,
    /// Current target state.
    pub status: LinkStatus,
}

/// The indexed facts of one Markdown document.
#[derive(Clone, Debug)]
pub struct IndexedDocument {
    path: WorkspacePath,
    revision: Option<Revision>,
    outline: Vec<OutlineItem>,
    frontmatter: Option<Map<String, Value>>,
    links: Vec<WorkspaceLink>,
}

impl IndexedDocument {
    /// Workspace-relative path.
    #[must_use]
    pub fn path(&self) -> &WorkspacePath {
        &self.path
    }

    /// Open-document revision, or `None` for a disk-only document.
    #[must_use]
    pub fn revision(&self) -> Option<Revision> {
        self.revision
    }

    /// Headings in document order, from the shared Markdown outline walker.
    #[must_use]
    pub fn outline(&self) -> &[OutlineItem] {
        &self.outline
    }

    /// Parsed closed YAML/TOML frontmatter; absent, open or malformed blocks
    /// produce `None` rather than partial metadata.
    #[must_use]
    pub fn frontmatter(&self) -> Option<&Map<String, Value>> {
        self.frontmatter.as_ref()
    }

    /// Local outgoing destinations in CST traversal order.
    #[must_use]
    pub fn links(&self) -> &[WorkspaceLink] {
        &self.links
    }
}

/// A deterministic snapshot of all visible Markdown documents.
#[derive(Clone, Debug, Default)]
pub struct WorkspaceIndex {
    documents: BTreeMap<WorkspacePath, IndexedDocument>,
    /// Reverse adjacency map (`target -> [(source_path, link_index)]`) for O(1) backlink lookups.
    backlinks_by_target: HashMap<WorkspacePath, Vec<(WorkspacePath, usize)>>,
    /// Files omitted because they could not be read as UTF-8 or escaped the sandbox.
    pub skipped: Vec<WorkspacePath>,
}

const MAX_STATUS_CACHE: usize = 16_384;

type MissResult = (
    WorkspacePath,
    Option<(
        Vec<OutlineItem>,
        Option<Map<String, Value>>,
        Vec<CachedLink>,
        Option<CatalogEntry>,
    )>,
);

impl WorkspaceIndex {
    pub(crate) fn build(snapshot: &WorkspaceSnapshot) -> Self {
        Self::build_cancellable(snapshot, &ScanCancel::new(), |_| {}).unwrap_or_default()
    }

    pub(crate) fn build_cancellable(
        snapshot: &WorkspaceSnapshot,
        cancel: &ScanCancel,
        progress: impl FnMut(ScanProgress),
    ) -> Option<Self> {
        let mut progress = progress;
        let mut index = Self::default();
        if cancel.is_cancelled() {
            return None;
        }
        progress(ScanProgress::Discovering);
        let paths = tree::markdown_files_cancellable(&snapshot.root, &snapshot.config, cancel);
        if cancel.is_cancelled() {
            return None;
        }
        let total = paths.len();
        let catalog = WorkspaceCatalog::open(&snapshot.root);
        let mut seen_paths = HashSet::new();
        let mut seen_ids = HashSet::new();
        let mut live_paths = HashSet::with_capacity(total);
        let mut statuses = HashMap::new();
        let mut misses: Vec<(WorkspacePath, PathBuf, Option<FileStamp>)> = Vec::new();

        for (done, path) in paths.into_iter().enumerate() {
            if cancel.is_cancelled() {
                return None;
            }
            progress(ScanProgress::Files { done, total });
            if cancel.is_cancelled() {
                return None;
            }
            let shown = PathBuf::from(path.as_str());
            let Ok(real) = sandbox::check_real(&snapshot.root, &path, &shown) else {
                index.skipped.push(path);
                continue;
            };
            let Ok(file_metadata) = std::fs::metadata(&real) else {
                index.skipped.push(path);
                continue;
            };
            let identity = file_id(&file_metadata);
            // Canonical paths catch symlinks and inode identities catch hard links.
            if !seen_paths.insert(real.clone()) || identity.is_some_and(|id| !seen_ids.insert(id)) {
                continue;
            }
            if let Some(open) = snapshot.find_open(&real, identity) {
                let doc = SnapshotDocument {
                    id: Some(open.id),
                    path: path.clone(),
                    text: open.text.clone(),
                    metadata: open.metadata,
                    syntax: Some(open.syntax.clone()),
                    revision: Some(open.revision),
                    original_bytes: None,
                };
                let indexed = index_document_with_statuses(snapshot, &doc, cancel, &mut statuses)?;
                live_paths.insert(path.as_str().to_owned());
                index.documents.insert(indexed.path.clone(), indexed);
                continue;
            }
            let stamp = FileStamp::from_metadata(&file_metadata);
            if let Some(st) = stamp
                && let Some(cached) = catalog.get_index(path.as_str(), st, snapshot.config.dialect)
            {
                let indexed =
                    materialize_cached_document(&snapshot.root, &path, cached, &mut statuses);
                live_paths.insert(path.as_str().to_owned());
                index.documents.insert(indexed.path.clone(), indexed);
            } else {
                misses.push((path, real, stamp));
            }
        }
        if cancel.is_cancelled() {
            return None;
        }

        let miss_results = parse_misses(&misses, snapshot.config, cancel)?;
        let mut catalog_updates = Vec::with_capacity(miss_results.len());
        for (path, outcome) in miss_results {
            let Some((outline_items, frontmatter, cached_links, entry)) = outcome else {
                index.skipped.push(path);
                continue;
            };
            let links = resolve_cached_links(&snapshot.root, &path, cached_links, &mut statuses);
            live_paths.insert(path.as_str().to_owned());
            index.documents.insert(
                path.clone(),
                IndexedDocument {
                    path: path.clone(),
                    revision: None,
                    outline: outline_items,
                    frontmatter,
                    links,
                },
            );
            if let Some(entry) = entry {
                catalog_updates.push((path.as_str().to_owned(), entry));
            }
        }
        if cancel.is_cancelled() {
            return None;
        }
        index.skipped.sort();
        progress(ScanProgress::Files { done: total, total });
        index.rebuild_backlinks();
        catalog.upsert_entries(catalog_updates, Some(&live_paths));
        Some(index)
    }

    fn rebuild_backlinks(&mut self) {
        self.backlinks_by_target.clear();
        for (src, doc) in &self.documents {
            for (idx, link) in doc.links.iter().enumerate() {
                if let Some(target) = link.target.as_ref() {
                    self.backlinks_by_target
                        .entry(target.clone())
                        .or_default()
                        .push((src.clone(), idx));
                }
            }
        }
    }

    /// Brings the index up to date with `snapshot` after `changes`, touching
    /// only the changed documents.
    ///
    /// Each changed Markdown path is re-read (or dropped when it is gone,
    /// unlisted or unreadable), a vanished directory drops everything below it,
    /// and links that point at a changed path get their status re-checked.
    /// A rescan request, or a changed path that is a live directory (files may
    /// have moved in without events of their own), rebuilds the whole index.
    /// Files reachable under two names (symbolic or hard links) are indexed
    /// once by a full build but may appear under both after a per-path update;
    /// the next rebuild folds them again.
    pub fn apply_changes(&mut self, snapshot: &WorkspaceSnapshot, changes: &FileChanges) {
        let paths = match changes {
            FileChanges::None => return,
            FileChanges::Rescan => {
                *self = Self::build(snapshot);
                return;
            }
            FileChanges::Paths(paths) => paths,
        };
        if paths
            .iter()
            .any(|path| snapshot.root.join(path.as_str()).is_dir())
        {
            *self = Self::build(snapshot);
            return;
        }
        for changed in paths {
            self.documents.retain(|path, _| !is_within(path, changed));
            self.skipped.retain(|path| !is_within(path, changed));
            if !changed.is_markdown() {
                continue;
            }
            match snapshot.document_at(changed) {
                Some(document) => {
                    let indexed = index_document(snapshot, &document);
                    self.documents.insert(indexed.path.clone(), indexed);
                }
                None if snapshot.root.join(changed.as_str()).is_file() => {
                    self.skipped.push(changed.clone());
                }
                None => {}
            }
        }
        for link in self
            .documents
            .values_mut()
            .flat_map(|document| document.links.iter_mut())
        {
            let Some(target) = link.target.as_ref() else {
                continue;
            };
            if paths.iter().any(|changed| is_within(target, changed)) {
                link.status = target_status(&snapshot.root, target);
            }
        }
        self.rebuild_backlinks();
    }

    /// Looks up one document by its normalized path.
    #[must_use]
    pub fn document(&self, path: &WorkspacePath) -> Option<&IndexedDocument> {
        self.documents.get(path)
    }

    /// Iterates over documents in workspace path order.
    pub fn documents(&self) -> impl Iterator<Item = &IndexedDocument> {
        self.documents.values()
    }

    /// Number of indexed documents.
    #[must_use]
    pub fn len(&self) -> usize {
        self.documents.len()
    }

    /// Whether no documents were indexed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.documents.is_empty()
    }

    /// All links whose normalized target is `path`, including currently
    /// missing targets so a newly created note still has meaningful backlinks.
    #[must_use]
    pub fn backlinks(&self, path: &WorkspacePath) -> Vec<&WorkspaceLink> {
        self.backlinks_by_target
            .get(path)
            .map(|refs| {
                refs.iter()
                    .filter_map(|(src, idx)| self.documents.get(src)?.links.get(*idx))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Every missing, malformed or sandbox-violating local destination.
    pub fn broken_links(&self) -> impl Iterator<Item = &WorkspaceLink> {
        self.documents
            .values()
            .flat_map(|document| document.links.iter())
            .filter(|link| link.status != LinkStatus::Valid)
    }
}

/// Extracts one document without retaining its rope or syntax tree. Rename
/// planning uses the same function while its scanned source is still alive.
pub(crate) fn index_document(
    snapshot: &WorkspaceSnapshot,
    document: &SnapshotDocument,
) -> IndexedDocument {
    index_document_with_cancel(snapshot, document, &ScanCancel::new()).unwrap_or_else(|| {
        IndexedDocument {
            path: document.path.clone(),
            revision: document.revision,
            outline: Vec::new(),
            frontmatter: None,
            links: Vec::new(),
        }
    })
}

pub(crate) fn index_document_with_cancel(
    snapshot: &WorkspaceSnapshot,
    document: &SnapshotDocument,
    cancel: &ScanCancel,
) -> Option<IndexedDocument> {
    let mut statuses = HashMap::new();
    index_document_with_statuses(snapshot, document, cancel, &mut statuses)
}

fn index_document_with_statuses(
    snapshot: &WorkspaceSnapshot,
    document: &SnapshotDocument,
    cancel: &ScanCancel,
    statuses: &mut HashMap<WorkspacePath, LinkStatus>,
) -> Option<IndexedDocument> {
    if cancel.is_cancelled() {
        return None;
    }
    let syntax = document.syntax(snapshot.config);
    let path = document.path.clone();
    let mut links = Vec::new();
    visit_written_targets(&syntax, &document.text, cancel, |target, _, _| {
        if is_local(&target.destination) {
            links.push(index_link(&snapshot.root, &path, target, statuses));
        }
    });
    if cancel.is_cancelled() {
        return None;
    }
    Some(IndexedDocument {
        outline: outline(&syntax, &document.text),
        frontmatter: pica_editor::frontmatter_metadata(&syntax, &document.text),
        path,
        revision: document.revision,
        links,
    })
}

fn parse_misses(
    misses: &[(WorkspacePath, PathBuf, Option<FileStamp>)],
    config: WorkspaceConfig,
    cancel: &ScanCancel,
) -> Option<Vec<MissResult>> {
    if misses.is_empty() {
        return Some(Vec::new());
    }
    if misses.len() <= 4 {
        let mut results = Vec::with_capacity(misses.len());
        for (path, real, stamp) in misses {
            results.push(parse_one_miss(path, real, *stamp, config, cancel)?);
        }
        return Some(results);
    }
    let workers = std::thread::available_parallelism()
        .map_or(4, std::num::NonZeroUsize::get)
        .clamp(1, 8)
        .min(misses.len());
    let next_idx = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(workers);
        for _ in 0..workers {
            let next_idx = &next_idx;
            handles.push(scope.spawn(move || {
                let mut local = Vec::new();
                loop {
                    if cancel.is_cancelled() {
                        return None;
                    }
                    let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                    let Some((path, real, stamp)) = misses.get(idx) else {
                        break;
                    };
                    local.push(parse_one_miss(path, real, *stamp, config, cancel)?);
                }
                Some(local)
            }));
        }
        let mut merged = Vec::with_capacity(misses.len());
        for handle in handles {
            let part = handle.join().ok()??;
            merged.extend(part);
        }
        Some(merged)
    })
}

fn parse_one_miss(
    path: &WorkspacePath,
    real: &Path,
    stamp: Option<FileStamp>,
    config: WorkspaceConfig,
    cancel: &ScanCancel,
) -> Option<MissResult> {
    if cancel.is_cancelled() {
        return None;
    }
    let Some(bytes) = read_file(real, cancel) else {
        if cancel.is_cancelled() {
            return None;
        }
        return Some((path.clone(), None));
    };
    let Ok((text, _metadata)) = BufferMetadata::decode(&bytes) else {
        return Some((path.clone(), None));
    };
    let syntax = SyntaxTree::parse(&text, config.dialect);
    let mut cached_links = Vec::new();
    visit_written_targets(&syntax, &text, cancel, |target, _, _| {
        if is_local(&target.destination) {
            let (normalized, target_invalid) = match resolve_target(path, &target.destination) {
                Ok(p) => (p.map(|p| p.as_str().to_owned()), false),
                Err(TargetPathError::InvalidEncoding | TargetPathError::OutsideWorkspace) => {
                    (None, true)
                }
            };
            cached_links.push(CachedLink {
                suffix: target.suffix().to_owned(),
                raw_suffix: target.raw_suffix,
                destination: target.destination,
                raw: target.raw,
                span: [target.span.start.get(), target.span.end.get()],
                edit_span: [target.edit_span.start.get(), target.edit_span.end.get()],
                target: normalized,
                target_invalid,
            });
        }
    });
    if cancel.is_cancelled() {
        return None;
    }
    let outline_items = outline(&syntax, &text);
    let frontmatter = pica_editor::frontmatter_metadata(&syntax, &text);
    let entry = stamp.map(|stamp| CatalogEntry {
        stamp,
        stats: count_rope_stats(&text),
        index: Some(CachedIndexPayload {
            dialect_bits: dialect_bits(config.dialect),
            outline: outline_items.iter().map(CachedOutlineItem::from).collect(),
            frontmatter: frontmatter.clone(),
            links: cached_links.clone(),
        }),
    });
    Some((
        path.clone(),
        Some((outline_items, frontmatter, cached_links, entry)),
    ))
}

fn materialize_cached_document(
    root: &Path,
    path: &WorkspacePath,
    cached: CachedIndexPayload,
    statuses: &mut HashMap<WorkspacePath, LinkStatus>,
) -> IndexedDocument {
    let links = resolve_cached_links(root, path, cached.links, statuses);
    IndexedDocument {
        path: path.clone(),
        revision: None,
        outline: cached
            .outline
            .into_iter()
            .map(CachedOutlineItem::into_outline_item)
            .collect(),
        frontmatter: cached.frontmatter,
        links,
    }
}

fn resolve_cached_links(
    root: &Path,
    source: &WorkspacePath,
    cached_links: Vec<CachedLink>,
    statuses: &mut HashMap<WorkspacePath, LinkStatus>,
) -> Vec<WorkspaceLink> {
    cached_links
        .into_iter()
        .map(|link| {
            let (target, status) = if link.target_invalid {
                (None, LinkStatus::Invalid)
            } else if let Some(target_str) = link.target {
                let target_path = WorkspacePath::from_normalized(target_str);
                let status = probe_target_status(root, &target_path, statuses);
                (Some(target_path), status)
            } else {
                (None, LinkStatus::Valid)
            };
            WorkspaceLink {
                source: source.clone(),
                destination: link.destination,
                raw: link.raw,
                span: BufferOffset::new(link.span[0])..BufferOffset::new(link.span[1]),
                edit_span: BufferOffset::new(link.edit_span[0])
                    ..BufferOffset::new(link.edit_span[1]),
                suffix: link.suffix,
                raw_suffix: link.raw_suffix,
                target,
                status,
            }
        })
        .collect()
}

fn probe_target_status(
    root: &Path,
    path: &WorkspacePath,
    statuses: &mut HashMap<WorkspacePath, LinkStatus>,
) -> LinkStatus {
    if let Some(status) = statuses.get(path) {
        return *status;
    }
    let status = target_status(root, path);
    if statuses.len() < MAX_STATUS_CACHE && path.as_str().len() <= 512 {
        statuses.insert(path.clone(), status);
    }
    status
}

fn index_link(
    root: &Path,
    source: &WorkspacePath,
    target: Target,
    statuses: &mut HashMap<WorkspacePath, LinkStatus>,
) -> WorkspaceLink {
    let (normalized, status) = match resolve_target(source, &target.destination) {
        Ok(path) => {
            let status = path.as_ref().map_or(LinkStatus::Valid, |path| {
                probe_target_status(root, path, statuses)
            });
            (path, status)
        }
        Err(TargetPathError::InvalidEncoding | TargetPathError::OutsideWorkspace) => {
            (None, LinkStatus::Invalid)
        }
    };
    WorkspaceLink {
        source: source.to_owned(),
        suffix: target.suffix().to_owned(),
        raw_suffix: target.raw_suffix,
        destination: target.destination,
        raw: target.raw,
        span: target.span,
        edit_span: target.edit_span,
        target: normalized,
        status,
    }
}

/// Whether the sandboxed `target` currently exists.
fn target_status(root: &Path, target: &WorkspacePath) -> LinkStatus {
    match sandbox::check_real(root, target, Path::new(target.as_str())) {
        Ok(real) => match std::fs::metadata(real) {
            Ok(_) => LinkStatus::Valid,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => LinkStatus::Missing,
            Err(_) => LinkStatus::Invalid,
        },
        Err(_) => LinkStatus::Invalid,
    }
}
