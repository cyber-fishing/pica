//! Fetch → normalize → localize media → note text.

use super::front;
use super::localize::{ImportProgress, Localizer, MediaLimits, MediaReport, MediaSink, Placement};
use super::normalize::normalize;
use super::transport::{DocSource, DocxTransport, RawDoc};
use crate::error::LarkError;
use crate::process::CancelToken;
use crate::types::{AccountId, FileToken, RemoteVersion};

/// Where media of an imported document is stored, relative to the workspace.
pub(super) const ASSETS_ROOT: &str = "assets/feishu";

/// Inputs of one import.
#[derive(Clone, Copy, Debug)]
pub struct ImportRequest<'a> {
    /// Document or Wiki page to import.
    pub source: &'a DocSource,
    /// Workspace-relative directory (`/`-separated, empty for the root) of the
    /// note that will hold the text; media links are relative to it.
    pub note_dir: &'a str,
    /// Download budgets.
    pub limits: MediaLimits,
}

/// A document ready to be written as a note and linked.
#[derive(Clone, Debug)]
pub struct ImportedDoc {
    /// Verified account the import ran as.
    pub account: AccountId,
    /// Docx token.
    pub document_id: FileToken,
    /// Fetched revision.
    pub revision: RemoteVersion,
    /// Document title.
    pub title: Option<String>,
    /// Final note text: front matter, restored lists, local media links.
    pub text: String,
    /// The validated URL or token the user gave.
    pub source: DocSource,
    /// What happened to media.
    pub report: MediaReport,
}

/// A fetched revision rendered in the local note representation.
pub(super) struct Rendered {
    pub title: Option<String>,
    pub text: String,
    pub report: MediaReport,
}

/// Renders `raw` as note text, downloading media into `sink`.
pub(super) fn render(
    transport: &mut dyn DocxTransport,
    sink: &mut dyn MediaSink,
    raw: &RawDoc,
    note_dir: &str,
    limits: MediaLimits,
    progress: &mut dyn FnMut(ImportProgress),
    cancel: &CancelToken,
) -> Result<Rendered, LarkError> {
    let normalized = normalize(&raw.content);
    let assets_dir = assets_dir(&raw.document_id);
    let mut localizer = Localizer {
        transport,
        sink,
        place: Placement {
            assets_dir: &assets_dir,
            note_dir,
        },
        limits,
        cancel,
    };
    let (body, report) = localizer.run(&normalized.body, &normalized.media, progress)?;
    Ok(Rendered {
        text: front::compose(normalized.title.as_deref(), &body)?,
        title: normalized.title,
        report,
    })
}

pub(super) fn assets_dir(document: &FileToken) -> String {
    format!("{ASSETS_ROOT}/{}", document.as_str())
}

/// Fetches and renders a document for a new note.
pub fn import_document(
    transport: &mut dyn DocxTransport,
    sink: &mut dyn MediaSink,
    request: &ImportRequest<'_>,
    progress: &mut dyn FnMut(ImportProgress),
    cancel: &CancelToken,
) -> Result<ImportedDoc, LarkError> {
    let account = transport.current_account(cancel)?;
    let raw = transport.fetch_doc(request.source, None, cancel)?;
    let rendered = render(
        transport,
        sink,
        &raw,
        request.note_dir,
        request.limits,
        progress,
        cancel,
    )?;
    Ok(ImportedDoc {
        account,
        document_id: raw.document_id,
        revision: raw.revision,
        title: rendered.title,
        text: rendered.text,
        source: request.source.clone(),
        report: rendered.report,
    })
}
