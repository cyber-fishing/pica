//! Moving list items one nesting level in or out.

use std::ops::Range;

use pica_buffer::{BufferOffset, Rope, TextEdit, TextSource, Transaction, UndoPolicy};
use pica_markdown::{RedNode, SyntaxKind};

use super::context::{
    Context, ItemParts, Segment, SegmentKind, line_segments, prefix_end, row_of, snapped_selections,
};
use super::edit::finish;
use crate::{DocumentSession, PaneState};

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
/// cannot move and is skipped. Outside lists, and while an IME composition is
/// active, this returns `None`: the UI decides what Tab means there.
#[must_use]
pub fn indent(session: &DocumentSession, pane: &PaneState) -> Option<Transaction> {
    shift(session, pane, Direction::In)
}

/// Moves every list item touched by the selections out one nesting level,
/// becoming a sibling of its parent item (Shift-Tab).
///
/// Top-level items do not move. Outside lists, and while an IME composition
/// is active, this returns `None`.
#[must_use]
pub fn outdent(session: &DocumentSession, pane: &PaneState) -> Option<Transaction> {
    shift(session, pane, Direction::Out)
}

fn shift(session: &DocumentSession, pane: &PaneState, direction: Direction) -> Option<Transaction> {
    if pane.marked_range().is_some() {
        return None;
    }
    let selections = snapped_selections(session, pane);
    let mut edits: Vec<TextEdit> = touched_items(session, &selections)
        .iter()
        .flat_map(|item| item_shift_edits(session, item, direction).unwrap_or_default())
        .collect();
    edits.sort_by_key(|edit| (edit.range.start, edit.range.end));
    let after = selections.transform(&edits);
    finish(edits, after, UndoPolicy::Boundary)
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
            if let Some(item) = item {
                if !found.contains(item) {
                    found.push(item.clone());
                }
            }
        }
    }
    let all = found.clone();
    found.retain(|item| {
        !all.iter()
            .any(|other| other != item && item.ancestors().skip(1).any(|a| a == *other))
    });
    found
}

/// Returns the number of characters between the start of the row holding
/// `offset` and `offset`.
fn column_of(text: &Rope, offset: BufferOffset) -> usize {
    let start = text
        .line_range(row_of(text, offset))
        .map_or(offset, |line| line.start);
    text.slice(start..offset).chars().count()
}

/// Returns the width a nested item must be indented by to sit under
/// `previous`: the width of its marker and the gap after it.
fn nesting_width(text: &Rope, previous: &RedNode) -> Option<usize> {
    let parts = ItemParts::of(previous)?;
    Some(
        text.slice(parts.marker.start..parts.gap_end)
            .chars()
            .count(),
    )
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
            let list = item.parent()?;
            let mut previous = None;
            for sibling in list
                .child_nodes()
                .filter(|n| n.kind() == SyntaxKind::ListItem)
            {
                if &sibling == item {
                    break;
                }
                previous = Some(sibling);
            }
            nesting_width(text, &previous?)?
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
                let bytes: usize = text
                    .slice(run.clone())
                    .chars()
                    .rev()
                    .take(width)
                    .map(char::len_utf8)
                    .sum();
                if bytes > 0 {
                    edits.push(TextEdit::delete(run.end.saturating_sub(bytes)..run.end));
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
