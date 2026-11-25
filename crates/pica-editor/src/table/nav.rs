//! Cell-order navigation over the CST-backed [`TableView`].

use pica_buffer::{BufferOffset, Rope};
use pica_markdown::SyntaxTree;

use super::view::{TableView, internal_row};

/// A navigation key handled while a lone caret is in a table cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TableNavigation {
    /// Tab: next cell, wrapping to the next row, then the text after the table.
    Next,
    /// Shift-Tab: previous cell, wrapping to the previous row.
    Previous,
    /// Up in the same column, or to the start when already in the header.
    Above,
    /// Down in the same column, or to the end when already in the last row.
    Below,
}

/// Pure table navigation policy. It contains no independent cell data and never
/// changes text, selection, dirty state or Undo by itself.
#[derive(Clone, Copy, Debug, Default)]
pub struct TableNavPolicy;

impl TableNavPolicy {
    /// Resolves one navigation key at `offset`. `None` lets the ordinary editor
    /// motion/indent policy handle carets outside cells and delimiter rows.
    #[must_use]
    pub fn target(
        text: &Rope,
        syntax: &SyntaxTree,
        offset: BufferOffset,
        navigation: TableNavigation,
    ) -> Option<BufferOffset> {
        let table = TableView::at(syntax, offset)?;
        let (row, column) = table.cell_at(offset)?;
        let rows = table.body_row_count() + 1;
        let columns = table.display_column_count();
        let destination = match navigation {
            TableNavigation::Next if row + 1 == rows && column + 1 == columns => {
                return Some(table.range().end);
            }
            TableNavigation::Previous if row == 0 && column == 0 => {
                return Some(text.prev_grapheme_boundary(table.range().start));
            }
            TableNavigation::Above if row == 0 => {
                return Some(text.prev_grapheme_boundary(table.range().start));
            }
            TableNavigation::Below if row + 1 == rows => return Some(table.range().end),
            TableNavigation::Next if column + 1 == columns => (row + 1, 0),
            TableNavigation::Previous if column == 0 => (row - 1, columns - 1),
            TableNavigation::Next => (row, column + 1),
            TableNavigation::Previous => (row, column - 1),
            TableNavigation::Above => (row - 1, column),
            TableNavigation::Below => (row + 1, column),
        };
        navigation_offset(&table, destination.0, destination.1)
    }
}

/// A missing cell in a ragged row still has a stable insertion position.
fn navigation_offset(table: &TableView, row: usize, column: usize) -> Option<BufferOffset> {
    if column >= table.display_column_count() {
        return None;
    }
    if let Some(range) = table.cell_range(row, column) {
        return Some(range.start);
    }
    let line = table.row(internal_row(row)?)?;
    Some(
        line.cells
            .get(column)
            .or_else(|| line.cells.last())
            .map_or(line.body_start, |cell| cell.range.end),
    )
}

#[cfg(test)]
mod tests {
    use pica_buffer::Rope;
    use pica_markdown::DialectFlags;

    use super::*;

    fn target(source: &str, needle: &str, navigation: TableNavigation) -> usize {
        let text = Rope::from(source);
        let tree = SyntaxTree::parse(&text, DialectFlags::pica());
        TableNavPolicy::target(
            &text,
            &tree,
            BufferOffset::new(source.find(needle).unwrap()),
            navigation,
        )
        .unwrap()
        .get()
    }

    #[test]
    fn tab_reaches_the_extra_cells_of_a_long_row_and_wraps_after_them() {
        // Header and delimiter have two columns; the body row has three.
        let source = "| 甲 | b |\n|---|---|\n| 🙂 | d | 乙 |\nafter";
        assert_eq!(
            target(source, "d |", TableNavigation::Next),
            source.find('乙').unwrap(),
            "the third cell is part of the row"
        );
        assert_eq!(
            target(source, "乙", TableNavigation::Next),
            source.find("after").unwrap(),
            "past the widest cell Tab leaves the table"
        );
        assert_eq!(
            target(source, "乙", TableNavigation::Previous),
            source.find('d').unwrap()
        );
    }

    #[test]
    fn tab_wraps_and_leaves_at_the_edges() {
        let source = "| 甲 | b |\r\n|---|---|\r\n| 🙂 | d |\r\nafter";
        assert_eq!(
            target(source, "甲", TableNavigation::Next),
            source.find('b').unwrap()
        );
        assert_eq!(
            target(source, "b |", TableNavigation::Next),
            source.find('🙂').unwrap()
        );
        assert_eq!(
            target(source, "🙂", TableNavigation::Previous),
            source.find('b').unwrap()
        );
        assert_eq!(target(source, "甲", TableNavigation::Previous), 0);
        assert_eq!(
            target(source, "d |", TableNavigation::Next),
            source.find("after").unwrap()
        );
    }

    #[test]
    fn vertical_motion_keeps_columns_and_handles_short_rows() {
        let source = "| a | b | c |\n|---|---|---|\n| 1 |\n| x | y | z |\n";
        assert_eq!(
            target(source, "x", TableNavigation::Above),
            source.find('1').unwrap()
        );
        assert_eq!(
            target(source, "1", TableNavigation::Above),
            source.find('a').unwrap()
        );
        assert_eq!(
            target(source, "1", TableNavigation::Below),
            source.find('x').unwrap()
        );
    }
}
