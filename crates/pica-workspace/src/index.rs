//! Whole-workspace outlines, frontmatter and the relative-link graph.

use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use std::path::Path;

use pica_buffer::{BufferOffset, Revision};
use pica_markdown::{OutlineItem, outline};
use serde_json::{Map, Value};

use crate::changes::{FileChanges, is_within};
use crate::path::WorkspacePath;
use crate::resources::{Target, TargetPathError, is_local, resolve_target, visit_written_targets};
use crate::sandbox;
use crate::scan::{ScanCancel, ScanProgress};
use crate::snapshot::{SnapshotDocument, WorkspaceSnapshot};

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

impl WorkspaceIndex {
    pub(crate) fn build(snapshot: &WorkspaceSnapshot) -> Self {
        Self::build_cancellable(snapshot, &ScanCancel::new(), |_| {}).unwrap_or_default()
    }

    pub(crate) fn build_cancellable(
        snapshot: &WorkspaceSnapshot,
        cancel: &ScanCancel,
        progress: impl FnMut(ScanProgress),
    ) -> Option<Self> {
        let mut index = Self::default();
        index.skipped = snapshot.scan_with_progress(cancel, progress, |document| {
            let Some(indexed) = index_document_with_cancel(snapshot, &document, cancel) else {
                return false;
            };
            index.documents.insert(indexed.path.clone(), indexed);
            true
        });
        if cancel.is_cancelled() {
            return None;
        }
        index.rebuild_backlinks();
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
    if cancel.is_cancelled() {
        return None;
    }
    let syntax = document.syntax(snapshot.config);
    let path = document.path.clone();
    let mut links = Vec::new();
    let mut statuses = HashMap::new();
    visit_written_targets(&syntax, &document.text, cancel, |target, _, _| {
        if is_local(&target.destination) {
            links.push(index_link(&snapshot.root, &path, target, &mut statuses));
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

fn index_link(
    root: &Path,
    source: &WorkspacePath,
    target: Target,
    statuses: &mut HashMap<WorkspacePath, LinkStatus>,
) -> WorkspaceLink {
    let (normalized, status) = match resolve_target(source, &target.destination) {
        Ok(path) => {
            let status = path.as_ref().map_or(LinkStatus::Valid, |path| {
                if let Some(status) = statuses.get(path) {
                    return *status;
                }
                let status = target_status(root, path);
                if statuses.len() < 512 && path.as_str().len() <= 512 {
                    statuses.insert(path.clone(), status);
                }
                status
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
