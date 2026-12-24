//! Fingerprints of the bytes a document was loaded from or saved as, and the
//! reconciliation of open documents with changes made on disk by others.

use std::collections::hash_map::DefaultHasher;
use std::fs::{File, Metadata};
use std::hash::Hasher;
use std::io::Read;
use std::path::Path;
use std::time::SystemTime;

use pica_buffer::BufferMetadata;

use crate::atomic::write_atomic;
use crate::error::WorkspaceError;
use crate::recovery::RecoveryBase;
use crate::registry::{DocumentId, FileId, file_id};
use crate::sandbox;
use crate::session::{WorkspaceSession, shown};

/// What the file looked like when the document last matched it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Fingerprint {
    len: u64,
    modified: Option<SystemTime>,
    hash: u64,
    recovery_checksum: u64,
}

impl Fingerprint {
    /// The fingerprint of `bytes` stored in a file with `metadata`.
    pub(crate) fn of(bytes: &[u8], metadata: Option<&Metadata>) -> Self {
        Self::of_chunks([bytes], metadata)
    }

    pub(crate) fn of_chunks<'a>(
        chunks: impl IntoIterator<Item = &'a [u8]>,
        metadata: Option<&Metadata>,
    ) -> Self {
        let mut hasher = DefaultHasher::new();
        let mut base = RecoveryBase::of(&[], None);
        for chunk in chunks {
            hasher.write(chunk);
            base.len = base.len.saturating_add(chunk.len() as u64);
            base.checksum = crate::recovery::fnv64_with(base.checksum, chunk);
        }
        Self {
            len: base.len,
            modified: metadata.and_then(|metadata| metadata.modified().ok()),
            hash: hasher.finish(),
            recovery_checksum: base.checksum,
        }
    }

    /// A serializable recovery fingerprint of this last-saved disk state.
    pub(crate) fn recovery_base(self) -> RecoveryBase {
        RecoveryBase {
            len: self.len,
            checksum: self.recovery_checksum,
            modified_ms: self
                .modified
                .and_then(|modified| modified.duration_since(SystemTime::UNIX_EPOCH).ok())
                .and_then(|duration| u64::try_from(duration.as_millis()).ok()),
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

/// Reads the regular file at `path` and returns the metadata of the very file
/// that was read. `shown` is only used in error values.
///
/// Anything but a regular file (a directory, FIFO, socket or device) is
/// refused as [`WorkspaceError::NotAFile`]: once before opening, so a FIFO
/// swapped in cannot block the read, and again on the opened handle, in case
/// the entry was swapped in between.
pub(crate) fn read_regular(
    path: &Path,
    shown: &Path,
) -> Result<(Vec<u8>, Metadata), WorkspaceError> {
    let (mut file, metadata) = open_regular(path, shown)?;
    let io = |error| WorkspaceError::from_io(shown, error);
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).map_err(io)?;
    Ok((bytes, metadata))
}

/// Opens a regular file and verifies the metadata on the opened handle.
pub(crate) fn open_regular(path: &Path, shown: &Path) -> Result<(File, Metadata), WorkspaceError> {
    let io = |error: std::io::Error| WorkspaceError::from_io(shown, error);
    let not_a_file = || WorkspaceError::NotAFile {
        path: shown.to_path_buf(),
    };
    if !std::fs::metadata(path).map_err(io)?.is_file() {
        return Err(not_a_file());
    }
    let file = File::open(path).map_err(io)?;
    let metadata = file.metadata().map_err(io)?;
    if !metadata.is_file() {
        return Err(not_a_file());
    }
    Ok((file, metadata))
}

/// Whether the regular file at `target` still holds what `expected` describes:
/// the same length and modification time, or else the same content. A file
/// that is gone counts as changed. Reads only; no fingerprint is refreshed.
pub(crate) fn file_unchanged(
    expected: &Fingerprint,
    target: &Path,
    shown: &Path,
) -> Result<bool, WorkspaceError> {
    let metadata = match std::fs::metadata(target) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(WorkspaceError::from_io(shown, error)),
    };
    if metadata.is_file() && expected.matches_stat(&metadata) {
        return Ok(true);
    }
    let (bytes, metadata) = read_regular(target, shown)?;
    Ok(expected.same_content(&Fingerprint::of(&bytes, Some(&metadata))))
}

