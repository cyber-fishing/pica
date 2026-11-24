//! Changing the level of the heading or paragraph under the caret.

use pica_buffer::{Bias, BufferOffset, TextEdit, TextSource, Transaction, UndoPolicy};
use pica_markdown::{RedNode, SyntaxKind};

use super::context::{
    Context, continuation_text, line_segments, row_of, single_selection, snapped_selections,
};
use super::edit::finish;
use super::verify::{Preview, neighbours};
use crate::syntax_query::HeadingParts;
use crate::{DocumentSession, PaneState};

/// Makes the block under the selection a heading of `level` (`1..=6`), or a
/// paragraph for level `0`.
///
/// Applies when there is exactly one selection and its start is in a
/// paragraph or a heading. A paragraph gets an ATX marker at the start of its
/// first line (a multi-line paragraph keeps its other lines as a paragraph,
/// since an ATX heading is one line). An ATX heading has its marker replaced,
/// or removed together with a closing `#` run for level `0`. A setext heading
/// loses its underline line and, for levels `1..=6`, gains an ATX marker.
///
/// Level `0` is verified by reparsing: the text must come out as one
/// paragraph with exactly the former heading text and the neighbouring blocks
/// must keep their kinds. Text that would turn into other syntax (`# - x`,
/// `# 1. x`, `# ===`) is retried once with a backslash before its first
/// character; a blank line is added where the text would otherwise merge with
/// an adjacent paragraph. If that still fails the command returns `None`.
/// Also `None` when the level does not change, for any other block, with
/// several selections, for `level > 6` and while an IME composition is
/// active.
#[must_use]
pub fn set_heading_level(
    session: &DocumentSession,
    pane: &PaneState,
    level: u8,
) -> Option<Transaction> {
    if pane.marked_range().is_some() || level > 6 {
        return None;
    }
    let selections = snapped_selections(session, pane);
    let selection = single_selection(&selections)?;
    let ctx = Context::new(session, selection.start());
    let leaf = ctx.leaf()?;
    let marker = "#".repeat(usize::from(level));
    let edits = match leaf.kind() {
        SyntaxKind::Paragraph => {
            let content = leaf
                .child_nodes()
                .find(|child| child.kind() == SyntaxKind::InlineContent)?;
            (level > 0).then(|| {
                vec![TextEdit::insert(
                    content.range().start,
                    format!("{marker} "),
                )]
            })?
        }
        SyntaxKind::Heading => heading_edits(&ctx, leaf, &marker, level)?,
        _ => return None,
    };
    let after = selections.transform(&edits);
    finish(edits, after, UndoPolicy::Boundary)
}

fn heading_edits(
    ctx: &Context<'_>,
    heading: &RedNode,
    marker: &str,
    level: u8,
) -> Option<Vec<TextEdit>> {
    let text = ctx.text();
    let parts = HeadingParts::of(heading);
    if level == 0 {
        return demote_edits(ctx, heading, &parts, true);
    }
    if let Some(open) = parts.open {
        let same = text.slice(open.clone()).as_ref() == marker;
        return (!same).then(|| vec![TextEdit::replace(open, marker)]);
    }
    // Setext: drop the underline line, then add the ATX marker.
    let underline = parts.underline?;
    let underline_row = row_of(text, underline.start);
    let text_line = text.line_range(underline_row.checked_sub(1)?)?;
    let underline_line = text.line_range(underline_row)?;
    let start: BufferOffset = parts.inline?.start;
    Some(vec![
        TextEdit::insert(start, format!("{marker} ")),
        TextEdit::delete(text_line.end..underline_line.end),
    ])
}

/// Returns the verified edits that turn `heading` into a paragraph with the
/// same text: its ATX marker (and, with `drop_close`, the closing `#` run) or
/// its setext underline goes. `None` when no attempt reparses as that
/// paragraph; see [`set_heading_level`].
pub(super) fn demote_edits(
    ctx: &Context<'_>,
    heading: &RedNode,
    parts: &HeadingParts,
    drop_close: bool,
) -> Option<Vec<TextEdit>> {
    let session = ctx.session();
    let text = ctx.text();
    let Some(content) = parts.inline.clone() else {
        // An empty heading: only the marker goes, there is no text to verify.
        let open = parts.open.clone()?;
        return Some(vec![TextEdit::delete(open.start..parts.content_start)]);
    };
    let before = neighbours(session.syntax(), ctx.chain());
    // Only an adjacent paragraph (no blank line between) merges with the text.
    let siblings: Vec<RedNode> = heading.parent()?.child_nodes().collect();
    let position = siblings.iter().position(|node| node == heading)?;
    let is_paragraph = |at: Option<usize>| {
        at.and_then(|at| siblings.get(at))
            .is_some_and(|node| node.kind() == SyntaxKind::Paragraph)
    };
    let (merges_up, merges_down) = (
        is_paragraph(position.checked_sub(1)),
        is_paragraph(position.checked_add(1)),
    );
    let first_line = text.line_range(row_of(text, heading.range().start))?;
    let prefix = continuation_text(text, &line_segments(session, &first_line));
    let blank = format!("{}{}", prefix.trim_end(), ctx.eol());
    let mut edits = Vec::new();
    if let Some(open) = &parts.open {
        if merges_up {
            edits.push(TextEdit::insert(first_line.start, blank.clone()));
        }
        edits.push(TextEdit::delete(open.start..parts.content_start));
        if drop_close {
            edits.extend(parts.close.clone().map(TextEdit::delete));
        }
        if merges_down {
            edits.push(TextEdit::insert(heading.range().end, blank));
        }
    } else {
        let underline = parts.underline.clone()?;
        let underline_row = row_of(text, underline.start);
        let text_line = text.line_range(underline_row.checked_sub(1)?)?;
        let underline_line = text.line_range(underline_row)?;
        edits.push(if merges_down {
            // Keep the underline's line as the blank line after the paragraph.
            TextEdit::delete(underline)
        } else {
            TextEdit::delete(text_line.end..underline_line.end)
        });
    }
    let mut escaped = edits.clone();
    escaped.push(TextEdit::insert(content.start, "\\"));
    escaped.sort_by_key(|edit| (edit.range.start, edit.range.end));
    [edits, escaped]
        .into_iter()
        .find(|candidate| is_same_paragraph(session, candidate, &content, &before))
}

/// Returns `true` when, after `edits`, the former heading `content` is
/// exactly one paragraph's inline content and the neighbouring blocks are
/// the same as `before`.
fn is_same_paragraph(
    session: &DocumentSession,
    edits: &[TextEdit],
    content: &std::ops::Range<BufferOffset>,
    before: &[Option<SyntaxKind>],
) -> bool {
    let Some(preview) = Preview::new(session, edits) else {
        return false;
    };
    let start = preview.map(content.start, Bias::Left);
    let end = preview.map(content.end, Bias::Right);
    let Some(leaf) = preview.leaf_at(start) else {
        return false;
    };
    leaf.kind() == SyntaxKind::Paragraph
        && leaf
            .child_nodes()
            .any(|child| child.kind() == SyntaxKind::InlineContent && child.range() == (start..end))
        && preview.neighbours_at(start) == before
}
