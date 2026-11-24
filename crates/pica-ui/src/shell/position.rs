//! The caret position shown in the status bar (no gpui).

use pica_buffer::{BufferOffset, Rope, TextSource};

/// A 1-based line and column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineColumn {
    /// The 1-based line.
    pub line: u32,
    /// The 1-based column, counted in Unicode scalar values.
    pub column: u32,
}

/// The line and column of `offset` in `text`. The column counts scalar values
/// from the start of the line, so a CJK character or an emoji is one column
/// and a `\r\n` terminator never counts; an offset inside a terminator or past
/// the end clamps to the end of its line.
#[must_use]
pub fn line_column(text: &Rope, offset: BufferOffset) -> LineColumn {
    let offset = offset.min(text.end());
    let row = text.offset_to_point(offset).row;
    let column = text.line_range(row).map_or(0, |line| {
        let end = offset.min(line.end);
        text.slice(line.start..end.max(line.start)).chars().count()
    });
    LineColumn {
        line: row.saturating_add(1),
        column: u32::try_from(column).map_or(u32::MAX, |c| c.saturating_add(1)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(source: &str, offset: usize) -> (u32, u32) {
        let position = line_column(&Rope::from(source), BufferOffset::new(offset));
        (position.line, position.column)
    }

    #[test]
    fn start_of_document_is_one_one() {
        assert_eq!(at("", 0), (1, 1));
        assert_eq!(at("abc", 0), (1, 1));
        assert_eq!(at("abc", 3), (1, 4));
    }

    #[test]
    fn columns_count_scalar_values_not_bytes() {
        let source = "你好😀x";
        assert_eq!(at(source, 0), (1, 1));
        assert_eq!(at(source, 3), (1, 2));
        assert_eq!(at(source, 10), (1, 4));
        assert_eq!(at(source, source.len()), (1, 5));
    }

    #[test]
    fn combining_marks_are_separate_scalars() {
        assert_eq!(at("e\u{301}x", 3), (1, 3));
    }

    #[test]
    fn crlf_and_lf_lines() {
        let source = "ab\r\n你\nc";
        assert_eq!(at(source, 4), (2, 1));
        assert_eq!(at(source, 7), (2, 2));
        assert_eq!(at(source, 8), (3, 1));
        assert_eq!(at(source, 2), (1, 3));
    }

    #[test]
    fn an_offset_between_cr_and_lf_stays_on_its_line() {
        assert_eq!(at("ab\r\ncd", 3), (1, 3));
    }

    #[test]
    fn offsets_past_the_end_clamp() {
        assert_eq!(at("ab", 99), (1, 3));
    }
}
