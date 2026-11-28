//! The set of buffer ranges whose syntax must stay visible.

use std::ops::Range;

use pica_buffer::BufferOffset;

/// Reveal ranges merged into sorted, disjoint spans.
///
/// A range "touches" a span when they intersect or meet at an end (both ends
/// are inclusive). Merging spans that overlap or touch therefore never changes
/// the answer, and lets a lookup be a single binary search.
#[derive(Clone, Debug, Default)]
pub(super) struct RevealSet {
    spans: Vec<Range<usize>>,
}

impl RevealSet {
    pub(super) fn new(reveal: &[Range<BufferOffset>]) -> Self {
        let mut spans: Vec<Range<usize>> = reveal
            .iter()
            .map(|range| {
                let (a, b) = (range.start.get(), range.end.get());
                a.min(b)..a.max(b)
            })
            .collect();
        spans.sort_by_key(|span| span.start);
        let mut merged: Vec<Range<usize>> = Vec::with_capacity(spans.len());
        for span in spans {
            match merged.last_mut() {
                Some(last) if span.start <= last.end => last.end = last.end.max(span.end),
                _ => merged.push(span),
            }
        }
        Self { spans: merged }
    }

    /// The merged spans, sorted and disjoint.
    pub(super) fn spans(&self) -> &[Range<usize>] {
        &self.spans
    }

    /// Returns `true` when some reveal range intersects or touches
    /// `start..end` (inclusive at both ends).
    pub(super) fn touches(&self, start: usize, end: usize) -> bool {
        let index = self.spans.partition_point(|span| span.end < start);
        self.spans.get(index).is_some_and(|span| span.start <= end)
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
    fn touching_is_inclusive_at_both_ends() {
        let reveal = set(&[(10, 12)]);
        assert!(reveal.touches(12, 20));
        assert!(reveal.touches(0, 10));
        assert!(reveal.touches(11, 11));
        assert!(!reveal.touches(13, 20));
        assert!(!reveal.touches(0, 9));
    }

    #[test]
    fn carets_and_unordered_ranges_merge() {
        let reveal = set(&[(30, 30), (5, 8), (8, 9), (7, 6)]);
        assert!(reveal.touches(9, 9));
        assert!(reveal.touches(30, 31));
        assert!(!reveal.touches(10, 29));
        assert!(!RevealSet::default().touches(0, 100));
    }
}
