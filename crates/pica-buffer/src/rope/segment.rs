//! UAX #29 grapheme-cluster and word-boundary stepping over a [`Rope`].

use unicode_segmentation::{GraphemeCursor, GraphemeIncomplete, UnicodeSegmentation};

use super::Rope;
use crate::bias::Bias;
use crate::coords::BufferOffset;
use crate::text_source::TextSource;

/// Initial bytes of context on the short side of a word-boundary window. The
/// window grows (see [`Rope::next_word_boundary`]) until it is provably large
/// enough, so this is only a starting size.
const WORD_CONTEXT: usize = 64;

/// Size of the first window on the long side for word segmentation; windows
/// double until a trustworthy boundary is found.
const INITIAL_WORD_WINDOW: usize = 256;

/// Number of significant characters (ones that are not Format, Extend or ZWJ)
/// that must be visible on each side of a position for the windowed word
/// segmentation to agree with whole-text segmentation there. UAX #29 word
/// rules inspect at most two such characters on either side, and rule WB4
/// makes them skip any number of ignorable characters in between; one more is
/// kept as a margin.
const WORD_RULE_CHARS: usize = 3;

/// Returns `true` for a character that rule WB4 makes invisible to the word
/// rules (Format, Extend and ZWJ): it never breaks from a preceding
/// non-newline character, whereas every other character breaks from a comma.
fn is_word_ignorable(c: char) -> bool {
    if c.is_ascii() {
        return false;
    }
    let mut pair = String::with_capacity(5);
    pair.push(',');
    pair.push(c);
    pair.split_word_bound_indices().count() == 1
}

/// Returns `true` for a Regional Indicator code point (U+1F1E6..=U+1F1FF).
///
/// UAX #29 rules WB15/WB16 pair regional indicators from the start of their
/// run (skipping WB4 ignorables), so parity depends on the entire preceding
/// run rather than a bounded two-character lookbehind.
fn is_regional_indicator(c: char) -> bool {
    ('\u{1F1E6}'..='\u{1F1FF}').contains(&c)
}

/// Returns `true` when `chars` yields [`WORD_RULE_CHARS`] significant
/// characters (neither WB4-ignorable nor a Regional Indicator whose WB15/WB16
/// parity depends on earlier characters).
fn has_word_context(chars: impl Iterator<Item = char>) -> bool {
    chars
        .filter(|&c| !is_regional_indicator(c) && !is_word_ignorable(c))
        .take(WORD_RULE_CHARS)
        .count()
        == WORD_RULE_CHARS
}

impl Rope {
    /// Returns `true` when `offset` is an extended grapheme cluster boundary.
    /// The start and end of the text are boundaries; offsets past the end or
    /// inside a character are not.
    #[must_use]
    pub fn is_grapheme_boundary(&self, offset: BufferOffset) -> bool {
        if !self.is_char_boundary(offset) {
            return false;
        }
        let mut cursor = GraphemeCursor::new(offset.get(), self.len(), true);
        // At the end of the text there is no chunk after `offset`; it is a
        // boundary by definition.
        let Some((chunk_start, chunk)) = self.chunk_at_offset(offset, Bias::Right) else {
            return true;
        };
        loop {
            match cursor.is_boundary(chunk, chunk_start.get()) {
                Ok(is_boundary) => return is_boundary,
                Err(GraphemeIncomplete::PreContext(end)) => {
                    if !self.provide_context(&mut cursor, end) {
                        return true;
                    }
                }
                // `is_boundary` only asks for pre-context; the remaining
                // variants cannot occur with a chunk containing `offset`.
                Err(_) => return true,
            }
        }
    }

    /// Returns the first grapheme cluster boundary after `offset`, or the end
    /// of the text. `offset` is first clamped and clipped to a character
    /// boundary with [`Bias::Left`].
    #[must_use]
    pub fn next_grapheme_boundary(&self, offset: BufferOffset) -> BufferOffset {
        self.step_grapheme(self.clip_offset(offset, Bias::Left), Direction::Next)
    }

