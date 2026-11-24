//! Errors reported while validating explicit folds.

/// Why a list of folds was rejected by
/// [`DisplayMap::from_folds`](super::DisplayMap::from_folds).
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum DisplayMapError {
    /// A fold's buffer range is empty or inverted.
    #[error("fold {index} has an empty or inverted buffer range")]
    EmptyFold {
        /// Position of the offending fold in the input.
        index: usize,
    },
    /// A fold starts before the previous fold starts.
    #[error("fold {index} is not sorted by start offset")]
    Unsorted {
        /// Position of the offending fold in the input.
        index: usize,
    },
    /// A fold starts before the previous fold ends.
    #[error("fold {index} overlaps the previous fold")]
    Overlap {
        /// Position of the offending fold in the input.
        index: usize,
    },
    /// A fold ends beyond the buffer.
    #[error("fold {index} ends at {end}, past the buffer length {buffer_len}")]
    OutOfRange {
        /// Position of the offending fold in the input.
        index: usize,
        /// The fold's end offset in bytes.
        end: usize,
        /// The buffer length in bytes.
        buffer_len: usize,
    },
}
