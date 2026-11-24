//! The atomic unit of text change.

use std::ops::Range;

use serde::{Deserialize, Serialize};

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
