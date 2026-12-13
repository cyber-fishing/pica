//! Text buffer foundation for Pica.
//!
//! The immutable copy-on-write [`Rope`] defined here is the single persistent
//! and runtime source of truth for document text. This crate also owns the
//! buffer coordinate newtypes, atomic transactions, offset anchors, selections
//! and the undo history. See `docs/architecture.zh-CN.md` §4 and §6.1. This
//! crate must never depend on `gpui`.
//!
//! - [`sum_tree`]: the generic persistent B-tree the rope is built on, reused
//!   by `pica-editor` for its display-map and height trees.
//! - [`Rope`]: chunked UTF-8 text with O(log N) edits, slicing and
//!   byte / row-column / UTF-16 conversions, plus UAX #29 grapheme and word
//!   stepping.
//! - [`transform_offset`], [`Selection`], [`SelectionSet`]:
//!   positions that follow edits.
//! - [`Transaction`] and [`UndoHistory`]: attributable atomic changes and
//!   snapshot-based undo with exact dirty tracking.
//! - [`BufferMetadata`]: BOM and line-ending detection with a byte-exact file
//!   round trip.

mod anchor;
mod bias;
mod bulk;
mod coords;
mod edit;
mod error;
mod history;
mod metadata;
mod rope;
mod selection;
pub mod sum_tree;
mod text_source;
mod transaction;

pub use anchor::{transform_offset, transform_offset_spans};
pub use bias::Bias;
pub use bulk::{BulkEdit, BulkEditBuilder, BulkPositions};
pub use coords::{BufferOffset, OffsetUtf16, Point};
pub use edit::{EditSpan, InputEdit, TextEdit};
pub use error::{DecodeError, EditError, RangeError, TransactionError};
pub use history::{HistoryChange, HistoryConfig, Revision, Snapshot, Timestamp, UndoHistory};
pub use metadata::{BufferMetadata, LineEnding};
pub use rope::{Chunks, Rope, RopeReader, TextSummary};
pub use selection::{Selection, SelectionSet};
pub use text_source::TextSource;
pub use transaction::{Transaction, TransactionOrigin, UndoPolicy};
