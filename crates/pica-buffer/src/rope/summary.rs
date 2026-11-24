//! Rope chunks, their [`TextSummary`] and the seekable text dimensions.

use std::sync::Arc;

use crate::coords::{BufferOffset, OffsetUtf16, Point};
use crate::sum_tree::{Dimension, Item, Summary};

/// Largest chunk, in bytes. Unit tests use tiny chunks so that short inputs
/// already span many chunks and many tree nodes.
#[cfg(not(test))]
pub(super) const MAX_CHUNK: usize = 1024;
#[cfg(test)]
pub(super) const MAX_CHUNK: usize = 32;

/// Smallest chunk, in bytes, except that a rope made of a single chunk may be
/// shorter. [`chunk_text`] guarantees it for every input of at least this
/// length (see the bound derived there).
pub(super) const MIN_CHUNK: usize = (MAX_CHUNK - 4) / 2 - 4;

/// A non-empty run of text stored as one item of the rope's tree.
///
/// Chunks are `Arc`-shared so that copying a tree node on write (and keeping
/// undo snapshots) never copies text.
#[derive(Clone, Debug)]
pub(super) struct Chunk(pub(super) Arc<str>);

impl Chunk {
    pub(super) fn as_str(&self) -> &str {
        &self.0
    }
}

impl Item for Chunk {
    type Summary = TextSummary;

    fn summary(&self) -> TextSummary {
        TextSummary::from_text(self.as_str())
    }
}

/// Aggregate metrics of a run of text, cached at every node of the rope.
///
/// Rows are separated by `\n` only. A `\r\n` pair therefore counts as one
/// break (it ends in `\n`), while a lone `\r` is ordinary text and does not
/// start a new row. Line lengths are in UTF-8 bytes and exclude the `\n` but
/// include a `\r` that precedes it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct TextSummary {
    /// Length in UTF-8 bytes.
    pub len_utf8: usize,
    /// Length in UTF-16 code units.
    pub len_utf16: usize,
    /// Number of `\n` bytes.
    pub lines: usize,
    /// Bytes before the first `\n` (the whole length when there is none).
    pub first_line_len: usize,
    /// Bytes after the last `\n` (the whole length when there is none).
    pub last_line_len: usize,
    /// Length of the longest line, in bytes.
    pub max_line_len: usize,
}

impl TextSummary {
    /// Computes the summary of `text`. O(n).
    #[must_use]
    pub fn from_text(text: &str) -> Self {
        let mut lines = 0;
        let mut first_line_len = None;
        let mut max_line_len = 0;
        let mut line_start = 0;
        for (index, byte) in text.bytes().enumerate() {
            if byte == b'\n' {
                let line_len = index - line_start;
                first_line_len.get_or_insert(line_len);
                max_line_len = max_line_len.max(line_len);
                lines += 1;
                line_start = index + 1;
            }
        }
        let last_line_len = text.len() - line_start;
        Self {
            len_utf8: text.len(),
            len_utf16: text.chars().map(char::len_utf16).sum(),
            lines,
            first_line_len: first_line_len.unwrap_or(last_line_len),
            last_line_len,
            max_line_len: max_line_len.max(last_line_len),
        }
    }
}

impl Summary for TextSummary {
    fn add_summary(&mut self, other: &Self) {
        self.max_line_len = self
            .max_line_len
            .max(other.max_line_len)
            .max(self.last_line_len + other.first_line_len);
        if self.lines == 0 {
            self.first_line_len += other.first_line_len;
        }
        if other.lines == 0 {
            self.last_line_len += other.last_line_len;
        } else {
            self.last_line_len = other.last_line_len;
        }
        self.len_utf8 += other.len_utf8;
        self.len_utf16 += other.len_utf16;
        self.lines += other.lines;
    }
}

impl Dimension<TextSummary> for BufferOffset {
    fn accumulate(&mut self, summary: &TextSummary) {
        *self += summary.len_utf8;
    }
}

