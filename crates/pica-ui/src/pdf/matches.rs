//! The ordered set of search matches across pages (pure, no GPUI).

use std::ops::Range;

/// Matches of one page, in reading order.
#[derive(Clone, Debug, PartialEq)]
struct PageMatches {
    page: usize,
    ranges: Vec<Range<usize>>,
}

/// All matches found so far, in page order. Matches are addressed by their
/// ordinal across the whole document.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct MatchSet {
    pages: Vec<PageMatches>,
    total: usize,
}

impl MatchSet {
    /// Adds the matches of `page`, keeping pages in document order whatever
    /// order they are found in. Returns the ordinal of the first new match, so
    /// the caller can shift an active ordinal that came after it. Pages
    /// without matches are not stored.
    pub(super) fn push_page(&mut self, page: usize, ranges: Vec<Range<usize>>) -> Option<usize> {
        if ranges.is_empty() {
            return None;
        }
        let index = self.pages.partition_point(|matches| matches.page < page);
        let before: usize = self.pages[..index].iter().map(|m| m.ranges.len()).sum();
        self.total += ranges.len();
        self.pages.insert(index, PageMatches { page, ranges });
        Some(before)
    }

    pub(super) fn total(&self) -> usize {
        self.total
    }

    /// The page and character range of match `ordinal`.
    pub(super) fn get(&self, ordinal: usize) -> Option<(usize, Range<usize>)> {
        let mut rest = ordinal;
        for matches in &self.pages {
            if rest < matches.ranges.len() {
                return Some((matches.page, matches.ranges[rest].clone()));
            }
            rest -= matches.ranges.len();
        }
        None
    }

    /// The ranges on `page`, with the ordinal of the first.
    pub(super) fn on_page(&self, page: usize) -> Option<(usize, &[Range<usize>])> {
        let mut before = 0;
        for matches in &self.pages {
            if matches.page == page {
                return Some((before, &matches.ranges));
            }
            before += matches.ranges.len();
        }
        None
    }

    /// The first match on `page` or a later one.
    pub(super) fn first_from_page(&self, page: usize) -> Option<usize> {
        let mut before = 0;
        for matches in &self.pages {
            if matches.page >= page {
                return Some(before);
            }
            before += matches.ranges.len();
        }
        None
    }

    /// The ordinal after `current`, wrapping.
    pub(super) fn next(&self, current: usize) -> Option<usize> {
        (self.total > 0).then(|| (current + 1) % self.total)
    }

    /// The ordinal before `current`, wrapping.
    pub(super) fn previous(&self, current: usize) -> Option<usize> {
        (self.total > 0).then(|| current.checked_sub(1).unwrap_or(self.total - 1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set() -> MatchSet {
        let mut set = MatchSet::default();
        set.push_page(0, Vec::new());
        set.push_page(2, vec![0..3, 5..8]);
        set.push_page(5, std::iter::once(1..2).collect());
        set
    }

    #[test]
    fn ordinals_run_across_pages() {
        let set = set();
        assert_eq!(set.total(), 3);
        assert_eq!(set.get(0), Some((2, 0..3)));
        assert_eq!(set.get(1), Some((2, 5..8)));
        assert_eq!(set.get(2), Some((5, 1..2)));
        assert_eq!(set.get(3), None);
        let (first, ranges) = set.on_page(5).unwrap();
        assert_eq!((first, ranges.len(), ranges[0].clone()), (2, 1, 1..2));
        assert_eq!(set.on_page(0), None);
    }

    #[test]
    fn pages_found_out_of_order_keep_document_order() {
        let mut set = MatchSet::default();
        assert_eq!(set.push_page(4, std::iter::once(0..1).collect()), Some(0));
        assert_eq!(set.push_page(1, vec![0..2, 3..4]), Some(0));
        assert_eq!(set.push_page(9, std::iter::once(5..6).collect()), Some(3));
        assert_eq!(set.push_page(2, Vec::new()), None);
        assert_eq!(set.get(0), Some((1, 0..2)));
        assert_eq!(set.get(2), Some((4, 0..1)));
        assert_eq!(set.get(3), Some((9, 5..6)));
    }

    #[test]
    fn navigation_wraps_and_starts_from_a_page() {
        let set = set();
        assert_eq!(set.next(2), Some(0));
        assert_eq!(set.previous(0), Some(2));
        assert_eq!(set.first_from_page(0), Some(0));
        assert_eq!(set.first_from_page(3), Some(2));
        assert_eq!(set.first_from_page(6), None);
        assert_eq!(MatchSet::default().next(0), None);
        assert_eq!(MatchSet::default().previous(0), None);
    }
}
