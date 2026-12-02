//! Creating a new online document from a note and linking it.

use std::path::PathBuf;

use super::transport::{CreateParent, DocSource, DocxTransport};
use super::upload::{LocalMediaResolver, compose_upload};
use crate::error::LarkError;
use crate::plan::LocalSnapshot;
use crate::process::CancelToken;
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

/// Creates the document (uploading local media with it), verifies the new
/// revision and stores the link with the sent text as Base.
pub fn create_document(
    request: &NewDocument,
    local: LocalSnapshot,
    resolver: &dyn LocalMediaResolver,
    transport: &mut dyn DocxTransport,
    store: &SyncStore,
    cancel: &CancelToken,
) -> Result<SyncRecord, LarkError> {
    local.validate()?;
    SyncRecord::validate_new_location(&request.workspace_root, &request.local_path)?;
    let account = transport.current_account(cancel)?;
    let upload = compose_upload(
        &local.rope.to_string(),
        &request.fallback_title,
        None,
        resolver,
    )?;
    let receipt = transport.create_doc(
        &upload.title,
        &request.parent,
        &upload.body,
        &upload.staged,
        cancel,
    )?;
    let source = receipt
        .url
        .as_deref()
        .and_then(|url| DocSource::parse(url).ok())
        .map_or_else(|| DocSource::parse(receipt.document_id.as_str()), Ok)
        .map_err(|_| LarkError::CreatedUnlinked)?;
    let verified = transport
        .fetch_doc(&source, Some(&receipt.revision), cancel)
        .map_err(|_| LarkError::CreatedUnlinked)?;
    if verified.document_id != receipt.document_id || verified.revision != receipt.revision {
        return Err(LarkError::CreatedUnlinked);
    }
    let base = BaseSnapshot::new(local.rope.to_string(), receipt.revision.clone());
    let record = SyncRecord::new_docx(
        request.workspace_root.clone(),
        request.local_path.clone(),
        account,
        (&receipt.document_id, &source, &upload.title),
        base,
        Some(local.revision.get()),
    )
    .map_err(|_| LarkError::CreatedUnlinked)?;
    store
        .save(&record)
        .map_err(|_| LarkError::CreatedUnlinked)?;
    Ok(record)
}
