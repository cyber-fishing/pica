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
use super::types::{LinkTarget, RunStyle, TokenClass};

/// A styled range of leaf text, before folds are removed.
pub(super) struct Span {
    pub(super) range: Range<BufferOffset>,
    pub(super) style: RunStyle,
    pub(super) class: TokenClass,
    pub(super) link: Option<Rc<LinkTarget>>,
    /// The span is one line ending.
    pub(super) line_ending: bool,
    /// Start offset of the enclosing `SyntaxKind::FootnoteRef` CST node, if any,
    /// so adjacent footnote references (`[^a][^b]`) never merge into one run.
    pub(super) footnote_node_start: Option<BufferOffset>,
}

/// What the elements below a node inherit.
#[derive(Clone)]
struct Ctx {
    style: RunStyle,
    class: TokenClass,
    link: Option<Rc<LinkTarget>>,
    footnote_node_start: Option<BufferOffset>,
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
            class: TokenClass::Text,
            link: None,
            footnote_node_start: None,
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
                            class: ctx.class,
                            link: ctx.link,
                            line_ending: token.kind() == TokenKind::LineEnding,
                            footnote_node_start: ctx.footnote_node_start,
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
        inner.class = node_class(kind).unwrap_or(inner.class);
        if matches!(
            kind,
            SyntaxKind::Link | SyntaxKind::Image | SyntaxKind::Autolink
        ) {
            inner.link = Some(Rc::new(link_target(self.text, self.syntax, node)));
        }
        if kind == SyntaxKind::FootnoteRef {
            inner.footnote_node_start = Some(node.range().start);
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
                if leading && matches!(child, RedElement::Token(_)) {
                    child_ctx.class = TokenClass::Marker;
                }
                if let Some(class) = child_class(kind, &child, index == 0, index + 1 == count) {
                    child_ctx.class = class;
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
        SyntaxKind::Highlight => RunStyle::HIGHLIGHT,
        SyntaxKind::Superscript => RunStyle::SUPERSCRIPT,
        SyntaxKind::Subscript => RunStyle::SUBSCRIPT,
        SyntaxKind::CodeSpan => RunStyle::CODE,
        SyntaxKind::InlineMath => RunStyle::MATH,
        SyntaxKind::Link | SyntaxKind::Autolink => RunStyle::LINK,
        SyntaxKind::Image => RunStyle::IMAGE,
        SyntaxKind::InlineHtml => RunStyle::HTML,
        SyntaxKind::FootnoteRef => RunStyle::FOOTNOTE_REF,
        SyntaxKind::TermRef => RunStyle::TERM_REF,
        SyntaxKind::HardBreak => RunStyle::HARD_BREAK,
        _ => RunStyle::empty(),
    }
}

/// The semantic class a node adds to its descendants.
fn node_class(kind: SyntaxKind) -> Option<TokenClass> {
    match kind {
        SyntaxKind::Heading => Some(TokenClass::Heading),
        SyntaxKind::FencedCodeBlock | SyntaxKind::IndentedCodeBlock | SyntaxKind::CodeSpan => {
            Some(TokenClass::Code)
        }
        SyntaxKind::MathBlock | SyntaxKind::InlineMath => Some(TokenClass::Math),
        SyntaxKind::Link | SyntaxKind::Image | SyntaxKind::Autolink | SyntaxKind::FootnoteRef => {
            Some(TokenClass::Link)
        }
        SyntaxKind::Destination | SyntaxKind::Title => Some(TokenClass::LinkTarget),
        SyntaxKind::Frontmatter | SyntaxKind::FrontmatterBody => Some(TokenClass::Frontmatter),
        SyntaxKind::Table
        | SyntaxKind::TableHeaderRow
        | SyntaxKind::TableDelimiterRow
        | SyntaxKind::TableBodyRow
        | SyntaxKind::TableCell => Some(TokenClass::Table),
        SyntaxKind::HtmlBlock | SyntaxKind::InlineHtml => Some(TokenClass::Html),
        _ => None,
    }
}

/// The role of a structural child, before its own node class is applied.
fn child_class(
    parent: SyntaxKind,
    child: &RedElement,
    first: bool,
    last: bool,
) -> Option<TokenClass> {
    match child {
        RedElement::Node(node) => match node.kind() {
            SyntaxKind::ContainerPrefix
            | SyntaxKind::HeadingMarker
            | SyntaxKind::QuoteMarker
            | SyntaxKind::ListMarker
            | SyntaxKind::TaskCheckbox
            | SyntaxKind::FootnoteMarker
            | SyntaxKind::InfoString => Some(TokenClass::Marker),
            SyntaxKind::OpenDelim
            | SyntaxKind::CloseDelim
            | SyntaxKind::OpenMathDelim
            | SyntaxKind::CloseMathDelim
            | SyntaxKind::OpenFence
            | SyntaxKind::CloseFence
            | SyntaxKind::OpenMathFence
            | SyntaxKind::CloseMathFence => Some(TokenClass::Delimiter),
            _ if matches!(parent, SyntaxKind::Link | SyntaxKind::Image)
                && node.kind() != SyntaxKind::LinkText
                && !matches!(node.kind(), SyntaxKind::Destination | SyntaxKind::Title) =>
            {
                Some(TokenClass::Delimiter)
            }
            _ => None,
        },
        RedElement::Token(token) => {
            let kind = token.kind();
            match parent {
                SyntaxKind::Heading if kind == TokenKind::Whitespace => Some(TokenClass::Marker),
                SyntaxKind::Link | SyntaxKind::Image => Some(TokenClass::Delimiter),
                SyntaxKind::LinkText
                    if (first && kind == TokenKind::OpenBracket)
                        || (last && kind == TokenKind::CloseBracket) =>
                {
                    Some(TokenClass::Delimiter)
                }
                SyntaxKind::Escape if first && kind == TokenKind::Backslash => {
                    Some(TokenClass::Delimiter)
                }
                SyntaxKind::HardBreak if kind == TokenKind::Backslash => {
                    Some(TokenClass::Delimiter)
                }
                SyntaxKind::Autolink
                    if (first && kind == TokenKind::LessThan)
                        || (last && kind == TokenKind::GreaterThan) =>
                {
                    Some(TokenClass::Delimiter)
                }
                SyntaxKind::CalloutHeader if kind != TokenKind::Whitespace => {
                    Some(TokenClass::Marker)
                }
                SyntaxKind::ThematicBreak if kind != TokenKind::LineEnding => {
                    Some(TokenClass::Delimiter)
                }
                SyntaxKind::Table | SyntaxKind::TableHeaderRow | SyntaxKind::TableBodyRow
                    if kind == TokenKind::Pipe =>
                {
                    Some(TokenClass::Delimiter)
                }
                SyntaxKind::TableDelimiterRow
                    if matches!(
                        kind,
                        TokenKind::Pipe
                            | TokenKind::HyphenRun
                            | TokenKind::EqualsRun
                            | TokenKind::Colon
                    ) =>
                {
                    Some(TokenClass::Delimiter)
                }
                _ => None,
            }
        }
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
