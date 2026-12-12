//! Opening a document in stages, so the slow half (reading, decoding and the
//! full parse) can run off the caller's thread.
//!
//! [`WorkspaceSession::begin_open`] answers from the registry or hands out a
//! [`StagedOpen`]; [`StagedOpen::load`] does the heavy work without borrowing
//! the session; [`WorkspaceSession::finish_open`] registers the finished
//! document atomically. Until then no half-built document exists anywhere.

use std::fs::Metadata;
use std::io::Read as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use pica_editor::DocumentSession;
use pica_markdown::DialectFlags;

use crate::disk::{Fingerprint, file_unchanged, open_regular, read_regular};
use crate::error::WorkspaceError;
use crate::path::WorkspacePath;
use crate::registry::{DocumentId, OpenDocument};
use crate::session::{WorkspaceSession, shown};

/// What [`WorkspaceSession::begin_open`] found.
pub enum OpenStart {
    /// The file is already open.
    Ready(DocumentId),
    /// The file must be loaded; see [`StagedOpen::load`].
    Load(StagedOpen),
}

/// A validated request to load one file, detached from the session.
#[derive(Debug)]
pub struct StagedOpen {
    pub(crate) path: WorkspacePath,
    pub(crate) canonical: PathBuf,
    pub(crate) dialect: DialectFlags,
    pub(crate) len: u64,
}

/// A fully read and parsed document waiting to be registered.
pub struct LoadedDocument {
    staged: StagedOpen,
    session: DocumentSession,
    fingerprint: Fingerprint,
}

impl StagedOpen {
    /// The path the document will be addressed by.
    #[must_use]
    pub fn path(&self) -> &WorkspacePath {
        &self.path
    }

    /// The file's size in bytes when the open began.
    #[must_use]
    pub fn byte_len(&self) -> u64 {
        self.len
    }

    /// Reads, decodes and parses the file.
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError::NotFound`], [`WorkspaceError::NotAFile`],
    /// [`WorkspaceError::Decode`] (invalid UTF-8) or [`WorkspaceError::Io`].
    pub fn load(self) -> Result<LoadedDocument, WorkspaceError> {
        let (bytes, metadata) = self.read()?;
        self.parse(&bytes, &metadata)
    }

    /// Like [`StagedOpen::load`], but gives up with `Ok(None)` when
    /// `cancelled` is set before publication. Large reads check between
    /// chunks and a parser already running finishes before it discards the result.
    ///
    /// # Errors
    ///
    /// The same as [`StagedOpen::load`].
    pub fn load_unless_cancelled(
        self,
        cancelled: &AtomicBool,
    ) -> Result<Option<LoadedDocument>, WorkspaceError> {
        if cancelled.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let display = shown(&self.path);
        let (mut file, metadata) = open_regular(&self.canonical, &display)?;
        let mut bytes = Vec::new();
        let mut chunk = [0; 32 * 1024];
        loop {
            if cancelled.load(Ordering::Relaxed) {
                return Ok(None);
            }
            match file.read(&mut chunk) {
                Ok(0) => break,
                Ok(size) => bytes.extend_from_slice(&chunk[..size]),
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Err(error) => return Err(WorkspaceError::from_io(&display, error)),
            }
        }
        if cancelled.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let parsed = self.parse(&bytes, &metadata);
        if cancelled.load(Ordering::Relaxed) {
            return Ok(None);
        }
        parsed.map(Some)
    }

    fn read(&self) -> Result<(Vec<u8>, Metadata), WorkspaceError> {
        read_regular(&self.canonical, &shown(&self.path))
    }

    pub(crate) fn parse(
        self,
        bytes: &[u8],
        metadata: &Metadata,
    ) -> Result<LoadedDocument, WorkspaceError> {
        let session = DocumentSession::from_bytes(bytes, self.dialect).map_err(|source| {
            WorkspaceError::Decode {
                path: shown(&self.path),
                source,
            }
        })?;
        Ok(LoadedDocument {
            fingerprint: Fingerprint::of(bytes, Some(metadata)),
            staged: self,
            session,
        })
    }
}

impl WorkspaceSession {
    /// First stage of opening: the id of the document already open for the
    /// file (however it is spelled), or a [`StagedOpen`] to load it with.
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError::NotFound`], [`WorkspaceError::NotAFile`],
    /// [`WorkspaceError::OutsideWorkspace`] or [`WorkspaceError::Io`].
    pub fn begin_open(&self, path: &WorkspacePath) -> Result<OpenStart, WorkspaceError> {
        let (canonical, file_id) = self.identify(path)?;
        let metadata = std::fs::metadata(&canonical)
            .map_err(|error| WorkspaceError::from_io(shown(path), error))?;
        if !metadata.is_file() {
            return Err(WorkspaceError::NotAFile { path: shown(path) });
        }
        if let Some(open) = self.registry.lookup(&canonical, file_id) {
            return Ok(OpenStart::Ready(open));
        }
        Ok(OpenStart::Load(StagedOpen {
            path: path.clone(),
            canonical,
            dialect: self.config.dialect,
            len: metadata.len(),
        }))
    }

    /// Last stage of opening: registers the loaded document, or returns the
    /// id of one another open of the same file registered in the meantime.
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError::OutsideWorkspace`] when the file's real
    /// location left the workspace while it was loading.
    pub fn finish_open(&mut self, loaded: LoadedDocument) -> Result<DocumentId, WorkspaceError> {
        let LoadedDocument {
            staged,
            session,
            fingerprint,
        } = loaded;
        let (canonical, file_id) = self.identify(&staged.path)?;
        if let Some(open) = self.registry.lookup(&canonical, file_id) {
            return Ok(open);
        }
        if !file_unchanged(&fingerprint, &canonical, &shown(&staged.path))? {
            return Err(WorkspaceError::DiskChanged {
                path: shown(&staged.path),
            });
        }
        Ok(self.registry.insert(OpenDocument {
            path: staged.path,
            canonical,
            file_id,
            session,
            fingerprint,
            saving: false,
            queued_save: None,
        }))
    }
}
