//! Plain text entry and deletion.

use pica_buffer::{TextSource, Transaction, UndoPolicy};

use super::context::snapped_selections;
use super::edit::{Step, delete_each, finish, is_single_grapheme, replace_each};
use crate::{DocumentSession, PaneState, TableView, escape_cell_insert};

/// Replaces every selection with `text` and puts a caret after each
/// insertion.
///
/// The edit is plain, also while an IME composition is active: typing never
/// applies Markdown shortcuts. Inserting a single grapheme cluster at carets
/// uses [`UndoPolicy::Coalesce`], so typing a word is one undo step;
/// everything else starts a new step. Returns `None` when nothing would
/// change.
#[must_use]
pub fn insert_text(session: &DocumentSession, pane: &PaneState, text: &str) -> Option<Transaction> {
    let selections = snapped_selections(session, pane);
    let only_carets = selections.iter().all(|selection| selection.is_empty());
    if text.is_empty() && only_carets {
        return None;
    }
    let policy = if only_carets && is_single_grapheme(text) {
        UndoPolicy::Coalesce
    } else {
        UndoPolicy::Boundary
    };
    let table_cells = selections
        .iter()
        .all(|selection| cell_containing(session, selection).is_some());
    let (edits, after) = replace_each(&selections, |selection| {
        if table_cells {
            let start = selection.range().start;
            let previous = trailing_backslash_parity(session.text(), start);
            escape_cell_insert(text, previous)
        } else {
            text.to_owned()
        }
    });
    finish(edits, after, policy)
}

/// Returns `Some('\\')` only when an odd number of consecutive backslashes
/// immediately precedes `offset` in `text`, so [`escape_cell_insert`] treats
/// an even run (`\\`) as already escaped and still escapes a typed `|`.
fn trailing_backslash_parity(
    text: &pica_buffer::Rope,
    offset: pica_buffer::BufferOffset,
) -> Option<char> {
    if offset == pica_buffer::BufferOffset::ZERO {
        return None;
    }
    let mut backslashes = 0_usize;
    let mut cursor = offset;
    while cursor > pica_buffer::BufferOffset::ZERO {
        let prev = text.prev_grapheme_boundary(cursor);
        if text.slice(prev..cursor) == "\\" {
            backslashes += 1;
            cursor = prev;
        } else {
            break;
        }
    }
    if backslashes > 0 {
        (backslashes % 2 == 1).then_some('\\')
    } else {
        text.slice(text.prev_grapheme_boundary(offset)..offset)
            .chars()
            .last()
    }
}

/// The source cell containing the whole selection, not a table prefix, pipe or
/// delimiter row. Cross-cell selections deliberately stay ordinary linear edits.
pub(crate) fn cell_containing(
    session: &DocumentSession,
    selection: &pica_buffer::Selection,
) -> Option<std::ops::Range<pica_buffer::BufferOffset>> {
    let range = selection.range();
    let table = TableView::at(session.syntax(), range.start)?;
    let (row, column) = table.cell_at(range.start)?;
    let cell = table.cell_source_range(row, column)?;
    (cell.start <= range.start && range.end <= cell.end).then_some(cell)
}

/// Deletes every selection, or the grapheme cluster after every caret (a
/// `\r\n` counts as one). Applies to all selections.
///
/// Deleting one cluster per caret uses [`UndoPolicy::Coalesce`]; deleting
/// selected text starts a new undo step. Returns `None` at the end of the
/// document and while an IME composition is active (the composition owns the
/// key).
#[must_use]
pub fn delete_forward(session: &DocumentSession, pane: &PaneState) -> Option<Transaction> {
    if pane.marked_range().is_some() {
        return None;
    }
    let selections = snapped_selections(session, pane);
    delete_plain(session, &selections, Step::Forward)
}

/// Deletes the selections or the neighbouring cluster, as the plain
/// backspace and delete do. An escaped pipe in a table cell (`\|`) goes as
/// one unit, so the pipe is never left unescaped (#55).
pub(crate) fn delete_plain(
    session: &DocumentSession,
    selections: &pica_buffer::SelectionSet,
    step: Step,
) -> Option<Transaction> {
    let (edits, after, only_carets) = delete_each(session.text(), selections, step, |at| {
        crate::table::escaped_pipe_around(session.syntax(), at)
    })?;
    let policy = if only_carets {
        UndoPolicy::Coalesce
    } else {
        UndoPolicy::Boundary
    };
    finish(edits, after, policy)
}
