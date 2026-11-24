//! Changing the level of the heading or paragraph under the caret.

use pica_buffer::{BufferOffset, TextEdit, TextSource, Transaction, UndoPolicy};
use pica_markdown::SyntaxKind;

use super::context::{Context, HeadingParts, row_of, single_selection, snapped_selections};
use super::edit::finish;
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
/// Returns `None` when the level does not change, for any other block, with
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
    heading: &pica_markdown::RedNode,
    marker: &str,
    level: u8,
) -> Option<Vec<TextEdit>> {
    let text = ctx.text();
    let parts = HeadingParts::of(heading);
    if let Some(open) = parts.open {
        if level == 0 {
            let mut edits = vec![TextEdit::delete(open.start..parts.content_start)];
            edits.extend(parts.close.map(TextEdit::delete));
            return Some(edits);
        }
        let same = text.slice(open.clone()).as_ref() == marker;
        return (!same).then(|| vec![TextEdit::replace(open, marker)]);
    }
    // Setext: drop the underline line, then add the ATX marker.
    let underline = parts.underline?;
    let underline_row = row_of(text, underline.start);
    let text_line = text.line_range(underline_row.checked_sub(1)?)?;
    let underline_line = text.line_range(underline_row)?;
    let mut edits = Vec::new();
    if level > 0 {
        let start: BufferOffset = parts.inline?.start;
        edits.push(TextEdit::insert(start, format!("{marker} ")));
    }
    edits.push(TextEdit::delete(text_line.end..underline_line.end));
    Some(edits)
}
