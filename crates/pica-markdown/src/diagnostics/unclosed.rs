//! `VMD001`, `VMD002` and `VMD005`: a fenced code block, math block or
//! frontmatter block that reaches the end of its container without a
//! closing fence, with fixes that close or remove it.
//!
//! Exactly one diagnostic is produced per unclosed block. The block's body is
//! literal text and is never analysed further.

use pica_buffer::{BufferOffset, TextEdit, TextSource};

use super::facts::{Ctx, text_of};
use super::prefix::continuation_prefix;
use super::{CodeAction, CodeActionKind, Diagnostic, DiagnosticCode};
use crate::green::NodeFlags;
use crate::red::{RedElement, RedNode};
use crate::syntax_kind::{SyntaxKind, TokenKind};

/// The fence kinds of an unclosed block.
struct Flavour {
    code: DiagnosticCode,
    opener: SyntaxKind,
    body: SyntaxKind,
    message: &'static str,
}

fn flavour(kind: SyntaxKind) -> Option<Flavour> {
    match kind {
        SyntaxKind::FencedCodeBlock => Some(Flavour {
            code: DiagnosticCode::Vmd001,
            opener: SyntaxKind::OpenFence,
            body: SyntaxKind::CodeBody,
            message: "Fenced code block is not closed",
        }),
        SyntaxKind::MathBlock => Some(Flavour {
            code: DiagnosticCode::Vmd002,
            opener: SyntaxKind::OpenMathFence,
            body: SyntaxKind::MathBody,
            message: "Math block is not closed",
        }),
        SyntaxKind::Frontmatter => Some(Flavour {
            code: DiagnosticCode::Vmd005,
            opener: SyntaxKind::OpenFence,
            body: SyntaxKind::FrontmatterBody,
            message: "Frontmatter is not closed",
        }),
        _ => None,
    }
}

/// Reports `block` when it is an unclosed fenced block.
pub(super) fn analyse<S: TextSource + ?Sized>(
    ctx: &Ctx<'_, S>,
    block: &RedNode,
) -> Option<Diagnostic> {
    if !block.flags().contains(NodeFlags::MISSING_CLOSE) {
        return None;
    }
    let flavour = flavour(block.kind())?;
    let elements: Vec<RedElement> = block.children().collect();
    let opener_index = elements.iter().position(
        |element| matches!(element, RedElement::Node(node) if node.kind() == flavour.opener),
    )?;
    let RedElement::Node(opener) = elements.get(opener_index)? else {
        return None;
    };
    let fence = text_of(ctx.source, opener);
    // The indentation of the fence that is part of the block, not of a
    // container.
    let indent: String = elements
        .get(..opener_index)
        .unwrap_or_default()
        .iter()
        .rev()
        .map_while(|element| match element {
            RedElement::Token(token) if token.kind() == TokenKind::Whitespace => {
                Some(ctx.source.slice(token.range()).into_owned())
            }
            _ => None,
        })
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let mut rest = elements
        .get(opener_index + 1..)
        .unwrap_or_default()
        .iter()
        .peekable();
    let mut info_end = opener.range().end;
    while let Some(element) = rest.next_if(|element| match element {
        RedElement::Node(node) => node.kind() == SyntaxKind::InfoString,
        RedElement::Token(token) => token.kind() == TokenKind::Whitespace,
    }) {
        info_end = element.range().end;
    }
    let opening_eol = rest
        .next_if(|element| matches!(element, RedElement::Token(token) if token.kind() == TokenKind::LineEnding))
        .map(RedElement::range);
    let eol = match &opening_eol {
        Some(range) => ctx.source.slice(range.clone()).into_owned(),
        None => first_line_ending(ctx).unwrap_or_else(|| "\n".to_owned()),
    };
    let closing = format!("{}{indent}{fence}", continuation_prefix(ctx.source, block));

    let mut fixes = Vec::new();
    let break_at = elements.iter().find_map(|element| match element {
        RedElement::Node(node) if node.kind() == flavour.body => break_point(node),
        _ => None,
    });
    if let Some(at) = break_at {
        fixes.push(CodeAction {
            kind: CodeActionKind::CloseFenceAtBreak,
            fallback_title: "Close the fence before the first blank line".to_owned(),
            is_preferred: true,
            edits: vec![TextEdit::insert(at, format!("{closing}{eol}"))],
        });
    }
    let block_end = block.range().end;
    let ends_with_eol = ends_with_line_ending(block);
    let mut text = String::new();
    if !ends_with_eol {
        text.push_str(&eol);
    }
    text.push_str(&closing);
    if ends_with_eol || block_end.get() < ctx.source.len() {
        text.push_str(&eol);
    }
    fixes.push(CodeAction {
        kind: CodeActionKind::CloseFenceAtEnd,
        fallback_title: "Close the fence at the end of the block".to_owned(),
        is_preferred: break_at.is_none(),
        edits: vec![TextEdit::insert(block_end, text)],
    });

    // A block that starts its line owns the whole opening line: it is
    // deleted. One that shares the line with a container marker (`> `, `- `,
    // `1. `) cannot be deleted without leaving a marker-only line, which can
    // turn into something else (an item that is now a setext underline), so
    // the fence is escaped with a backslash instead and the line becomes
    // ordinary paragraph text inside the same container.
    //
    // Either way the body lines are no longer literal text: they are read as
    // Markdown again once the fence is gone, so the result can differ from
    // what the author meant. That is why this action is never preferred.
    let starts_line = block
        .parent()
        .is_some_and(|parent| parent.kind() == SyntaxKind::Document)
        || matches!(
            elements.first(),
            Some(RedElement::Node(node)) if node.kind() == SyntaxKind::ContainerPrefix
        );
    let (fallback_title, edit) = if starts_line {
        let removal_end = opening_eol.as_ref().map_or(info_end, |range| range.end);
        (
            "Remove the opening fence",
            TextEdit::delete(block.range().start..removal_end),
        )
    } else {
        (
            "Escape the opening fence",
            TextEdit::insert(opener.range().start, "\\".to_owned()),
        )
    };
    fixes.push(CodeAction {
        kind: CodeActionKind::DisableOpeningFence,
        fallback_title: fallback_title.to_owned(),
        is_preferred: false,
        edits: vec![edit],
    });

    let mut diagnostic = Diagnostic::new(
        flavour.code,
        opener.range(),
        ctx.owning.clone(),
        vec![("fence".to_owned(), fence)],
        flavour.message,
    );
    diagnostic.fixes = fixes;
    Some(diagnostic)
}

