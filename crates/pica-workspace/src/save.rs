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

use std::io::{BufWriter, Write};
use std::path::PathBuf;

use pica_buffer::{BufferMetadata, Revision, Rope};

use crate::RecoveryBase;
use crate::atomic::write_atomic_with;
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

    /// Exact copy-on-write text of the requested revision, without a BOM.
    /// History and other consumers must not re-read a later editor revision.
    #[must_use]
    pub fn text(&self) -> &Rope {
        &self.text
    }

    /// Streams the snapshot and atomically replaces the file with it. Touches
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
        let target = sandbox::save_target(&self.root, &self.canonical)?;
        write_atomic_with(
            &target,
            |file| {
                let mut writer = BufWriter::with_capacity(self.text.len().min(64 * 1024), file);
                for bytes in self.metadata.encoded_chunks(&self.text) {
                    writer.write_all(bytes)?;
                }
                writer.flush()
            },
            || {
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
            },
        )?;
        // The atomic replace gave the file a new inode and modification time.
        let metadata = std::fs::metadata(&target).ok();
        Ok(SaveReceipt {
            id: self.id,
            revision: self.revision,
            canonical: self.canonical,
            expected: self.expected,
            fingerprint: Fingerprint::of_chunks(
                self.metadata.encoded_chunks(&self.text),
                metadata.as_ref(),
            ),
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
        if self.is_saving(id) {
            let open = self
                .registry
                .get(id)
                .ok_or(WorkspaceError::UnknownDocument(id))?;
            return Err(WorkspaceError::SaveInProgress {
                path: shown(&open.path),
            });
        }
        self.capture_save(id)
    }

    /// Queue one follow-up write at exactly the revision requested. When a
    /// second window requests a save, the existing writer drains it too.
    /// A failed or superseded write cancels its queue without touching disk.
    ///
    /// # Errors
    ///
    /// Returns an error if the document has been closed.
    pub fn request_save(&mut self, id: DocumentId) -> Result<Option<SavePlan>, WorkspaceError> {
        let pending = self.is_saving(id);
        let plan = self.capture_save(id)?;
        if !pending {
            return Ok(Some(plan));
        }
        let open = self
            .registry
            .get_mut(id)
            .ok_or(WorkspaceError::UnknownDocument(id))?;
        open.queued_save = Some(Box::new(plan));
        Ok(None)
    }

    fn capture_save(&mut self, id: DocumentId) -> Result<SavePlan, WorkspaceError> {
        let root = self.root.clone();
        let open = self
            .registry
            .get_mut(id)
            .ok_or(WorkspaceError::UnknownDocument(id))?;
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
        self.finish_write(receipt, false)
            .map(|(outcome, _)| outcome)
    }

    /// Completes a write started by [Self::request_save]. The caller must
    /// submit the next plan if present or cancel its saving mark. Repeated
    /// requests for exactly the same revision never issue another write.
    ///
    /// # Errors
    ///
    /// Returns an error if the document has been closed.
    pub fn finish_requested_save(
        &mut self,
        receipt: SaveReceipt,
    ) -> Result<(SaveOutcome, Option<SavePlan>), WorkspaceError> {
        self.finish_write(receipt, true)
    }

    fn finish_write(
        &mut self,
        receipt: SaveReceipt,
        follow_up: bool,
    ) -> Result<(SaveOutcome, Option<SavePlan>), WorkspaceError> {
        let open = self
            .registry
            .get_mut(receipt.id)
            .ok_or(WorkspaceError::UnknownDocument(receipt.id))?;
        open.saving = false;
        let queued = open.queued_save.take();
        if open.canonical != receipt.canonical || open.fingerprint != receipt.expected {
            return Ok((SaveOutcome::Superseded, None));
        }
        open.fingerprint = receipt.fingerprint;
        open.session.mark_saved_at(receipt.revision);
        let next = queued
            .filter(|plan| {
                follow_up
                    && plan.revision != receipt.revision
                    && plan.canonical == receipt.canonical
                    && plan.expected == receipt.expected
            })
            .map(|mut plan| {
                plan.expected = receipt.fingerprint;
                *plan
            });
        let saved_path = open.path.clone();
        open.saving = next.is_some();
        self.registry.refresh_file_id(receipt.id, receipt.identity);
        self.diagnostics_cache.invalidate_path(&saved_path);
        Ok((SaveOutcome::Saved, next))
    }

    /// Ends the saving mark of a document whose write failed or was dropped.
    pub fn cancel_save(&mut self, id: DocumentId) {
        if let Some(open) = self.registry.get_mut(id) {
            open.saving = false;
            open.queued_save = None;
        }
    }

    /// Whether a save of `id` is in flight.
    #[must_use]
    pub fn is_saving(&self, id: DocumentId) -> bool {
        self.registry.get(id).is_some_and(|open| open.saving)
    }
}
