//! Character similarity for many small, overlapping candidate windows.
//!
//! For insert/delete distance, the score is twice the longest common
//! subsequence length divided by the combined length. We need only that
//! length, never a diff or an alignment. One bit per pattern character
//! carries the differences between neighbouring cells in the LCS row.
//! See Allison and Dix, "A Bit-String Longest-Common-Subsequence Algorithm".

use std::collections::HashMap;
use std::ops::Range;

use super::{MAX_CHAR_DIFF_LEN, SELECTOR_CONTEXT_CHARS, TextQuoteSelector};

pub(super) type QuotePattern = Pattern<{ MAX_CHAR_DIFF_LEN.div_ceil(64) }>;
type ContextPattern = Pattern<{ SELECTOR_CONTEXT_CHARS.div_ceil(64) }>;

pub(super) struct Pattern<const N: usize> {
    masks: HashMap<char, [u64; N]>,
    pub(super) len: usize,
}

impl<const N: usize> Pattern<N> {
    pub(super) fn new(chars: impl Iterator<Item = char>) -> Self {
        let mut masks = HashMap::new();
        let mut len = 0;
        for (i, c) in chars.take(64 * N).enumerate() {
            masks.entry(c).or_insert([0_u64; N])[i / 64] |= 1 << (i % 64);
            len += 1;
        }
        Self { masks, len }
    }

    /// Scores every prefix of a window in one pass. Each update computes
    /// x & !(x - ((row << 1) | 1)), where x = row | matches[c].
    pub(super) fn scores(&self, chars: impl Iterator<Item = char>) -> impl Iterator<Item = f32> {
        let mut row = [0_u64; N];
        let words = self.len.div_ceil(64);
        chars.enumerate().map(move |(i, c)| {
            let matches = self.masks.get(&c);
            let mut shift = 1;
            let mut borrow = false;
            let mut common = 0;
            for (word, cell) in row[..words].iter_mut().enumerate() {
                let x = *cell | matches.map_or(0, |mask| mask[word]);
                let y = (*cell << 1) | shift;
                shift = *cell >> 63;
                let (delta, next) = x.borrowing_sub(y, borrow);
                borrow = next;
                *cell = x & !delta;
                common += cell.count_ones();
            }
            2.0 * common as f32 / (self.len + i + 1) as f32
        })
    }

    pub(super) fn score(&self, chars: impl Iterator<Item = char>) -> f32 {
        self.scores(chars).last().unwrap_or(0.0)
    }
}

pub(super) struct QuoteContext {
    prefix: ContextPattern,
    suffix: ContextPattern,
}

impl QuoteContext {
    pub(super) fn new(selector: &TextQuoteSelector) -> Self {
        Self {
            prefix: ContextPattern::new(selector.prefix.chars().rev().take(SELECTOR_CONTEXT_CHARS)),
            suffix: ContextPattern::new(selector.suffix.chars().take(SELECTOR_CONTEXT_CHARS)),
        }
    }

    pub(super) fn score(&self, text: &str, range: &Range<usize>) -> f32 {
        // Reversing both strings gives the same LCS and avoids materializing
        // a heap-allocated trailing substring for each occurrence.
        let prefix = self
            .prefix
            .score(text[..range.start].chars().rev().take(self.prefix.len));
        let suffix = self
            .suffix
            .score(text[range.end..].chars().take(self.suffix.len));
        if self.prefix.len == 0 || self.suffix.len == 0 {
            prefix + suffix
        } else {
            (prefix + suffix) * 0.5
        }
    }
}
