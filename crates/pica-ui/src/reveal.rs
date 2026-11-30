//! Source ranges and selection contact for canvas projections.

use std::ops::Range;

use pica_buffer::{BufferOffset, Rope, TextSource};

/// The range that can reveal a rendered block. The final LF or CRLF
/// belongs to the boundary with the next line.
#[must_use]
pub fn block_range(text: &Rope, node: &Range<BufferOffset>) -> Range<BufferOffset> {
    let tail = text.slice(node.end.saturating_sub(2).max(node.start)..node.end);
    let trim = if tail.ends_with("\r\n") {
        2
    } else {
        usize::from(tail.ends_with('\n'))
    };
    node.start..node.end.saturating_sub(trim)
}

/// Whether any selection intersects or touches `range`. Both ends are
/// inclusive, as in the display map's rule for folds.
#[must_use]
pub fn touched(selections: &[Range<BufferOffset>], range: &Range<BufferOffset>) -> bool {
    selections.iter().any(|selection| {
        let low = selection.start.min(selection.end);
        let high = selection.start.max(selection.end);
        low <= range.end && high >= range.start
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(start: usize, end: usize) -> Range<BufferOffset> {
        BufferOffset::new(start)..BufferOffset::new(end)
    }

    #[test]
    fn block_range_excludes_its_final_line_ending() {
        for ending in ["", "\n", "\r\n"] {
            let text = Rope::from(format!("before\n🙂{ending}after").as_str());
            let start = "before\n".len();
            let end = "before\n🙂".len();
            assert_eq!(
                block_range(&text, &at(start, end + ending.len())),
                at(start, end)
            );
        }
    }

    #[test]
    fn touching_is_inclusive_and_independent_of_selection_direction() {
        let range = at(10, 20);
        assert!(touched(&[at(10, 10)], &range));
        assert!(touched(&[at(20, 20)], &range));
        assert!(touched(&[at(15, 15)], &range));
        assert!(!touched(&[at(9, 9)], &range));
        assert!(!touched(&[at(21, 21)], &range));
        assert!(touched(&[at(25, 5)], &range));
    }
}
