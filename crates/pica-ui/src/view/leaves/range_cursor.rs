//! Linear-time cursor over range slices for `leaf_display` run sweeps.

use std::ops::Range;

use pica_buffer::BufferOffset;
use rune::Color;

use crate::sidecar_host::CommentHighlight;
use crate::view::inline_html::{InlineRichAnnotations, SafeHtmlStyleSpan};

pub(super) type LeafDiag<'a> = (
    usize,
    Range<BufferOffset>,
    pica_markdown::DiagnosticSeverity,
    &'static str,
    String,
);

/// Advances monotonically across a start-sorted slice while emitting every item
/// overlapping `[run_start, run_end)`. Falls back to scanning all items if the
/// caller passes an unsorted slice or queries non-monotonic run starts.
pub(super) struct SortedRangeCursor<'a, T> {
    items: &'a [T],
    cursor: usize,
    last_start: usize,
    sorted: bool,
}

impl<'a, T> SortedRangeCursor<'a, T> {
    #[must_use]
    pub(super) fn new(items: &'a [T], start_of: impl Fn(&T) -> usize) -> Self {
        let sorted = items.windows(2).all(|w| start_of(&w[0]) <= start_of(&w[1]));
        Self {
            items,
            cursor: 0,
            last_start: 0,
            sorted,
        }
    }

    pub(super) fn for_each_overlapping(
        &mut self,
        run_start: usize,
        run_end: usize,
        range_of: impl Fn(&T) -> (usize, usize),
        mut f: impl FnMut(&'a T),
    ) {
        if self.items.is_empty() || run_start >= run_end {
            return;
        }
        if !self.sorted {
            for item in self.items {
                let (s, e) = range_of(item);
                if e > run_start && s < run_end {
                    f(item);
                }
            }
            return;
        }
        if run_start < self.last_start {
            self.cursor = 0;
        }
        self.last_start = run_start;
        while self.cursor < self.items.len() && range_of(&self.items[self.cursor]).1 <= run_start {
            self.cursor += 1;
        }
        for item in &self.items[self.cursor..] {
            let (s, e) = range_of(item);
            if s >= run_end {
                break;
            }
            if e > run_start {
                f(item);
            }
        }
    }
}

/// Bundles the six monotonic overlay cursors swept inside `leaf_display`.
pub(super) struct RunCursors<'a> {
    styles: SortedRangeCursor<'a, SafeHtmlStyleSpan>,
    code: SortedRangeCursor<'a, (Range<BufferOffset>, Color)>,
    agents: SortedRangeCursor<'a, Range<BufferOffset>>,
    comments: SortedRangeCursor<'a, CommentHighlight>,
    diags: SortedRangeCursor<'a, LeafDiag<'a>>,
    spell: SortedRangeCursor<'a, &'a pica_workbench::SpellDiagnostic>,
}

