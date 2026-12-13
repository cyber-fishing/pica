//! A sequential reader over a [`Rope`] that remembers the chunk it read last.

use std::borrow::Cow;
use std::cell::Cell;
use std::ops::Range;

use super::Rope;
use crate::bias::Bias;
use crate::coords::BufferOffset;
use crate::text_source::TextSource;

/// The chunk the reader returned last, with the offset it starts at.
#[derive(Clone, Copy)]
struct Cached<'a> {
    start: usize,
    text: &'a str,
}

/// A [`TextSource`] over a [`Rope`] for readers that move mostly forward, such
/// as the block parser: reading again inside the chunk returned last costs a
/// comparison instead of a descent through the tree.
///
/// Created by [`Rope::reader`]. The cache is per reader, so a reader is not
/// `Sync`; make one per thread.
pub struct RopeReader<'a> {
    rope: &'a Rope,
    last: Cell<Option<Cached<'a>>>,
}

impl<'a> RopeReader<'a> {
    pub(super) fn new(rope: &'a Rope) -> Self {
        Self {
            rope,
            last: Cell::new(None),
        }
    }

    /// Like Rope::is_char_boundary, reusing the last chunk when validating
    /// sequential replacements. locate uses str::get and returns an empty
    /// slice for byte offsets inside a code point.
    pub(crate) fn is_char_boundary(&self, offset: BufferOffset) -> bool {
        offset == self.rope.end() || !self.locate(offset).is_empty()
    }

    /// The text from `offset` to the end of its chunk, and where the chunk
    /// starts; empty at or past the end of the text.
    fn locate(&self, offset: BufferOffset) -> &'a str {
        let at = offset.get();
        if let Some(cached) = self.last.get()
            && let Some(rest) = at
                .checked_sub(cached.start)
                .and_then(|inside| cached.text.get(inside..))
            && !rest.is_empty()
        {
            return rest;
        }
        let Some((start, chunk)) = self.rope.chunk_at_offset(offset, Bias::Right) else {
            return "";
        };
        self.last.set(Some(Cached {
            start: start.get(),
            text: chunk,
        }));
        chunk.get(offset.bytes_since(start)..).unwrap_or_default()
    }
}

impl TextSource for RopeReader<'_> {
    fn find_literal(&self, needle: &str) -> Option<BufferOffset> {
        self.rope.find_literal(needle)
    }

    fn len(&self) -> usize {
        self.rope.len()
    }

    fn chunk_at(&self, offset: BufferOffset) -> &str {
        self.locate(offset)
    }

    fn slice(&self, range: Range<BufferOffset>) -> Cow<'_, str> {
        let start = range.start.min(self.rope.end());
        let end = range.end.min(self.rope.end()).max(start);
        let first = self.locate(start);
        match first.get(..BufferOffset::range_len(&(start..end))) {
            Some(inside) => Cow::Borrowed(inside),
            None => self.rope.slice(start..end),
        }
    }
}
