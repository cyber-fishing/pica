//! Cell-order navigation over the CST-backed [`TableView`].

use pica_buffer::{BufferOffset, InputEdit, Rope, SelectionSet, Transaction, UndoPolicy};
use pica_markdown::SyntaxTree;

use super::cells::append_cells;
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

/// Where a table navigation key goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TableMove {
    /// Put a lone caret here; the text stays as it is.
    Caret(BufferOffset),
    /// The target cell is missing from a short row: commit this transaction,
    /// which adds the empty cells up to it (one undo step) and puts the caret
    /// in it.
    Fill(Transaction),
}

/// Pure table navigation policy. It contains no independent cell data and
/// never changes text, selection, dirty state or Undo by itself: a missing
/// target cell comes back as a transaction for the caller to commit.
#[derive(Clone, Copy, Debug, Default)]
pub struct TableNavPolicy;

impl TableNavPolicy {
    /// Resolves one navigation key at `offset`. `None` lets the ordinary editor
    /// motion/indent policy handle carets outside cells and delimiter rows.
    ///
    /// Every displayed cell is a distinct target: a cell missing from a short
    /// row has no source position of its own, so moving to it yields
    /// [`TableMove::Fill`] instead of a caret in the cell before it (#54).
    #[must_use]
    pub fn resolve(
        text: &Rope,
        syntax: &SyntaxTree,
        offset: BufferOffset,
        navigation: TableNavigation,
    ) -> Option<TableMove> {
        let table = TableView::at(syntax, offset)?;
        let (row, column) = table.cell_at(offset)?;
        let rows = table.body_row_count() + 1;
        let columns = table.display_column_count();
        let destination = match navigation {
            TableNavigation::Next if row + 1 == rows && column + 1 == columns => {
                return Some(TableMove::Caret(table.range().end));
            }
            TableNavigation::Previous if row == 0 && column == 0 => {
                return Some(TableMove::Caret(
                    text.prev_grapheme_boundary(table.range().start),
                ));
            }
            TableNavigation::Above if row == 0 => {
                return Some(TableMove::Caret(
                    text.prev_grapheme_boundary(table.range().start),
                ));
            }
            TableNavigation::Below if row + 1 == rows => {
                return Some(TableMove::Caret(table.range().end));
            }
            TableNavigation::Next if column + 1 == columns => (row + 1, 0),
            TableNavigation::Previous if column == 0 => (row - 1, columns - 1),
            TableNavigation::Next => (row, column + 1),
            TableNavigation::Previous => (row, column - 1),
            TableNavigation::Above => (row - 1, column),
            TableNavigation::Below => (row + 1, column),
        };
        Self::enter(text, syntax, &table, destination.0, destination.1)
    }

    /// Enters cell (`row`, `column`) of the table at `offset` (row `0` is the
    /// header): a caret at its content when it exists, else the transaction
    /// filling the row up to it. `None` outside a table or past its columns.
    #[must_use]
    pub fn enter_cell(
        text: &Rope,
        syntax: &SyntaxTree,
        offset: BufferOffset,
        row: usize,
        column: usize,
    ) -> Option<TableMove> {
        let table = TableView::at(syntax, offset)?;
        Self::enter(text, syntax, &table, row, column)
    }

    fn enter(
        text: &Rope,
        syntax: &SyntaxTree,
        table: &TableView,
        row: usize,
        column: usize,
    ) -> Option<TableMove> {
        if column >= table.display_column_count() {
            return None;
        }
        if let Some(range) = table.cell_range(row, column) {
            return Some(TableMove::Caret(range.start));
        }
        fill(text, syntax, table, row, column).map(TableMove::Fill)
    }
}

/// The transaction appending empty cells to `row` up to `column`, with the
/// caret at the new cell's content. Verified by reparsing: `None` unless
/// the edited row reads back with that cell.
fn fill(
    text: &Rope,
    syntax: &SyntaxTree,
    table: &TableView,
    row: usize,
    column: usize,
) -> Option<Transaction> {
    let line = table.row(internal_row(row)?)?;
    let missing = column.checked_sub(line.cells.len())? + 1;
    let edit = append_cells(line, &vec![String::new(); missing])?;
    let mut preview = text.clone();
    let edits = vec![edit];
    preview.apply_edits(&edits).ok()?;
    let tree = syntax.reparse(&preview, InputEdit::covering(&edits)?);
    let caret = TableView::at(&tree, table.range().start)?
        .cell_range(row, column)?
        .start;
    Some(
        Transaction::new(edits)
            .with_selection(SelectionSet::caret(caret))
            .with_undo_policy(UndoPolicy::Boundary),
    )
}

#[cfg(test)]
mod tests {
    use pica_buffer::Rope;
    use pica_markdown::DialectFlags;

    use super::*;

    #[allow(clippy::panic, reason = "a fill here is a test failure")]
    fn target(source: &str, needle: &str, navigation: TableNavigation) -> usize {
        let text = Rope::from(source);
        let tree = SyntaxTree::parse(&text, DialectFlags::pica());
        match TableNavPolicy::resolve(
            &text,
            &tree,
            BufferOffset::new(source.find(needle).unwrap()),
            navigation,
        )
        .unwrap()
        {
            TableMove::Caret(at) => at.get(),
            TableMove::Fill(transaction) => panic!("unexpected fill: {transaction:?}"),
        }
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
