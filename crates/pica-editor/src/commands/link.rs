//! Wrapping a selection in a link, and pasting.

use std::ops::Range;

use pica_buffer::{
    BufferOffset, Selection, SelectionSet, TextEdit, TextSource, Transaction, UndoPolicy,
};
use pica_markdown::{RedNode, SyntaxKind};

use super::context::{Context, inline_content_containing, single_selection, snapped_selections};
use super::edit::{finish, normalize_line_endings, replace_each};
use super::url::{Target, brackets_balanced, classify, destination};
use crate::{DocumentSession, PaneState};

/// Turns the selection into a link to `url`: `[selection](url)` with the
/// selection (now the link text) still selected, or `[](url)` with the caret
/// between the brackets for an empty selection.
///
/// `url` is trimmed and written as a destination: wrapped in `<…>` when it
/// has spaces, angle brackets or unbalanced parentheses. Only `http`,
/// `https`, `mailto` and `tel` URLs and relative references (including
/// `#fragment`) are accepted. Applies with exactly one selection inside one
/// inline content that does not cut through a link, an image, a code span,
/// inline math or inline HTML and whose brackets balance. Returns `None`
/// otherwise and while an IME composition is active.
#[must_use]
pub fn insert_link(session: &DocumentSession, pane: &PaneState, url: &str) -> Option<Transaction> {
    if pane.marked_range().is_some() {
        return None;
    }
    let selections = snapped_selections(session, pane);
    link_selection(session, single_selection(&selections)?, url)
}

pub(crate) fn link_selection(
    session: &DocumentSession,
    selection: Selection,
    url: &str,
) -> Option<Transaction> {
    let url = url.trim();
    classify(url)?;
    let range = selection.range();
    let content = inline_content_containing(session, &range)?;
    if has_conflict(&content, &range) || !brackets_balanced(&session.text().slice(range.clone())) {
        return None;
    }
    let tail = format!("]({})", destination(url));
    if range.is_empty() {
        return finish(
            vec![TextEdit::insert(range.start, format!("[{tail}"))],
            SelectionSet::caret(range.start + 1),
            UndoPolicy::Boundary,
        );
    }
    let covering = if selection.is_reversed() {
        Selection::new(range.end + 1, range.start + 1)
    } else {
        Selection::new(range.start + 1, range.end + 1)
    };
    finish(
        vec![
            TextEdit::insert(range.start, "["),
            TextEdit::insert(range.end, tail),
        ],
        SelectionSet::single(covering),
        UndoPolicy::Boundary,
    )
}

/// Returns `true` when a link wrapped around `range` would be invalid
/// because of an existing inline node.
fn has_conflict(content: &RedNode, range: &Range<BufferOffset>) -> bool {
    let mut pending: Vec<RedNode> = content.child_nodes().collect();
    while let Some(node) = pending.pop() {
        let node_range = node.range();
        let intersects = if range.is_empty() {
            node_range.start < range.start && range.start < node_range.end
        } else {
            range.start < node_range.end && node_range.start < range.end
        };
        if !intersects {
            continue;
        }
        let contains_node = range.start <= node_range.start && node_range.end <= range.end;
        let conflict = match node.kind() {
            // A link cannot contain or sit inside another link.
            SyntaxKind::Link | SyntaxKind::Autolink => true,
            // Literal-content nodes may be wrapped whole, never cut.
            SyntaxKind::CodeSpan
            | SyntaxKind::InlineMath
            | SyntaxKind::InlineHtml
            | SyntaxKind::Image => !contains_node,
            _ => false,
        };
        if conflict {
            return true;
        }
        pending.extend(node.child_nodes());
    }
    false
}

/// Pastes `clipboard` over the selections.
///
/// Line breaks in `clipboard` are rewritten to the current line's style. When
/// there is exactly one non-empty selection and the clipboard is a single
/// allowlisted absolute URL (surrounding whitespace ignored, none inside),
/// the selection becomes a link as with [`insert_link`], if that applies.
/// Otherwise every selection is replaced by the text and a caret is put
/// after it. Returns `None` for an empty clipboard and while an IME
/// composition is active.
#[must_use]
pub fn paste(session: &DocumentSession, pane: &PaneState, clipboard: &str) -> Option<Transaction> {
    if pane.marked_range().is_some() || clipboard.is_empty() {
        return None;
    }
    let selections = snapped_selections(session, pane);
    if let Some(selection) = single_selection(&selections).filter(|s| !s.is_empty()) {
        let candidate = clipboard.trim();
        let single_url = !candidate.chars().any(char::is_whitespace)
            && classify(candidate) == Some(Target::Absolute);
        if single_url {
            if let Some(link) = link_selection(session, selection, candidate) {
                return Some(link);
            }
        }
    }
    let primary = selections.primary();
    let eol = Context::new(session, primary.start()).eol();
    let text = normalize_line_endings(clipboard, eol);
    let (edits, after) = replace_each(&selections, |_| text.clone());
    finish(edits, after, UndoPolicy::Boundary)
}
