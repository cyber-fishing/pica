//! Moving list items one nesting level in or out.

use std::ops::Range;

use pica_buffer::{Bias, BufferOffset, Rope, TextEdit, TextSource, Transaction, UndoPolicy};
use pica_markdown::{RedNode, SyntaxKind, SyntaxTree, TokenKind};

use super::context::{
    Context, Segment, SegmentKind, line_segments, prefix_end, row_of, snapped_selections,
};
use super::edit::finish;
use super::typing::insert_text;
use super::verify::Preview;
use crate::sync::changed_blocks;
use crate::syntax_query::{ItemParts, node_chain_at};
use crate::{DocumentSession, PaneState};

/// Width of a tab stop in columns (CommonMark §2.2).
const TAB_STOP: usize = 4;

/// Spaces inserted/removed per Tab/Shift-Tab step inside code blocks.
const CODE_TAB_WIDTH: usize = 2;

/// Which way an item moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Direction {
    /// Nest under the previous sibling.
    In,
    /// Become a sibling of the parent item.
    Out,
}

/// Nests every list item touched by the selections under its previous
/// sibling (Tab).
///
/// An item moves with all its lines, nested content included, by the content
/// width of the previous sibling's marker. An item without a previous sibling
/// cannot move and is skipped. Ordered items that become the first children
/// of a new sub-list are renumbered to start at `1` (consecutive selected
/// items count 1, 2, 3, ...): only a list starting at 1 can interrupt a
/// paragraph, so `2. b` under `1. a` would be paragraph text. The result is
/// verified by reparsing: every moved item must be a list item nested in its
/// former previous sibling, else `None`. Outside lists, and while an IME
/// composition is active, this returns `None`: the UI decides what Tab means
/// there.
#[must_use]
pub fn indent(session: &DocumentSession, pane: &PaneState) -> Option<Transaction> {
    shift(session, pane, Direction::In, false)
}

/// Handles Tab in Markdown. Outside a list it inserts a literal tab; a
/// refused structural move leaves the text and selections intact.
#[must_use]
pub fn indent_or_insert_tab(session: &DocumentSession, pane: &PaneState) -> Option<Transaction> {
    shift(session, pane, Direction::In, true)
}

/// Moves every list item touched by the selections out one nesting level,
/// becoming a sibling of its parent item (Shift-Tab).
///
/// Top-level items do not move and numbers are kept. Outside lists, and while
/// an IME composition is active, this returns `None`.
#[must_use]
pub fn outdent(session: &DocumentSession, pane: &PaneState) -> Option<Transaction> {
    shift(session, pane, Direction::Out, false)
}

/// Indents (`shift = false`) or outdents (`shift = true`) lines inside a
/// fenced or indented code block by two spaces without disturbing surrounding
/// container prefixes or fence lines. Returns `None` outside code blocks or
/// while an IME composition is active.
#[must_use]
pub fn indent_code_block(
    session: &DocumentSession,
    pane: &PaneState,
    shift: bool,
) -> Option<Transaction> {
    if pane.marked_range().is_some() {
        return None;
    }
    let selections = snapped_selections(session, pane);
    let text = session.text();
    let tree = session.syntax();

    let in_code_block = |offset: BufferOffset| -> Option<RedNode> {
        let chain = node_chain_at(tree, offset);
        let code_block = chain.into_iter().rev().find(|n| {
            matches!(
                n.kind(),
                SyntaxKind::FencedCodeBlock | SyntaxKind::IndentedCodeBlock
            )
        })?;
        if code_block.kind() == SyntaxKind::FencedCodeBlock {
            let caret_row = row_of(text, offset);
            let on_fence_row = code_block.child_nodes().any(|child| {
                matches!(child.kind(), SyntaxKind::OpenFence | SyntaxKind::CloseFence)
                    && row_of(text, child.range().start) == caret_row
            });
            if on_fence_row {
                return None;
            }
        }
        Some(code_block)
    };

    for selection in selections.iter() {
        let range = selection.range();
        in_code_block(range.start)?;
        if !range.is_empty() {
            let last = text.prev_grapheme_boundary(range.end).max(range.start);
            in_code_block(last)?;
        }
    }

    if !shift && selections.iter().all(pica_buffer::Selection::is_empty) {
        return insert_text(session, pane, "  ");
    }

    let mut rows: Vec<u32> = Vec::new();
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
            if !rows.contains(&row) {
                rows.push(row);
            }
        }
    }
    rows.sort_unstable();

    let mut edits = Vec::new();
    for row in rows {
        let Some(line) = text.line_range(row) else {
            continue;
        };
        let segments = line_segments(session, &line);
        let content_start = prefix_end(&segments, line.start).min(line.end);
        if !shift {
            edits.push(TextEdit::insert(content_start, "  "));
        } else {
            let rest = text.slice(content_start..line.end);
            let mut remove_bytes = 0_usize;
            let mut removed_cols = 0_usize;
            for ch in rest.chars() {
                if ch == ' ' && removed_cols < CODE_TAB_WIDTH {
                    remove_bytes += 1;
                    removed_cols += 1;
                } else if ch == '\t' && removed_cols == 0 {
                    remove_bytes += 1;
                    break;
                } else {
                    break;
                }
            }
            if remove_bytes > 0 {
                edits.push(TextEdit::delete(
                    content_start..(content_start + remove_bytes),
                ));
            }
        }
    }
    if edits.is_empty() {
        return None;
    }
    let after = selections.transform(&edits);
    finish(edits, after, UndoPolicy::Boundary)
}

