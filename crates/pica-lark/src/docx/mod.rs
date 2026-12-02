//! Feishu online documents (Docx / Wiki) as local Markdown.
//!
//! Fetched text is normalized ([`normalize`]), its media is downloaded through
//! a host-provided [`MediaSink`] and linked relatively, and the result is a
//! note whose Base/Local/Remote merge reuses the native-Markdown machinery.
//! Writing back is explicit: [`create`] makes a new document, [`push`]
//! overwrites a linked one only after the user acknowledged what would be lost
//! ([`loss`]). Nothing in this module touches GPUI or the workspace.

mod cli_docs;
mod create;
mod front;
mod import;
mod link;
mod localize;
mod loss;
mod media;
mod normalize;
mod push;
mod scan;
mod sync;
mod transport;
mod upload;

pub use create::{NewDocument, create_document};
pub use import::{ImportRequest, ImportedDoc, import_document};
pub use link::note_directory;
pub use localize::{
    ImportProgress, MediaLimits, MediaReport, MediaSink, SinkError, SkipReason, SkippedMedia,
};
pub use loss::{RichKind, RichLoss, detect_losses};
pub use media::{MAX_ALT_CHARS, MediaKind, MediaRef};
pub use normalize::{Normalized, normalize};
pub use push::{DocxPush, OverwriteApproval, prepare_push};
pub use sync::{DocxConflict, DocxPlan, DocxPull, Keep, SyncContext, plan_docx_sync};
pub use transport::{
    CreateParent, DocReceipt, DocSource, DocxTransport, Downloaded, RawDoc, StagedMedia,
};
pub use upload::{LocalMediaResolver, Upload, compose_upload};
