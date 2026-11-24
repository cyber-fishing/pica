//! Text buffer foundation for Pica.
//!
//! The immutable copy-on-write `Rope` defined here is the single persistent and
//! runtime source of truth for document text. This crate also owns the buffer
//! coordinate newtypes, atomic transactions, anchors and the undo history.
//! See `docs/architecture.zh-CN.md` §4 and §6.1. This crate must never depend
//! on `gpui`.

mod coords;
mod edit;
mod text_source;

pub use coords::{BufferOffset, OffsetUtf16, Point};
pub use edit::TextEdit;
pub use text_source::TextSource;
