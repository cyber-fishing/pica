//! Plain text entry and deletion.

use pica_buffer::{Transaction, UndoPolicy};

use super::context::snapped_selections;
use super::edit::{Step, delete_each, finish, is_single_grapheme, replace_each};
use crate::{DocumentSession, PaneState};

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
    let (edits, after) = replace_each(&selections, |_| text.to_owned());
    finish(edits, after, policy)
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
/// backspace and delete do.
pub(crate) fn delete_plain(
    session: &DocumentSession,
    selections: &pica_buffer::SelectionSet,
    step: Step,
) -> Option<Transaction> {
    let (edits, after, only_carets) = delete_each(session.text(), selections, step)?;
    let policy = if only_carets {
        UndoPolicy::Coalesce
    } else {
        UndoPolicy::Boundary
    };
    finish(edits, after, policy)
}