/// How an open document relates to its file on disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiskState {
    /// The file still holds the bytes the document was loaded from or last
    /// saved as.
    Unchanged,
    /// The file changed and the clean document was reloaded through one
    /// transaction. The same document id, session, panes and undo history stay
    /// attached; the returned id is the id that was passed in.
    Reloaded(DocumentId),
    /// The file changed while the document has unsaved edits. Nothing was
    /// changed, regardless of whether any panes are attached.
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
    /// Whether the file's length or modification time differs from the version
    /// an open document last matched. Generic source resources use this cheap
    /// gate before an asynchronous content classification; a false result has
    /// the same same-length/same-mtime limitation as ordinary reconciliation.
    ///
    /// # Errors
    ///
    /// Returns an unknown-document, sandbox or metadata error.
    pub fn document_stat_changed(&self, id: DocumentId) -> Result<bool, WorkspaceError> {
        let open = self
            .registry
            .get(id)
            .ok_or(WorkspaceError::UnknownDocument(id))?;
        let target = sandbox::save_target(&self.root, &open.canonical)?;
        let metadata = std::fs::metadata(&target)
            .map_err(|error| WorkspaceError::from_io(shown(&open.path), error))?;
        Ok(!metadata.is_file() || !open.fingerprint.matches_stat(&metadata))
    }

    /// Compares the file of document `id` with what the document was loaded
    /// from or last saved as, and reloads the document when it is safe to.
    ///
    /// The file is statted first; an identical length and modification time
    /// mean [`DiskState::Unchanged`] without reading. Otherwise the file is
    /// read and hashed: the same content only refreshes the fingerprint. A
    /// changed file reloads a clean document through one full-range
    /// transaction, preserving its id, panes and undo history; a dirty
    /// document is left alone and reported as [`DiskState::Diverged`]. While a
    /// save is in flight (`is_saving(id)`), reconciliation defers to that
    /// save's compare-and-swap check and returns [`DiskState::Unchanged`].
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError::UnknownDocument`], [`WorkspaceError::NotFound`]
    /// (the file is gone), [`WorkspaceError::OutsideWorkspace`],
    /// [`WorkspaceError::NotAFile`] (the file was replaced by a directory or
    /// a special file), [`WorkspaceError::Decode`] (the new content is not
    /// UTF-8) or [`WorkspaceError::Io`].
    pub fn reconcile_with_disk(&mut self, id: DocumentId) -> Result<DiskState, WorkspaceError> {
        let open = self
            .registry
            .get(id)
            .ok_or(WorkspaceError::UnknownDocument(id))?;
        if open.saving {
            return Ok(DiskState::Unchanged);
        }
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
        if open.session.is_dirty() {
            return Ok(DiskState::Diverged);
        }
        let path = shown(&open.path);
        let (text, metadata) =
            BufferMetadata::decode(&bytes).map_err(|source| WorkspaceError::Decode {
                path: path.clone(),
                source,
            })?;
        let open = self
            .registry
            .get_mut(id)
            .ok_or(WorkspaceError::UnknownDocument(id))?;
        open.session
            .replace_from_disk(text, metadata)
            .map_err(|error| WorkspaceError::Edit {
                path,
                reason: error.to_string(),
            })?;
        open.fingerprint = fingerprint;
        self.registry.refresh_file_id(id, identity);
        Ok(DiskState::Reloaded(id))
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
    /// [`WorkspaceError::SaveInProgress`] (a background save is out) or
    /// [`WorkspaceError::DiskChanged`] (the file differs from the fingerprint
    /// or is gone), [`WorkspaceError::OutsideWorkspace`] (the file or its
    /// directory was replaced by a link leaving the workspace),
    /// [`WorkspaceError::NotAFile`] (the file was replaced by a directory or a
    /// special file), [`WorkspaceError::ReadOnly`] or [`WorkspaceError::Io`].
    pub fn save_document(&mut self, id: DocumentId) -> Result<(), WorkspaceError> {
        let plan = self.begin_save(id)?;
        match plan.write() {
            Ok(receipt) => self.finish_save(receipt).map(|_| ()),
            Err(error) => {
                self.cancel_save(id);
                Err(error)
            }
        }
    }

    /// Writes the current buffer to another sandboxed, listed text path without
    /// overwriting the original file. The same `DocumentId`, panes and undo
    /// history are retargeted only after the atomic write succeeds.
    ///
    /// # Errors
    ///
    /// Returns path/listing errors, [`WorkspaceError::AlreadyExists`] when the
    /// destination belongs to another open document, or an atomic-write error.
    pub fn save_document_as(
        &mut self,
        id: DocumentId,
        path: &crate::WorkspacePath,
    ) -> Result<(), WorkspaceError> {
        if self.is_saving(id) {
            return Err(WorkspaceError::SaveInProgress {
                path: shown(
                    &self
                        .registry
                        .get(id)
                        .ok_or(WorkspaceError::UnknownDocument(id))?
                        .path,
                ),
            });
        }
        if !self.is_listed(path)? {
            return Err(WorkspaceError::InvalidPath {
                path: shown(path),
                reason: "Save As requires a listed text file inside the workspace",
            });
        }
        let candidate = self.checked_real(path)?;
        let parent = candidate.parent().ok_or(WorkspaceError::InvalidPath {
            path: shown(path),
            reason: "path has no parent directory",
        })?;
        std::fs::create_dir_all(parent)
            .map_err(|error| WorkspaceError::from_io(shown(path), error))?;
        let target = sandbox::save_target(&self.root, &candidate)?;
        let old_canonical = self
            .registry
            .get(id)
            .ok_or(WorkspaceError::UnknownDocument(id))?
            .canonical
            .clone();
        if target == old_canonical {
            return self.save_document(id);
        }
        let metadata = std::fs::metadata(&target).ok();
        let identity = metadata.as_ref().and_then(file_id);
        if self
            .registry
            .lookup(&target, identity)
            .is_some_and(|other| other != id)
        {
            return Err(WorkspaceError::AlreadyExists { path: shown(path) });
        }
        let bytes = self
            .registry
            .get(id)
            .ok_or(WorkspaceError::UnknownDocument(id))?
            .session
            .to_bytes();
        write_atomic(&target, &bytes)?;
        let metadata = std::fs::metadata(&target).ok();
        let identity = metadata.as_ref().and_then(file_id);
        let fingerprint = Fingerprint::of(&bytes, metadata.as_ref());
        if self
            .registry
            .retarget(id, path.clone(), target, identity, fingerprint)
        {
            Ok(())
        } else {
            Err(WorkspaceError::UnknownDocument(id))
        }
    }

    /// Captures the current disk content as a recovery base for a later
    /// confirmation. The live path is re-validated and read as a regular file.
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError::UnknownDocument`], [`WorkspaceError::NotFound`],
    /// [`WorkspaceError::OutsideWorkspace`], [`WorkspaceError::NotAFile`] or
    /// [`WorkspaceError::Io`]. The document session is never changed.
    pub fn disk_base(&self, id: DocumentId) -> Result<RecoveryBase, WorkspaceError> {
        let (_, bytes, metadata) = self.read_disk(id)?;
        Ok(RecoveryBase::of(&bytes, Some(&metadata)))
    }

    /// Explicitly loads the current disk bytes after the user chooses to discard
    /// a dirty in-memory version. This never writes and returns the same id.
    /// All panes remain attached and receive the replacement transaction.
    ///
    /// The file is re-validated first, like a save or a reconcile: its live
    /// location must still be inside the workspace and a regular file.
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError::UnknownDocument`], [`WorkspaceError::NotFound`]
    /// (the file is gone), [`WorkspaceError::OutsideWorkspace`] (the file or
    /// its directory was replaced by a link leaving the workspace),
    /// [`WorkspaceError::NotAFile`] (the file was replaced by a directory or a
    /// special file), [`WorkspaceError::Decode`] or [`WorkspaceError::Io`].
    /// The existing session remains untouched on failure.
    pub fn reload_document_from_disk(
        &mut self,
        id: DocumentId,
    ) -> Result<DocumentId, WorkspaceError> {
        self.reload_document_from_disk_inner(id, None)
    }

    /// Loads disk only if its content still matches `expected`, a base captured
    /// with [`WorkspaceSession::disk_base`] before a confirmation was shown.
    /// The comparison, UTF-8 decoding and replacement all use the same read
    /// buffer, so a same-length external edit cannot slip through the check.
    ///
    /// On success this behaves exactly like
    /// [`WorkspaceSession::reload_document_from_disk`]. On a content mismatch,
    /// the existing session and its undo history remain untouched.
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError::DiskChanged`] when the content differs from
    /// `expected`, or the same errors as
    /// [`WorkspaceSession::reload_document_from_disk`].
    pub fn reload_document_from_disk_if_matches(
        &mut self,
        id: DocumentId,
        expected: RecoveryBase,
    ) -> Result<DocumentId, WorkspaceError> {
        self.reload_document_from_disk_inner(id, Some(expected))
    }

    fn reload_document_from_disk_inner(
        &mut self,
        id: DocumentId,
        expected: Option<RecoveryBase>,
    ) -> Result<DocumentId, WorkspaceError> {
        let (path, bytes, metadata) = self.read_disk(id)?;
        if expected.is_some_and(|expected| !expected.same_content(&bytes)) {
            return Err(WorkspaceError::DiskChanged { path: shown(&path) });
        }
        let (text, buffer_metadata) =
            BufferMetadata::decode(&bytes).map_err(|source| WorkspaceError::Decode {
                path: shown(&path),
                source,
            })?;
        let identity = file_id(&metadata);
        let fingerprint = Fingerprint::of(&bytes, Some(&metadata));
        let open = self
            .registry
            .get_mut(id)
            .ok_or(WorkspaceError::UnknownDocument(id))?;
        open.session
            .replace_from_disk(text, buffer_metadata)
            .map_err(|error| WorkspaceError::Edit {
                path: shown(&path),
                reason: error.to_string(),
            })?;
        open.fingerprint = fingerprint;
        self.registry.refresh_file_id(id, identity);
        Ok(id)
    }

    /// Restores exact `bytes` onto disk for open document `id` (for transactional
    /// rollback) without altering the in-memory buffer, refreshing the tracked
    /// disk fingerprint so subsequent saves do not report a false conflict.
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError::UnknownDocument`], sandbox errors, or I/O errors.
    pub fn restore_document_disk_bytes(
        &mut self,
        id: DocumentId,
        bytes: &[u8],
    ) -> Result<(), WorkspaceError> {
        let open = self
            .registry
            .get_mut(id)
            .ok_or(WorkspaceError::UnknownDocument(id))?;
        let target = sandbox::save_target(&self.root, &open.canonical)?;
        write_atomic(&target, bytes)?;
        let metadata = std::fs::metadata(&target)
            .map_err(|error| WorkspaceError::from_io(shown(&open.path), error))?;
        let identity = file_id(&metadata);
        open.fingerprint = Fingerprint::of(bytes, Some(&metadata));
        self.registry.refresh_file_id(id, identity);
        Ok(())
    }

    fn read_disk(
        &self,
        id: DocumentId,
    ) -> Result<(crate::WorkspacePath, Vec<u8>, Metadata), WorkspaceError> {
        let open = self
            .registry
            .get(id)
            .ok_or(WorkspaceError::UnknownDocument(id))?;
        let path = open.path.clone();
        let target = sandbox::save_target(&self.root, &open.canonical)?;
        let (bytes, metadata) = read_regular(&target, &shown(&path))?;
        Ok((path, bytes, metadata))
    }

    /// Compares the file of document `id` with its fingerprint.
    fn probe(&mut self, id: DocumentId) -> Result<Probe, WorkspaceError> {
        let open = self
            .registry
            .get(id)
            .ok_or(WorkspaceError::UnknownDocument(id))?;
        let target = sandbox::save_target(&self.root, &open.canonical)?;
        let metadata = std::fs::metadata(&target)
            .map_err(|error| WorkspaceError::from_io(shown(&open.path), error))?;
        if metadata.is_file() && open.fingerprint.matches_stat(&metadata) {
            return Ok(Probe::Same);
        }
        let (bytes, metadata) = read_regular(&target, &shown(&open.path))?;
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
