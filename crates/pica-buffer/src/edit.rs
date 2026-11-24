//! The atomic unit of text change.

use std::ops::Range;

use serde::{Deserialize, Serialize};

use crate::anchor::map_through_replacement;
use crate::bias::Bias;
use crate::coords::BufferOffset;

/// Replaces the bytes in `range` with `replacement`.
///
/// `range` is expressed in the coordinates of the text *before* the edit and
/// must lie on UTF-8 character boundaries. Insertions use an empty range and
/// deletions use an empty replacement.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TextEdit {
    /// The byte range to replace, in pre-edit coordinates.
    pub range: Range<BufferOffset>,
    /// The text that takes the place of `range`.
    pub replacement: String,
}

impl TextEdit {
    /// Replaces `range` with `replacement`.
    #[must_use]
    pub fn replace(range: Range<BufferOffset>, replacement: impl Into<String>) -> Self {
        Self {
            range,
            replacement: replacement.into(),
        }
    }

    /// Inserts `text` at `at` without removing anything.
    #[must_use]
    pub fn insert(at: BufferOffset, text: impl Into<String>) -> Self {
        Self::replace(at..at, text)
    }

    /// Deletes `range`.
    #[must_use]
    pub fn delete(range: Range<BufferOffset>) -> Self {
        Self::replace(range, String::new())
    }

    /// Returns the number of bytes this edit removes.
    #[must_use]
    pub fn removed_len(&self) -> usize {
        BufferOffset::range_len(&self.range)
    }

    /// Returns the number of bytes this edit inserts.
    #[must_use]
    pub fn inserted_len(&self) -> usize {
        self.replacement.len()
    }

    /// Returns `true` when applying the edit cannot change the text.
    #[must_use]
    pub fn is_noop(&self) -> bool {
        self.removed_len() == 0 && self.replacement.is_empty()
    }
}

/// The hull of a change: bytes `[start, old_end)` of the old text became
/// `[start, new_end)` of the new text.
///
/// Everything before `start` and everything from `old_end` (old) / `new_end`
/// (new) on is unchanged. It is what incremental reparsing and other panes'
/// selection mapping need after an undo or redo.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct InputEdit {
    /// Start of the changed span, the same in the old and the new text.
    pub start: BufferOffset,
    /// End of the changed span in the old text.
    pub old_end: BufferOffset,
    /// End of the changed span in the new text.
    pub new_end: BufferOffset,
}

impl InputEdit {
    /// Returns the smallest hull covering a sorted, non-overlapping batch in
    /// pre-edit coordinates, or `None` if the batch is empty or all no-ops.
    #[must_use]
    pub fn covering(edits: &[TextEdit]) -> Option<Self> {
        let mut changing = edits.iter().filter(|edit| !edit.is_noop());
        let first = changing.next()?;
        let last = changing.next_back().unwrap_or(first);
        let inserted: usize = edits.iter().map(TextEdit::inserted_len).sum();
        let removed: usize = edits.iter().map(TextEdit::removed_len).sum();
        let old_end = last.range.end;
        let new_end = BufferOffset::new(
            old_end
                .get()
                .saturating_add(inserted)
                .saturating_sub(removed),
        );
        Some(Self {
            start: first.range.start,
            old_end,
            new_end,
        })
    }

    /// Returns the hull of applying `self` and then `later`, where `later` is
    /// expressed in the coordinates of the text `self` produced.
    #[must_use]
    pub fn then(self, later: Self) -> Self {
        let old_end = if later.old_end >= self.new_end {
            self.old_end + later.old_end.bytes_since(self.new_end)
        } else {
            self.old_end
        };
        let new_end = if self.new_end >= later.old_end {
            later.new_end + self.new_end.bytes_since(later.old_end)
        } else {
            later.new_end
        };
        Self {
            start: self.start.min(later.start),
            old_end,
            new_end,
        }
    }

    /// Returns the hull of the reverse change (new text back to old text).
    #[must_use]
    pub fn inverse(self) -> Self {
        Self {
            start: self.start,
            old_end: self.new_end,
            new_end: self.old_end,
        }
    }

    /// Maps an offset in the old text to the new text, as
    /// [`transform_offset`](crate::transform_offset) does for a single edit
    /// replacing `[start, old_end)` with `new_end - start` bytes.
    #[must_use]
    pub fn transform_offset(self, offset: BufferOffset, bias: Bias) -> BufferOffset {
        map_through_replacement(
            offset,
            bias,
            self.start,
            self.old_end,
            self.new_end.bytes_since(self.start),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constructors_describe_insert_delete_and_replace() {
        let at = BufferOffset::new(3);
        let insert = TextEdit::insert(at, "你好");
        assert_eq!((insert.removed_len(), insert.inserted_len()), (0, 6));

        let delete = TextEdit::delete(at..at + 4);
        assert_eq!((delete.removed_len(), delete.inserted_len()), (4, 0));
        assert!(!delete.is_noop());

        assert!(TextEdit::insert(at, "").is_noop());
    }
}
