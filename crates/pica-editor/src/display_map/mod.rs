//! Display projection: buffer-coordinate folds resolved on demand per block
//! (docs §6).
//!
//! Some buffer ranges are *folds*: they are shown as `display_len` display
//! bytes instead of their buffer bytes, where `0` hides them. Everything
//! outside folds maps one to one. In `LiveWysiwyg` mode the folds are the
//! Markdown syntax (heading markers, emphasis delimiters, link targets, ...)
//! of every block the caret is not touching, except container markers (quote,
//! list, task checkbox and continuation prefix), which are always folded
//! because the canvas draws bullets, checkboxes and quote bars from
//! structure; `RawSource` has none.
//!
//! [`ViewportProjection`] resolves only the top-level blocks that a caller
//! queries through [`FoldSource`], keeping a bounded per-block fold cache so
//! large documents never pay for offscreen inline resolution.

mod block;
mod candidates;
mod movement;
mod reveal;
mod rules;
mod viewport;

use std::ops::Range;

use pica_buffer::BufferOffset;

pub use movement::{Direction, caret_step};
pub use viewport::{FoldSource, ViewportProjection};

/// What a fold hides. Only informs how a UI draws or edits the fold's
/// neighbourhood; mapping treats every kind alike.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FoldKind {
    /// A heading, quote, list, task or continuation-line marker.
    BlockMarker,
    /// An emphasis, strong, strikethrough, super/subscript or code span
    /// delimiter.
    InlineDelimiter,
    /// The brackets and target of a link or image around its text.
    LinkTarget,
    /// An opening or closing code fence line.
    CodeFence,
    /// The backslash of an escape.
    Escape,
}

/// A buffer range shown as `display_len` display bytes instead.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fold {
    /// The folded buffer range; never empty.
    pub range: Range<BufferOffset>,
    /// How many display bytes replace the range; `0` hides it.
    pub display_len: usize,
    /// What the fold hides.
    pub kind: FoldKind,
}
