//! Container-aware auto-pairing of code and math fences (docs §9.2 item 1)
//! and the matching backspace cleanup.

use pica_buffer::{SelectionSet, TextEdit, TextSource, Transaction, UndoPolicy};
use pica_markdown::{NodeFlags, RedNode, SyntaxKind};

use super::context::{Context, prefix_end, row_of};
use super::edit::finish;

const FENCED: [SyntaxKind; 2] = [SyntaxKind::FencedCodeBlock, SyntaxKind::MathBlock];

fn opener_kind(block: SyntaxKind) -> SyntaxKind {
    if block == SyntaxKind::MathBlock {
        SyntaxKind::OpenMathFence
    } else {
        SyntaxKind::OpenFence
    }
}

fn closer_kind(block: SyntaxKind) -> SyntaxKind {
    if block == SyntaxKind::MathBlock {
        SyntaxKind::CloseMathFence
    } else {
        SyntaxKind::CloseFence
    }
}

fn child_of_kind(block: &RedNode, kind: SyntaxKind) -> Option<RedNode> {
    block.child_nodes().find(|child| child.kind() == kind)
}

/// Returns `true` when a body node holds anything besides whitespace, line
/// endings and container prefixes.
fn body_has_content(body: &RedNode) -> bool {
    body.descendant_tokens().iter().any(|token| {
        use pica_markdown::TokenKind::{LineEnding, Whitespace};
        let in_prefix = token
            .parent()
            .ancestors()
            .take_while(|node| node != body)
            .any(|node| node.kind() == SyntaxKind::ContainerPrefix);
        !in_prefix && !matches!(token.kind(), Whitespace | LineEnding)
    })
}

/// Pairs an unclosed fence opener when Enter is pressed at its line end.
///
/// The caret must be at the end of the opening line of a `FencedCodeBlock` or
/// `MathBlock` flagged `MISSING_CLOSE` whose body is empty. A non-empty body
/// means the user is fencing existing text, so nothing is paired. The text
/// inserted is `eol prefix eol prefix fence`, where `prefix` is the
/// continuation prefix of the enclosing containers, and the caret lands on the
/// empty middle line.
pub(crate) fn auto_pair(ctx: &Context<'_>) -> Option<Transaction> {
    let block = ctx.leaf().filter(|leaf| FENCED.contains(&leaf.kind()))?;
    if !block.flags().contains(NodeFlags::MISSING_CLOSE) {
        return None;
    }
    let text = ctx.text();
    let opener = child_of_kind(block, opener_kind(block.kind()))?;
    if row_of(text, opener.range().start) != ctx.row() || ctx.caret() != ctx.line().end {
        return None;
    }
    let body_kind = if block.kind() == SyntaxKind::MathBlock {
        SyntaxKind::MathBody
    } else {
        SyntaxKind::CodeBody
    };
    if block
        .child_nodes()
        .any(|child| child.kind() == body_kind && body_has_content(&child))
    {
        return None;
    }
    let fence = text.slice(opener.range()).into_owned();
    let prefix = ctx.continuation_prefix();
    let eol = ctx.eol();
    let inserted = format!("{eol}{prefix}{eol}{prefix}{fence}");
    let caret = ctx.caret() + eol.len() + prefix.len();
    finish(
        vec![TextEdit::insert(ctx.caret(), inserted)],
        SelectionSet::caret(caret),
        UndoPolicy::Boundary,
    )
}

/// Undoes an auto-pair: the caret is on the empty middle line of a closed
/// fence that has exactly an opener line, that line and a closer line. The
/// middle line and the closer are removed and the caret returns to the end
/// of the opener line. Only when the closer is the last line of its
/// container (or of the document): with other text after it, removing the
/// closer would turn that text into code, so the caller falls through to a
/// plain backspace.
pub(crate) fn cleanup(ctx: &Context<'_>) -> Option<Transaction> {
    let block = ctx.enclosing(&FENCED)?;
    if block.flags().contains(NodeFlags::MISSING_CLOSE) {
        return None;
    }
    let text = ctx.text();
    let opener = child_of_kind(block, opener_kind(block.kind()))?;
    let closer = child_of_kind(block, closer_kind(block.kind()))?;
    let opener_row = row_of(text, opener.range().start);
    let on_middle = ctx.row() == opener_row.saturating_add(1)
        && row_of(text, closer.range().start) == opener_row.saturating_add(2);
    let segments = ctx.segments();
    let empty =
        ctx.caret() == ctx.line().end && ctx.caret() == prefix_end(&segments, ctx.line().start);
    if !on_middle || !empty {
        return None;
    }
    let opener_line = text.line_range(opener_row)?;
    let closer_line = text.line_range(opener_row.saturating_add(2))?;
    let scope_end = ctx
        .containers()
        .last()
        .map_or(text.end(), |container| container.range().end);
    let trailing = text.slice(closer_line.end..scope_end.max(closer_line.end));
    if !trailing.chars().all(|c| matches!(c, '\r' | '\n')) {
        return None;
    }
    finish(
        vec![TextEdit::delete(opener_line.end..closer_line.end)],
        SelectionSet::caret(opener_line.end),
        UndoPolicy::Boundary,
    )
}
