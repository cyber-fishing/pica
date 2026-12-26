//! Streaming CJK + Latin editorial text statistics shared across workspace
//! cataloging, editor status counters, and corpus scanning.

use pica_buffer::Rope;
use serde::{Deserialize, Serialize};

/// Exact editorial text statistics for one Markdown document or text slice.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextStats {
    /// Editorial word count (CJK characters + contiguous Latin/alphanumeric words).
    pub words: usize,
    /// Non-whitespace Unicode scalar count.
    pub chars_no_ws: usize,
    /// Logical line count (`0` when empty).
    pub lines: usize,
}

/// Streaming editorial statistics scanner shared by `&str` and `Rope` inputs.
#[derive(Clone, Copy, Debug, Default)]
pub struct TextStatsScanner {
    words: usize,
    chars_no_ws: usize,
    newlines: usize,
    has_any: bool,
    ends_with_newline: bool,
    in_latin_word: bool,
    starts_in_latin_word: bool,
}

impl TextStatsScanner {
    /// Feeds a contiguous UTF-8 chunk into the running statistics accumulator.
    pub fn feed(&mut self, chunk: &str) {
        if chunk.is_empty() {
            return;
        }
        if !self.has_any {
            self.starts_in_latin_word = chunk
                .chars()
                .next()
                .is_some_and(|c| !is_cjk_char(c) && c.is_alphanumeric());
            self.has_any = true;
        }
        for ch in chunk.chars() {
            if ch == '\n' {
                self.newlines += 1;
                self.ends_with_newline = true;
            } else {
                self.ends_with_newline = false;
            }
            if !ch.is_whitespace() {
                self.chars_no_ws += 1;
            }
            if is_cjk_char(ch) {
                self.words += 1;
                self.in_latin_word = false;
            } else if ch.is_alphanumeric() {
                if !self.in_latin_word {
                    self.words += 1;
                    self.in_latin_word = true;
                }
            } else {
                self.in_latin_word = false;
            }
        }
    }

    /// Joins an adjacent summary, merging a non-CJK word split at the seam.
    pub fn append(&mut self, next: Self) {
        if !next.has_any {
            return;
        }
        if !self.has_any {
            *self = next;
            return;
        }
        self.words += next.words - usize::from(self.in_latin_word && next.starts_in_latin_word);
        self.chars_no_ws += next.chars_no_ws;
        self.newlines += next.newlines;
        self.ends_with_newline = next.ends_with_newline;
        self.in_latin_word = next.in_latin_word;
    }

    /// Current accumulated word count.
    #[must_use]
    pub const fn words(&self) -> usize {
        self.words
    }

    /// Finalizes accumulated counts into [`TextStats`].
    #[must_use]
    pub const fn finish(self) -> TextStats {
        if !self.has_any {
            return TextStats {
                words: 0,
                chars_no_ws: 0,
                lines: 0,
            };
        }
        let lines = if self.ends_with_newline {
            self.newlines
        } else {
            self.newlines + 1
        };
        TextStats {
            words: self.words,
            chars_no_ws: self.chars_no_ws,
            lines,
        }
    }
}

/// Counts CJK + Latin editorial words, non-whitespace characters, and lines.
#[must_use]
pub fn count_text_stats(text: &str) -> TextStats {
    let mut scanner = TextStatsScanner::default();
    scanner.feed(text);
    scanner.finish()
}

/// Zero-allocation streaming CJK + Latin word, character, and line counter over a [`Rope`].
#[must_use]
pub fn count_rope_stats(rope: &Rope) -> TextStats {
    let mut scanner = TextStatsScanner::default();
    for chunk in rope.chunks() {
        scanner.feed(chunk);
    }
    scanner.finish()
}

const fn is_cjk_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3040..=0x30FF // Hiragana & Katakana
            | 0x3400..=0x4DBF // CJK Unified Ideographs Extension A
            | 0x4E00..=0x9FFF // CJK Unified Ideographs
            | 0xAC00..=0xD7AF // Hangul Syllables
            | 0xF900..=0xFAFF // CJK Compatibility Ideographs
            | 0x20000..=0x2EBEF // CJK Extensions B..F
    )
}
