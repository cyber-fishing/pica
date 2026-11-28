//! Saving a document in two halves so the slow half can leave the UI thread:
//! [`WorkspaceSession::begin_save`] captures an immutable snapshot of the
//! text, [`SavePlan::write`] encodes and atomically writes it anywhere, and
//! [`WorkspaceSession::finish_save`] marks exactly the written revision saved.

use std::path::PathBuf;

use pica_buffer::{BufferMetadata, Revision, Rope};

use crate::atomic::write_atomic;
use crate::disk::{Fingerprint, file_unchanged};
use crate::error::WorkspaceError;
use crate::registry::{DocumentId, FileId, file_id};
use crate::sandbox;
use crate::session::{WorkspaceSession, shown};

/// Everything a save needs, detached from the session: a copy-on-write
/// snapshot of one revision plus the disk state it must still find.
#[derive(Debug)]
pub struct SavePlan {
    id: DocumentId,
    revision: Revision,
    text: Rope,
    metadata: BufferMetadata,
    root: PathBuf,
    canonical: PathBuf,
    shown: PathBuf,
    expected: Fingerprint,
}

/// What a successful [`SavePlan::write`] left on disk.
#[derive(Debug)]
pub struct SaveReceipt {
    id: DocumentId,
    revision: Revision,
    canonical: PathBuf,
    fingerprint: Fingerprint,
    identity: Option<FileId>,
}

impl SaveReceipt {
    /// The document that was written.
    #[must_use]
    pub fn document(&self) -> DocumentId {
        self.id
    }

    /// The revision whose text was written.
    #[must_use]
    pub fn revision(&self) -> Revision {
        self.revision
    }
}

impl SavePlan {
    /// The document this plan saves.
    #[must_use]
    pub fn document(&self) -> DocumentId {
        self.id
    }

    /// The revision this plan writes.
    #[must_use]
    pub fn revision(&self) -> Revision {
        self.revision
    }

    /// Encodes the snapshot and atomically replaces the file with it. Touches
    /// no session, so it may run on any thread. The file is first compared
    /// with what the document was loaded from or last saved as.
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError::DiskChanged`] when the file differs from the
    /// fingerprint or is gone, [`WorkspaceError::OutsideWorkspace`],
    /// [`WorkspaceError::NotAFile`], [`WorkspaceError::ReadOnly`] or
    /// [`WorkspaceError::Io`]. On failure the file on disk is unchanged.
    pub fn write(self) -> Result<SaveReceipt, WorkspaceError> {
        let target = sandbox::save_target(&self.root, &self.canonical)?;
        if !file_unchanged(&self.expected, &target, &self.shown)? {
            return Err(WorkspaceError::DiskChanged { path: self.shown });
        }
        let bytes = self.metadata.encode(&self.text);
        write_atomic(&target, &bytes)?;
        // The atomic replace gave the file a new inode and modification time.
        let metadata = std::fs::metadata(&target).ok();
        Ok(SaveReceipt {
            id: self.id,
            revision: self.revision,
            canonical: self.canonical,
            fingerprint: Fingerprint::of(&bytes, metadata.as_ref()),
            identity: metadata.as_ref().and_then(file_id),
        })
    }
}

impl WorkspaceSession {
    /// Captures the current text of document `id` for [`SavePlan::write`].
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError::UnknownDocument`].
    pub fn begin_save(&self, id: DocumentId) -> Result<SavePlan, WorkspaceError> {
        let open = self
            .registry
            .get(id)
            .ok_or(WorkspaceError::UnknownDocument(id))?;
        Ok(SavePlan {
            id,
            revision: open.session.revision(),
            text: open.session.text().clone(),
            metadata: *open.session.metadata(),
            root: self.root.clone(),
            canonical: open.canonical.clone(),
            shown: shown(&open.path),
            expected: open.fingerprint,
        })
    }

    /// Records a finished write: the file's new fingerprint and identity, and
    /// the written revision as the saved one. Edits made since the plan was
    /// captured stay unsaved.
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError::UnknownDocument`] when the document closed in
    /// the meantime and [`WorkspaceError::DiskChanged`] when it was retargeted
    /// to another file, in which case nothing is marked saved.
    pub fn finish_save(&mut self, receipt: SaveReceipt) -> Result<(), WorkspaceError> {
        let open = self
            .registry
            .get(receipt.id)
            .ok_or(WorkspaceError::UnknownDocument(receipt.id))?;
        if open.canonical != receipt.canonical {
            return Err(WorkspaceError::DiskChanged {
                path: shown(&open.path),
            });
        }
        self.registry.refresh_file_id(receipt.id, receipt.identity);
        if let Some(open) = self.registry.get_mut(receipt.id) {
            open.fingerprint = receipt.fingerprint;
            open.session.mark_saved_at(receipt.revision);
        }
        Ok(())
    }
}
