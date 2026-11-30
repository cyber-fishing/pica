//! When a table shows its source instead of the grid.

use std::ops::Range;

use pica_buffer::BufferOffset;

pub use crate::reveal::block_range as reveal_range;

/// Whether the table at `range` is revealed by `selections`: a caret, or
/// either end of a selection, lies within it (ends included). A selection that
/// merely covers the whole table does not reveal it.
#[must_use]
pub fn is_revealed(selections: &[Range<BufferOffset>], range: &Range<BufferOffset>) -> bool {
    let within = |offset: BufferOffset| range.start <= offset && offset <= range.end;
    selections
        .iter()
        .any(|selection| within(selection.start) || within(selection.end))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(start: usize, end: usize) -> Range<BufferOffset> {
        BufferOffset::new(start)..BufferOffset::new(end)
    }

    #[test]
    fn a_caret_or_an_end_inside_reveals() {
        let table = at(10, 20);
        assert!(is_revealed(&[at(10, 10)], &table));
        assert!(is_revealed(&[at(20, 20)], &table));
        assert!(is_revealed(&[at(15, 15)], &table));
        assert!(is_revealed(&[at(0, 12)], &table));
        assert!(is_revealed(&[at(18, 40)], &table));
    }

    #[test]
    fn outside_or_covering_does_not_reveal() {
        let table = at(10, 20);
        assert!(!is_revealed(&[at(9, 9)], &table));
        assert!(!is_revealed(&[at(21, 21)], &table));
        assert!(!is_revealed(&[at(0, 5)], &table));
        assert!(!is_revealed(&[at(0, 30)], &table), "covers the whole table");
        assert!(!is_revealed(&[], &table));
    }
}
