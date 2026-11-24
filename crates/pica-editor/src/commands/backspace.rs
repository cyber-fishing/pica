//! Backspace: structure-aware marker removal before the plain deletion.

use std::ops::Range;

use pica_buffer::{BufferOffset, SelectionSet, TextEdit, Transaction, UndoPolicy};
use pica_markdown::SyntaxKind;

use super::context::{
    Context, HeadingParts, ItemParts, SegmentKind, prefix_end, single_caret, snapped_selections,
};
use super::edit::{Step, finish};
use super::fence;
use super::typing::delete_plain;
use crate::{DocumentSession, PaneState};

/// Deletes the selections, or acts on the structure before a lone caret,
/// or deletes the previous grapheme cluster (a `\r\n` counts as one).
///
/// With exactly one caret, in priority order:
///
/// 1. on the empty middle line of a just auto-paired fence, the middle line
///    and the closing fence are removed, restoring the text from before
///    Enter;
/// 2. directly after a block marker the marker goes: an ATX heading marker
///    (the heading becomes a paragraph), a list marker with its checkbox
///    (the text stays at the same indentation) or the innermost `>` of the
///    line;
/// 3. otherwise the previous cluster is deleted.
///
/// With several selections only the plain deletion applies. Returns `None`
/// while an IME composition is active (the composition owns the key) and at
/// the start of the document.
#[must_use]
pub fn backspace(session: &DocumentSession, pane: &PaneState) -> Option<Transaction> {
    if pane.marked_range().is_some() {
        return None;
    }
    let selections = snapped_selections(session, pane);
    if let Some(caret) = single_caret(&selections) {
        let ctx = Context::new(session, caret);
        if let Some(transaction) = fence::cleanup(&ctx).or_else(|| strip_marker(&ctx)) {
            return Some(transaction);
        }
    }
    delete_plain(session, &selections, Step::Back)
}

/// Removes `range` and leaves the caret at its start.
fn remove(range: Range<BufferOffset>) -> Option<Transaction> {
    let caret = SelectionSet::caret(range.start);
    finish(vec![TextEdit::delete(range)], caret, UndoPolicy::Boundary)
}

fn strip_marker(ctx: &Context<'_>) -> Option<Transaction> {
    let caret = ctx.caret();
    if let Some(range) = heading_marker(ctx, caret) {
        return remove(range);
    }
    let segments = ctx.segments();
    let line_start = ctx.line().start;
    let at_prefix_end = caret == prefix_end(&segments, line_start);
    let container = ctx.containers().last().copied()?;
    match container.kind() {
        SyntaxKind::ListItem => {
            let parts = ItemParts::of(container)?;
            let on_marker_line =
                parts.marker.start >= line_start && parts.marker.end <= ctx.line().end;
            let after_marker =
                (at_prefix_end && caret == parts.gap_end) || caret == parts.content_start;
            (on_marker_line && after_marker)
                .then_some(parts.marker.start..parts.content_start)
                .and_then(remove)
        }
        SyntaxKind::BlockQuote | SyntaxKind::Callout if at_prefix_end => {
            let last = segments
                .last()
                .filter(|segment| segment.kind == SegmentKind::Quote)?;
            remove(last.range.clone())
        }
        _ => None,
    }
}

/// Returns the range of an ATX heading's marker and the whitespace after it
/// when `caret` is directly after them.
fn heading_marker(ctx: &Context<'_>, caret: BufferOffset) -> Option<Range<BufferOffset>> {
    let heading = ctx
        .leaf()
        .filter(|leaf| leaf.kind() == SyntaxKind::Heading)?;
    let parts = HeadingParts::of(heading);
    let marker = parts.open?;
    (caret == parts.content_start).then_some(marker.start..parts.content_start)
}
