//! Code spans (CommonMark §6.1) and Pica inline math.

use std::collections::HashMap;

use super::Parser;
use super::chars::{char_at, char_before, is_unicode_whitespace, next_boundary};
use super::span::Span;

/// The positions of all maximal backtick runs, grouped by run length, so
/// that the search for a closing run is a binary search instead of a scan.
#[derive(Debug, Default)]
pub(super) struct TickIndex {
    by_len: HashMap<usize, Vec<usize>>,
}

impl TickIndex {
    fn build(bytes: &[u8]) -> Self {
        let mut by_len: HashMap<usize, Vec<usize>> = HashMap::new();
        let mut at = 0;
        while let Some(&byte) = bytes.get(at) {
            if byte == b'`' {
                let start = at;
                while bytes.get(at) == Some(&b'`') {
                    at += 1;
                }
                by_len.entry(at - start).or_default().push(start);
            } else {
                at += 1;
            }
        }
        Self { by_len }
    }

    /// The start of the first run of exactly `len` backticks at or after
    /// `from`.
    fn next_run(&self, len: usize, from: usize) -> Option<usize> {
        let positions = self.by_len.get(&len)?;
        positions
            .get(positions.partition_point(|&start| start < from))
            .copied()
    }
}

/// The longest run of `$` that opens inline math.
const MAX_MATH_DELIMITER: usize = 2;

impl Parser<'_> {
    /// A run of backticks: a code span when an equally long run follows,
    /// literal backticks otherwise.
    pub(super) fn backticks(&mut self) {
        let start = self.pos;
        let mut open_end = start;
        while self.bytes.get(open_end) == Some(&b'`') {
            open_end += 1;
        }
        let len = open_end - start;
        let bytes = self.bytes;
        let index = self.ticks.get_or_insert_with(|| TickIndex::build(bytes));
        match index.next_run(len, open_end) {
            Some(close) => {
                self.spans
                    .push(Span::code(start, open_end, close, close + len));
                self.pos = close + len;
            }
            None => self.pos = open_end,
        }
    }

    /// A run of `$`: inline math when a matching closing run follows.
    ///
    /// The opening run must be followed by a non-space character; the closing
    /// run must follow a non-space character and must not be followed by a
    /// digit, so that `$100 and $200` stays text.
    pub(super) fn dollar(&mut self) {
        let start = self.pos;
        let mut open_end = start;
        while self.bytes.get(open_end) == Some(&b'$') {
            open_end += 1;
        }
        let len = open_end - start;
        self.pos = open_end;
        let opens = len <= MAX_MATH_DELIMITER
            && (len == 2
                || char_at(self.text, open_end).is_some_and(|c| !is_unicode_whitespace(c)));
        let failed = self.math_failed_from.get(len).copied().flatten();
        if !opens || failed.is_some_and(|from| open_end >= from) {
            return;
        }
        let mut at = open_end;
        while let Some(&byte) = self.bytes.get(at) {
            match byte {
                b'\\' => at = next_boundary(self.text, at + 1),
                b'$' => {
                    let run_start = at;
                    while self.bytes.get(at) == Some(&b'$') {
                        at += 1;
                    }
                    let body_ok = if len == 2 {
                        self.text[open_end..run_start]
                            .chars()
                            .any(|c| !is_unicode_whitespace(c))
                    } else {
                        char_before(self.text, run_start).is_some_and(|c| !is_unicode_whitespace(c))
                    };
                    let closes = at - run_start == len
                        && run_start > open_end
                        && body_ok
                        && !self.bytes.get(at).is_some_and(u8::is_ascii_digit);
                    if closes {
                        self.spans.push(Span::math(start, open_end, run_start, at));
                        self.pos = at;
                        return;
                    }
                }
                _ => at += 1,
            }
        }
        // No closing run at or after `open_end`, hence none for any later
        // opener either; remembering this keeps repeated `$` linear.
        if let Some(slot) = self.math_failed_from.get_mut(len) {
            *slot = Some(open_end);
        }
    }

    /// `\(...\)`: inline math. Returns `true` when a span was recorded.
    pub(super) fn paren_math(&mut self, start: usize) -> bool {
        let open_end = start + 2;
        if self
            .paren_math_failed_from
            .is_some_and(|from| open_end >= from)
        {
            return false;
        }
        let mut at = open_end;
        while let Some(&byte) = self.bytes.get(at) {
            if byte == b'\\' {
                if self.bytes.get(at + 1) == Some(&b')') {
                    if at == open_end {
                        return false;
                    }
                    self.spans.push(Span::math(start, open_end, at, at + 2));
                    self.pos = at + 2;
                    return true;
                }
                at = next_boundary(self.text, at + 1);
            } else {
                at += 1;
            }
        }
        self.paren_math_failed_from = Some(open_end);
        false
    }
}