fn shift(
    session: &DocumentSession,
    pane: &PaneState,
    direction: Direction,
    tab_outside_list: bool,
) -> Option<Transaction> {
    if pane.marked_range().is_some() {
        return None;
    }
    let selections = snapped_selections(session, pane);
    let items = touched_items(session, &selections);
    if items.is_empty() && tab_outside_list {
        return insert_text(session, pane, "\t");
    }
    let mut moved: Vec<(RedNode, Option<u64>)> = Vec::new();
    let mut edits: Vec<TextEdit> = Vec::new();
    for item in items {
        let Some(shift) = item_shift_edits(session, &item, direction) else {
            continue;
        };
        let number = match direction {
            Direction::In => new_number(&item, &moved),
            Direction::Out => None,
        };
        edits.extend(shift);
        edits.extend(number.and_then(|number| renumber_edit(session.text(), &item, number)));
        moved.push((item, number));
    }
    edits.sort_by_key(|edit| (edit.range.start, edit.range.end));
    if direction == Direction::In {
        let items: Vec<RedNode> = moved.into_iter().map(|(item, _)| item).collect();
        nested_after(session, &edits, &items)?;
    }
    let after = selections.transform(&edits);
    finish(edits, after, UndoPolicy::Boundary)
}

/// Returns the item's previous sibling item, including across adjacent lists
/// with different markers at the same nesting level (e.g. `- a\n1. b` or
/// `- a\n* b`).
fn previous_sibling(item: &RedNode) -> Option<RedNode> {
    let list = item.parent()?;
    let mut previous = None;
    for sibling in list
        .child_nodes()
        .filter(|node| node.kind() == SyntaxKind::ListItem)
    {
        if &sibling == item {
            if previous.is_some() {
                return previous;
            }
            break;
        }
        previous = Some(sibling);
    }
    let list_parent = list.parent()?;
    let mut prev_list = None;
    for child in list_parent.child_nodes() {
        if child == *list {
            break;
        }
        match child.kind() {
            SyntaxKind::List => prev_list = Some(child),
            SyntaxKind::BlankLines => {}
            _ => prev_list = None,
        }
    }
    prev_list?
        .child_nodes()
        .filter(|node| node.kind() == SyntaxKind::ListItem)
        .last()
}

/// Returns the range of the digits of an ordered item's marker.
fn digits_range(item: &RedNode) -> Option<Range<BufferOffset>> {
    let marker = item
        .child_nodes()
        .find(|node| node.kind() == SyntaxKind::ListMarker)?;
    match marker.descendant_tokens().as_slice() {
        [digits, _] if digits.kind() == TokenKind::Text => Some(digits.range()),
        _ => None,
    }
}

/// Returns the number an ordered `item` takes when it is indented, or `None`
/// to keep its own. The first item of a run of moved siblings that opens a
/// new sub-list (its previous sibling does not end in a list) gets `1`; the
/// next moved sibling continues the count.
fn new_number(item: &RedNode, moved: &[(RedNode, Option<u64>)]) -> Option<u64> {
    digits_range(item)?;
    let previous = previous_sibling(item)?;
    if let Some((_, number)) = moved.iter().find(|(node, _)| *node == previous) {
        return number.and_then(|number| number.checked_add(1));
    }
    let joins_list = previous
        .child_nodes()
        .last()
        .is_some_and(|last| last.kind() == SyntaxKind::List);
    (!joins_list).then_some(1)
}

