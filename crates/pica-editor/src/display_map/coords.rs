//! Display-side text coordinates.
//!
//! `DisplayOffset` and `DisplayPoint` live in the post-projection text space.
//! They are deliberately not convertible to or from
//! [`BufferOffset`](pica_buffer::BufferOffset) except through a
//! [`DisplayMap`](super::DisplayMap), so the two spaces cannot be mixed up.

use std::ops::{Add, AddAssign, Range};

/// A UTF-8 byte offset into the display text produced by a
/// [`DisplayMap`](super::DisplayMap).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DisplayOffset(usize);

impl DisplayOffset {
    /// The start of the display text.
    pub const ZERO: Self = Self(0);

    /// Wraps a UTF-8 byte offset in display text.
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

    /// Moves the offset back by `bytes`, stopping at the start of the text.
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

impl Add<usize> for DisplayOffset {
    type Output = Self;

    fn add(self, bytes: usize) -> Self {
        Self(self.0 + bytes)
    }
}

impl AddAssign<usize> for DisplayOffset {
    fn add_assign(&mut self, bytes: usize) {
        self.0 += bytes;
    }
}

/// A zero-based display row and UTF-8 byte column in display text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DisplayPoint {
    /// Zero-based display row.
    pub row: u32,
    /// UTF-8 bytes from the start of the display row.
    pub column: u32,
}

impl DisplayPoint {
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
    fn display_offset_arithmetic_saturates_backwards() {
        let start = DisplayOffset::new(4);
        let end = start + 6;
        assert_eq!(end.get(), 10);
        assert_eq!(end.bytes_since(start), 6);
        assert_eq!(start.bytes_since(end), 0);
        assert_eq!(start.saturating_sub(9), DisplayOffset::ZERO);
        assert_eq!(DisplayOffset::range_len(&(start..end)), 6);
    }

    #[test]
    fn display_points_order_by_row_then_column() {
        assert!(DisplayPoint::new(1, 0) > DisplayPoint::new(0, 99));
        assert!(DisplayPoint::new(2, 3) < DisplayPoint::new(2, 4));
    }
}
