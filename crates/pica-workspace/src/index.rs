//! Whole-workspace outlines, frontmatter and the relative-link graph.

use std::collections::BTreeMap;
use std::ops::Range;
use std::path::Path;

use pica_buffer::{BufferOffset, Revision};
use pica_markdown::{OutlineItem, outline};
use serde_json::{Map, Value};

use crate::path::WorkspacePath;
use crate::resources::{TargetPathError, collect_targets, resolve_target};
use crate::sandbox;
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
    /// Files omitted because they could not be read as UTF-8 or escaped the sandbox.
    pub skipped: Vec<WorkspacePath>,
}

impl WorkspaceIndex {
    pub(crate) fn build(snapshot: &WorkspaceSnapshot) -> Self {
        let mut index = Self::default();
        index.skipped = snapshot.scan(|document| {
            let indexed = index_document(snapshot, &document);
            index.documents.insert(indexed.path.clone(), indexed);
            true
        });
        index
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
        self.documents
            .values()
            .flat_map(|document| document.links.iter())
            .filter(|link| link.target.as_ref() == Some(path))
            .collect()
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
    let syntax = document.syntax(snapshot.config);
    let path = document.path.clone();
    let mut targets = Vec::new();
    collect_targets(&syntax, &document.text, &mut targets);
    let links = targets
        .into_iter()
        .map(|target| index_link(&snapshot.root, &path, target))
        .collect();
    IndexedDocument {
        outline: outline(&syntax, &document.text),
        frontmatter: pica_editor::frontmatter_metadata(&syntax, &document.text),
        path,
        revision: document.revision,
        links,
    }
}

fn index_link(
    root: &Path,
    source: &WorkspacePath,
    target: crate::resources::Target,
) -> WorkspaceLink {
    let (normalized, status) = match resolve_target(source, &target) {
        Ok(path) => {
            let status =
                path.as_ref().map_or(LinkStatus::Valid, |path| {
                    match sandbox::check_real(root, path, Path::new(path.as_str())) {
                        Ok(real) => match std::fs::metadata(real) {
                            Ok(_) => LinkStatus::Valid,
                            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                                LinkStatus::Missing
                            }
                            Err(_) => LinkStatus::Invalid,
                        },
                        Err(_) => LinkStatus::Invalid,
                    }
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
        raw_suffix: target.raw_suffix.clone(),
        destination: target.destination,
        raw: target.raw,
        span: target.span,
        edit_span: target.edit_span,
        target: normalized,
        status,
    }
}
