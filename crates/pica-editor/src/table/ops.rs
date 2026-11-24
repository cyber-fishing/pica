//! [`TableOp`] and the [`table_rewrite`] entry point.

use pica_buffer::{Rope, TextEdit, TextSource, Transaction};
use pica_markdown::SyntaxTree;

use super::cells::{delete_cell, insert_cell, set_cell};
use super::escape::escape_cell_text;
use super::view::{ColumnAlignment, Row, TableView, internal_row};

/// A structural edit of one table. Rows are numbered like
/// [`TableView::cell_range`]: `0` is the header, body rows start at `1`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TableOp {
    /// Replaces the content of a cell with the escaped `text`.
    SetCell {
        /// Row number; the header is `0`.
        row: usize,
        /// Column index.
        column: usize,
        /// Raw text; it is passed through `escape_cell_text`.
        text: String,
    },
    /// Inserts an empty body row so that it becomes row `at` (`1..=rows`).
    InsertRow {
        /// The row number the new row takes.
        at: usize,
    },
    /// Deletes a body row.
    DeleteRow {
        /// Row number (`1..`).
        row: usize,
    },
    /// Inserts an empty column so that it becomes column `at` (`0..=columns`).
    InsertColumn {
        /// The column index the new column takes.
        at: usize,
    },
    /// Deletes a column; the last remaining column cannot be deleted.
    DeleteColumn {
        /// Column index.
        column: usize,
    },
    /// Rewrites the delimiter cell of a column.
    SetAlignment {
        /// Column index.
        column: usize,
        /// The new alignment.
        alignment: ColumnAlignment,
    },
}

/// Why a [`TableOp`] was rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum TableError {
    /// There is no table where the view says.
    #[error("the view does not describe a table of the current document")]
    NotATable,
    /// The view was read from an older revision: the table at its position is
    /// not the node the view was built from.
    #[error("the view is stale: the table changed since the view was read")]
    StaleView,
    /// A row number is out of range.
    #[error("row {row} is out of range (the table has {rows} rows including the header)")]
    RowOutOfRange {
        /// The offending row number.
        row: usize,
        /// The number of addressable rows, header included.
        rows: usize,
    },
    /// A column index is out of range.
    #[error("column {column} is out of range (the table has {columns} columns)")]
    ColumnOutOfRange {
        /// The offending column index.
        column: usize,
        /// The table's column count.
        columns: usize,
    },
    /// The operation does not apply to the header row.
    #[error("the header row cannot be inserted before or deleted")]
    HeaderRow,
    /// The last remaining column cannot be deleted.
    #[error("the last remaining column cannot be deleted")]
    LastColumn,
}

/// Builds the transaction performing `op` on the table described by `table`
/// (undo policy `Boundary`, selection mapped through the edits).
///
/// # Errors
///
/// Returns a [`TableError`] when `table` is not a table of `syntax`
/// ([`TableError::NotATable`]), is not the very same table node
/// ([`TableError::StaleView`], also when the text between reading the view
/// and rewriting changed the table) or `op` addresses a row or column that
/// does not exist.
pub fn table_rewrite(
    text: &Rope,
    syntax: &SyntaxTree,
    table: &TableView,
    op: &TableOp,
) -> Result<Transaction, TableError> {
    let range = table.range();
    if range.end > text.end() || TableView::at(syntax, range.start).is_none() {
        return Err(TableError::NotATable);
    }
    if !table.is_current(syntax) {
        return Err(TableError::StaleView);
    }
    let edits = match op {
        TableOp::SetCell {
            row,
            column,
            text: content,
        } => set_cell_edits(table, *row, *column, content)?,
        TableOp::InsertRow { at } => insert_row_edits(text, table, *at)?,
        TableOp::DeleteRow { row } => delete_row_edits(table, *row)?,
        TableOp::InsertColumn { at } => {
            check_column(table, *at, table.column_count().saturating_add(1))?;
            column_edits(table, |row, index| {
                let cell = if index == 1 { "---" } else { "" };
                insert_cell(row, *at, cell)
            })
        }
        TableOp::DeleteColumn { column } => {
            check_column(table, *column, table.column_count())?;
            if table.column_count() == 1 {
                return Err(TableError::LastColumn);
            }
            column_edits(table, |row, _| delete_cell(row, *column))
        }
        TableOp::SetAlignment { column, alignment } => {
            check_column(table, *column, table.column_count())?;
            alignment_edits(table, *column, *alignment)
        }
    };
    Ok(Transaction::new(edits))
}

