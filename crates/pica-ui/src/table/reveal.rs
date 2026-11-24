//! When a table shows its source instead of the grid.

use std::ops::Range;

use pica_buffer::{BufferOffset, Rope, TextSource};

/// The extent of a table node that a selection end must lie in to reveal the
/// source: the node without its final line ending, so a caret at the start of
/// the next line does not.
#[must_use]
pub fn reveal_range(text: &Rope, node: &Range<BufferOffset>) -> Range<BufferOffset> {
    let tail = text.slice(node.end.saturating_sub(2).max(node.start)..node.end);
    let trim = if tail.ends_with("\r\n") {
        2
    } else {
        usize::from(tail.ends_with('\n'))
    };
    node.start..node.end.saturating_sub(trim)
}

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

    #[test]
    fn the_line_ending_is_not_part_of_the_reveal_range() {
        let text = Rope::from("| a |\n|---|\n| b |\r\nafter");
        let end = "| a |\n|---|\n| b |\r\n".len();
        assert_eq!(reveal_range(&text, &at(0, end)), at(0, end - 2));
        let lf = Rope::from("| a |\n|---|\n");
        assert_eq!(reveal_range(&lf, &at(0, lf.len())), at(0, lf.len() - 1));
        let none = Rope::from("| a |\n|---|");
        assert_eq!(reveal_range(&none, &at(0, none.len())), at(0, none.len()));
    }
}