    /// Returns the last grapheme cluster boundary before `offset`, or zero.
    /// `offset` is first clamped and clipped to a character boundary with
    /// [`Bias::Right`].
    #[must_use]
    pub fn prev_grapheme_boundary(&self, offset: BufferOffset) -> BufferOffset {
        self.step_grapheme(self.clip_offset(offset, Bias::Right), Direction::Prev)
    }

    /// Returns the first UAX #29 word boundary after `offset`, or the end of
    /// the text.
    ///
    /// Segmentation runs on a window around `offset`. A window result is only
    /// trusted once, on each side, the window reaches the end of the text or
    /// holds enough significant characters (not Format, Extend or ZWJ, which
    /// rule WB4 skips without limit); otherwise the window doubles. Ordinary
    /// text therefore costs a window of a few hundred bytes, and only
    /// pathological runs of ignorable characters pay more.
    ///
    /// The result is always a grapheme cluster boundary: word rules ignore
    /// extenders, so a raw word boundary can fall inside a cluster (for
    /// example between regional indicators that follow a combining mark);
    /// such a boundary is moved forward to the end of its cluster.
    #[must_use]
    pub fn next_word_boundary(&self, offset: BufferOffset) -> BufferOffset {
        let offset = self.clip_offset(offset, Bias::Left);
        let mut behind = WORD_CONTEXT;
        let mut ahead = INITIAL_WORD_WINDOW;
        loop {
            let start = self.grapheme_floor(offset.saturating_sub(behind));
            let end = self.grapheme_ceil(offset + ahead);
            let window = self.slice(start..end);
            let at_end = end == self.end();
            let found = window
                .split_word_bound_indices()
                .map(|(index, _)| start + index)
                .chain(at_end.then_some(end))
                .find(|&boundary| boundary > offset);
            // Every position in `offset..=boundary` must see enough context:
            // behind `offset` bounds all of them from the left, ahead of
            // `boundary` from the right.
            let trusted = |boundary: BufferOffset| {
                (start == BufferOffset::ZERO
                    || window
                        .get(..offset.bytes_since(start))
                        .is_some_and(|before| has_word_context(before.chars().rev())))
                    && (at_end
                        || window
                            .get(boundary.bytes_since(start)..)
                            .is_some_and(|after| has_word_context(after.chars())))
            };
            match found {
                Some(boundary) if trusted(boundary) => return self.grapheme_ceil(boundary),
                // Only `offset == end` finds no boundary once the window reaches the end.
                None if at_end => return end,
                _ => {
                    behind = behind.saturating_mul(2);
                    ahead = ahead.saturating_mul(2);
                }
            }
        }
    }

    /// Returns the last UAX #29 word boundary before `offset`, or zero.
    ///
    /// The window grows exactly as for [`Rope::next_word_boundary`].
    ///
    /// The result is always a grapheme cluster boundary; a raw word boundary
    /// inside a cluster is moved back to the start of that cluster.
    #[must_use]
    pub fn prev_word_boundary(&self, offset: BufferOffset) -> BufferOffset {
        let offset = self.clip_offset(offset, Bias::Right);
        let mut ahead = WORD_CONTEXT;
        let mut behind = INITIAL_WORD_WINDOW;
        loop {
            let start = self.grapheme_floor(offset.saturating_sub(behind));
            let end = self.grapheme_ceil(offset + ahead);
            let window = self.slice(start..end);
            let at_start = start == BufferOffset::ZERO;
            let found = window
                .split_word_bound_indices()
                .map(|(index, _)| start + index)
                .take_while(|&boundary| boundary < offset)
                .last();
            // Mirror image of the forward search: ahead of `offset` bounds
            // every position in `boundary..=offset` from the right, behind
            // `boundary` from the left.
            let trusted = |boundary: BufferOffset| {
                (end == self.end()
                    || window
                        .get(offset.bytes_since(start)..)
                        .is_some_and(|after| has_word_context(after.chars())))
                    && (at_start
                        || window
                            .get(..boundary.bytes_since(start))
                            .is_some_and(|before| has_word_context(before.chars().rev())))
            };
            match found {
                Some(boundary) if trusted(boundary) => return self.grapheme_floor(boundary),
                None if at_start => return BufferOffset::ZERO,
                _ => {
                    behind = behind.saturating_mul(2);
                    ahead = ahead.saturating_mul(2);
                }
            }
        }
    }

