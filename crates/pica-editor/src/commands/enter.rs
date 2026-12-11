//! The Enter key: fence pairing, list and quote continuation, plain breaks.

use pica_buffer::{
    Bias, Rope, SelectionSet, TextEdit, TextSource, Transaction, UndoPolicy, transform_offset,
};
use pica_markdown::{RedNode, SyntaxKind, TokenKind};

use super::context::{
    Context, Segment, SegmentKind, continuation_text, line_ending_of, prefix_end, row_of,
    single_caret, snapped_selections,
};
use super::edit::{finish, replace_each};
use super::fence;
use super::list::{Direction, item_shift_edits};
use crate::syntax_query::ItemParts;
use crate::{DocumentSession, PaneState};

/// Inserts a line break, continuing the structure around a lone caret.
///
/// With exactly one caret, in priority order:
///
/// 0. a caret before the content start of its own line (at the line start or
///    anywhere inside that line's quote markers, list markers and
///    indentation) gets a bare line ending and nothing else, so the markers
///    right of the caret are not duplicated;
/// 1. at the end of the opening line of an unclosed, empty fence block
///    (`` ``` ``, `~~~` or `$$`) the closing fence is inserted below and the
///    caret lands on the empty line between them; a block that already has a
///    body is not paired;
/// 2. in a list item's first paragraph a new sibling item starts, reusing the
///    bullet or delimiter (ordered items count up) and, for a task item, a
///    fresh `[ ] `; text right of the caret moves to the new item. On an
///    empty item the marker is removed: the item moves out one level when
///    nested, otherwise the list ends;
/// 3. in a quote or callout the new line repeats the quote prefix; on an empty
///    quoted line the innermost `>` is removed instead;
/// 4. otherwise a line ending is inserted, followed by the indentation that
///    keeps the caret inside its containers.
///
/// New line endings use the current line's style (`\r\n` or `\n`), falling
/// back to the document's. With a selection, or with several selections,
/// every selection is replaced by a line ending and no structure applies.
/// Returns `None` while an IME composition is active.
#[must_use]
pub fn enter(session: &DocumentSession, pane: &PaneState) -> Option<Transaction> {
    if pane.marked_range().is_some() {
        return None;
    }
    let selections = snapped_selections(session, pane);
    if selections
        .iter()
        .all(|selection| super::typing::cell_containing(session, selection).is_some())
    {
        return super::typing::insert_text(session, pane, "\n");
    }
    if let Some(caret) = single_caret(&selections) {
        let ctx = Context::new(session, caret);
        if let Some(transaction) = bare_break(&ctx)
            .or_else(|| fence::auto_pair(&ctx))
            .or_else(|| continue_list(&ctx))
            .or_else(|| continue_quote(&ctx))
            .or_else(|| break_line(&ctx))
        {
            return Some(transaction);
        }
    }
    let (edits, after) = replace_each(&selections, |selection| {
        let line = session
            .text()
            .line_range(row_of(session.text(), selection.start()))
            .unwrap_or(selection.start()..selection.start());
        line_ending_of(session, &line).as_str().to_owned()
    });
    finish(edits, after, UndoPolicy::Boundary)
}

/// Inserts a soft continuation line break (`Shift+Enter`): stays inside the
/// current list item or quote (repeating indentation/quote prefix) without
/// starting a new list marker or exiting the container. Inside a table cell,
/// delegates to [`super::typing::insert_text`] (`<br>`).
#[must_use]
pub fn soft_enter(session: &DocumentSession, pane: &PaneState) -> Option<Transaction> {
    if pane.marked_range().is_some() {
        return None;
    }
    let selections = snapped_selections(session, pane);
    if selections
        .iter()
        .all(|selection| super::typing::cell_containing(session, selection).is_some())
    {
        return super::typing::insert_text(session, pane, "\n");
    }
    if let Some(caret) = single_caret(&selections) {
        let ctx = Context::new(session, caret);
        if let Some(transaction) = bare_break(&ctx).or_else(|| break_line(&ctx)) {
            return Some(transaction);
        }
    }
    let (edits, after) = replace_each(&selections, |selection| {
        let line = session
            .text()
            .line_range(row_of(session.text(), selection.start()))
            .unwrap_or(selection.start()..selection.start());
        line_ending_of(session, &line).as_str().to_owned()
    });
    finish(edits, after, UndoPolicy::Boundary)
}

/// Inserts `text` at the caret and leaves the caret after it.
fn insert_at_caret(ctx: &Context<'_>, text: String) -> Option<Transaction> {
    let caret = ctx.caret() + text.len();
    finish(
        vec![TextEdit::insert(ctx.caret(), text)],
        SelectionSet::caret(caret),
        UndoPolicy::Boundary,
    )
}

/// Inserts a plain line ending when the caret is left of the content start
/// of its line: inside the line's container prefix (except inside trailing
/// spaces of an empty list item, which `continue_list` exits cleanly).
fn bare_break(ctx: &Context<'_>) -> Option<Transaction> {
    let content_start = prefix_end(&ctx.segments(), ctx.line().start);
    if ctx.caret() < content_start {
        if let Some(item) = ctx
            .containers()
            .last()
            .copied()
            .filter(|c| c.kind() == SyntaxKind::ListItem)
            && let Some(parts) = ItemParts::of(item)
            && parts.is_empty(item, ctx.text())
            && row_of(ctx.text(), parts.marker.start) == ctx.row()
            && ctx.caret() > parts.marker.end
            && ctx.is_blank_after(ctx.caret())
        {
            return None;
        }
        insert_at_caret(ctx, ctx.eol().to_owned())
    } else {
        None
    }
}