fn check_column(table: &TableView, column: usize, limit: usize) -> Result<(), TableError> {
    if column < limit {
        Ok(())
    } else {
        Err(TableError::ColumnOutOfRange {
            column,
            columns: table.column_count(),
        })
    }
}

fn row_out_of_range(table: &TableView, row: usize) -> TableError {
    TableError::RowOutOfRange {
        row,
        rows: table.body_row_count() + 1,
    }
}

fn set_cell_edits(
    table: &TableView,
    row: usize,
    column: usize,
    content: &str,
) -> Result<Vec<TextEdit>, TableError> {
    if row > table.body_row_count() {
        return Err(row_out_of_range(table, row));
    }
    check_column(table, column, table.column_count())?;
    let line = internal_row(row)
        .and_then(|index| table.row(index))
        .ok_or(TableError::NotATable)?;
    if line.cells.is_empty() && line.pipes.is_empty() {
        return Err(TableError::NotATable);
    }
    Ok(set_cell(line, column, &escape_cell_text(content)))
}

/// One edit per row for a column operation; `edit` gets the row and its
/// internal index (`1` is the delimiter row).
fn column_edits(
    table: &TableView,
    edit: impl Fn(&Row, usize) -> Option<TextEdit>,
) -> Vec<TextEdit> {
    table
        .rows()
        .iter()
        .enumerate()
        .filter_map(|(index, row)| edit(row, index))
        .collect()
}

fn alignment_edits(table: &TableView, column: usize, alignment: ColumnAlignment) -> Vec<TextEdit> {
    let Some(cell) = table.row(1).and_then(|row| row.cells.get(column)) else {
        return Vec::new();
    };
    let dashes = "-".repeat(table.dash_count(column).max(3));
    // `a` over a pipeless `---` is a setext heading; keep a pipe in the row.
    let pipeless = table.row(1).is_some_and(|row| row.pipes.is_empty());
    let marked = match alignment {
        ColumnAlignment::None if pipeless => format!("{dashes}|"),
        ColumnAlignment::None => dashes,
        ColumnAlignment::Left => format!(":{dashes}"),
        ColumnAlignment::Center => format!(":{dashes}:"),
        ColumnAlignment::Right => format!("{dashes}:"),
    };
    vec![TextEdit::replace(cell.content.clone(), marked)]
}

/// The line ending of row `index`, or of the nearest earlier row that has one.
fn line_ending(text: &Rope, table: &TableView, index: usize) -> String {
    table
        .rows()
        .iter()
        .take(index + 1)
        .rev()
        .find(|row| row.eol.start != row.eol.end)
        .map_or_else(
            || "\n".to_owned(),
            |row| text.slice(row.eol.clone()).into_owned(),
        )
}

fn insert_row_edits(
    text: &Rope,
    table: &TableView,
    at: usize,
) -> Result<Vec<TextEdit>, TableError> {
    if at == 0 {
        return Err(TableError::HeaderRow);
    }
    if at > table.body_row_count() + 1 {
        return Err(row_out_of_range(table, at));
    }
    // The new row follows internal row `at`: the delimiter row or a body row.
    let previous = table.row(at).ok_or(TableError::NotATable)?;
    let prefix = text.slice(previous.range.start..previous.body_start);
    let cells = format!("|{}", " |".repeat(table.column_count()));
    let eol = line_ending(text, table, at);
    let row = format!("{prefix}{cells}");
    let edit = match table.row(at + 1) {
        Some(next) => TextEdit::insert(next.range.start, format!("{row}{eol}")),
        None if previous.eol.start == previous.eol.end => {
            TextEdit::insert(previous.range.end, format!("{eol}{row}"))
        }
        None => TextEdit::insert(previous.range.end, format!("{row}{eol}")),
    };
    Ok(vec![edit])
}

fn delete_row_edits(table: &TableView, row: usize) -> Result<Vec<TextEdit>, TableError> {
    if row == 0 {
        return Err(TableError::HeaderRow);
    }
    if row > table.body_row_count() {
        return Err(row_out_of_range(table, row));
    }
    let index = row + 1;
    let line = table.row(index).ok_or(TableError::NotATable)?;
    let start = if line.eol.start == line.eol.end {
        // The last line of the document: take the line ending before it too.
        index
            .checked_sub(1)
            .and_then(|previous| table.row(previous))
            .map_or(line.range.start, |previous| previous.eol.start)
    } else {
        line.range.start
    };
    Ok(vec![TextEdit::delete(start..line.range.end)])
}
