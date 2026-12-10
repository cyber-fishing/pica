//! Delimiter runs and the emphasis algorithm (CommonMark §6.2 and the
//! appendix "An algorithm for parsing nested emphasis and links"), extended to
//! GFM strikethrough and Pica superscript/subscript.
//!
//! Delimiter runs live in an arena addressed by index and form a doubly
//! linked stack, so removing delimiters is `O(1)` and the search for
//! openers is bounded by the `openers_bottom` table, which keeps the whole
//! pass close to linear even on pathological input.

use super::Parser;
use super::chars::{char_at, char_before, is_unicode_punctuation, is_unicode_whitespace};
use super::cjk;
use super::span::Span;
use crate::syntax_kind::SyntaxKind;

/// One run of delimiter characters that may still open or close emphasis.
#[derive(Clone, Copy, Debug)]
pub(super) struct Delim {
    ch: u8,
    /// The part of the run that has not been matched yet. Openers give up
    /// bytes from the end, closers from the start.
    start: usize,
    end: usize,
    /// The length of the whole run when it was scanned.
    orig_len: usize,
    can_open: bool,
    can_close: bool,
    prev: Option<usize>,
    next: Option<usize>,
}

/// The delimiter stack.
#[derive(Debug, Default)]
pub(super) struct DelimStack {
    items: Vec<Delim>,
    top: Option<usize>,
}

impl DelimStack {
    /// The topmost delimiter, which a new bracket remembers.
    pub fn top(&self) -> Option<usize> {
        self.top
    }

    fn get(&self, index: usize) -> Option<Delim> {
        self.items.get(index).copied()
    }

    fn push(&mut self, mut delim: Delim) {
        delim.prev = self.top;
        delim.next = None;
        let index = self.items.len();
        if let Some(top) = self.top.and_then(|top| self.items.get_mut(top)) {
            top.next = Some(index);
        }
        self.items.push(delim);
        self.top = Some(index);
    }

    /// Unlinks a delimiter from the stack.
    fn remove(&mut self, index: usize) {
        let Some(delim) = self.get(index) else {
            return;
        };
        if let Some(prev) = delim.prev.and_then(|prev| self.items.get_mut(prev)) {
            prev.next = delim.next;
        }
        if let Some(next) = delim.next.and_then(|next| self.items.get_mut(next)) {
            next.prev = delim.prev;
        }
        if self.top == Some(index) {
            self.top = delim.prev;
        }
    }
}

/// The number of `openers_bottom` buckets.
const BUCKETS: usize = 19;

/// CommonMark §6.2 flanking: the run is left-flanking when it is not
/// followed by whitespace and either not followed by punctuation or
/// preceded by whitespace or punctuation, and right-flanking in the
/// mirror image. Returns `(can_open, can_close)`.
pub(crate) fn strict_flanking(text: &str, ch: u8, start: usize, end: usize) -> (bool, bool) {
    let before = char_before(text, start);
    let after = char_at(text, end);
    let before_ws = before.is_none_or(is_unicode_whitespace);
    let after_ws = after.is_none_or(is_unicode_whitespace);
    let before_punct = before.is_some_and(is_unicode_punctuation);
    let after_punct = after.is_some_and(is_unicode_punctuation);
    let left = !after_ws && (!after_punct || before_ws || before_punct);
    let right = !before_ws && (!before_punct || after_ws || after_punct);
    if ch == b'_' {
        (
            left && (!right || before_punct),
            right && (!left || after_punct),
        )
    } else {
        (left, right)
    }
}

/// Flanking under the CJK-friendly amendments
/// (<https://github.com/tats-u/markdown-cjk-friendly>): `*` and GFM `~`/`~~`
/// (which the amendment's GFM extension treats the same way) may open and close next
/// to CJK text that strict CommonMark refuses, and `_` reads "preceded by a
/// Unicode punctuation sequence" instead of "preceded by a Unicode
/// punctuation character". The amendments do not cover `^`, which is a Pica
/// extension, so it keeps the strict rules.
pub(crate) fn cjk_friendly_flanking(text: &str, ch: u8, start: usize, end: usize) -> (bool, bool) {
    if ch == b'^' {
        return strict_flanking(text, ch, start, end);
    }
    let before = char_before(text, start);
    // Only a general-use variation selector needs the character before it,
    // and `classify_before` ignores it otherwise; looking it up is cheap, so
    // it is always passed.
    let two_before = before.and_then(|c| char_before(text, start - c.len_utf8()));
    let before = cjk::classify_before(before, two_before);
    let after = cjk::classify_after(char_at(text, end));
    // Left-flanking: (1) not followed by whitespace, and either (2a) not
    // followed by a non-CJK punctuation character, or (2b) followed by one
    // and preceded by whitespace, a non-CJK punctuation sequence, a CJK
    // sequence, or an ideographic variation selector.
    let left = !after.is_whitespace()
        && (!after.is_non_cjk_punctuation()
            || before.is_whitespace()
            || before.is_non_cjk_punctuation()
            || before.is_cjk()
            || before.is_ideographic_variation_selector());
    // Right-flanking: (1) not preceded by whitespace, and either (2a) not
    // preceded by a non-CJK punctuation sequence, or (2b) preceded by one
    // and followed by whitespace, a non-CJK punctuation character, or a CJK
    // character.
    let right = !before.is_whitespace()
        && (!before.is_non_cjk_punctuation()
            || after.is_whitespace()
            || after.is_non_cjk_punctuation()
            || after.is_cjk());
    if ch == b'_' {
        (
            left && (!right || before.is_punctuation()),
            right && (!left || after.is_punctuation()),
        )
    } else {
        (left, right)
    }
}

