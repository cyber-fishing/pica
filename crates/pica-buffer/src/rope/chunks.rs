//! Borrowing iteration over the chunks of a [`Rope`].

use std::ops::Range;

use super::Rope;
use super::summary::Chunk;
use crate::bias::Bias;
use crate::coords::BufferOffset;
use crate::sum_tree::{Cursor, Dimension};

/// An iterator over the text of a byte range of a [`Rope`], one borrowed
/// chunk at a time. Every yielded slice is non-empty.
///
/// Created by [`Rope::chunks`] and [`Rope::chunks_in_range`].
pub struct Chunks<'a> {
    cursor: Cursor<'a, Chunk>,
    range: Range<BufferOffset>,
}

impl<'a> Chunks<'a> {
    /// `range` must already be clamped and clipped to character boundaries.
    pub(super) fn new(rope: &'a Rope, range: Range<BufferOffset>) -> Self {
        let mut cursor = rope.tree.cursor();
        cursor.seek(&range.start, Bias::Right);
        Self { cursor, range }
    }
}

impl<'a> Iterator for Chunks<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<&'a str> {
        let chunk = self.cursor.item()?.as_str();
        let chunk_start = BufferOffset::from_summary(self.cursor.start());
        if chunk_start >= self.range.end {
            return None;
        }
        self.cursor.next();
        let from = self.range.start.bytes_since(chunk_start);
        let to = self.range.end.bytes_since(chunk_start).min(chunk.len());
        chunk.get(from..to).filter(|piece| !piece.is_empty())
    }
}
