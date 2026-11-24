//! The workspace session: sandboxed paths, the document registry, the file
//! tree and file operations over one root folder.

use std::path::{Path, PathBuf};

use pica_editor::DocumentSession;
use pica_markdown::DialectFlags;

use crate::atomic::write_atomic;
use crate::error::WorkspaceError;
use crate::path::WorkspacePath;
pub use crate::registry::DocumentId;
use crate::registry::{FileId, OpenDocument, Registry, file_id};
use crate::{sandbox, tree};

/// How a workspace presents and parses its files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkspaceConfig {
    /// List dot-files and dot-directories (`.git` is always hidden).
    pub show_hidden: bool,
    /// Hide entries matched by `.gitignore` files and `.git/info/exclude`.
    pub respect_gitignore: bool,
    /// Markdown dialect used to parse opened documents.
    pub dialect: DialectFlags,
}

impl Default for WorkspaceConfig {
    fn default() -> Self {
        Self {
            show_hidden: false,
            respect_gitignore: true,
            dialect: DialectFlags::pica(),
        }
    }
}

/// What a file tree entry is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    /// A directory.
    Directory,
    /// A `.md` or `.markdown` file.
    Markdown,
    /// Any other file.
    Other,
}

/// One entry of a directory listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeEntry {
    /// The entry's path in the workspace.
    pub path: WorkspacePath,
    /// The file name.
    pub name: String,
    /// What it is.
    pub kind: EntryKind,
}

/// A folder workspace: a sandboxed root, its open documents and file operations.
pub struct WorkspaceSession {
    pub(crate) root: PathBuf,
    config: WorkspaceConfig,
    pub(crate) registry: Registry,
}

/// A workspace path as a display path for error values.
pub(crate) fn shown(path: &WorkspacePath) -> PathBuf {
    PathBuf::from(path.as_str())
}

