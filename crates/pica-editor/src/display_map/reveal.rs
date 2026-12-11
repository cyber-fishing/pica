//! The set of buffer ranges whose syntax must stay visible.

use std::ops::Range;

use pica_buffer::BufferOffset;

/// Reveal ranges split into sorted collapsed carets and sorted, disjoint
/// non-empty spans.
///
/// Inline owners (`**bold**`, `[link](url)`, `\*`) reveal only when a caret is
/// strictly inside `(start, end)` or a non-empty span overlaps `(start, end)`,
/// so resting a caret immediately outside `**bold**| ` or ` |**bold**` never
/// triggers premature horizontal jitter.
///
/// Block owners (`# Heading`, `---`, fences, definitions) reveal inclusively
/// for collapsed carets on `[start, end]` so resting at the start or end of a
/// heading or code line keeps its block markers editable, while non-empty
/// spans still require strict overlap `(start, end)`.
#[derive(Clone, Debug, Default)]
pub(super) struct RevealSet {
    carets: Vec<usize>,
    ranges: Vec<Range<usize>>,
}

impl RevealSet {
    pub(super) fn new(reveal: &[Range<BufferOffset>]) -> Self {
        let mut carets = Vec::new();
        let mut spans: Vec<Range<usize>> = Vec::new();
        for range in reveal {
            let (a, b) = (range.start.get(), range.end.get());
            if a == b {
                carets.push(a);
            } else {
                spans.push(a.min(b)..a.max(b));
            }
        }
        carets.sort_unstable();
        carets.dedup();
        spans.sort_by_key(|span| span.start);
        let mut ranges: Vec<Range<usize>> = Vec::with_capacity(spans.len());
        for span in spans {
            match ranges.last_mut() {
                Some(last) if span.start <= last.end => last.end = last.end.max(span.end),
                _ => ranges.push(span),
            }
        }
        Self { carets, ranges }
    }

    /// Returns `true` when any reveal entry could reveal a syntax owner inside
    /// `start..end` (block-level inclusive caret check plus strict range
    /// overlap).
    pub(super) fn touches(&self, start: usize, end: usize) -> bool {
        self.touches_block(start, end)
    }

    /// Returns `true` for a block-level owner `start..end`: a collapsed caret
    /// lies on `[start, end]` or a non-empty reveal range overlaps `(start, end)`.
    pub(super) fn touches_block(&self, start: usize, end: usize) -> bool {
        let caret_idx = self.carets.partition_point(|&c| c < start);
        if self.carets.get(caret_idx).is_some_and(|&c| c <= end) {
            return true;
        }
        self.overlaps_range(start, end)
    }

    /// Returns `true` for an inline owner `start..end`: a collapsed caret lies
    /// strictly inside `(start, end)` or a non-empty reveal range overlaps
    /// `(start, end)`.
    pub(super) fn touches_inline(&self, start: usize, end: usize) -> bool {
        let caret_idx = self.carets.partition_point(|&c| c <= start);
        if self.carets.get(caret_idx).is_some_and(|&c| c < end) {
            return true;
        }
        self.overlaps_range(start, end)
    }

    fn overlaps_range(&self, start: usize, end: usize) -> bool {
        if start == end {
            let idx = self.ranges.partition_point(|r| r.end <= start);
            return self.ranges.get(idx).is_some_and(|r| r.start <= start);
        }
        let idx = self.ranges.partition_point(|r| r.end <= start);
        self.ranges.get(idx).is_some_and(|r| r.start < end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(ranges: &[(usize, usize)]) -> RevealSet {
        let ranges: Vec<_> = ranges
            .iter()
            .map(|&(a, b)| BufferOffset::new(a)..BufferOffset::new(b))
            .collect();
        RevealSet::new(&ranges)
    }

    #[test]
    fn inline_reveal_excludes_collapsed_outer_edges() {
        // Caret at 10 (right outside `2..10` and right outside `10..18`).
        let caret_at_edge = set(&[(10, 10)]);
        assert!(!caret_at_edge.touches_inline(2, 10));
        assert!(!caret_at_edge.touches_inline(10, 18));
        assert!(caret_at_edge.touches_inline(2, 18));

        // Block owner remains inclusive for collapsed carets at both edges.
        assert!(caret_at_edge.touches_block(2, 10));
        assert!(caret_at_edge.touches_block(10, 18));
        assert!(!caret_at_edge.touches_block(0, 9));
        assert!(!caret_at_edge.touches_block(11, 18));
    }

    #[test]
    fn non_empty_ranges_require_strict_overlap() {
        let reveal = set(&[(10, 12)]);
        assert!(!reveal.touches_inline(12, 20));
        assert!(!reveal.touches_inline(0, 10));
        assert!(reveal.touches_inline(9, 11));
        assert!(reveal.touches_inline(11, 13));
        assert!(reveal.touches_inline(10, 12));
        assert!(!reveal.touches_block(12, 20));
        assert!(!reveal.touches_block(0, 10));
        assert!(reveal.touches_block(11, 11));
    }

    #[test]
    fn carets_and_unordered_ranges_merge_independently() {
        let reveal = set(&[(30, 30), (5, 8), (8, 9), (7, 6)]);
        assert!(!reveal.touches_inline(9, 15));
        assert!(reveal.touches_inline(5, 9));
        assert!(reveal.touches_block(30, 31));
        assert!(!reveal.touches_inline(30, 31));
        assert!(!reveal.touches_block(10, 29));
        assert!(!RevealSet::default().touches(0, 100));
    }
}
