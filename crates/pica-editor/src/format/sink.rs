//! Collects the edits of one formatting pass.

use std::ops::Range;

use pica_buffer::{BufferOffset, Rope, TextEdit, TextSource};

/// The edits the rules propose, checked against the original text.
pub(super) struct Sink<'a> {
    text: &'a Rope,
    edits: Vec<TextEdit>,
}

impl<'a> Sink<'a> {
    pub(super) fn new(text: &'a Rope) -> Self {
        Self {
            text,
            edits: Vec::new(),
        }
    }

    pub(super) fn text(&self) -> &'a Rope {
        self.text
    }

    /// Proposes replacing `range` with `replacement`. Nothing is recorded when
    /// the text already reads that way, or when the edit would glue the
    /// neighbouring grapheme clusters into one (a selection mapped through it
    /// could then land inside a cluster).
    pub(super) fn replace(&mut self, range: Range<BufferOffset>, replacement: &str) {
        if self.text.slice(range.clone()) == replacement
            || !self.keeps_clusters(&range, replacement)
        {
            return;
        }
        self.edits.push(TextEdit::replace(range, replacement));
    }

    /// Proposes deleting `range`.
    pub(super) fn delete(&mut self, range: Range<BufferOffset>) {
        self.replace(range, "");
    }

    /// Proposes deleting the trailing spaces and tabs of `range`.
    pub(super) fn trim_end(&mut self, range: Range<BufferOffset>) {
        let kept = self
            .text
            .slice(range.clone())
            .trim_end_matches([' ', '\t'])
            .len();
        let start = BufferOffset::new(range.start.get() + kept);
        self.delete(start..range.end);
    }

    /// Takes the edits proposed so far, ordered by position and without
    /// overlaps.
    pub(super) fn take(&mut self) -> Vec<TextEdit> {
        let mut edits = std::mem::take(&mut self.edits);
        edits.sort_by_key(|edit| edit.range.start);
        let mut end = BufferOffset::ZERO;
        edits.retain(|edit| {
            let fits = edit.range.start >= end;
            if fits {
                end = edit.range.end;
            }
            fits
        });
        edits
    }

    fn keeps_clusters(&self, range: &Range<BufferOffset>, replacement: &str) -> bool {
        let before = self
            .text
            .slice(self.text.prev_grapheme_boundary(range.start)..range.start);
        let after = self
            .text
            .slice(range.end..self.text.next_grapheme_boundary(range.end));
        let joined = Rope::from(format!("{before}{replacement}{after}"));
        let first = BufferOffset::new(before.len());
        let second = BufferOffset::new(before.len() + replacement.len());
        joined.is_grapheme_boundary(first) && joined.is_grapheme_boundary(second)
    }
}
