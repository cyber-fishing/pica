//! A fetched revision in the note's representation: the text a linked note
//! would hold, with the note's own front matter keys kept and media linked
//! locally.

use super::front;
use super::import::render;
use super::link::note_directory;
use super::localize::{ImportProgress, MediaReport};
use super::preview::{HoldingSink, PendingMedia};
use super::sync::SyncContext;
use super::transport::RawDoc;
use crate::error::LarkError;
use crate::store::SyncRecord;
use crate::types::RemoteVersion;

/// Renders a fetched revision as note text for the note of `record`, whose
/// current text is `local`. Media is stored through `context.sink`.
pub(super) fn render_for(
    record: &SyncRecord,
    raw: &RawDoc,
    local: &str,
    context: &mut SyncContext<'_>,
    progress: &mut dyn FnMut(ImportProgress),
) -> Result<(String, MediaReport), LarkError> {
    let note_dir = note_directory(&record.workspace_root, &record.local_path)
        .ok_or(LarkError::InvalidInput("the note is outside its workspace"))?;
    let rendered = render(
        context.transport,
        context.sink,
        raw,
        &note_dir,
        context.limits,
        progress,
        context.cancel,
    )?;
    Ok((
        front::keep_local_keys(&rendered.text, local)?,
        rendered.report,
    ))
}

/// [`render_for`] that writes nothing: new media is held for the caller.
pub(super) fn preview_for(
    record: &SyncRecord,
    raw: &RawDoc,
    local: &str,
    context: &mut SyncContext<'_>,
    progress: &mut dyn FnMut(ImportProgress),
) -> Result<(String, MediaReport, PendingMedia), LarkError> {
    let mut holding = HoldingSink::new(&*context.sink);
    let mut held = SyncContext {
        transport: &mut *context.transport,
        sink: &mut holding,
        limits: context.limits,
        cancel: context.cancel,
    };
    let (text, report) = render_for(record, raw, local, &mut held, progress)?;
    Ok((text, report, holding.into_pending()))
}

/// The document's latest revision in the note's representation.
#[derive(Clone, Debug)]
pub struct RemoteRendering {
    /// Latest revision.
    pub revision: RemoteVersion,
    /// Its text as a note would hold it.
    pub text: String,
}

/// Fetches the linked document for display (for example a diff against the
/// note's text `local`). Nothing is stored and nothing is written to the
/// workspace.
pub fn fetch_rendering(
    record: &SyncRecord,
    local: &str,
    context: &mut SyncContext<'_>,
    progress: &mut dyn FnMut(ImportProgress),
) -> Result<RemoteRendering, LarkError> {
    record.validate_current_location()?;
    let source = record.docx_source()?;
    if context.transport.current_account(context.cancel)? != record.account {
        return Err(LarkError::AccountMismatch);
    }
    let raw = context.transport.fetch_doc(&source, None, context.cancel)?;
    if raw.document_id != record.file_token {
        return Err(LarkError::UnsupportedRemoteType);
    }
    let text = if raw.revision == record.base.remote_version {
        record.base.content.clone()
    } else {
        preview_for(record, &raw, local, context, progress)?.0
    };
    Ok(RemoteRendering {
        revision: raw.revision,
        text,
    })
}
