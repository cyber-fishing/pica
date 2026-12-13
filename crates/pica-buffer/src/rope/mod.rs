//! The copy-on-write text rope.
//!
//! [`Rope`] stores UTF-8 text as bounded chunks in a [`SumTree`] whose nodes
//! cache a [`TextSummary`]. Cloning is O(1) and shares every node; edits copy
//! only the O(log N) nodes on the touched path, so old clones (for example
//! undo snapshots) are never affected.
//!
//! # Rows
//!
//! Rows are separated by `\n`. A `\r\n` pair is a single row break because it
//! ends in `\n`; a lone `\r` is *not* a row break inside the buffer (it is kept
//! verbatim and counted as ordinary line content). [`Rope::line_range`]
//! excludes both `\n` and `\r\n` terminators from a row's content.

mod chunks;
mod convert;
mod reader;
mod segment;
mod summary;
#[cfg(test)]
mod tests;

use std::borrow::Cow;
use std::fmt;
use std::ops::Range;

pub use chunks::Chunks;
pub use reader::RopeReader;
pub use summary::TextSummary;
use summary::{Chunk, chunk_text};

use crate::bias::Bias;
use crate::coords::BufferOffset;
use crate::edit::TextEdit;
use crate::error::{EditError, RangeError};
use crate::sum_tree::SumTree;
use crate::text_source::TextSource;

/// An immutable-by-sharing UTF-8 text buffer with O(log N) edits and
/// coordinate conversions.
///
/// See the [module documentation](self) for the row model.
#[derive(Clone, Default)]
pub struct Rope {
    tree: SumTree<Chunk>,
}

impl Rope {
    /// True only for copies of the very same immutable text snapshot.
    pub(crate) fn same_snapshot(&self, other: &Self) -> bool {
        self.tree.same_root(&other.tree)
    }

    /// Creates an empty rope.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the length in UTF-8 bytes. O(1).
    #[must_use]
    pub fn len(&self) -> usize {
        self.tree.summary().len_utf8
    }

    /// Returns `true` when the rope holds no text. O(1).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Returns the offset one past the last byte. O(1).
    #[must_use]
    pub fn end(&self) -> BufferOffset {
        BufferOffset::new(self.len())
    }

    /// Returns the summary of the whole text. O(1).
    #[must_use]
    pub fn summary(&self) -> &TextSummary {
        self.tree.summary()
    }

    /// Checks that `offset` lies inside the text and on a character boundary.
    ///
    /// # Errors
    ///
    /// Returns [`RangeError::OutOfBounds`] or [`RangeError::NotCharBoundary`].
    pub fn check_offset(&self, offset: BufferOffset) -> Result<(), RangeError> {
        if offset.get() > self.len() {
            return Err(RangeError::OutOfBounds {
                offset,
                len: self.len(),
            });
        }
        if !self.is_char_boundary(offset) {
            return Err(RangeError::NotCharBoundary { offset });
        }
        Ok(())
    }

    /// Checks that `range` is ordered, inside the text and on character
    /// boundaries.
    ///
    /// # Errors
    ///
    /// Returns the first problem found as a [`RangeError`].
    pub fn check_range(&self, range: &Range<BufferOffset>) -> Result<(), RangeError> {
        if range.end < range.start {
            return Err(RangeError::Inverted {
                start: range.start,
                end: range.end,
            });
        }
        self.check_offset(range.start)?;
        self.check_offset(range.end)
    }

    /// Replaces `range` with `text`. O(log N + |text|).
    ///
    /// # Errors
    ///
    /// Returns a [`RangeError`] and leaves the rope untouched when `range` is
    /// not valid for the current text.
    pub fn replace(&mut self, range: Range<BufferOffset>, text: &str) -> Result<(), RangeError> {
        self.check_range(&range)?;
        self.replace_unchecked(range, text);
        Ok(())
    }

    /// Applies a batch of edits expressed in pre-edit coordinates.
    ///
    /// The batch must be sorted by start offset and non-overlapping (an edit
    /// may start exactly where the previous one ends, which also allows
    /// several insertions at one offset; they appear in batch order). Every
    /// edit is validated before anything changes, so on error the rope is
    /// untouched. O(k log N + inserted bytes) for k edits.
    ///
    /// # Errors
    ///
    /// Returns [`EditError::InvalidRange`] for a range that is inverted, out
    /// of bounds or not on character boundaries, and
    /// [`EditError::Overlapping`] for an unsorted or overlapping batch.
    pub fn apply_edits(&mut self, edits: &[TextEdit]) -> Result<(), EditError> {
        self.validate_edits(edits)?;
        // Applying back to front keeps the pre-edit coordinates of the
        // remaining (earlier) edits valid.
        for edit in edits.iter().rev() {
            self.replace_unchecked(edit.range.clone(), &edit.replacement);
        }
        Ok(())
    }

