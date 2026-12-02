//! Feishu online documents (Docx / Wiki) as local Markdown.
//!
//! Fetched text keeps every exported escape ([`normalize`] only lifts the
//! title), its media is downloaded through a host-provided [`MediaSink`] and
//! linked relatively, and the result is a note whose Base/Local/Remote merge
//! reuses the native-Markdown machinery. Every construct is located through
//! `pica-markdown`'s CST. Writing back is explicit: [`create_document`] makes a
//! new document, [`DocxPush`] overwrites a linked one only after the user
//! acknowledged what would be lost ([`detect_losses`]). Nothing in this module
//! touches GPUI or the workspace.

mod cli_docs;
mod create;
mod download;
mod first_link;
mod front;
mod html;
mod import;
mod link;
mod localize;
mod loss;
mod markup;
mod media;
mod normalize;
mod preview;
mod push;
mod rendering;
mod sync;
mod syntax;
mod transport;
mod upload;

pub use crate::resolve::{ConflictBlock, Keep};
pub use create::{NewDocument, create_document, prepare_create};
pub use first_link::{FirstLink, LinkRequest, prepare_link};
pub use import::{ImportRequest, ImportedDoc, import_document};
pub use link::note_directory;
pub use localize::{
    ImportProgress, MediaLimits, MediaReport, MediaSink, SinkError, SkipReason, SkippedMedia,
};
pub use loss::{RichKind, RichLoss, detect_losses};
pub use media::{Embedding, MAX_ALT_CHARS, MediaKind, MediaRef};
pub use normalize::{Normalized, normalize};
pub use push::{DocxPush, OverwriteApproval, WriteOutcome, prepare_push};
pub use rendering::{RemoteRendering, fetch_rendering};
pub use sync::{DocxConflict, DocxPlan, DocxPull, SyncContext, plan_docx_sync};
pub use transport::{
    CreateParent, DocReceipt, DocSource, DocxTransport, Downloaded, RawDoc, StagedMedia,
};
pub use upload::{LocalMediaResolver, Upload, compose_upload};
