//! Row-level edit builders: each returns the minimal edits for one row.

use pica_buffer::TextEdit;

use super::view::{Cell, Row};

/// A cell between pipes: one space of padding on each side, or a single
/// space for an empty cell.
pub(super) fn padded(text: &str) -> String {
    if text.is_empty() {
        " ".to_owned()
    } else {
        format!(" {text} ")
    }
}

/// Appends cells (raw content, already escaped) after the last cell of `row`,
/// in the row's pipe style. A row without a trailing pipe gets one only when
/// its final cell is empty, since an empty edge cell cannot be expressed
/// without it. `None` when the row has no pipe and no cell at all.
pub(super) fn append_cells(row: &Row, texts: &[String]) -> Option<TextEdit> {
    let (at, separate_first, had_trailing) = match row.cells.last() {
        Some(last) => (last.range.end, true, row.has_trailing_pipe()),
        // A lone `|`: the new cells follow it directly.
        None => (row.pipes.last()?.end, false, false),
    };
    let mut out = String::new();
    if let Some(last) = row.cells.last()
        && !last.is_blank()
        && last.content.end == last.range.end
    {
        out.push(' ');
    }
    for (index, text) in texts.iter().enumerate() {
        if index > 0 || separate_first {
            out.push('|');
        }
        out.push_str(&padded(text));
    }
    if !had_trailing {
        if texts.last().is_none_or(|text| text.is_empty()) {
            out.push('|');
        } else {
            out.truncate(out.trim_end().len());
        }
    }
    Some(TextEdit::insert(at, out))
}

/// Edits that put `text` (already escaped) into cell `column` of `row`.
pub(super) fn set_cell(row: &Row, column: usize, text: &str) -> Vec<TextEdit> {
    let Some(cell) = row.cells.get(column) else {
        let missing = column.saturating_sub(row.cells.len());
        let mut texts = vec![String::new(); missing];
        texts.push(text.to_owned());
        return append_cells(row, &texts).into_iter().collect();
    };
    if text.is_empty() {
        return clear_cell(row, column, cell).into_iter().collect();
    }
    // Without a leading pipe the first cell starts the line, where text such
    // as `- x`, `> x` or a fence would open another block: add the pipe.
    let lead = column == 0 && !row.has_leading_pipe();
    if cell.is_blank() {
        let pipe = if lead { "|" } else { "" };
        return vec![TextEdit::replace(
            cell.range.clone(),
            format!("{pipe}{}", padded(text)),
        )];
    }
    // An odd number of trailing backslashes right before the closing pipe would escape it.
    let trailing_backslashes = text.bytes().rev().take_while(|&b| b == b'\\').count();
    let guard = trailing_backslashes % 2 == 1 && cell.content.end == cell.range.end;
    let replacement = if guard {
        format!("{text} ")
    } else {
        text.to_owned()
    };
    let mut edits = Vec::new();
    if lead {
        edits.push(TextEdit::insert(cell.range.start, "| "));
    }
    edits.push(TextEdit::replace(cell.content.clone(), replacement));
    edits
}

/// Empties a cell. An empty first/last cell without the leading/trailing pipe
/// would vanish from the row, so that pipe is added.
fn clear_cell(row: &Row, column: usize, cell: &Cell) -> Option<TextEdit> {
    let lead = column == 0 && !row.has_leading_pipe();
    let trail = column + 1 == row.cells.len() && !row.has_trailing_pipe();
    if lead || trail {
        let mut out = String::new();
        if lead {
            out.push('|');
        }
        out.push(' ');
        if trail {
            out.push('|');
        }
        return Some(TextEdit::replace(cell.range.clone(), out));
    }
    (!cell.is_blank()).then(|| TextEdit::delete(cell.content.clone()))
}

/// Inserts a cell (raw content) at index `at` of `row`. Rows with fewer than
/// `at` cells are left alone: their missing cells are implicitly empty.
pub(super) fn insert_cell(row: &Row, at: usize, text: &str) -> Option<TextEdit> {
    let first = row.cells.first()?;
    match row.cells.get(at) {
        None if at == row.cells.len() => append_cells(row, &[text.to_owned()]),
        None => None,
        Some(_) if at == 0 && !row.has_leading_pipe() => Some(TextEdit::insert(
            first.range.start,
            format!("|{}| ", padded(text)),
        )),
        Some(cell) => Some(TextEdit::insert(
            cell.range.start,
            format!("{}|", padded(text)),
        )),
    }
}

/// Removes cell `column` of `row` together with one adjacent pipe. Rows with
/// no such cell are left alone. A row left with no cell at all keeps one
/// empty cell instead.
pub(super) fn delete_cell(row: &Row, column: usize) -> Option<TextEdit> {
    let count = row.cells.len();
    let cell = row.cells.get(column)?;
    if count == 1 {
        return clear_cell(row, column, cell);
    }
    match row.cells.get(column + 1) {
        // Not the last cell: remove the cell and the pipe after it. Without a
        // leading pipe the first cell is replaced by one, keeping the next
        // cell's padding and the row's cell count recognisable.
        Some(next) if column == 0 && !row.has_leading_pipe() => {
            Some(TextEdit::replace(cell.range.start..next.range.start, "|"))
        }
        Some(next) => Some(TextEdit::delete(cell.range.start..next.range.start)),
        // The last cell: remove the pipe before it and the cell.
        None => {
            let previous = row.cells.get(column.checked_sub(1)?)?;
            let span = previous.range.end..cell.range.end;
            // Without a trailing pipe the new last cell must not be blank, and
            // a row with no pipe left at all would stop being a table row.
            let bare = !row.has_leading_pipe() && count == 2;
            if !row.has_trailing_pipe() && (previous.is_blank() || bare) {
                Some(TextEdit::replace(span, "|"))
            } else {
                Some(TextEdit::delete(span))
            }
        }
    }
}