fn break_line(ctx: &Context<'_>) -> Option<Transaction> {
    insert_at_caret(ctx, format!("{}{}", ctx.eol(), ctx.continuation_prefix()))
}

fn continue_list(ctx: &Context<'_>) -> Option<Transaction> {
    let item = ctx
        .containers()
        .last()
        .copied()
        .filter(|c| c.kind() == SyntaxKind::ListItem)?;
    let parts = ItemParts::of(item)?;
    let text = ctx.text();
    let on_marker_line = row_of(text, parts.marker.start) == ctx.row();
    if parts.is_empty(item, text) {
        let trailing_only = ctx.caret() > parts.marker.end && ctx.is_blank_after(ctx.caret());
        return (on_marker_line && trailing_only)
            .then(|| exit_empty_item(ctx, item, &parts))
            .flatten();
    }
    if !on_marker_line {
        let segments = ctx.segments();
        let after_prefix = prefix_end(&segments, ctx.line().start);
        let blank_continuation = ctx.caret() >= after_prefix
            && ctx.is_blank_after(after_prefix)
            && ctx
                .leaf()
                .is_some_and(|l| l.kind() == SyntaxKind::BlankLines);
        if blank_continuation {
            let keep_end = segments
                .iter()
                .rfind(|segment| segment.kind == SegmentKind::Quote)
                .map_or(ctx.line().start, |segment| segment.range.end);
            if keep_end < ctx.line().end {
                return finish(
                    vec![TextEdit::delete(keep_end..ctx.line().end)],
                    SelectionSet::caret(keep_end),
                    UndoPolicy::Boundary,
                );
            }
        }
    }
    let leaf = ctx.leaf()?;
    let first = ItemParts::first_block(item)?;
    let in_text = matches!(leaf.kind(), SyntaxKind::Paragraph | SyntaxKind::Heading)
        && *leaf == first
        && ctx.caret() >= parts.content_start;
    if !in_text {
        return None;
    }
    let outer: Vec<Segment> = ctx
        .segments_at(parts.marker.start)
        .into_iter()
        .filter(|segment| segment.range.end <= parts.marker.start)
        .collect();
    let marker = next_marker(text, item)?;
    let gap = text.slice(parts.marker.end..parts.gap_end);
    let gap = if gap.is_empty() { " " } else { gap.as_ref() };
    let task = if parts.checkbox.is_some() { "[ ] " } else { "" };
    insert_at_caret(
        ctx,
        format!(
            "{}{}{marker}{gap}{task}",
            ctx.eol(),
            continuation_text(text, &outer)
        ),
    )
}

/// Returns the marker text of the item that follows `item`: the same bullet,
/// or the number plus one with the same delimiter.
fn next_marker(text: &Rope, item: &RedNode) -> Option<String> {
    let marker = item
        .child_nodes()
        .find(|n| n.kind() == SyntaxKind::ListMarker)?;
    let tokens = marker.descendant_tokens();
    match tokens.as_slice() {
        [digits, delimiter] if digits.kind() == TokenKind::Text => {
            let source = text.slice(digits.range());
            let number: u64 = source.parse().ok()?;
            let next = number.checked_add(1)?;
            let width = if source.starts_with('0') {
                source.len()
            } else {
                0
            };
            Some(format!("{next:0width$}{}", text.slice(delimiter.range())))
        }
        _ => Some(text.slice(marker.range()).into_owned()),
    }
}

/// Handles Enter on an item that has only a marker: out one level when
/// nested, else the list ends and the line becomes blank.
fn exit_empty_item(ctx: &Context<'_>, item: &RedNode, parts: &ItemParts) -> Option<Transaction> {
    let containers = ctx.containers();
    let nested = containers
        .len()
        .checked_sub(2)
        .and_then(|index| containers.get(index))
        .is_some_and(|parent| parent.kind() == SyntaxKind::ListItem);
    if nested && let Some(edits) = item_shift_edits(ctx.session(), item, Direction::Out) {
        let caret = transform_offset(ctx.caret(), Bias::Right, &edits);
        return finish(edits, SelectionSet::caret(caret), UndoPolicy::Boundary);
    }
    let before: Vec<Segment> = ctx
        .segments_at(parts.marker.start)
        .into_iter()
        .filter(|segment| segment.range.end <= parts.marker.start)
        .collect();
    let keep_end = before
        .iter()
        .rfind(|segment| segment.kind == SegmentKind::Quote)
        .map_or(ctx.line().start, |segment| segment.range.end);
    finish(
        vec![TextEdit::delete(keep_end..ctx.line().end)],
        SelectionSet::caret(keep_end),
        UndoPolicy::Boundary,
    )
}

fn continue_quote(ctx: &Context<'_>) -> Option<Transaction> {
    let container = ctx.containers().last().copied()?;
    if !matches!(
        container.kind(),
        SyntaxKind::BlockQuote | SyntaxKind::Callout
    ) {
        return None;
    }
    let segments = ctx.segments();
    let empty_quoted_line = ctx
        .leaf()
        .is_some_and(|leaf| leaf.kind() == SyntaxKind::BlankLines)
        && ctx.caret() == ctx.line().end
        && ctx.is_blank_after(prefix_end(&segments, ctx.line().start));
    if empty_quoted_line {
        let quote = segments
            .iter()
            .rfind(|segment| segment.kind == SegmentKind::Quote)?;
        return finish(
            vec![TextEdit::delete(quote.range.clone())],
            SelectionSet::caret(quote.range.start),
            UndoPolicy::Boundary,
        );
    }
    break_line(ctx)
}