impl Dimension<TextSummary> for OffsetUtf16 {
    fn accumulate(&mut self, summary: &TextSummary) {
        *self = Self::new(self.get() + summary.len_utf16);
    }
}

impl Dimension<TextSummary> for Point {
    fn accumulate(&mut self, summary: &TextSummary) {
        if summary.lines == 0 {
            self.column = self
                .column
                .saturating_add(saturating_u32(summary.last_line_len));
        } else {
            self.row = self.row.saturating_add(saturating_u32(summary.lines));
            self.column = saturating_u32(summary.last_line_len);
        }
    }
}

/// Converts a count to `u32`, saturating. Rows and columns beyond `u32::MAX`
/// would need a document of more than 4 GiB.
pub(super) fn saturating_u32(value: usize) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

/// Returns the smallest character boundary of `text` at or after `index`.
fn ceil_char_boundary(text: &str, index: usize) -> usize {
    (index..text.len())
        .find(|&candidate| text.is_char_boundary(candidate))
        .unwrap_or(text.len())
}

/// Cuts `text` into chunks of at most [`MAX_CHUNK`] bytes that never split a
/// character.
///
/// With `n = ceil(len / (MAX_CHUNK - 4))` pieces, cut `i` is the first
/// character boundary at or after `floor(i * len / n)`, which moves it forward
/// by at most three bytes. Every piece is therefore at most
/// `len / n + 4 <= MAX_CHUNK` bytes, and when `n >= 2` at least
/// `len / n - 4 > (MAX_CHUNK - 4) / 2 - 4 = MIN_CHUNK` bytes.
pub(super) fn chunk_text(text: &str) -> Vec<Chunk> {
    if text.is_empty() {
        return Vec::new();
    }
    let len = text.len();
    let pieces = len.div_ceil(MAX_CHUNK - 4);
    let mut chunks = Vec::with_capacity(pieces);
    let mut start = 0;
    for piece in 1..=pieces {
        let end = if piece == pieces {
            len
        } else {
            ceil_char_boundary(text, piece * len / pieces)
        };
        if let Some(slice) = text.get(start..end)
            && !slice.is_empty()
        {
            chunks.push(Chunk(Arc::from(slice)));
        }
        start = end;
    }
    chunks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_counts_lines_and_lengths() {
        let summary = TextSummary::from_text("ab\r\n你\n\r🙂");
        assert_eq!(summary.len_utf8, 3 + 1 + 3 + 1 + 1 + 4);
        assert_eq!(summary.len_utf16, 3 + 1 + 1 + 1 + 1 + 2);
        assert_eq!(summary.lines, 2);
        assert_eq!(summary.first_line_len, 3);
        assert_eq!(summary.last_line_len, 5);
        assert_eq!(summary.max_line_len, 5);
    }

    #[test]
    fn summaries_compose_like_concatenation() {
        let pieces = ["", "ab", "\n", "cde\r", "\nf", "ghij", "\n\n", "k"];
        for split in 0..pieces.len() {
            let left: String = pieces[..split].concat();
            let right: String = pieces[split..].concat();
            let mut combined = TextSummary::from_text(&left);
            combined.add_summary(&TextSummary::from_text(&right));
            assert_eq!(combined, TextSummary::from_text(&pieces.concat()));
        }
    }

    #[test]
    fn chunking_respects_bounds_and_boundaries() {
        let text = "a你🙂\u{301}".repeat(40);
        for len in 0..text.len() {
            let Some(prefix) = text.get(..len) else {
                continue;
            };
            let chunks = chunk_text(prefix);
            let joined: String = chunks.iter().map(Chunk::as_str).collect();
            assert_eq!(joined, prefix);
            for chunk in &chunks {
                assert!(chunk.as_str().len() <= MAX_CHUNK);
                assert!(chunks.len() == 1 || chunk.as_str().len() >= MIN_CHUNK);
            }
        }
    }
}
