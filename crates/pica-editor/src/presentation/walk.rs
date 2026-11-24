//! Styling the text of one leaf from the concrete syntax tree.
//!
//! The walk is iterative with an explicit stack, so deeply nested inline
//! structure cannot overflow the call stack. It produces *spans*: ranges
//! that tile the walked elements exactly, each with its style and link.

use std::ops::Range;
use std::rc::Rc;

use pica_buffer::{BufferOffset, Rope};
use pica_markdown::{RedElement, RedNode, SyntaxKind, SyntaxTree, TokenKind};

use super::link::link_target;
use super::types::{LinkTarget, RunStyle};

/// A styled range of leaf text, before folds are removed.
pub(super) struct Span {
    pub(super) range: Range<BufferOffset>,
    pub(super) style: RunStyle,
    pub(super) link: Option<Rc<LinkTarget>>,
    /// The span is one line ending.
    pub(super) line_ending: bool,
}

/// What the elements below a node inherit.
#[derive(Clone)]
struct Ctx {
    style: RunStyle,
    link: Option<Rc<LinkTarget>>,
}

/// How a leaf is walked.
pub(super) struct Walk<'a> {
    pub(super) text: &'a Rope,
    pub(super) syntax: &'a SyntaxTree,
    /// The style every element starts with.
    pub(super) base: RunStyle,
    /// Whether `InlineContent` nodes are replaced by their resolved inline
    /// structure; leaves shown as source keep the raw tokens.
    pub(super) resolve_inline: bool,
}

impl Walk<'_> {
    /// Returns the spans of `roots` and everything below them, in order.
    pub(super) fn spans(&self, roots: Vec<RedElement>) -> Vec<Span> {
        let start = Ctx {
            style: self.base,
            link: None,
        };
        let mut stack: Vec<(RedElement, Ctx)> = roots
            .into_iter()
            .rev()
            .map(|element| (element, start.clone()))
            .collect();
        let mut spans = Vec::new();
        while let Some((element, ctx)) = stack.pop() {
            match element {
                RedElement::Token(token) => {
                    let range = token.range();
                    if range.start < range.end {
                        spans.push(Span {
                            range,
                            style: ctx.style,
                            link: ctx.link,
                            line_ending: token.kind() == TokenKind::LineEnding,
                        });
                    }
                }
                RedElement::Node(node) => self.enter(&node, &ctx, &mut stack),
            }
        }
        spans
    }

    /// Pushes the children of `node` with the context they inherit.
    fn enter(&self, node: &RedNode, ctx: &Ctx, stack: &mut Vec<(RedElement, Ctx)>) {
        let kind = node.kind();
        let mut inner = ctx.clone();
        inner.style |= node_style(kind);
        if matches!(
            kind,
            SyntaxKind::Link | SyntaxKind::Image | SyntaxKind::Autolink
        ) {
            inner.link = Some(Rc::new(link_target(self.text, self.syntax, node)));
        }
        let children: Vec<RedElement> = if kind == SyntaxKind::InlineContent && self.resolve_inline
        {
            self.syntax.inline(self.text, node).children().collect()
        } else {
            node.children().collect()
        };
        let count = children.len();
        // Whitespace in front of a paragraph's content is the spacing of the
        // marker or indentation before it.
        let content_at = children.iter().position(
            |child| matches!(child, RedElement::Node(n) if n.kind() == SyntaxKind::InlineContent),
        );
        let next: Vec<(RedElement, Ctx)> = children
            .into_iter()
            .enumerate()
            .map(|(index, child)| {
                let mut child_ctx = inner.clone();
                let leading =
                    kind == SyntaxKind::Paragraph && content_at.is_some_and(|at| index < at);
                if (leading && matches!(child, RedElement::Token(_)))
                    || is_syntax(kind, &child, index == 0, index + 1 == count)
                {
                    child_ctx.style |= RunStyle::SYNTAX;
                }
                (child, child_ctx)
            })
            .collect();
        stack.extend(next.into_iter().rev());
    }
}

/// The style a node adds to everything inside it.
fn node_style(kind: SyntaxKind) -> RunStyle {
    match kind {
        SyntaxKind::Emphasis => RunStyle::EMPHASIS,
        SyntaxKind::Strong => RunStyle::STRONG,
        SyntaxKind::Strikethrough => RunStyle::STRIKETHROUGH,
        SyntaxKind::Superscript => RunStyle::SUPERSCRIPT,
        SyntaxKind::Subscript => RunStyle::SUBSCRIPT,
        SyntaxKind::CodeSpan => RunStyle::CODE,
        SyntaxKind::InlineMath => RunStyle::MATH,
        SyntaxKind::Link | SyntaxKind::Autolink => RunStyle::LINK,
        SyntaxKind::Image => RunStyle::IMAGE,
        SyntaxKind::InlineHtml => RunStyle::HTML,
        SyntaxKind::FootnoteRef => RunStyle::FOOTNOTE_REF,
        SyntaxKind::HardBreak => RunStyle::HARD_BREAK,
        _ => RunStyle::empty(),
    }
}

/// Whether `child`, the `first` and/or `last` child of a `parent` node, is
/// a marker or delimiter rather than content.
fn is_syntax(parent: SyntaxKind, child: &RedElement, first: bool, last: bool) -> bool {
    match child {
        RedElement::Node(node) => {
            matches!(
                node.kind(),
                SyntaxKind::OpenDelim
                    | SyntaxKind::CloseDelim
                    | SyntaxKind::OpenMathDelim
                    | SyntaxKind::CloseMathDelim
                    | SyntaxKind::ContainerPrefix
                    | SyntaxKind::HeadingMarker
                    | SyntaxKind::OpenFence
                    | SyntaxKind::CloseFence
                    | SyntaxKind::InfoString
                    | SyntaxKind::OpenMathFence
                    | SyntaxKind::CloseMathFence
            ) || (matches!(parent, SyntaxKind::Link | SyntaxKind::Image)
                && node.kind() != SyntaxKind::LinkText)
        }
        RedElement::Token(token) => {
            let kind = token.kind();
            match parent {
                SyntaxKind::Heading => kind == TokenKind::Whitespace,
                SyntaxKind::Link | SyntaxKind::Image => true,
                SyntaxKind::LinkText => {
                    (first && kind == TokenKind::OpenBracket)
                        || (last && kind == TokenKind::CloseBracket)
                }
                SyntaxKind::Escape => first && kind == TokenKind::Backslash,
                SyntaxKind::HardBreak => kind == TokenKind::Backslash,
                SyntaxKind::Autolink => {
                    (first && kind == TokenKind::LessThan)
                        || (last && kind == TokenKind::GreaterThan)
                }
                SyntaxKind::CalloutHeader => kind != TokenKind::Whitespace,
                SyntaxKind::ThematicBreak => kind != TokenKind::LineEnding,
                _ => false,
            }
        }
    }
}