    /// Checks a batch of edits against this text without applying it.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Rope::apply_edits`].
    pub fn validate_edits(&self, edits: &[TextEdit]) -> Result<(), EditError> {
        let mut previous_end = BufferOffset::ZERO;
        for (index, edit) in edits.iter().enumerate() {
            self.check_range(&edit.range)
                .map_err(|source| EditError::InvalidRange { index, source })?;
            if index > 0 && edit.range.start < previous_end {
                return Err(EditError::Overlapping {
                    index,
                    previous: index - 1,
                });
            }
            previous_end = edit.range.end;
        }
        Ok(())
    }

    /// Appends the text of `other`. O(log N), sharing `other`'s nodes.
    pub fn append(&mut self, other: &Self) {
        let left = std::mem::take(&mut self.tree);
        self.tree = join(left, "", other.tree.clone());
    }

    /// Returns the text in `range` as a new rope that shares structure with
    /// `self`. O(log N).
    ///
    /// The range is clamped to the text and its ends are clipped to character
    /// boundaries with [`Bias::Left`].
    #[must_use]
    pub fn sub_rope(&self, range: Range<BufferOffset>) -> Self {
        let start = self.clip_offset(range.start, Bias::Left);
        let end = self.clip_offset(range.end, Bias::Left).max(start);
        let mut result = self.clone();
        result.replace_unchecked(end..self.end(), "");
        result.replace_unchecked(BufferOffset::ZERO..start, "");
        result
    }

    /// Returns a [`TextSource`] over the text that caches the chunk it read
    /// last; prefer it for sequential readers such as parsing.
    #[must_use]
    pub fn reader(&self) -> RopeReader<'_> {
        RopeReader::new(self)
    }

    /// Iterates over all chunks in order.
    #[must_use]
    pub fn chunks(&self) -> Chunks<'_> {
        Chunks::new(self, BufferOffset::ZERO..self.end())
    }

    /// Iterates over the chunks covering `range`, trimmed to it.
    ///
    /// The range is clamped to the text and its ends are clipped to character
    /// boundaries with [`Bias::Left`]. O(log N) to start, O(1) per chunk.
    #[must_use]
    pub fn chunks_in_range(&self, range: Range<BufferOffset>) -> Chunks<'_> {
        let start = self.clip_offset(range.start, Bias::Left);
        let end = self.clip_offset(range.end, Bias::Left).max(start);
        Chunks::new(self, start..end)
    }

    /// Replaces a validated range. Keeps every chunk within the size bounds:
    /// the chunks touching the edit, plus one neighbour on each side, are
    /// re-cut together (see [`join`]).
    fn replace_unchecked(&mut self, range: Range<BufferOffset>, text: &str) {
        let (left, rest) = self.tree.split(&range.start, Bias::Right);
        let (_, right) = self.tree.split(&range.end, Bias::Right);

        let left_end = left.extent::<BufferOffset>();
        let mut middle = String::new();
        if left_end < range.start
            && let Some(chunk) = rest.first()
        {
            // `rest` starts with the chunk that contains `range.start`.
            middle.push_str(
                chunk
                    .as_str()
                    .get(..range.start.bytes_since(left_end))
                    .unwrap_or(""),
            );
        }
        middle.push_str(text);

        let right_start = self
            .end()
            .saturating_sub(right.extent::<BufferOffset>().get());
        let right = match right.first() {
            Some(chunk) if right_start < range.end => {
                // `right` starts with the chunk that contains `range.end`.
                let cut = range.end.bytes_since(right_start);
                middle.push_str(chunk.as_str().get(cut..).unwrap_or(""));
                drop_first(&right)
            }
            _ => right,
        };
        self.tree = join(left, &middle, right);
    }

    /// Returns the chunk containing `offset` together with the summary of
    /// all text before it. `bias` picks between the two chunks that meet at
    /// a chunk boundary: `Right` returns the chunk starting at `offset`,
    /// `Left` the one ending there.
    fn locate(&self, offset: BufferOffset, bias: Bias) -> Option<(TextSummary, &str)> {
        let mut cursor = self.tree.cursor();
        cursor.seek(&offset, bias);
        let chunk = cursor.item()?;
        Some((*cursor.start(), chunk.as_str()))
    }

    /// Like [`Rope::locate`], returning the chunk's start offset.
    fn chunk_at_offset(&self, offset: BufferOffset, bias: Bias) -> Option<(BufferOffset, &str)> {
        self.locate(offset, bias)
            .map(|(before, chunk)| (BufferOffset::new(before.len_utf8), chunk))
    }
}

/// Removes the first chunk of `tree`. O(log N).
fn drop_first(tree: &SumTree<Chunk>) -> SumTree<Chunk> {
    match tree.first() {
        Some(first) => {
            tree.split(&BufferOffset::new(first.as_str().len()), Bias::Right)
                .1
        }
        None => SumTree::new(),
    }
}

