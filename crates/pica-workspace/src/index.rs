//! Whole-workspace outlines, frontmatter and the relative-link graph.

use std::collections::BTreeMap;
use std::ops::Range;
use std::path::Path;

use pica_buffer::{BufferOffset, Revision, TextSource};
use pica_markdown::cst::{child_of_kind, text_without_prefixes};
use pica_markdown::{OutlineItem, SyntaxKind, outline};
use serde_json::{Map, Value};
use yaml_rust2::{Yaml, YamlLoader};

use crate::path::WorkspacePath;
use crate::resources::{TargetPathError, collect_targets, resolve_target};
use crate::sandbox;
use crate::snapshot::{SnapshotDocument, WorkspaceSnapshot};

/// Matches export's nesting guard for metadata values.
const MAX_DEPTH: usize = 64;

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
        frontmatter: frontmatter(&syntax, &document.text),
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

fn frontmatter(
    tree: &pica_markdown::SyntaxTree,
    source: &(impl TextSource + ?Sized),
) -> Option<Map<String, Value>> {
    let block = tree
        .root()
        .child_nodes()
        .find(|node| node.kind() == SyntaxKind::Frontmatter)?;
    child_of_kind(&block, SyntaxKind::CloseFence)?;
    let body = child_of_kind(&block, SyntaxKind::FrontmatterBody)
        .map(|body| text_without_prefixes(source, &body))
        .unwrap_or_default();
    let toml = child_of_kind(&block, SyntaxKind::OpenFence)
        .is_some_and(|fence| text_without_prefixes(source, &fence).starts_with('+'));
    if toml {
        from_toml(&body)
    } else {
        from_yaml(&body)
    }
}

fn from_yaml(body: &str) -> Option<Map<String, Value>> {
    let documents = YamlLoader::load_from_str(body).ok()?;
    match documents.first() {
        None | Some(Yaml::Null) => Some(Map::new()),
        Some(Yaml::Hash(hash)) => Some(yaml_map(hash, 0)),
        Some(_) => None,
    }
}

fn yaml_key(key: &Yaml) -> Option<String> {
    match key {
        Yaml::String(text) | Yaml::Real(text) => Some(text.clone()),
        Yaml::Integer(number) => Some(number.to_string()),
        Yaml::Boolean(flag) => Some(flag.to_string()),
        _ => None,
    }
}

fn yaml_map(hash: &yaml_rust2::yaml::Hash, depth: usize) -> Map<String, Value> {
    hash.iter()
        .filter_map(|(key, value)| Some((yaml_key(key)?, yaml_value(value, depth + 1))))
        .collect()
}

fn yaml_value(value: &Yaml, depth: usize) -> Value {
    if depth > MAX_DEPTH {
        return Value::String(String::new());
    }
    match value {
        Yaml::String(text) | Yaml::Real(text) => Value::String(text.clone()),
        Yaml::Integer(number) => Value::String(number.to_string()),
        Yaml::Boolean(flag) => Value::Bool(*flag),
        Yaml::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| yaml_value(item, depth + 1))
                .collect(),
        ),
        Yaml::Hash(hash) => Value::Object(yaml_map(hash, depth)),
        Yaml::Null | Yaml::Alias(_) | Yaml::BadValue => Value::String(String::new()),
    }
}

fn from_toml(body: &str) -> Option<Map<String, Value>> {
    let table: toml::Table = body.parse().ok()?;
    Some(toml_map(&table, 0))
}

fn toml_map(table: &toml::Table, depth: usize) -> Map<String, Value> {
    table
        .iter()
        .map(|(key, value)| (key.clone(), toml_value(value, depth + 1)))
        .collect()
}

fn toml_value(value: &toml::Value, depth: usize) -> Value {
    if depth > MAX_DEPTH {
        return Value::String(String::new());
    }
    match value {
        toml::Value::String(text) => Value::String(text.clone()),
        toml::Value::Integer(number) => Value::String(number.to_string()),
        toml::Value::Float(number) => Value::String(number.to_string()),
        toml::Value::Datetime(date) => Value::String(date.to_string()),
        toml::Value::Boolean(flag) => Value::Bool(*flag),
        toml::Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| toml_value(item, depth + 1))
                .collect(),
        ),
        toml::Value::Table(table) => Value::Object(toml_map(table, depth)),
    }
}
