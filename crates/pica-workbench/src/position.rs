//! 1-based scalar line and column position for status bars.

use pica_buffer::{BufferOffset, Rope, TextSource};

/// A 1-based line and column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineColumn {
    /// The 1-based line number.
    pub line: u32,
    /// The 1-based column counted in Unicode scalar values.
    pub column: u32,
}

/// Computes the 1-based line and column of `offset` in `text`.
///
/// Columns count Unicode scalar values from the start of the line, excluding
/// `\r\n`/`\n` terminators. Offsets past the end clamp to the end of the line.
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
        column: u32::try_from(column).map_or(u32::MAX, |col| col.saturating_add(1)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(source: &str, offset: usize) -> (u32, u32) {
        let pos = line_column(&Rope::from(source), BufferOffset::new(offset));
        (pos.line, pos.column)
    }

    #[test]
    fn counts_cjk_emoji_and_crlf_columns_correctly() {
        assert_eq!(at("", 0), (1, 1));
        assert_eq!(at("你好😀x", 0), (1, 1));
        assert_eq!(at("你好😀x", 3), (1, 2));
        assert_eq!(at("你好😀x", 10), (1, 4));
        assert_eq!(at("ab\r\n你\nc", 3), (1, 3));
        assert_eq!(at("ab\r\n你\nc", 4), (2, 1));
        assert_eq!(at("ab\r\n你\nc", 7), (2, 2));
    }
}
