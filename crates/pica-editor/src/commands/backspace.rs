//! Backspace: structure-aware marker removal before the plain deletion.

use std::ops::Range;

use pica_buffer::{
    Bias, BufferOffset, SelectionSet, TextEdit, Transaction, UndoPolicy, transform_offset,
};
use pica_markdown::{RedNode, SyntaxKind};

use super::context::{
    Context, SegmentKind, continuation_text, prefix_end, row_of, single_caret, snapped_selections,
};
use super::edit::{Step, finish};
use super::fence;
use super::heading::demote_edits;
use super::typing::delete_plain;
use super::verify::Preview;
use crate::syntax_query::{HeadingParts, ItemParts};
use crate::{DocumentSession, PaneState};

/// Deletes the selections, or acts on the structure before a lone caret,
/// or deletes the previous grapheme cluster (a `\r\n` counts as one).
///
/// With exactly one caret, in priority order:
///
/// 1. on the empty middle line of a just auto-paired fence, the middle line
///    and the closing fence are removed, restoring the text from before
///    Enter;
/// 2. at the start of a continuation line of a paragraph inside a container
///    (`> a\n> |b`) the line joins the previous one, the line break and the
///    prefix going;
/// 3. directly after a block marker on the first line of its block the
///    marker goes: an ATX heading marker (the heading becomes a paragraph), a
///    list marker with its checkbox or the innermost `>` of the line. The
///    result is verified by reparsing: the text must leave the container and
///    start its own block, so a blank line is added when it would continue
///    the previous paragraph lazily; a heading text that would turn into
///    other syntax (`# 1. x`) is escaped or, failing that, left alone;
/// 4. otherwise the previous cluster is deleted.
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

fn strip_marker(ctx: &Context<'_>) -> Option<Transaction> {
    let caret = ctx.caret();
    if let Some(edits) = heading_marker_edits(ctx) {
        let after = SelectionSet::caret(transform_offset(caret, Bias::Left, &edits));
        return finish(edits, after, UndoPolicy::Boundary);
    }
    let segments = ctx.segments();
    let line_start = ctx.line().start;
    let at_prefix_end = caret == prefix_end(&segments, line_start);
    if let Some(leaf) = ctx.leaf().filter(|leaf| leaf.range().start < line_start) {
        // A continuation line of its block: only a paragraph line joins up.
        return (at_prefix_end && !segments.is_empty() && leaf.kind() == SyntaxKind::Paragraph)
            .then(|| join_previous_line(ctx))
            .flatten();
    }
    let container = ctx.containers().last().copied()?;
    let marker = match container.kind() {
        SyntaxKind::ListItem => {
            let parts = ItemParts::of(container)?;
            let on_marker_line =
                parts.marker.start >= line_start && parts.marker.end <= ctx.line().end;
            let after_marker =
                (at_prefix_end && caret == parts.gap_end) || caret == parts.content_start;
            (on_marker_line && after_marker).then_some(parts.marker.start..parts.content_start)?
        }
        SyntaxKind::BlockQuote | SyntaxKind::Callout if at_prefix_end => segments
            .last()
            .filter(|segment| segment.kind == SegmentKind::Quote)?
            .range
            .clone(),
        _ => return None,
    };
    remove_marker(ctx, marker)
}

/// Joins the caret's line to the previous line of its paragraph: the line
/// break and the container prefix go, the caret lands between the two texts.
fn join_previous_line(ctx: &Context<'_>) -> Option<Transaction> {
    let text = ctx.text();
    let previous = text.line_range(ctx.row().checked_sub(1)?)?;
    finish(
        vec![TextEdit::delete(previous.end..ctx.caret())],
        SelectionSet::caret(previous.end),
        UndoPolicy::Boundary,
    )
}

/// Removes the container `marker` before the caret so the text leaves
/// `container`, verifying by reparse that it does: the text must stay the
/// same kind of block, start its own block (not continue the previous
/// paragraph lazily) and sit in fewer containers. If it would be absorbed, a
/// blank line is put before it; if that does not help either, `None`.
fn remove_marker(ctx: &Context<'_>, marker: Range<BufferOffset>) -> Option<Transaction> {
    let session = ctx.session();
    let caret = ctx.caret();
    let line = ctx.line();
    let plain = vec![TextEdit::delete(marker.clone())];
    let outer: Vec<_> = ctx
        .segments_at(marker.start)
        .into_iter()
        .filter(|segment| segment.range.end <= marker.start)
        .collect();
    let blank = format!(
        "{}{}",
        continuation_text(ctx.text(), &outer).trim_end(),
        ctx.eol()
    );
    let mut separated = plain.clone();
    separated.insert(0, TextEdit::insert(line.start, blank));
    let blank_rest = ctx.is_blank_after(caret);
    let depth = ctx.containers().len();
    // A caret before a task checkbox is in no leaf yet: the text is a paragraph.
    let kind = ctx.leaf().map_or(SyntaxKind::Paragraph, RedNode::kind);
    [plain, separated].into_iter().find_map(|edits| {
        let after = SelectionSet::caret(transform_offset(caret, Bias::Right, &edits));
        let accepted = blank_rest || {
            let preview = Preview::new(session, &edits)?;
            let at = preview.map(caret, Bias::Right);
            let leaf = preview.leaf_at(at)?;
            leaf.kind() == kind
                && preview.container_depth(at) < depth
                && (leaf.kind() != SyntaxKind::Paragraph
                    || row_of(preview.text(), leaf.range().start) == row_of(preview.text(), at))
        };
        if accepted {
            finish(edits, after, UndoPolicy::Boundary)
        } else {
            None
        }
    })
}

/// Returns the edits that turn the ATX heading under the caret into a
/// paragraph, when the caret is directly after its marker.
fn heading_marker_edits(ctx: &Context<'_>) -> Option<Vec<TextEdit>> {
    let heading = ctx
        .leaf()
        .filter(|leaf| leaf.kind() == SyntaxKind::Heading)?;
    let parts = HeadingParts::of(heading);
    parts.open.as_ref()?;
    (ctx.caret() == parts.content_start)
        .then(|| demote_edits(ctx, heading, &parts, false))
        .flatten()
}
