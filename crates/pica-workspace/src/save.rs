//! Saving a document in two halves so the slow half can leave the UI thread:
//! [`WorkspaceSession::begin_save`] captures an immutable snapshot of the
//! text, [`SavePlan::write`] encodes and atomically writes it anywhere, and
//! [`WorkspaceSession::finish_save`] marks exactly the written revision saved.
//!
//! While a plan is out, the document is marked as saving and every other
//! writer of its file refuses with [`WorkspaceError::SaveInProgress`]:
//! [`WorkspaceSession::save_document`], [`WorkspaceSession::save_document_as`]
//! and renames that move the document. The mark ends with
//! [`WorkspaceSession::finish_save`] or [`WorkspaceSession::cancel_save`].

use std::path::PathBuf;

use pica_buffer::{BufferMetadata, Revision, Rope};

use crate::RecoveryBase;
use crate::atomic::write_atomic_checked;
use crate::disk::{Fingerprint, open_regular};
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
    expected: Fingerprint,
    fingerprint: Fingerprint,
    identity: Option<FileId>,
}

/// How [`WorkspaceSession::finish_save`] recorded a receipt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveOutcome {
    /// The written revision is now the saved one.
    Saved,
    /// The document no longer matches the file state the write started from
    /// (it was reloaded, retargeted or closed meanwhile), so nothing was
    /// recorded. The caller should compare the document with its file again.
    Superseded,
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
    /// no session, so it may run on any thread. The bytes are encoded first;
    /// then the file is compared with what the document was loaded from or
    /// last saved as, right before the replace.
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError::DiskChanged`] when the file differs from the
    /// fingerprint or is gone, [`WorkspaceError::OutsideWorkspace`],
    /// [`WorkspaceError::NotAFile`], [`WorkspaceError::ReadOnly`] or
    /// [`WorkspaceError::Io`]. On failure the file on disk is unchanged.
    pub fn write(self) -> Result<SaveReceipt, WorkspaceError> {
        let base = self.expected.recovery_base();
        self.write_if_matches(base)
    }

    /// Replace the exact disk content a user reviewed in a conflict comparison.
    /// The receipt still records the open document's original fingerprint so
    /// a newer edit, reload or retarget cannot be accidentally marked saved.
    ///
    /// # Errors
    ///
    /// Returns the same errors as the normal save, comparing against the
    /// reviewed disk version even if the size and mtime have not changed.
    pub fn write_if_matches(self, reviewed: RecoveryBase) -> Result<SaveReceipt, WorkspaceError> {
        let bytes = self.metadata.encode(&self.text);
        let target = sandbox::save_target(&self.root, &self.canonical)?;
        write_atomic_checked(&target, &bytes, || {
            let changed = || WorkspaceError::DiskChanged {
                path: self.shown.clone(),
            };
            if sandbox::save_target(&self.root, &self.canonical)? != target {
                return Err(changed());
            }
            let (file, metadata) = match open_regular(&target, &self.shown) {
                Err(WorkspaceError::NotFound { .. }) => return Err(changed()),
                result => result?,
            };
            if metadata.len() != reviewed.len
                || !reviewed
                    .matches_reader(file)
                    .map_err(|err| WorkspaceError::from_io(&self.shown, err))?
            {
                return Err(changed());
            }
            Ok(())
        })?;
        // The atomic replace gave the file a new inode and modification time.
        let metadata = std::fs::metadata(&target).ok();
        Ok(SaveReceipt {
            id: self.id,
            revision: self.revision,
            canonical: self.canonical,
            expected: self.expected,
            fingerprint: Fingerprint::of(&bytes, metadata.as_ref()),
            identity: metadata.as_ref().and_then(file_id),
        })
    }
}

impl WorkspaceSession {
    /// Captures the current text of document `id` for [`SavePlan::write`] and
    /// marks the document as saving. The open undo step ends here, so edits
    /// made during the write can be undone back to exactly the written text.
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError::UnknownDocument`], or
    /// [`WorkspaceError::SaveInProgress`] when a plan is already out.
    pub fn begin_save(&mut self, id: DocumentId) -> Result<SavePlan, WorkspaceError> {
        let root = self.root.clone();
        let open = self
            .registry
            .get_mut(id)
            .ok_or(WorkspaceError::UnknownDocument(id))?;
        if open.saving {
            return Err(WorkspaceError::SaveInProgress {
                path: shown(&open.path),
            });
        }
        open.saving = true;
        open.session.break_undo_step();
        Ok(SavePlan {
            id,
            revision: open.session.revision(),
            text: open.session.text().clone(),
            metadata: *open.session.metadata(),
            root,
            canonical: open.canonical.clone(),
            shown: shown(&open.path),
            expected: open.fingerprint,
        })
    }

    /// Records a finished write: the file's new fingerprint and identity, and
    /// the written revision as the saved one. Edits made since the plan was
    /// captured stay unsaved. Ends the saving mark.
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError::UnknownDocument`] when the document closed in
    /// the meantime.
    pub fn finish_save(&mut self, receipt: SaveReceipt) -> Result<SaveOutcome, WorkspaceError> {
        let open = self
            .registry
            .get_mut(receipt.id)
            .ok_or(WorkspaceError::UnknownDocument(receipt.id))?;
        open.saving = false;
        if open.canonical != receipt.canonical || open.fingerprint != receipt.expected {
            return Ok(SaveOutcome::Superseded);
        }
        open.fingerprint = receipt.fingerprint;
        open.session.mark_saved_at(receipt.revision);
        self.registry.refresh_file_id(receipt.id, receipt.identity);
        Ok(SaveOutcome::Saved)
    }

    /// Ends the saving mark of a document whose write failed or was dropped.
    pub fn cancel_save(&mut self, id: DocumentId) {
        if let Some(open) = self.registry.get_mut(id) {
            open.saving = false;
        }
    }

    /// Whether a save of `id` is in flight.
    #[must_use]
    pub fn is_saving(&self, id: DocumentId) -> bool {
        self.registry.get(id).is_some_and(|open| open.saving)
    }
}
