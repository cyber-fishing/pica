//! Mapping buffer offsets through a batch of edits.
//!
//! When a [`Transaction`](crate::Transaction) is committed, its edits are
//! broadcast to every other pane on the document, which maps its selections
//! and scroll anchors through them with [`transform_offset`]
//! (`docs/architecture.zh-CN.md` §3.1).

use serde::{Deserialize, Serialize};

use crate::bias::Bias;
use crate::coords::BufferOffset;
use crate::edit::{EditSpan, InputEdit, TextEdit};

/// Maps `offset`, a position in the text before `edits`, to the matching
/// position in the text after them.
///
/// `edits` must be sorted, non-overlapping and in pre-edit coordinates, as
/// accepted by [`Rope::apply_edits`](crate::Rope::apply_edits). Each edit
/// replaces `[s, e)` with `n` bytes and maps `offset` as follows:
///
/// - `offset < s`: unchanged;
/// - `offset > e`: shifted by `n - (e - s)`;
/// - a pure insertion (`s == e`) at `offset == s`: [`Bias::Left`] stays before
///   the inserted text (`s`), [`Bias::Right`] goes after it (`s + n`);
/// - a non-empty range: `offset == s` maps to the start of the replacement
///   (`s`), `offset == e` to its end (`s + n`), and an offset strictly inside
///   the deleted text to `s` with `Left` and to `s + n` with `Right`.
///
/// The bias therefore only decides pure insertions and offsets inside deleted
/// text. When several edits of the batch touch the offset, `Left` takes the
/// first one and `Right` the last one. For a fixed bias the mapping is
/// monotonic, and a character boundary of the old text maps to a character
/// boundary of the new text.
///
/// The result is unspecified, but never panics, for a batch that breaks the
/// ordering contract.
#[must_use]
pub fn transform_offset(offset: BufferOffset, bias: Bias, edits: &[TextEdit]) -> BufferOffset {
    transform_offset_iter(offset, bias, edits.iter().map(EditSpan::from_text_edit))
}

/// Maps `offset` through a sorted, non-overlapping batch of coordinate-only
/// [`EditSpan`]s, using the exact same rules as [`transform_offset`].
#[must_use]
pub fn transform_offset_spans(
    offset: BufferOffset,
    bias: Bias,
    spans: &[EditSpan],
) -> BufferOffset {
    transform_offset_iter(offset, bias, spans.iter().copied())
}

fn transform_offset_iter(
    offset: BufferOffset,
    bias: Bias,
    spans: impl IntoIterator<Item = EditSpan>,
) -> BufferOffset {
    let mut removed = 0;
    let mut inserted = 0;
    let mut touched = None;
    for span in spans {
        if span.start > offset {
            break;
        }
        if span.old_end >= offset {
            let mapped =
                map_through_replacement(offset, bias, span.start, span.old_end, span.new_len);
            let shifted = mapped.saturating_sub(removed) + inserted;
            match bias {
                Bias::Left => return shifted,
                Bias::Right => touched = Some(shifted),
            }
        }
        removed += span.removed_len();
        inserted += span.inserted_len();
    }
    touched.unwrap_or_else(|| offset.saturating_sub(removed) + inserted)
}

/// Maps `offset` through the replacement of `[start, end)` by `new_len` bytes
/// (see [`transform_offset`] for the rule). This is the single place that
/// defines how a bias resolves; every offset mapping goes through it.
pub(crate) fn map_through_replacement(
    offset: BufferOffset,
    bias: Bias,
    start: BufferOffset,
    end: BufferOffset,
    new_len: usize,
) -> BufferOffset {
    let replacement_end = start + new_len;
    if offset < start {
        offset
    } else if offset > end {
        offset.saturating_sub(end.bytes_since(start)) + new_len
    } else if start == end {
        match bias {
            Bias::Left => start,
            Bias::Right => replacement_end,
        }
    } else if offset == start {
        start
    } else if offset == end {
        replacement_end
    } else {
        match bias {
            Bias::Left => start,
            Bias::Right => replacement_end,
        }
    }
}

/// A buffer position that remembers which side it sticks to when text is
/// inserted exactly at it.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub struct Anchor {
    /// The position in the current text.
    pub offset: BufferOffset,
    /// How the position resolves when an edit touches it; see
    /// [`transform_offset`].
    pub bias: Bias,
}

impl Anchor {
    /// Creates an anchor at `offset`.
    #[must_use]
    pub const fn new(offset: BufferOffset, bias: Bias) -> Self {
        Self { offset, bias }
    }

    /// Returns this anchor mapped through `edits`, keeping its bias.
    #[must_use]
    pub fn transform(self, edits: &[TextEdit]) -> Self {
        Self {
            offset: transform_offset(self.offset, self.bias, edits),
            bias: self.bias,
        }
    }

    /// Returns this anchor mapped through the change `edit`, keeping its
    /// bias.
    #[must_use]
    pub fn transform_input_edit(self, edit: InputEdit) -> Self {
        Self {
            offset: edit.transform_offset(self.offset, self.bias),
            bias: self.bias,
        }
    }

    /// Returns this anchor mapped through `spans`, keeping its bias.
    #[must_use]
    pub fn transform_spans(self, spans: &[EditSpan]) -> Self {
        Self {
            offset: transform_offset_spans(self.offset, self.bias, spans),
            bias: self.bias,
        }
    }
}
