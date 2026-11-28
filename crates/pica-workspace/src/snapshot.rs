//! Immutable whole-workspace jobs.
//!
//! Capturing a snapshot performs no disk traversal, reads or Markdown parsing.
//! The captured open-document ropes and trees share their immutable storage;
//! everything that touches the disk can then run on a background executor.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use pica_buffer::{BufferMetadata, Revision, Rope};
use pica_markdown::SyntaxTree;

use crate::index::WorkspaceIndex;
use crate::path::WorkspacePath;
use crate::registry::{FileId, file_id};
use crate::sandbox;
use crate::search::{SearchQuery, SearchResults};
use crate::session::{DocumentId, WorkspaceConfig, WorkspaceSession};
use crate::tree;

#[derive(Clone, Debug)]
struct OpenSnapshot {
    id: DocumentId,
    canonical: PathBuf,
    file_id: Option<FileId>,
    text: Rope,
    metadata: BufferMetadata,
    syntax: SyntaxTree,
    revision: Revision,
}

/// One file loaded by a [`WorkspaceSnapshot`] scan.
#[derive(Clone, Debug)]
pub(crate) struct SnapshotDocument {
    pub(crate) id: Option<DocumentId>,
    pub(crate) path: WorkspacePath,
    pub(crate) text: Rope,
    pub(crate) metadata: BufferMetadata,
    pub(crate) syntax: Option<SyntaxTree>,
    pub(crate) revision: Option<Revision>,
    pub(crate) original_bytes: Option<Vec<u8>>,
}

impl SnapshotDocument {
    pub(crate) fn syntax(&self, config: WorkspaceConfig) -> SyntaxTree {
        self.syntax
            .clone()
            .unwrap_or_else(|| SyntaxTree::parse(&self.text, config.dialect))
    }
}

/// A cheap-to-capture, immutable view used by background search and indexing.
#[derive(Clone, Debug)]
pub struct WorkspaceSnapshot {
    pub(crate) root: PathBuf,
    pub(crate) config: WorkspaceConfig,
    open: Vec<OpenSnapshot>,
}

impl WorkspaceSession {
    /// Captures immutable open-document state without traversing or reading the
    /// workspace. The returned value is `Send` and can outlive this borrow.
    #[must_use]
    pub fn snapshot(&self) -> WorkspaceSnapshot {
        WorkspaceSnapshot {
            root: self.root.clone(),
            config: *self.config(),
            open: self
                .registry
                .iter()
                .map(|(id, document)| OpenSnapshot {
                    id,
                    canonical: document.canonical.clone(),
                    file_id: document.file_id,
                    text: document.session.text().clone(),
                    metadata: *document.session.metadata(),
                    syntax: document.session.syntax().clone(),
                    revision: document.session.revision(),
                })
                .collect(),
        }
    }

    /// Builds the whole-workspace outline, metadata and link index. This is a
    /// blocking convenience for headless callers; interactive hosts should call
    /// `self.snapshot().index()` on a background executor instead.
    #[must_use]
    pub fn workspace_index(&self) -> WorkspaceIndex {
        self.snapshot().index()
    }
}

impl WorkspaceSnapshot {
    /// Searches this immutable view. Disk traversal and reads happen here, not
    /// in [`WorkspaceSession::snapshot`].
    ///
    /// # Errors
    ///
    /// Returns [`crate::WorkspaceError::Search`] for an invalid pattern.
    pub fn search(&self, query: &SearchQuery) -> Result<SearchResults, crate::WorkspaceError> {
        crate::search::search_snapshot(self, query)
    }

    /// Builds the whole-workspace outline, metadata and link graph. Unreadable
    /// or non-UTF-8 files are listed in [`WorkspaceIndex::skipped`].
    #[must_use]
    pub fn index(&self) -> WorkspaceIndex {
        WorkspaceIndex::build(self)
    }

    /// Loads one file: from memory when a document for it is open, otherwise
    /// decoded from disk. `None` when it cannot be read as text.
    fn load(
        &self,
        path: WorkspacePath,
        real: &Path,
        identity: Option<FileId>,
    ) -> Option<SnapshotDocument> {
        let open = self.open.iter().find(|document| {
            document.canonical == real
                || identity.is_some_and(|identity| document.file_id == Some(identity))
        });
        if let Some(open) = open {
            return Some(SnapshotDocument {
                id: Some(open.id),
                path,
                text: open.text.clone(),
                metadata: open.metadata,
                syntax: Some(open.syntax.clone()),
                revision: Some(open.revision),
                original_bytes: None,
            });
        }
        let bytes = std::fs::read(real).ok()?;
        let (text, metadata) = BufferMetadata::decode(&bytes).ok()?;
        Some(SnapshotDocument {
            id: None,
            path,
            text,
            metadata,
            syntax: None,
            revision: None,
            original_bytes: Some(bytes),
        })
    }

    /// Loads the one file at `path` the way a scan would, or `None` when the
    /// path is not a listed readable Markdown file inside the sandbox.
    pub(crate) fn document_at(&self, path: &WorkspacePath) -> Option<SnapshotDocument> {
        if !path.is_markdown() || !tree::is_listed(&self.root, &self.config, path).ok()? {
            return None;
        }
        let shown = PathBuf::from(path.as_str());
        let real = sandbox::check_real(&self.root, path, &shown).ok()?;
        let metadata = std::fs::metadata(&real).ok()?;
        self.load(path.clone(), &real, file_id(&metadata))
    }

    /// Visits files in path order until `visit` returns `false`. Open documents
    /// come from memory; disk files are decoded without changing their bytes.
    pub(crate) fn scan(
        &self,
        mut visit: impl FnMut(SnapshotDocument) -> bool,
    ) -> Vec<WorkspacePath> {
        let mut skipped = Vec::new();
        let mut seen_paths = HashSet::new();
        let mut seen_ids = HashSet::new();
        for path in tree::markdown_files(&self.root, &self.config) {
            let shown = PathBuf::from(path.as_str());
            let Ok(real) = sandbox::check_real(&self.root, &path, &shown) else {
                skipped.push(path);
                continue;
            };
            let Ok(file_metadata) = std::fs::metadata(&real) else {
                skipped.push(path);
                continue;
            };
            let identity = file_id(&file_metadata);
            // A canonical path catches symlinks; inode identity also catches
            // hard links whose canonical names differ.
            if !seen_paths.insert(real.clone()) || identity.is_some_and(|id| !seen_ids.insert(id)) {
                continue;
            }
            let Some(document) = self.load(path.clone(), &real, identity) else {
                skipped.push(path);
                continue;
            };
            if !visit(document) {
                break;
            }
        }
        skipped
    }
}