/// Returns the edit that writes `number` as the digits of `item`'s marker.
fn renumber_edit(text: &Rope, item: &RedNode, number: u64) -> Option<TextEdit> {
    let digits = digits_range(item)?;
    let number = number.to_string();
    (text.slice(digits.clone()).as_ref() != number).then(|| TextEdit::replace(digits, number))
}

/// Returns `Some` when, after `edits`, every one of `items` is a list item
/// nested in the sibling it was moved under: the first previous sibling that
/// did not move itself.
fn nested_after(session: &DocumentSession, edits: &[TextEdit], items: &[RedNode]) -> Option<()> {
    if items.is_empty() {
        return None;
    }
    let preview = Preview::new(session, edits)?;
    // A moved item can nest correctly even while one of its descendants is
    // absorbed as paragraph text. Compare the affected blocks on both sides.
    let (old, new) = changed_blocks(session.syntax(), preview.syntax());
    if count_list_items(session.syntax(), old) != count_list_items(preview.syntax(), new) {
        return None;
    }
    for item in items {
        let mut anchor = previous_sibling(item)?;
        while items.contains(&anchor) {
            anchor = previous_sibling(&anchor)?;
        }
        let probe = |parts: &ItemParts, bias| preview.map(parts.marker.end.saturating_sub(1), bias);
        let at = probe(&ItemParts::of(item)?, Bias::Right);
        let anchor_start = ItemParts::of(&anchor)?.marker.start;
        let chain = preview.chain_at(at);
        let position = chain
            .iter()
            .rposition(|node| node.kind() == SyntaxKind::ListItem)?;
        // The innermost item at the probe must be the moved item itself, not
        // an item that swallowed its line as text.
        let own = ItemParts::of(chain.get(position)?)?.marker;
        if !(own.start <= at && at < own.end) {
            return None;
        }
        let parent = chain.get(position.checked_sub(2)?)?;
        let nested = parent.kind() == SyntaxKind::ListItem
            && ItemParts::of(parent)?.marker.start == preview.map(anchor_start, Bias::Left);
        if !nested {
            return None;
        }
    }
    Some(())
}

fn count_list_items(tree: &SyntaxTree, blocks: Range<usize>) -> usize {
    let mut pending: Vec<_> = blocks
        .filter_map(|index| tree.top_level_block(index))
        .collect();
    let mut count = 0;
    while let Some(node) = pending.pop() {
        if node.kind() == SyntaxKind::ListItem {
            count += 1;
        }
        pending.extend(node.child_nodes());
    }
    count
}

/// Returns the innermost list items on the rows the selections cover,
/// without any item that is nested in another returned item.
fn touched_items(
    session: &DocumentSession,
    selections: &pica_buffer::SelectionSet,
) -> Vec<RedNode> {
    let text = session.text();
    let mut found: Vec<RedNode> = Vec::new();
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
            let segments = line_segments(session, &line);
            let content = prefix_end(&segments, line.start);
            let marker_line = segments.iter().any(|s| s.kind == SegmentKind::ListMarker);
            let blank = text
                .slice(content..line.end.max(content))
                .chars()
                .all(char::is_whitespace);
            if blank && !marker_line {
                continue;
            }
            let ctx = Context::new(session, content);
            let item = ctx
                .containers()
                .into_iter()
                .rev()
                .find(|node| node.kind() == SyntaxKind::ListItem);
            if let Some(item) = item
                && !found.contains(item)
            {
                found.push(item.clone());
            }
        }
    }
    let all = found.clone();
    found.retain(|item| {
        !all.iter()
            .any(|other| other != item && item.ancestors().skip(1).any(|a| a == *other))
    });
    found.sort_by_key(|item| item.range().start);
    found
}

/// Returns the CommonMark virtual column (4-column tab stops) of `offset` on
/// its line.
fn column_of(text: &Rope, offset: BufferOffset) -> usize {
    let start = text
        .line_range(row_of(text, offset))
        .map_or(offset, |line| line.start);
    advance_columns(0, text.slice(start..offset).as_ref())
}

fn advance_columns(mut col: usize, s: &str) -> usize {
    for ch in s.chars() {
        if ch == '\t' {
            col += TAB_STOP - (col % TAB_STOP);
        } else {
            col += 1;
        }
    }
    col
}