/// Concatenates `left`, `middle` and `right`, re-cutting `middle` together
/// with the last chunk of `left` and the first chunk of `right`.
///
/// Every chunk of a rope is at least `MIN_CHUNK` bytes unless the rope is a
/// single chunk. If either neighbour exists the re-cut text is therefore at
/// least `MIN_CHUNK` bytes long and `chunk_text` cuts it into in-bound
/// chunks; otherwise the re-cut text is the whole rope, which may legitimately
/// be one short chunk. O(log N + |middle|).
fn join(left: SumTree<Chunk>, middle: &str, right: SumTree<Chunk>) -> SumTree<Chunk> {
    let mut text = String::with_capacity(middle.len() + 2 * summary::MAX_CHUNK);
    let left = match left.last() {
        Some(last) => {
            text.push_str(last.as_str());
            let keep = left
                .extent::<BufferOffset>()
                .saturating_sub(last.as_str().len());
            left.split(&keep, Bias::Right).0
        }
        None => left,
    };
    text.push_str(middle);
    if let Some(first) = right.first() {
        text.push_str(first.as_str());
    }
    let right = drop_first(&right);

    let chunks = chunk_text(&text);
    // `chunk_text` cuts `text` into `n` near-equal pieces, so each is at most
    // `MAX_CHUNK` bytes and, when `n >= 2`, more than `MIN_CHUNK` bytes (see
    // its documentation). With `n == 1` the single piece may be short, which
    // is only legitimate when `join` found no neighbour chunks to keep, i.e.
    // `left` and `right` are both empty; otherwise `text` already holds the
    // neighbouring chunk(s) and so exceeds `MIN_CHUNK` on its own.
    debug_assert!(
        chunks
            .iter()
            .all(|chunk| chunk.as_str().len() <= summary::MAX_CHUNK
                && (chunk.as_str().len() >= summary::MIN_CHUNK
                    || (left.is_empty() && right.is_empty() && chunks.len() == 1))),
        "re-cut chunks must respect the size bounds"
    );
    let mut tree = left;
    tree.extend(chunks);
    tree.append(right);
    tree
}

impl TextSource for Rope {
    fn find_literal(&self, needle: &str) -> Option<BufferOffset> {
        if needle.len() > self.len() {
            return None;
        }
        crate::text_source::find_in_chunks(self.chunks(), needle)
    }

    fn len(&self) -> usize {
        Self::len(self)
    }

    fn chunk_at(&self, offset: BufferOffset) -> &str {
        self.chunk_at_offset(offset, Bias::Right)
            .and_then(|(start, chunk)| chunk.get(offset.bytes_since(start)..))
            .unwrap_or_default()
    }

    fn slice(&self, range: Range<BufferOffset>) -> Cow<'_, str> {
        // One descent finds the chunk and most ranges end inside it; a range
        // with an end off a character boundary falls through to the clipping
        // path below.
        let end = range.end.max(range.start);
        if let Some((chunk_start, chunk)) = self.chunk_at_offset(range.start, Bias::Right)
            && let Some(inside) =
                chunk.get(range.start.bytes_since(chunk_start)..end.bytes_since(chunk_start))
        {
            return Cow::Borrowed(inside);
        }
        let start = self.clip_offset(range.start, Bias::Left);
        let end = self.clip_offset(end, Bias::Left).max(start);
        let mut chunks = self.chunks_in_range(start..end);
        let Some(first) = chunks.next() else {
            return Cow::Borrowed("");
        };
        let mut text = String::with_capacity(BufferOffset::range_len(&(start..end)));
        text.push_str(first);
        text.extend(chunks);
        Cow::Owned(text)
    }
}

impl From<&str> for Rope {
    fn from(text: &str) -> Self {
        Self {
            tree: chunk_text(text).into_iter().collect(),
        }
    }
}

impl From<String> for Rope {
    fn from(text: String) -> Self {
        Self::from(text.as_str())
    }
}

impl From<&String> for Rope {
    fn from(text: &String) -> Self {
        Self::from(text.as_str())
    }
}

impl fmt::Display for Rope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.chunks().try_for_each(|chunk| f.write_str(chunk))
    }
}

impl fmt::Debug for Rope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.to_string(), f)
    }
}

impl PartialEq for Rope {
    /// Compares the text, regardless of how it is chunked. O(N).
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len()
            && self
                .chunks()
                .flat_map(str::bytes)
                .eq(other.chunks().flat_map(str::bytes))
    }
}

impl Eq for Rope {}

impl PartialEq<str> for Rope {
    fn eq(&self, other: &str) -> bool {
        self.len() == other.len() && self.chunks().flat_map(str::bytes).eq(other.bytes())
    }
}

impl PartialEq<&str> for Rope {
    fn eq(&self, other: &&str) -> bool {
        self == *other
    }
}