impl<'a> RunCursors<'a> {
    #[must_use]
    pub(super) fn new(
        inline_annotations: Option<&'a InlineRichAnnotations>,
        code_highlights: Option<&'a [(Range<BufferOffset>, Color)]>,
        agent_ranges: &'a [Range<BufferOffset>],
        comment_highlights: &'a [CommentHighlight],
        leaf_diags: &'a [LeafDiag<'a>],
        spell_diags: &'a [&'a pica_workbench::SpellDiagnostic],
    ) -> Self {
        Self {
            styles: SortedRangeCursor::new(
                inline_annotations.map_or(&[][..], |a| a.styles.as_slice()),
                |s| s.range.start.get(),
            ),
            code: SortedRangeCursor::new(code_highlights.unwrap_or(&[]), |c| c.0.start.get()),
            agents: SortedRangeCursor::new(agent_ranges, |r| r.start.get()),
            comments: SortedRangeCursor::new(comment_highlights, |c| c.range.start.get()),
            diags: SortedRangeCursor::new(leaf_diags, |d| d.1.start.get()),
            spell: SortedRangeCursor::new(spell_diags, |d| d.range.start),
        }
    }

    pub(super) fn styles(&mut self, rs: usize, re: usize, f: impl FnMut(&'a SafeHtmlStyleSpan)) {
        let range = |s: &SafeHtmlStyleSpan| (s.range.start.get(), s.range.end.get());
        self.styles.for_each_overlapping(rs, re, range, f);
    }

    pub(super) fn code(
        &mut self,
        rs: usize,
        re: usize,
        f: impl FnMut(&'a (Range<BufferOffset>, Color)),
    ) {
        let range = |c: &(Range<BufferOffset>, Color)| (c.0.start.get(), c.0.end.get());
        self.code.for_each_overlapping(rs, re, range, f);
    }

    pub(super) fn agents(&mut self, rs: usize, re: usize, f: impl FnMut(&'a Range<BufferOffset>)) {
        let range = |r: &Range<BufferOffset>| (r.start.get(), r.end.get());
        self.agents.for_each_overlapping(rs, re, range, f);
    }

    pub(super) fn comments(&mut self, rs: usize, re: usize, f: impl FnMut(&'a CommentHighlight)) {
        let range = |c: &CommentHighlight| (c.range.start.get(), c.range.end.get());
        self.comments.for_each_overlapping(rs, re, range, f);
    }

    pub(super) fn diags(&mut self, rs: usize, re: usize, f: impl FnMut(&'a LeafDiag<'a>)) {
        let range = |d: &LeafDiag<'a>| (d.1.start.get(), d.1.end.get());
        self.diags.for_each_overlapping(rs, re, range, f);
    }

    pub(super) fn spell(
        &mut self,
        rs: usize,
        re: usize,
        f: impl FnMut(&'a &'a pica_workbench::SpellDiagnostic),
    ) {
        let range = |d: &&pica_workbench::SpellDiagnostic| (d.range.start, d.range.end);
        self.spell.for_each_overlapping(rs, re, range, f);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn brute_force(items: &[(usize, usize)], runs: &[(usize, usize)]) -> Vec<Vec<(usize, usize)>> {
        runs.iter()
            .map(|&(rs, re)| {
                items
                    .iter()
                    .copied()
                    .filter(|&(s, e)| rs < re && e > rs && s < re)
                    .collect()
            })
            .collect()
    }

    fn sweep(items: &[(usize, usize)], runs: &[(usize, usize)]) -> Vec<Vec<(usize, usize)>> {
        let mut cursor = SortedRangeCursor::new(items, |r| r.0);
        runs.iter()
            .map(|&(rs, re)| {
                let mut hits = Vec::new();
                cursor.for_each_overlapping(rs, re, |r| *r, |item| hits.push(*item));
                hits
            })
            .collect()
    }

    #[test]
    fn matches_brute_force_for_disjoint_nested_empty_and_unsorted_spans() {
        let runs = [(0, 5), (5, 5), (5, 12), (10, 15), (20, 30), (100, 110)];
        let disjoint = [(1, 3), (6, 8), (11, 14), (25, 28)];
        assert_eq!(sweep(&disjoint, &runs), brute_force(&disjoint, &runs));

        let nested = [(0, 50), (2, 6), (4, 13), (9, 10), (14, 22), (25, 27)];
        assert_eq!(sweep(&nested, &runs), brute_force(&nested, &runs));

        let unsorted = [(20, 25), (1, 4), (10, 18), (6, 9)];
        assert_eq!(sweep(&unsorted, &runs), brute_force(&unsorted, &runs));

        assert_eq!(sweep(&[], &runs), brute_force(&[], &runs));
    }

    #[test]
    fn handles_300_runs_and_3000_code_tokens_equivalently() {
        let items: Vec<(usize, usize)> = (0..3_000).map(|i| (i * 4, i * 4 + 3)).collect();
        let runs: Vec<(usize, usize)> = (0..300).map(|r| (r * 40, r * 40 + 40)).collect();
        let got = sweep(&items, &runs);
        let expected = brute_force(&items, &runs);
        assert_eq!(got, expected);
        assert!(got.iter().all(|v| v.len() == 10));
    }
}