/// Returns the edits that move `item` one level in or out, or `None` when it
/// cannot move.
pub(crate) fn item_shift_edits(
    session: &DocumentSession,
    item: &RedNode,
    direction: Direction,
) -> Option<Vec<TextEdit>> {
    let text = session.text();
    let parts = ItemParts::of(item)?;
    let width = match direction {
        Direction::In => {
            // Up to the CommonMark §5.2 content column of the previous sibling.
            let previous = ItemParts::of(&previous_sibling(item)?)?;
            let prev_marker_end_col = column_of(text, previous.marker.end);
            let prev_gap_end_col = column_of(text, previous.gap_end);
            let gap_cols = prev_gap_end_col.saturating_sub(prev_marker_end_col);
            let prev_content_col = if (1..5).contains(&gap_cols) {
                prev_gap_end_col
            } else {
                prev_marker_end_col + 1
            };
            prev_content_col.checked_sub(column_of(text, parts.marker.start))?
        }
        Direction::Out => {
            let parent = item.parent()?.parent()?;
            if parent.kind() != SyntaxKind::ListItem {
                return None;
            }
            let parent_marker = ItemParts::of(parent)?.marker.start;
            column_of(text, parts.marker.start).checked_sub(column_of(text, parent_marker))?
        }
    };
    if width == 0 {
        return None;
    }
    let first_row = row_of(text, parts.marker.start);
    let last_row = row_of(
        text,
        text.prev_grapheme_boundary(item.range().end)
            .max(parts.marker.start),
    );
    let outer_quotes = text
        .line_range(first_row)
        .map(|line| line_segments(session, &line))
        .unwrap_or_default()
        .iter()
        .filter(|s| s.kind == SegmentKind::Quote && s.range.end <= parts.marker.start)
        .count();
    let mut edits = Vec::new();
    for row in first_row..=last_row {
        let Some(line) = text.line_range(row) else {
            continue;
        };
        let segments = line_segments(session, &line);
        let content = prefix_end(&segments, line.start);
        let marker_row = segments.iter().any(|s| s.kind == SegmentKind::ListMarker);
        let blank = text
            .slice(content.min(line.end)..line.end)
            .chars()
            .all(char::is_whitespace);
        if blank && !marker_row {
            continue;
        }
        let run = indent_run(&segments, outer_quotes, line.start);
        match direction {
            Direction::In => edits.push(TextEdit::insert(run.start, " ".repeat(width))),
            Direction::Out => {
                let col_before_run = column_of(text, run.start);
                let run_text = text.slice(run.clone());
                let col_after_run = advance_columns(col_before_run, run_text.as_ref());
                let total_cols = col_after_run.saturating_sub(col_before_run);
                let remove_cols = total_cols.min(width);
                if remove_cols > 0 {
                    let target_col = col_after_run - remove_cols;
                    let mut col = col_before_run;
                    let mut keep_bytes = 0_usize;
                    let mut pad_spaces = 0_usize;
                    for ch in run_text.chars() {
                        let next_col = if ch == '\t' {
                            col + (TAB_STOP - (col % TAB_STOP))
                        } else {
                            col + 1
                        };
                        if next_col <= target_col {
                            col = next_col;
                            keep_bytes += ch.len_utf8();
                        } else {
                            pad_spaces = target_col.saturating_sub(col);
                            break;
                        }
                    }
                    let replace_start = run.start + keep_bytes;
                    if replace_start < run.end {
                        if pad_spaces == 0 {
                            edits.push(TextEdit::delete(replace_start..run.end));
                        } else {
                            edits.push(TextEdit::replace(
                                replace_start..run.end,
                                " ".repeat(pad_spaces),
                            ));
                        }
                    }
                }
            }
        }
    }
    (!edits.is_empty()).then_some(edits)
}

/// Returns the whitespace run that indents a row for the item being moved:
/// the indentation right after the row's `outer_quotes` outer quote markers
/// and before anything that belongs to the item or its content. An empty
/// range marks where such indentation would start.
fn indent_run(
    segments: &[Segment],
    outer_quotes: usize,
    line_start: BufferOffset,
) -> Range<BufferOffset> {
    let mut start_index = 0;
    let mut quotes = 0;
    if outer_quotes > 0 {
        for (index, segment) in segments.iter().enumerate() {
            if segment.kind == SegmentKind::Quote {
                quotes += 1;
                start_index = index + 1;
                if quotes == outer_quotes {
                    break;
                }
            }
        }
    }
    let at = start_index
        .checked_sub(1)
        .and_then(|before| segments.get(before))
        .map_or(line_start, |segment| segment.range.end);
    let run: Vec<&Segment> = segments
        .iter()
        .skip(start_index)
        .take_while(|segment| segment.kind == SegmentKind::Indent)
        .collect();
    match (run.first(), run.last()) {
        (Some(first), Some(last)) => first.range.start..last.range.end,
        _ => at..at,
    }
}
