//! Coordinate conversions and boundary queries on a [`Rope`]. All O(log N).

use std::ops::Range;

use super::Rope;
use crate::bias::Bias;
use crate::coords::{BufferOffset, OffsetUtf16, Point};
use crate::sum_tree::Dimension;

impl Rope {
    /// Returns the position just past the last character.
    #[must_use]
    pub fn max_point(&self) -> Point {
        Point::from_summary(self.summary())
    }

    /// Returns the number of rows: one more than the number of `\n` bytes.
    #[must_use]
    pub fn line_count(&self) -> usize {
        self.summary().lines + 1
    }

    /// Returns `true` when `offset` is inside the text (the end included) and
    /// not inside a multi-byte character.
    #[must_use]
    pub fn is_char_boundary(&self, offset: BufferOffset) -> bool {
        if offset.get() >= self.len() {
            return offset.get() == self.len();
        }
        self.chunk_at_offset(offset, Bias::Right)
            .is_some_and(|(start, chunk)| chunk.is_char_boundary(offset.bytes_since(start)))
    }

    /// Clamps `offset` to the text and moves it to a character boundary:
    /// [`Bias::Left`] to the start of the character it falls in,
    /// [`Bias::Right`] to its end.
    #[must_use]
    pub fn clip_offset(&self, offset: BufferOffset, bias: Bias) -> BufferOffset {
        if offset.get() >= self.len() {
            return self.end();
        }
        let Some((start, chunk)) = self.chunk_at_offset(offset, Bias::Right) else {
            return self.end();
        };
        // Chunks never split a character, so the boundary sought lies inside
        // this chunk or at its end.
        let mut local = offset.bytes_since(start);
        match bias {
            Bias::Left => {
                while !chunk.is_char_boundary(local) {
                    local -= 1;
                }
            }
            Bias::Right => {
                while !chunk.is_char_boundary(local) {
                    local += 1;
                }
            }
        }
        start + local
    }

    /// Converts a byte offset to a row and byte column.
    ///
    /// Offsets past the end are clamped to the end. The column counts every
    /// byte from the row start, so an offset between `\r` and `\n` has the
    /// column of the `\n`.
    #[must_use]
    pub fn offset_to_point(&self, offset: BufferOffset) -> Point {
        let offset = offset.min(self.end());
        let Some((before, chunk)) = self.locate(offset, Bias::Right) else {
            return self.max_point();
        };
        let start = BufferOffset::new(before.len_utf8);
        let mut point = Point::from_summary(&before);
        let prefix = chunk
            .as_bytes()
            .get(..offset.bytes_since(start))
            .unwrap_or_default();
        for &byte in prefix {
            if byte == b'\n' {
                point.row = point.row.saturating_add(1);
                point.column = 0;
            } else {
                point.column = point.column.saturating_add(1);
            }
        }
        point
    }

    /// Converts a row and byte column to a byte offset.
    ///
    /// A row past the last one maps to the end of the text. A column past the
    /// row's content (see [`Rope::line_range`]) is clamped to the end of the
    /// content, and a column inside a character is moved to its start.
    #[must_use]
    pub fn point_to_offset(&self, point: Point) -> BufferOffset {
        let Some(range) = self.line_range(point.row) else {
            return self.end();
        };
        let column = usize::try_from(point.column).unwrap_or(usize::MAX);
        let offset = range.start + column.min(BufferOffset::range_len(&range));
        self.clip_offset(offset, Bias::Left)
    }

    /// Returns the byte range of row `row`, excluding its `\n` or `\r\n`
    /// terminator, or `None` when the row does not exist.
    #[must_use]
    pub fn line_range(&self, row: u32) -> Option<Range<BufferOffset>> {
        let start = self.row_start(row)?;
        let end = match row.checked_add(1).and_then(|next| self.row_start(next)) {
            Some(next_start) => {
                // `next_start` is just past a `\n`; drop it and a preceding `\r`.
                let newline = next_start.saturating_sub(1);
                if newline > start && self.byte_before(newline) == Some(b'\r') {
                    newline.saturating_sub(1)
                } else {
                    newline
                }
            }
            None => self.end(),
        };
        Some(start..end)
    }

    /// Converts a byte offset to a UTF-16 offset. Offsets past the end are
    /// clamped, and an offset inside a character counts as its start.
    #[must_use]
    pub fn offset_to_utf16(&self, offset: BufferOffset) -> OffsetUtf16 {
        let offset = self.clip_offset(offset, Bias::Left);
        let Some((before, chunk)) = self.locate(offset, Bias::Right) else {
            return OffsetUtf16::new(self.summary().len_utf16);
        };
        let prefix = chunk
            .get(..offset.get().saturating_sub(before.len_utf8))
            .unwrap_or_default();
        OffsetUtf16::new(before.len_utf16 + prefix.encode_utf16().count())
    }

    /// Converts a UTF-16 offset to a byte offset. Offsets past the end are
    /// clamped, and an offset between the two halves of a surrogate pair maps
    /// to the start of that character.
    #[must_use]
    pub fn utf16_to_offset(&self, offset: OffsetUtf16) -> BufferOffset {
        let mut cursor = self.tree.cursor();
        cursor.seek(&offset, Bias::Right);
        let Some(chunk) = cursor.item() else {
            return self.end();
        };
        let mut bytes = BufferOffset::from_summary(cursor.start());
        let mut units = OffsetUtf16::from_summary(cursor.start()).get();
        for character in chunk.as_str().chars() {
            units += character.len_utf16();
            if units > offset.get() {
                break;
            }
            bytes += character.len_utf8();
        }
        bytes
    }

    /// Returns the offset where row `row` starts, or `None` past the last row.
    fn row_start(&self, row: u32) -> Option<BufferOffset> {
        if row == 0 {
            return Some(BufferOffset::ZERO);
        }
        if usize::try_from(row).map_or(true, |row| row > self.summary().lines) {
            return None;
        }
        // With `Bias::Left` the cursor stops on the chunk whose end first
        // reaches `(row, 0)`, i.e. the chunk holding the `\n` that ends row
        // `row - 1`; every earlier chunk ends on an earlier row.
        let mut cursor = self.tree.cursor();
        cursor.seek(&Point::new(row, 0), Bias::Left);
        let chunk = cursor.item()?;
        let chunk_start = BufferOffset::from_summary(cursor.start());
        let newlines_needed = row.saturating_sub(Point::from_summary(cursor.start()).row);
        let index = chunk
            .as_str()
            .bytes()
            .enumerate()
            .filter(|&(_, byte)| byte == b'\n')
            .nth(usize::try_from(newlines_needed).ok()?.checked_sub(1)?)
            .map(|(index, _)| index)?;
        Some(chunk_start + index + 1)
    }

    /// Returns the byte just before `offset`, if any.
    fn byte_before(&self, offset: BufferOffset) -> Option<u8> {
        if offset == BufferOffset::ZERO {
            return None;
        }
        let (start, chunk) = self.chunk_at_offset(offset, Bias::Left)?;
        chunk
            .as_bytes()
            .get(offset.bytes_since(start).checked_sub(1)?)
            .copied()
    }
}
