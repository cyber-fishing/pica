//! Toggling a task list checkbox.

use pica_buffer::{BufferOffset, TextEdit, TextSource, Transaction};
use pica_markdown::{RedNode, SyntaxKind};

use crate::DocumentSession;

/// Flips the task checkbox containing `at`: `[ ]` becomes `[x]`, and `[x]`
/// or `[X]` becomes `[ ]`.
///
/// `at` may be anywhere in the checkbox, brackets included. The edit is one
/// byte and carries no selection, so every selection is merely mapped
/// through it. Returns `None` when `at` is not in a task checkbox.
#[must_use]
pub fn toggle_task(session: &DocumentSession, at: BufferOffset) -> Option<Transaction> {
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
