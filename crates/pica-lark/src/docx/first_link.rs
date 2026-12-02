//! Linking an existing note to an existing document. There is no common Base
//! yet, so nothing is merged: the user keeps one side once, and from then on
//! Base is Feishu's rendering of the linked revision. Until the user chooses
//! Feishu's version nothing is written to the workspace, and the link is kept
//! only once that version was applied.

use std::path::PathBuf;

use pica_buffer::Timestamp;
use pica_editor::DocumentSession;

use super::localize::{ImportProgress, MediaReport};
use super::normalize::split_title;
use super::preview::PendingMedia;
use super::rendering::preview_for;
use super::sync::{DocxPull, SyncContext};
use super::transport::DocSource;
use crate::error::LarkError;
use crate::plan::LocalSnapshot;
use crate::store::{SyncRecord, SyncStore};
use crate::types::BaseSnapshot;

/// The note and the document a first link joins.
#[derive(Clone, Debug)]
pub struct LinkRequest {
    /// Canonical workspace root.
    pub workspace_root: PathBuf,
    /// Canonical note path.
    pub local_path: PathBuf,
    /// The document's URL or token.
    pub source: DocSource,
}

/// A first link waiting for the user's one-time choice.
#[derive(Clone, Debug)]
pub struct FirstLink {
    /// The link to store; Base is the document's rendering.
    pub record: SyncRecord,
    /// Frozen note text.
    pub local: LocalSnapshot,
    /// The document in the note's representation.
    pub remote_text: String,
    /// What happened to media while rendering it.
    pub media: MediaReport,
    source: DocSource,
    pending: PendingMedia,
}

/// Fetches and renders the document for a first link. Nothing is stored and
/// nothing is written to the workspace.
pub fn prepare_link(
    request: &LinkRequest,
    local: LocalSnapshot,
    context: &mut SyncContext<'_>,
    progress: &mut dyn FnMut(ImportProgress),
) -> Result<FirstLink, LarkError> {
    local.validate()?;
    SyncRecord::validate_new_location(&request.workspace_root, &request.local_path)?;
    let account = context.transport.current_account(context.cancel)?;
    let raw = context
        .transport
        .fetch_doc(&request.source, None, context.cancel)?;
    let fallback = request
        .local_path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("untitled")
        .to_owned();
    let title = split_title(&raw.content).0.unwrap_or(fallback);
    let local_text = local.rope.to_string();
    let mut record = SyncRecord::new_docx(
        request.workspace_root.clone(),
        request.local_path.clone(),
        account,
        (&raw.document_id, &request.source, &title),
        BaseSnapshot::new(local_text.clone(), raw.revision.clone()),
        Some(local.revision.get()),
    )?;
    let (remote_text, media, pending) = preview_for(&record, &raw, &local_text, context, progress)?;
    record.advance_merged_base(
        remote_text.clone(),
        &local_text,
        raw.revision,
        Some(local.revision.get()),
    )?;
    Ok(FirstLink {
        record,
        local,
        remote_text,
        media,
        source: request.source.clone(),
        pending,
    })
}

impl FirstLink {
    /// Whether the note already reads exactly like the document.
    #[must_use]
    pub fn is_identical(&self) -> bool {
        self.local.rope == self.remote_text.as_str()
    }

    /// Stores the link and keeps the note as it is; unless identical, the
    /// next sync offers to push it.
    pub fn keep_local(&self, store: &SyncStore) -> Result<SyncRecord, LarkError> {
        self.save(store)?;
        Ok(self.record.clone())
    }

    /// Run in the background once the user chose Feishu's version: confirms
    /// the document is still at the shown revision, then stores the media its
    /// rendering links to.
    pub fn fetch_media(&self, context: &mut SyncContext<'_>) -> Result<(), LarkError> {
        let raw = context
            .transport
            .fetch_doc(&self.source, None, context.cancel)?;
        if raw.revision != self.record.base.remote_version {
            return Err(LarkError::RemoteChanged);
        }
        self.pending.store(context.sink)
    }

    /// Replaces the note with the document as one undoable change (the note's
    /// text is retained as a recovery copy) and keeps the link. When applying
    /// fails the link is removed again, so a later sync never offers to
    /// overwrite the document with the note.
    pub fn keep_remote(
        &self,
        session: &mut DocumentSession,
        store: &SyncStore,
        at: Timestamp,
    ) -> Result<SyncRecord, LarkError> {
        self.local.verify_current(session)?;
        self.save(store)?;
        let pull =
            DocxPull::to_rendering(&self.record, &self.source, &self.local, self.media.clone());
        let Some(pull) = pull else {
            return Ok(self.record.clone());
        };
        pull.apply(session, store, at).or_else(|error| {
            store.remove(&self.record.id)?;
            Err(error)
        })
    }

    fn save(&self, store: &SyncStore) -> Result<(), LarkError> {
        self.record.validate_current_location()?;
        if store
            .list()?
            .iter()
            .any(|other| other.local_path == self.record.local_path)
        {
            return Err(LarkError::InvalidInput("the note is already linked"));
        }
        store.save(&self.record)?;
        Ok(())
    }
}