impl WorkspaceSession {
    /// Opens the workspace at `root`, which must be an existing directory. The
    /// root is canonicalised once.
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError::NotFound`], [`WorkspaceError::NotAFile`] (not
    /// a directory) or [`WorkspaceError::Io`].
    pub fn open(root: &Path, config: WorkspaceConfig) -> Result<Self, WorkspaceError> {
        let canonical =
            std::fs::canonicalize(root).map_err(|error| WorkspaceError::from_io(root, error))?;
        if !canonical.is_dir() {
            return Err(WorkspaceError::NotAFile { path: canonical });
        }
        Ok(Self {
            root: canonical,
            config,
            registry: Registry::default(),
        })
    }

    /// The canonical absolute root.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The configuration.
    #[must_use]
    pub fn config(&self) -> &WorkspaceConfig {
        &self.config
    }

    /// The sandbox gate. Accepts a workspace-relative path, or an absolute path
    /// inside the root. The target need not exist; its deepest existing
    /// ancestor is canonicalised instead.
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError::OutsideWorkspace`] for paths whose real
    /// location is outside the root (including through symlinks) and
    /// [`WorkspaceError::InvalidPath`] for empty paths, NUL bytes, `..` after a
    /// normal component, or unresolvable symlinks.
    pub fn resolve(&self, path: &str) -> Result<WorkspacePath, WorkspaceError> {
        sandbox::resolve(&self.root, path)
    }

    /// The lexical absolute filesystem path of `path`: root joined with its
    /// components. This is pure and **not** a sandbox check; operations use
    /// [`WorkspaceSession::checked_real`] instead.
    #[must_use]
    pub fn absolute(&self, path: &WorkspacePath) -> PathBuf {
        path.components()
            .fold(self.root.clone(), |absolute, part| absolute.join(part))
    }

    /// Lists the immediate children of `dir` (`None` for the root): directories
    /// first, then files, each sorted case-insensitively.
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError::NotFound`] or [`WorkspaceError::NotAFile`] when
    /// `dir` is missing or not a directory.
    pub fn list_dir(&self, dir: Option<&WorkspacePath>) -> Result<Vec<TreeEntry>, WorkspaceError> {
        let real = match dir {
            None => self.root.clone(),
            Some(dir) => {
                let (real, _) = self.identify(dir)?;
                if !real.is_dir() {
                    return Err(WorkspaceError::NotAFile { path: shown(dir) });
                }
                real
            }
        };
        Ok(tree::list_dir(&self.root, &self.config, dir, &real))
    }

    /// Every Markdown file in the workspace, sorted by path.
    ///
    /// # Errors
    ///
    /// Currently infallible: unreadable directories are skipped.
    pub fn markdown_files(&self) -> Result<Vec<WorkspacePath>, WorkspaceError> {
        Ok(tree::markdown_files(&self.root, &self.config))
    }

    /// Re-validates `path` against the file system right now and returns the
    /// real path to operate on (the use-time sandbox check).
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError::OutsideWorkspace`] when the path's real
    /// location left the root since it was resolved.
    pub(crate) fn checked_real(&self, path: &WorkspacePath) -> Result<PathBuf, WorkspaceError> {
        sandbox::check_real(&self.root, path, &shown(path))
    }

    /// Like [`WorkspaceSession::checked_real`] but the final component is not
    /// followed: the directory entry itself.
    pub(crate) fn checked_entry(&self, path: &WorkspacePath) -> Result<PathBuf, WorkspaceError> {
        sandbox::check_entry(&self.root, path, &shown(path))
    }

    /// Canonical real path and file identity of an existing entry, verified to
    /// lie inside the root.
    fn identify(&self, path: &WorkspacePath) -> Result<(PathBuf, Option<FileId>), WorkspaceError> {
        let canonical = self.checked_real(path)?;
        let metadata = std::fs::metadata(&canonical)
            .map_err(|error| WorkspaceError::from_io(shown(path), error))?;
        Ok((canonical, file_id(&metadata)))
    }

    /// Opens the file, or returns the id of the document already open for the
    /// same file however it is spelled (symlink, hard link, letter case).
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError::NotFound`], [`WorkspaceError::NotAFile`],
    /// [`WorkspaceError::Decode`] (invalid UTF-8) or [`WorkspaceError::Io`].
    pub fn open_document(&mut self, path: &WorkspacePath) -> Result<DocumentId, WorkspaceError> {
        let (canonical, id) = self.identify(path)?;
        if !canonical.is_file() {
            return Err(WorkspaceError::NotAFile { path: shown(path) });
        }
        if let Some(open) = self.registry.lookup(&canonical, id) {
            return Ok(open);
        }
        let bytes = std::fs::read(&canonical)
            .map_err(|error| WorkspaceError::from_io(shown(path), error))?;
        let session =
            DocumentSession::from_bytes(&bytes, self.config.dialect).map_err(|source| {
                WorkspaceError::Decode {
                    path: shown(path),
                    source,
                }
            })?;
        Ok(self.registry.insert(OpenDocument {
            path: path.clone(),
            canonical,
            file_id: id,
            session,
        }))
    }

    /// The id of the document open for the file at `path`, if any.
    #[must_use]
    pub fn find_open(&self, path: &WorkspacePath) -> Option<DocumentId> {
        let (canonical, id) = self.identify(path).ok()?;
        self.registry.lookup(&canonical, id)
    }

    /// An open document.
    #[must_use]
    pub fn document(&self, id: DocumentId) -> Option<&DocumentSession> {
        self.registry.get(id).map(|open| &open.session)
    }

    /// An open document, mutably.
    #[must_use]
    pub fn document_mut(&mut self, id: DocumentId) -> Option<&mut DocumentSession> {
        self.registry.get_mut(id).map(|open| &mut open.session)
    }

    /// The path an open document is addressed by.
    #[must_use]
    pub fn document_path(&self, id: DocumentId) -> Option<&WorkspacePath> {
        self.registry.get(id).map(|open| &open.path)
    }

    /// All open documents in open order.
    pub fn open_documents(&self) -> impl Iterator<Item = (DocumentId, &WorkspacePath)> + '_ {
        self.registry.iter().map(|(id, open)| (id, &open.path))
    }

    /// Closes a document, discarding unsaved edits, and returns its session.
    pub fn close_document(&mut self, id: DocumentId) -> Option<DocumentSession> {
        self.registry.remove(id).map(|open| open.session)
    }

    /// Atomically writes the document's exact bytes and marks it saved. On
    /// failure the file on disk is unchanged and the document stays dirty.
    ///
    /// The save replaces the directory entry with a new file, so other hard
    /// links to the old file keep the old content.
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError::UnknownDocument`],
    /// [`WorkspaceError::OutsideWorkspace`] (the file or its directory was
    /// replaced by a link leaving the workspace), [`WorkspaceError::ReadOnly`]
    /// or [`WorkspaceError::Io`].
    pub fn save_document(&mut self, id: DocumentId) -> Result<(), WorkspaceError> {
        let open = self
            .registry
            .get(id)
            .ok_or(WorkspaceError::UnknownDocument(id))?;
        let bytes = open.session.to_bytes();
        let target = sandbox::save_target(&self.root, &open.canonical)?;
        write_atomic(&target, &bytes)?;
        // The atomic replace gave the file a new inode.
        let identity = std::fs::metadata(&target)
            .ok()
            .and_then(|meta| file_id(&meta));
        self.registry.refresh_file_id(id, identity);
        if let Some(open) = self.registry.get_mut(id) {
            open.session.mark_saved();
        }
        Ok(())
    }
}