/// The start of the first blank line that follows a content line of the
/// body, where a closing fence ends the block before the paragraph break.
fn break_point(body: &RedNode) -> Option<BufferOffset> {
    let mut line_start: Option<BufferOffset> = None;
    let mut has_content = false;
    let mut seen_content_line = false;
    for element in body.children() {
        let line = *line_start.get_or_insert(element.range().start);
        match &element {
            RedElement::Node(node) if node.kind() == SyntaxKind::ContainerPrefix => {}
            RedElement::Token(token) if token.kind() == TokenKind::Whitespace => {}
            RedElement::Token(token) if token.kind() == TokenKind::LineEnding => {
                if has_content {
                    seen_content_line = true;
                } else if seen_content_line {
                    return Some(line);
                }
                line_start = None;
                has_content = false;
            }
            _ => has_content = true,
        }
    }
    // A last line without a line ending that holds nothing but space.
    line_start.filter(|_| seen_content_line && !has_content)
}

/// Returns `true` when the last token of `node` is a line ending.
fn ends_with_line_ending(node: &RedNode) -> bool {
    let mut current = node.clone();
    loop {
        match current.children().last() {
            Some(RedElement::Token(token)) => return token.kind() == TokenKind::LineEnding,
            Some(RedElement::Node(child)) => current = child,
            None => return false,
        }
    }
}

/// The first line ending anywhere in the document, which gives the style of
/// a document whose opening line has none.
fn first_line_ending<S: TextSource + ?Sized>(ctx: &Ctx<'_, S>) -> Option<String> {
    let mut stack = vec![ctx.tree.root().children().collect::<Vec<_>>().into_iter()];
    while let Some(level) = stack.last_mut() {
        match level.next() {
            None => {
                stack.pop();
            }
            Some(RedElement::Token(token)) if token.kind() == TokenKind::LineEnding => {
                return Some(ctx.source.slice(token.range()).into_owned());
            }
            Some(RedElement::Token(_)) => {}
            Some(RedElement::Node(node)) => {
                stack.push(node.children().collect::<Vec<_>>().into_iter())
            }
        }
    }
    None
}
