//! Toggling a task list checkbox.

use pica_buffer::{BufferOffset, TextEdit, TextSource, Transaction, UndoPolicy};
use pica_markdown::{RedNode, SyntaxKind};

use super::context::{Context, row_of, snapped_selections};
use super::edit::finish;
use crate::syntax_query::ItemParts;
use crate::{DocumentSession, PaneState};

/// Flips the task checkbox containing `at`: `[ ]` becomes `[x]`, and `[x]`
/// or `[X]` becomes `[ ]`.
///
/// `at` may be anywhere in the checkbox, brackets included. The edit is one
/// byte and carries no selection, so every selection is merely mapped
/// through it. Returns `None` when `at` is not in a task checkbox and while
/// an IME composition is active in `pane`.
#[must_use]
pub fn toggle_task(
    session: &DocumentSession,
    pane: &PaneState,
    at: BufferOffset,
) -> Option<Transaction> {
    if pane.marked_range().is_some() {
        return None;
    }
    let checkbox = checkbox_at(session, at)
        .or_else(|| checkbox_at(session, BufferOffset::new(at.get().checked_sub(1)?)))?;
    let mark = checkbox.children().nth(1)?;
    let range = mark.range();
    let next = match session.text().slice(range.clone()).as_ref() {
        " " => "x",
        _ => " ",
    };
    Some(Transaction::new(vec![TextEdit::replace(range, next)]))
}

/// Flips the task checkbox(es) of the enclosing task list item(s) under the
/// pane's current caret or selection (keyboard shortcut counterpart to
/// [`toggle_task`]).
///
/// Works with the caret anywhere inside a task item's text (e.g. `- [ ] buy milk|`)
/// or across a selection spanning multiple task items (checking all if any is
/// unchecked, or unchecking all if every touched task is already checked).
/// Returns `None` outside task items or while an IME composition is active.
#[must_use]
pub fn toggle_task_at_caret(session: &DocumentSession, pane: &PaneState) -> Option<Transaction> {
    if pane.marked_range().is_some() {
        return None;
    }
    let selections = snapped_selections(session, pane);
    let text = session.text();
    let mut checkboxes: Vec<std::ops::Range<BufferOffset>> = Vec::new();
    for selection in selections.iter() {
        let range = selection.range();
        let first = row_of(text, range.start);
        let mut last = row_of(text, range.end);
        let ends_at_row_start = text
            .line_range(last)
            .is_some_and(|line| line.start == range.end);
        if !selection.is_empty() && last > first && ends_at_row_start {
            last -= 1;
        }
        for row in first..=last {
            let Some(line) = text.line_range(row) else {
                continue;
            };
            let probe = if first == last { range.start } else { line.end };
            let ctx = Context::new(session, probe);
            let Some(item) = ctx
                .containers()
                .into_iter()
                .rev()
                .find(|node| node.kind() == SyntaxKind::ListItem)
            else {
                continue;
            };
            let Some(parts) = ItemParts::of(item) else {
                continue;
            };
            let Some(cb_range) = parts.checkbox else {
                continue;
            };
            if let Some(cb_node) = checkbox_at(session, cb_range.start)
                && let Some(mark) = cb_node.children().nth(1)
            {
                let mark_range = mark.range();
                if !checkboxes.contains(&mark_range) {
                    checkboxes.push(mark_range);
                }
            }
        }
    }
    if checkboxes.is_empty() {
        return None;
    }
    checkboxes.sort_by_key(|r| r.start);
    let all_checked = checkboxes
        .iter()
        .all(|r| text.slice(r.clone()).as_ref() != " ");
    let next = if all_checked { " " } else { "x" };
    let edits: Vec<TextEdit> = checkboxes
        .into_iter()
        .map(|range| TextEdit::replace(range, next))
        .collect();
    let after = selections.transform(&edits);
    finish(edits, after, UndoPolicy::Boundary)
}

fn checkbox_at(session: &DocumentSession, at: BufferOffset) -> Option<RedNode> {
    let token = session
        .syntax()
        .top_level_block_at(at)?
        .token_at_offset(at)?;
    token
        .parent()
        .ancestors()
        .find(|node| node.kind() == SyntaxKind::TaskCheckbox)
}
