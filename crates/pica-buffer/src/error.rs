//! Error types for buffer operations.

use crate::coords::BufferOffset;

/// A byte range or offset that cannot be used against the current text.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RangeError {
    /// The range ends before it starts.
    #[error("range {start:?}..{end:?} ends before it starts")]
    Inverted {
        /// The start of the offending range.
        start: BufferOffset,
        /// The end of the offending range.
        end: BufferOffset,
    },
    /// The offset lies past the end of the text.
    #[error("offset {offset:?} is past the end of the text ({len} bytes)")]
    OutOfBounds {
        /// The offending offset.
        offset: BufferOffset,
        /// The length of the text in bytes.
        len: usize,
    },
    /// The offset falls inside a multi-byte UTF-8 character.
    #[error("offset {offset:?} is not on a UTF-8 character boundary")]
    NotCharBoundary {
        /// The offending offset.
        offset: BufferOffset,
    },
}

/// A batch of [`TextEdit`](crate::TextEdit)s that cannot be applied.
///
/// Batches are validated completely before any edit is applied, so the text is
/// untouched whenever this error is returned.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum EditError {
    /// The range of one edit is invalid for the pre-edit text.
    #[error("edit #{index} has an invalid range: {source}")]
    InvalidRange {
        /// The position of the edit inside the batch.
        index: usize,
        /// Why the range is invalid.
        #[source]
        source: RangeError,
    },
    /// An edit starts before the previous edit ends, so the batch is either
    /// not sorted ascending or contains overlapping ranges.
    #[error("edit #{index} starts before the end of edit #{previous}")]
    Overlapping {
        /// The position of the offending edit inside the batch.
        index: usize,
        /// The position of the edit it overlaps or precedes.
        previous: usize,
    },
}

/// A [`Transaction`](crate::Transaction) that cannot be applied.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum TransactionError {
    /// A precomputed edit was built on a different snapshot.
    #[error("the document changed while preparing the edit")]
    SnapshotMismatch,
    /// The edit batch is invalid for the current text.
    #[error(transparent)]
    Edit(#[from] EditError),
    /// The selection after the transaction is not valid for the new text.
    #[error("selection is invalid for the edited text: {0}")]
    Selection(#[from] RangeError),
}

/// File bytes that cannot be decoded into buffer text.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum DecodeError {
    /// The bytes are not valid UTF-8.
    #[error("invalid UTF-8 at byte {position} of the file")]
    InvalidUtf8 {
        /// Index of the first invalid byte in the input, counting a BOM.
        position: usize,
    },
}
