//! Creating a new online document from a note and linking it.

use std::path::PathBuf;

use super::link::note_directory;
use super::push::WriteOutcome;
use super::rendering::render_for;
use super::sync::{DocxPull, SyncContext};
use super::transport::{CreateParent, DocReceipt, DocSource, RawDoc};
use super::upload::{LocalMediaResolver, Upload, compose_upload};
use crate::error::LarkError;
use crate::plan::LocalSnapshot;
use crate::store::{SyncRecord, SyncStore};
use crate::types::BaseSnapshot;

/// Where the note lives and where the document goes.
#[derive(Clone, Debug)]
pub struct NewDocument {
    /// Canonical workspace root.
    pub workspace_root: PathBuf,
    /// Canonical note path.
    pub local_path: PathBuf,
    /// Title used when the note has no front matter title.
    pub fallback_title: String,
    /// Destination folder or Wiki node.
    pub parent: CreateParent,
}

/// Builds what a create would send, for the confirmation. Nothing is written.
pub fn prepare_create(
    request: &NewDocument,
    local: &LocalSnapshot,
    resolver: &dyn LocalMediaResolver,
) -> Result<Upload, LarkError> {
    local.validate()?;
    SyncRecord::validate_new_location(&request.workspace_root, &request.local_path)?;
    note_directory(&request.workspace_root, &request.local_path)
        .ok_or(LarkError::InvalidInput("the note is outside its workspace"))?;
    compose_upload(
        &local.rope.to_string(),
        &request.fallback_title,
        None,
        resolver,
    )
}

/// Creates the document with the confirmed `upload` (uploading its staged
/// media), fetches it back and stores the link with Feishu's rendering as
/// Base. A document that exists but cannot be verified or linked is
/// reported as [`LarkError::CreatedUnlinked`].
pub fn create_document(
    request: &NewDocument,
    local: &LocalSnapshot,
    upload: &Upload,
    context: &mut SyncContext<'_>,
    store: &SyncStore,
) -> Result<WriteOutcome, LarkError> {
    let account = context.transport.current_account(context.cancel)?;
    let receipt = context.transport.create_doc(
        &upload.title,
        &request.parent,
        &upload.body,
        &upload.staged,
        context.cancel,
    )?;
    let (source, raw) = verify(&receipt, context).map_err(|_| LarkError::CreatedUnlinked)?;
    let mut record = SyncRecord::new_docx(
        request.workspace_root.clone(),
        request.local_path.clone(),
        account,
        (&receipt.document_id, &source, &upload.title),
        BaseSnapshot::new(local.rope.to_string(), receipt.revision.clone()),
        Some(local.revision.get()),
    )
    .map_err(|_| LarkError::CreatedUnlinked)?;
    let local_text = local.rope.to_string();
    let (rendered, media) = render_for(&record, &raw, &local_text, context, &mut |_| {})
        .map_err(|_| LarkError::CreatedUnlinked)?;
    record
        .advance_merged_base(
            rendered,
            &local_text,
            raw.revision,
            Some(local.revision.get()),
        )
        .and_then(|()| store.save(&record))
        .map_err(|_| LarkError::CreatedUnlinked)?;
    Ok(WriteOutcome {
        follow_up: DocxPull::to_rendering(&record, &source, local, media),
        record,
    })
}

/// The new document, fetched as the latest revision and matching the receipt.
fn verify(
    receipt: &DocReceipt,
    context: &mut SyncContext<'_>,
) -> Result<(DocSource, RawDoc), LarkError> {
    let source = receipt
        .url
        .as_deref()
        .and_then(|url| DocSource::parse(url).ok())
        .map_or_else(|| DocSource::parse(receipt.document_id.as_str()), Ok)?;
    let raw = context.transport.fetch_doc(&source, None, context.cancel)?;
    if raw.document_id != receipt.document_id || raw.revision != receipt.revision {
        return Err(LarkError::VerificationFailed);
    }
    Ok((source, raw))
}