/// Whether a delimiter run directly adjoins a CJK character, CJK punctuation
/// sequence, or ideographic variation selector. VMD006 uses this to keep a
/// punctuation-sequence-only amendment (for example `∩` + U+FE00 before `_`)
/// from being described as a CJK problem.
pub(crate) fn cjk_adjacent(text: &str, start: usize, end: usize) -> bool {
    let before = char_before(text, start);
    let two_before = before.and_then(|c| char_before(text, start - c.len_utf8()));
    let before = cjk::classify_before(before, two_before);
    let after = cjk::classify_after(char_at(text, end));
    before.is_cjk()
        || before.is_ideographic_variation_selector()
        || after.is_cjk()
        || after.is_ideographic_variation_selector()
}

impl Parser<'_> {
    /// Scans a run of `ch` at the cursor and records it as a delimiter when it
    /// can open or close; other runs stay plain text.
    pub(super) fn delimiter_run(&mut self, ch: u8) {
        let start = self.pos;
        let mut end = start;
        while self.bytes.get(end) == Some(&ch) {
            end += 1;
        }
        self.pos = end;
        let len = end - start;
        if !self.run_allowed(ch, len) {
            return;
        }
        // A single `~` is subscript when Pica's extension is enabled, not
        // GFM strikethrough; the amendments must not change its flanking.
        let amended = self.dialect.cjk_friendly_emphasis
            && !(ch == b'~' && len == 1 && self.dialect.superscript_subscript);
        let (can_open, can_close) = if amended {
            cjk_friendly_flanking(self.text, ch, start, end)
        } else {
            strict_flanking(self.text, ch, start, end)
        };
        if can_open || can_close {
            self.delims.push(Delim {
                ch,
                start,
                end,
                orig_len: len,
                can_open,
                can_close,
                prev: None,
                next: None,
            });
        }
    }

    /// Returns `true` when a run of `len` characters `ch` can be a delimiter
    /// under the enabled extensions.
    fn run_allowed(&self, ch: u8, len: usize) -> bool {
        let dialect = self.dialect;
        match ch {
            b'*' | b'_' => true,
            b'~' => match len {
                1 => dialect.strikethrough || dialect.superscript_subscript,
                2 => dialect.strikethrough,
                _ => false,
            },
            b'^' => len == 1 && dialect.superscript_subscript,
            b'=' => len == 2 && dialect.highlight,
            _ => false,
        }
    }

    /// The kind of node that a matched pair of `ch` delimiters, `len` bytes
    /// each, produces.
    fn pair_kind(&self, ch: u8, len: usize) -> SyntaxKind {
        match ch {
            b'~' if len == 1 && self.dialect.superscript_subscript => SyntaxKind::Subscript,
            b'~' => SyntaxKind::Strikethrough,
            b'=' => SyntaxKind::Highlight,
            b'^' => SyntaxKind::Superscript,
            _ if len == 1 => SyntaxKind::Emphasis,
            _ => SyntaxKind::Strong,
        }
    }

    /// Returns `true` when `opener` and `closer` may pair up.
    fn can_pair(&mut self, opener: Delim, closer: Delim) -> bool {
        if opener.ch != closer.ch || !opener.can_open {
            return false;
        }
        match closer.ch {
            b'*' | b'_' => {
                let odd = (closer.can_open || opener.can_close)
                    && !closer.orig_len.is_multiple_of(3)
                    && (opener.orig_len + closer.orig_len).is_multiple_of(3);
                !odd
            }
            b'~' => {
                opener.orig_len == closer.orig_len
                    && (closer.orig_len == 2
                        || !self.dialect.superscript_subscript
                        || !self.has_whitespace(opener.end, closer.start))
            }
            b'=' => opener.orig_len == 2 && closer.orig_len == 2,
            _ => !self.has_whitespace(opener.end, closer.start),
        }
    }

    /// Returns `true` when `text[from..to]` contains Unicode whitespace.
    /// Super- and subscripts may not contain any.
    fn has_whitespace(&mut self, from: usize, to: usize) -> bool {
        let text = self.text;
        let counts = self.whitespace_counts.get_or_insert_with(|| {
            // `counts[i]` is the number of whitespace characters before byte
            // `i`; only character boundaries are ever queried.
            let mut counts = vec![0_u32; text.len() + 1];
            let mut seen = 0_u32;
            for (index, c) in text.char_indices() {
                if let Some(slot) = counts.get_mut(index) {
                    *slot = seen;
                }
                if is_unicode_whitespace(c) {
                    seen += 1;
                }
            }
            if let Some(slot) = counts.get_mut(text.len()) {
                *slot = seen;
            }
            counts
        });
        match (counts.get(from), counts.get(to)) {
            (Some(a), Some(b)) => b > a,
            _ => true,
        }
    }

    /// Runs the emphasis algorithm over the delimiters above `bottom`, then
    /// discards them all (they stay literal text).
    pub(super) fn process_emphasis(&mut self, bottom: Option<usize>) {
        let mut openers_bottom = [bottom; BUCKETS];
        // The first closer candidate is the lowest delimiter above `bottom`.
        // `bottom` is the delimiter that was on top when the bracket opened,
        // or `None` for the bottom of the whole stack, so it is an index into
        // the arena and not a position in the linked list. When the link text
        // held no delimiters of its own, `bottom` *is* the current top and
        // walking `prev` would pass it and run down the whole stack. The
        // delimiters down there are still waiting for a closer, so that walk
        // is paid once per link and makes a paragraph of links and emphasis
        // quadratic. With nothing above `bottom` there is nothing to do.
        let mut closer = self.delims.top;
        if closer == bottom {
            closer = None;
        }
        while let Some(current) = closer {
            match self.delims.get(current) {
                Some(delim) if delim.prev != bottom => closer = delim.prev,
                _ => break,
            }
        }
        while let Some(closer_index) = closer {
            let Some(closer_delim) = self.delims.get(closer_index) else {
                break;
            };
            if !closer_delim.can_close {
                closer = closer_delim.next;
                continue;
            }
            let bucket = bucket_of(&closer_delim);
            let bound = openers_bottom.get(bucket).copied().flatten();
            let mut opener = closer_delim.prev;
            let mut found = None;
            while let Some(candidate) = opener {
                if Some(candidate) == bottom || Some(candidate) == bound {
                    break;
                }
                let Some(delim) = self.delims.get(candidate) else {
                    break;
                };
                if self.can_pair(delim, closer_delim) {
                    found = Some(candidate);
                    break;
                }
                opener = delim.prev;
            }
            let Some(opener_index) = found else {
                if let Some(slot) = openers_bottom.get_mut(bucket) {
                    *slot = closer_delim.prev;
                }
                closer = closer_delim.next;
                if !closer_delim.can_open {
                    self.delims.remove(closer_index);
                }
                continue;
            };
            closer = self.pair_up(opener_index, closer_index);
        }
        // Every remaining delimiter above `bottom` is literal text.
        self.delims.top = bottom;
        if let Some(bottom) = bottom.and_then(|index| self.delims.items.get_mut(index)) {
            bottom.next = None;
        }
    }

    /// Matches `opener` with `closer`, records the span and returns the
    /// delimiter at which the closer search continues.
    fn pair_up(&mut self, opener_index: usize, closer_index: usize) -> Option<usize> {
        let (Some(mut opener), Some(mut closer)) =
            (self.delims.get(opener_index), self.delims.get(closer_index))
        else {
            return None;
        };
        let use_len = match closer.ch {
            b'*' | b'_' if closer.end - closer.start >= 2 && opener.end - opener.start >= 2 => 2,
            b'~' => closer.end - closer.start,
            b'=' => 2,
            _ => 1,
        };
        let open_start = opener.end - use_len;
        let close_end = closer.start + use_len;
        self.spans.push(Span::emphasis(
            self.pair_kind(closer.ch, use_len),
            open_start,
            opener.end,
            closer.start,
            close_end,
        ));
        opener.end = open_start;
        closer.start = close_end;
        let next = closer.next;
        // Delimiters between the two can no longer match anything.
        opener.next = Some(closer_index);
        closer.prev = Some(opener_index);
        if let Some(slot) = self.delims.items.get_mut(opener_index) {
            *slot = opener;
        }
        if let Some(slot) = self.delims.items.get_mut(closer_index) {
            *slot = closer;
        }
        if opener.end == opener.start {
            self.delims.remove(opener_index);
        }
        if closer.end == closer.start {
            self.delims.remove(closer_index);
            return next;
        }
        Some(closer_index)
    }
}

/// The `openers_bottom` bucket of a closer: openers that cannot match it
/// for the same reason can be skipped together.
fn bucket_of(closer: &Delim) -> usize {
    let open = usize::from(closer.can_open);
    match closer.ch {
        b'*' => open * 3 + closer.orig_len % 3,
        b'_' => 6 + open * 3 + closer.orig_len % 3,
        b'~' => 12 + (closer.orig_len.min(2) - 1) * 2 + open,
        b'=' => 17 + open,
        _ => 16,
    }
}
