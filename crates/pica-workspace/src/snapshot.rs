//! Immutable whole-workspace jobs.
//!
//! Capturing a snapshot performs no disk traversal, reads or Markdown parsing.
//! The captured open-document ropes and trees share their immutable storage;
//! everything that touches the disk can then run on a background executor.

use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};

use pica_buffer::{BufferMetadata, Revision, Rope};
use pica_markdown::SyntaxTree;

use crate::index::WorkspaceIndex;
use crate::path::WorkspacePath;
use crate::registry::{FileId, file_id};
use crate::sandbox;
use crate::scan::{ScanCancel, ScanProgress};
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

    /// Builds the index on a worker, returning `None` when stopped. A partial
    /// result is never returned as the new index.
    #[must_use]
    pub fn index_cancellable(
        &self,
        cancel: &ScanCancel,
        progress: impl FnMut(ScanProgress),
    ) -> Option<WorkspaceIndex> {
        WorkspaceIndex::build_cancellable(self, cancel, progress)
    }

    /// Loads one file: from memory when a document for it is open, otherwise
    /// decoded from disk. `None` when it cannot be read as text.
    fn load(
        &self,
        path: WorkspacePath,
        real: &Path,
        identity: Option<FileId>,
        cancel: &ScanCancel,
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
        let bytes = read_file(real, cancel)?;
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
        self.document_at_cancellable(path, &ScanCancel::new())
    }

    pub(crate) fn document_at_cancellable(
        &self,
        path: &WorkspacePath,
        cancel: &ScanCancel,
    ) -> Option<SnapshotDocument> {
        if cancel.is_cancelled()
            || !path.is_markdown()
            || !tree::is_listed(&self.root, &self.config, path).ok()?
        {
            return None;
        }
        let shown = PathBuf::from(path.as_str());
        let real = sandbox::check_real(&self.root, path, &shown).ok()?;
        let metadata = std::fs::metadata(&real).ok()?;
        self.load(path.clone(), &real, file_id(&metadata), cancel)
    }

    pub(crate) fn scan_with_progress(
        &self,
        cancel: &ScanCancel,
        mut progress: impl FnMut(ScanProgress),
        mut visit: impl FnMut(SnapshotDocument) -> bool,
    ) -> Vec<WorkspacePath> {
        let mut skipped = Vec::new();
        let mut seen_paths = HashSet::new();
        let mut seen_ids = HashSet::new();
        if cancel.is_cancelled() {
            return skipped;
        }
        progress(ScanProgress::Discovering);
        let paths = tree::markdown_files_cancellable(&self.root, &self.config, cancel);
        let total = paths.len();
        let complete = paths.into_iter().enumerate().all(|(done, path)| {
            if cancel.is_cancelled() {
                return false;
            }
            progress(ScanProgress::Files { done, total });
            if cancel.is_cancelled() {
                return false;
            }
            let shown = PathBuf::from(path.as_str());
            let Ok(real) = sandbox::check_real(&self.root, &path, &shown) else {
                skipped.push(path);
                return true;
            };
            let Ok(file_metadata) = std::fs::metadata(&real) else {
                skipped.push(path);
                return true;
            };
            let identity = file_id(&file_metadata);
            // Canonical paths catch symlinks and inode identities catch hard links.
            if !seen_paths.insert(real.clone()) || identity.is_some_and(|id| !seen_ids.insert(id)) {
                return true;
            }
            let document = self.load(path.clone(), &real, identity, cancel);
            if cancel.is_cancelled() {
                return false;
            }
            if let Some(document) = document {
                visit(document)
            } else {
                skipped.push(path);
                true
            }
        });
        if complete && !cancel.is_cancelled() {
            progress(ScanProgress::Files { done: total, total });
        }
        skipped
    }
}

fn read_file(path: &Path, cancel: &ScanCancel) -> Option<Vec<u8>> {
    let mut input = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    // Keep one bounded buffer on the worker stack, and poll between reads.
    let mut chunk = [0; 32 * 1024];
    while !cancel.is_cancelled() {
        let size = match input.read(&mut chunk) {
            Ok(0) => return Some(bytes),
            Ok(size) => size,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return None,
        };
        bytes.extend_from_slice(&chunk[..size]);
    }
    None
}
