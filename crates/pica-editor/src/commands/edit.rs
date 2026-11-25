//! Edit-building helpers shared by the commands.

use pica_buffer::{BufferOffset, Rope, Selection, SelectionSet, TextEdit, Transaction, UndoPolicy};

/// Which neighbour an empty selection deletes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    /// The grapheme cluster before the caret.
    Back,
    /// The grapheme cluster after the caret.
    Forward,
}

/// Returns `true` when `edits` are sorted and non-overlapping.
fn is_ordered(edits: &[TextEdit]) -> bool {
    edits
        .windows(2)
        .all(|pair| matches!(pair, [a, b] if a.range.end <= b.range.start))
        && edits.iter().all(|edit| edit.range.start <= edit.range.end)
}

/// Builds a user transaction from `edits` and the post-edit `selection`, or
/// `None` when the batch is empty or not a valid ordered batch.
pub(crate) fn finish(
    edits: Vec<TextEdit>,
    selection: SelectionSet,
    policy: UndoPolicy,
) -> Option<Transaction> {
    if edits.is_empty() || !is_ordered(&edits) {
        return None;
    }
    Some(
        Transaction::new(edits)
            .with_selection(selection)
            .with_undo_policy(policy),
    )
}

/// Builds the post-edit selection set from one caret per source selection,
/// keeping the primary selection's position.
pub(crate) fn carets_after(carets: &[BufferOffset], primary: usize) -> SelectionSet {
    let primary_caret = carets.get(primary).copied().unwrap_or(BufferOffset::ZERO);
    SelectionSet::new(
        Selection::caret(primary_caret),
        carets
            .iter()
            .enumerate()
            .filter(|&(index, _)| index != primary)
            .map(|(_, caret)| Selection::caret(*caret)),
    )
}

/// Replaces every selection with `replacement(selection)`, and puts a caret
/// after each replacement. Returns the edits and the new selections.
pub(crate) fn replace_each(
    selections: &SelectionSet,
    replacement: impl Fn(&Selection) -> String,
) -> (Vec<TextEdit>, SelectionSet) {
    let mut edits = Vec::with_capacity(selections.selections().len());
    let mut carets = Vec::with_capacity(edits.capacity());
    let (mut removed, mut inserted) = (0_usize, 0_usize);
    for selection in selections.iter() {
        let text = replacement(selection);
        let range = selection.range();
        let caret = BufferOffset::new(
            range
                .start
                .get()
                .saturating_sub(removed)
                .saturating_add(inserted)
                .saturating_add(text.len()),
        );
        removed += BufferOffset::range_len(&range);
        inserted += text.len();
        carets.push(caret);
        edits.push(TextEdit::replace(range, text));
    }
    (edits, carets_after(&carets, selections.primary_index()))
}

/// Deletes every non-empty selection, and the neighbouring grapheme cluster
/// of every caret in direction `step`. The result keeps one caret per
/// selection. `None` when nothing would change.
///
/// `unit` names a byte range that must go as a whole: when the neighbouring
/// cluster of a caret is part of `unit(boundary)` (the boundary inside it),
/// the whole range is deleted.
pub(crate) fn delete_each(
    text: &Rope,
    selections: &SelectionSet,
    step: Step,
    unit: impl Fn(BufferOffset) -> Option<std::ops::Range<BufferOffset>>,
) -> Option<(Vec<TextEdit>, SelectionSet, bool)> {
    let mut edits = Vec::new();
    let mut carets = Vec::with_capacity(selections.selections().len());
    let mut removed = 0_usize;
    let mut only_carets = true;
    for selection in selections.iter() {
        let range = if selection.is_empty() {
            let at = selection.head;
            match step {
                Step::Back => {
                    let start = text.prev_grapheme_boundary(at);
                    unit(start).map_or(start, |whole| whole.start)..at
                }
                Step::Forward => {
                    let end = text.next_grapheme_boundary(at);
                    at..unit(end).map_or(end, |whole| whole.end)
                }
            }
        } else {
            only_carets = false;
            selection.range()
        };
        let caret = BufferOffset::new(range.start.get().saturating_sub(removed));
        carets.push(caret);
        removed += BufferOffset::range_len(&range);
        if !range.is_empty() {
            edits.push(TextEdit::delete(range));
        }
    }
    (!edits.is_empty()).then(|| {
        (
            edits,
            carets_after(&carets, selections.primary_index()),
            only_carets,
        )
    })
}

/// Returns `true` when `text` is exactly one extended grapheme cluster.
pub(crate) fn is_single_grapheme(text: &str) -> bool {
    let rope = Rope::from(text);
    !rope.is_empty() && rope.next_grapheme_boundary(BufferOffset::ZERO) == rope.end()
}

/// Rewrites every line break in `text` (`\r\n`, `\n` or a lone `\r`) to
/// `eol`.
pub(crate) fn normalize_line_endings(text: &str, eol: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push_str(eol);
            }
            '\n' => out.push_str(eol),
            other => out.push(other),
        }
    }
    out
}
