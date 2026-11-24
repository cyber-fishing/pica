//! Fingerprints of the bytes a document was loaded from or saved as, and the
//! reconciliation of open documents with changes made on disk by others.

use std::collections::hash_map::DefaultHasher;
use std::fs::{File, Metadata};
use std::hash::Hasher;
use std::io::Read;
use std::path::Path;
use std::time::SystemTime;

use crate::atomic::write_atomic;
use crate::error::WorkspaceError;
use crate::registry::{DocumentId, FileId, OpenDocument, file_id};
use crate::sandbox;
use crate::session::{WorkspaceSession, shown};

/// What the file looked like when the document last matched it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Fingerprint {
    len: u64,
    modified: Option<SystemTime>,
    hash: u64,
}

impl Fingerprint {
    /// The fingerprint of `bytes` stored in a file with `metadata`.
    pub(crate) fn of(bytes: &[u8], metadata: Option<&Metadata>) -> Self {
        let mut hasher = DefaultHasher::new();
        hasher.write(bytes);
        Self {
            len: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
            modified: metadata.and_then(|metadata| metadata.modified().ok()),
            hash: hasher.finish(),
        }
    }

    /// Whether length and modification time alone say the file is unchanged.
    /// Without a modification time nothing can be said.
    fn matches_stat(&self, metadata: &Metadata) -> bool {
        self.modified.is_some()
            && self.len == metadata.len()
            && self.modified == metadata.modified().ok()
    }

    /// Whether the content is the same, whatever the modification time.
    fn same_content(&self, other: &Self) -> bool {
        self.len == other.len && self.hash == other.hash
    }
}

/// Reads `path` and the metadata of the very file that was read.
pub(crate) fn read_with_metadata(path: &Path) -> std::io::Result<(Vec<u8>, Metadata)> {
    let mut file = File::open(path)?;
    let metadata = file.metadata()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok((bytes, metadata))
}

/// How an open document relates to its file on disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiskState {
    /// The file still holds the bytes the document was loaded from or last
    /// saved as.
    Unchanged,
    /// The file changed and the document had no unsaved edits and no panes, so
    /// it was replaced by a fresh session: the new document has a new id and
    /// the old id is gone.
    Reloaded(DocumentId),
    /// The file changed while the document has unsaved edits or attached
    /// panes. Nothing was changed.
    Diverged,
}

/// The result of comparing a document's file with its fingerprint.
enum Probe {
    Same,
    Changed {
        bytes: Vec<u8>,
        fingerprint: Fingerprint,
        identity: Option<FileId>,
    },
}

impl WorkspaceSession {
    /// Compares the file of document `id` with what the document was loaded
    /// from or last saved as, and reloads the document when it is safe to.
    ///
    /// The file is statted first; an identical length and modification time
    /// mean [`DiskState::Unchanged`] without reading. Otherwise the file is
    /// read and hashed: the same content only refreshes the fingerprint. A
    /// changed file replaces a clean document without panes by a freshly
    /// loaded session (new [`DocumentId`]); any other document is left alone
    /// and reported as [`DiskState::Diverged`].
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError::UnknownDocument`], [`WorkspaceError::NotFound`]
    /// (the file is gone), [`WorkspaceError::OutsideWorkspace`],
    /// [`WorkspaceError::Decode`] (the new content is not UTF-8) or
    /// [`WorkspaceError::Io`].
    pub fn reconcile_with_disk(&mut self, id: DocumentId) -> Result<DiskState, WorkspaceError> {
        let Probe::Changed {
            bytes,
            fingerprint,
            identity,
        } = self.probe(id)?
        else {
            return Ok(DiskState::Unchanged);
        };
        let open = self
            .registry
            .get(id)
            .ok_or(WorkspaceError::UnknownDocument(id))?;
        if open.session.is_dirty() || open.session.pane_ids().next().is_some() {
            return Ok(DiskState::Diverged);
        }
        let session = pica_editor::DocumentSession::from_bytes(&bytes, self.config().dialect)
            .map_err(|source| WorkspaceError::Decode {
                path: shown(&open.path),
                source,
            })?;
        let (path, canonical) = (open.path.clone(), open.canonical.clone());
        self.registry.remove(id);
        Ok(DiskState::Reloaded(self.registry.insert(OpenDocument {
            path,
            canonical,
            file_id: identity,
            session,
            fingerprint,
        })))
    }

    /// Atomically writes the document's exact bytes and marks it saved. On
    /// failure the file on disk is unchanged and the document stays dirty.
    ///
    /// The save first compares the file with what the document was loaded from
    /// or last saved as and refuses when someone else changed or removed it.
    /// It replaces the directory entry with a new file, so other hard links to
    /// the old file keep the old content.
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError::UnknownDocument`],
    /// [`WorkspaceError::DiskChanged`] (the file differs from the fingerprint
    /// or is gone), [`WorkspaceError::OutsideWorkspace`] (the file or its
    /// directory was replaced by a link leaving the workspace),
    /// [`WorkspaceError::ReadOnly`] or [`WorkspaceError::Io`].
    pub fn save_document(&mut self, id: DocumentId) -> Result<(), WorkspaceError> {
        match self.probe(id) {
            Ok(Probe::Same) => {}
            Ok(Probe::Changed { .. }) | Err(WorkspaceError::NotFound { .. }) => {
                let open = self
                    .registry
                    .get(id)
                    .ok_or(WorkspaceError::UnknownDocument(id))?;
                return Err(WorkspaceError::DiskChanged {
                    path: shown(&open.path),
                });
            }
            Err(error) => return Err(error),
        }
        let open = self
            .registry
            .get(id)
            .ok_or(WorkspaceError::UnknownDocument(id))?;
        let bytes = open.session.to_bytes();
        let target = sandbox::save_target(&self.root, &open.canonical)?;
        write_atomic(&target, &bytes)?;
        // The atomic replace gave the file a new inode and modification time.
        let metadata = std::fs::metadata(&target).ok();
        let identity = metadata.as_ref().and_then(file_id);
        self.registry.refresh_file_id(id, identity);
        if let Some(open) = self.registry.get_mut(id) {
            open.fingerprint = Fingerprint::of(&bytes, metadata.as_ref());
            open.session.mark_saved();
        }
        Ok(())
    }

    /// Compares the file of document `id` with its fingerprint.
    fn probe(&mut self, id: DocumentId) -> Result<Probe, WorkspaceError> {
        let open = self
            .registry
            .get(id)
            .ok_or(WorkspaceError::UnknownDocument(id))?;
        let target = sandbox::save_target(&self.root, &open.canonical)?;
        let io = |error| WorkspaceError::from_io(shown(&open.path), error);
        let metadata = std::fs::metadata(&target).map_err(io)?;
        if open.fingerprint.matches_stat(&metadata) {
            return Ok(Probe::Same);
        }
        let (bytes, metadata) = read_with_metadata(&target).map_err(io)?;
        let fingerprint = Fingerprint::of(&bytes, Some(&metadata));
        if open.fingerprint.same_content(&fingerprint) {
            if let Some(open) = self.registry.get_mut(id) {
                open.fingerprint = fingerprint;
            }
            return Ok(Probe::Same);
        }
        Ok(Probe::Changed {
            bytes,
            fingerprint,
            identity: file_id(&metadata),
        })
    }
}
