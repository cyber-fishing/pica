//! Strongly typed text coordinates.
//!
//! Pica keeps exactly two core coordinate spaces (`docs/architecture.zh-CN.md`
//! §6.1). This module defines the buffer-side one, plus the UTF-16 offset that
//! exists only at the OS input-method boundary. Display coordinates live in
//! `pica-editor`. Raw `usize` coordinates must never cross a crate boundary.

use std::ops::{Add, AddAssign, Range};

use serde::{Deserialize, Serialize};

/// A UTF-8 byte offset into the buffer text.
///
/// This is the coordinate used by transactions, selections, the syntax tree,
/// diagnostics, undo history, outline and search.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct BufferOffset(usize);

impl BufferOffset {
    /// The start of the buffer.
    pub const ZERO: Self = Self(0);

    /// Wraps a UTF-8 byte offset.
    #[must_use]
    pub const fn new(bytes: usize) -> Self {
        Self(bytes)
    }

    /// Returns the UTF-8 byte offset.
    #[must_use]
    pub const fn get(self) -> usize {
        self.0
    }

    /// Returns the number of bytes from `earlier` to `self`, or zero when
    /// `earlier` is past `self`.
    #[must_use]
    pub const fn bytes_since(self, earlier: Self) -> usize {
        self.0.saturating_sub(earlier.0)
    }

    /// Moves the offset back by `bytes`, stopping at the start of the buffer.
    #[must_use]
    pub const fn saturating_sub(self, bytes: usize) -> Self {
        Self(self.0.saturating_sub(bytes))
    }

    /// Returns the byte length of `range`, or zero for an inverted range.
    #[must_use]
    pub const fn range_len(range: &Range<Self>) -> usize {
        range.end.bytes_since(range.start)
    }
}

impl Add<usize> for BufferOffset {
    type Output = Self;

    fn add(self, bytes: usize) -> Self {
        Self(self.0 + bytes)
    }
}

impl AddAssign<usize> for BufferOffset {
    fn add_assign(&mut self, bytes: usize) {
        self.0 += bytes;
    }
}

/// An offset measured in UTF-16 code units.
///
/// Only the OS / GPUI input-handler boundary may use this type; it is converted
/// to and from [`BufferOffset`] through the rope's UTF-16 summary.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct OffsetUtf16(usize);

impl OffsetUtf16 {
    /// The start of the buffer.
    pub const ZERO: Self = Self(0);

    /// Wraps a UTF-16 code unit offset.
    #[must_use]
    pub const fn new(code_units: usize) -> Self {
        Self(code_units)
    }

    /// Returns the UTF-16 code unit offset.
    #[must_use]
    pub const fn get(self) -> usize {
        self.0
    }
}

/// A zero-based line and column position in the buffer.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub struct Point {
    /// Zero-based line number. Lines are separated by `\n` or `\r\n`.
    pub row: u32,
    /// UTF-8 bytes from the start of the line.
    pub column: u32,
}

impl Point {
    /// Creates a position from a zero-based row and a UTF-8 byte column.
    #[must_use]
    pub const fn new(row: u32, column: u32) -> Self {
        Self { row, column }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffer_offset_arithmetic_saturates_backwards() {
        let start = BufferOffset::new(4);
        let end = start + 6;
        assert_eq!(end.get(), 10);
        assert_eq!(end.bytes_since(start), 6);
        assert_eq!(start.bytes_since(end), 0);
        assert_eq!(start.saturating_sub(9), BufferOffset::ZERO);
        assert_eq!(BufferOffset::range_len(&(start..end)), 6);
    }

    #[test]
    fn points_order_by_row_then_column() {
        assert!(Point::new(1, 0) > Point::new(0, 99));
        assert!(Point::new(2, 3) < Point::new(2, 4));
    }
}
