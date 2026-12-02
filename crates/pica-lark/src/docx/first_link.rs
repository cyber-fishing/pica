//! Linking an existing note to an existing document. There is no common Base
//! yet, so nothing is merged: the user keeps one side once, and from then on
//! Base is Feishu's rendering of the linked revision.

use std::path::PathBuf;

use super::localize::{ImportProgress, MediaReport};
use super::normalize::split_title;
use super::rendering::render_for;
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
}

/// Fetches and renders the document for a first link. Nothing is stored.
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
    let (remote_text, media) = render_for(&record, &raw, context, progress)?;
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

    /// Stores the link and returns the pull that replaces the note with the
    /// document (`None` when they are identical). Applying it retains the
    /// note's text as a recovery copy and is one undoable change.
    pub fn keep_remote(&self, store: &SyncStore) -> Result<Option<DocxPull>, LarkError> {
        self.save(store)?;
        Ok(DocxPull::to_rendering(
            &self.record,
            &self.source,
            &self.local,
            self.media.clone(),
        ))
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