    /// Returns the largest grapheme boundary at or before `offset`.
    fn grapheme_floor(&self, offset: BufferOffset) -> BufferOffset {
        let offset = self.clip_offset(offset, Bias::Left);
        if self.is_grapheme_boundary(offset) {
            offset
        } else {
            self.step_grapheme(offset, Direction::Prev)
        }
    }

    /// Returns the smallest grapheme boundary at or after `offset`.
    fn grapheme_ceil(&self, offset: BufferOffset) -> BufferOffset {
        let offset = self.clip_offset(offset, Bias::Right);
        if self.is_grapheme_boundary(offset) {
            offset
        } else {
            self.step_grapheme(offset, Direction::Next)
        }
    }

    /// Drives a [`GraphemeCursor`] from `offset` (a character boundary),
    /// feeding it rope chunks as it asks for them.
    fn step_grapheme(&self, offset: BufferOffset, direction: Direction) -> BufferOffset {
        let limit = match direction {
            Direction::Next => self.end(),
            Direction::Prev => BufferOffset::ZERO,
        };
        if offset == limit {
            return limit;
        }
        let mut cursor = GraphemeCursor::new(offset.get(), self.len(), true);
        // `Next` needs the chunk holding the character after `offset`, `Prev`
        // the one holding the character before it.
        let bias = match direction {
            Direction::Next => Bias::Right,
            Direction::Prev => Bias::Left,
        };
        let Some((mut chunk_start, mut chunk)) = self.chunk_at_offset(offset, bias) else {
            return limit;
        };
        loop {
            let result = match direction {
                Direction::Next => cursor.next_boundary(chunk, chunk_start.get()),
                Direction::Prev => cursor.prev_boundary(chunk, chunk_start.get()),
            };
            let next_chunk = match result {
                Ok(Some(boundary)) => return BufferOffset::new(boundary),
                Ok(None) => return limit,
                Err(GraphemeIncomplete::NextChunk) => {
                    self.chunk_at_offset(chunk_start + chunk.len(), Bias::Right)
                }
                Err(GraphemeIncomplete::PrevChunk) => self.chunk_at_offset(chunk_start, Bias::Left),
                Err(GraphemeIncomplete::PreContext(end)) => {
                    if !self.provide_context(&mut cursor, end) {
                        return limit;
                    }
                    Some((chunk_start, chunk))
                }
                // Only produced for a chunk that does not contain the cursor,
                // which the lookups above never pass.
                Err(GraphemeIncomplete::InvalidOffset) => return limit,
            };
            let Some((start, text)) = next_chunk else {
                return limit;
            };
            chunk_start = start;
            chunk = text;
        }
    }

    /// Hands `cursor` the chunk text that ends exactly at `end`, as
    /// [`GraphemeCursor::provide_context`] requires. Returns `false` when
    /// there is no such text.
    fn provide_context(&self, cursor: &mut GraphemeCursor, end: usize) -> bool {
        let end = BufferOffset::new(end);
        let Some((start, chunk)) = self.chunk_at_offset(end, Bias::Left) else {
            return false;
        };
        match chunk.get(..end.bytes_since(start)) {
            Some(context) if !context.is_empty() => {
                cursor.provide_context(context, start.get());
                true
            }
            _ => false,
        }
    }
}

#[derive(Clone, Copy)]
enum Direction {
    Next,
    Prev,
}
