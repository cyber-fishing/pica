//! Walks the block tree and lets each rule propose edits.
//!
//! Only blocks whose whitespace is not content are visited: paragraphs,
//! headings, list items, tables and blank runs, and the containers that hold
//! them. Fenced and indented code, math, HTML, frontmatter and reference
//! definitions are never entered.

use std::ops::Range;

use pica_buffer::{BufferOffset, Rope, TextEdit};
use pica_markdown::{RedElement, RedNode, SyntaxKind, SyntaxTree, TokenKind};

use super::sink::Sink;
use super::{blank, spacing, table};

/// Plans the edits of every top-level block of `tree`, one group per block
/// that changes. Groups are ordered, and their edits are ordered and do not
/// overlap.
pub(super) fn plan(text: &Rope, tree: &SyntaxTree) -> Vec<Vec<TextEdit>> {
    let blocks: Vec<RedNode> = tree.root().child_nodes().collect();
    let mut planner = Planner {
        sink: Sink::new(text),
        tree,
        live: live_range(&blocks),
    };
    blocks
        .iter()
        .map(|block| {
            planner.block(block);
            planner.sink.take()
        })
        .filter(|edits| !edits.is_empty())
        .collect()
}

/// The span from the first to the last block that is not a blank run.
fn live_range(blocks: &[RedNode]) -> Range<BufferOffset> {
    let mut content = blocks
        .iter()
        .filter(|block| block.kind() != SyntaxKind::BlankLines)
        .map(RedNode::range);
    match (content.next(), content.next_back()) {
        (Some(first), Some(last)) => first.start..last.end,
        (Some(only), None) => only,
        (None, _) => BufferOffset::ZERO..BufferOffset::ZERO,
    }
}

struct Planner<'a> {
    sink: Sink<'a>,
    tree: &'a SyntaxTree,
    live: Range<BufferOffset>,
}

impl Planner<'_> {
    fn block(&mut self, node: &RedNode) {
        match node.kind() {
            SyntaxKind::BlankLines => blank::plan(&mut self.sink, node, &self.live),
            SyntaxKind::Paragraph => self.text_lines(node),
            SyntaxKind::Heading => {
                spacing::heading(&mut self.sink, node);
                self.text_lines(node);
            }
            SyntaxKind::Table => table::plan(&mut self.sink, node),
            SyntaxKind::ListItem => {
                spacing::list_item(&mut self.sink, node);
                self.children(node);
            }
            SyntaxKind::BlockQuote
            | SyntaxKind::Callout
            | SyntaxKind::List
            | SyntaxKind::FootnoteDefinition => self.children(node),
            _ => {}
        }
    }

    fn children(&mut self, node: &RedNode) {
        for child in node.child_nodes() {
            self.block(&child);
        }
    }

    /// Removes the whitespace before the line endings of a paragraph or
    /// heading, except a hard break's.
    fn text_lines(&mut self, node: &RedNode) {
        let children: Vec<RedElement> = node.children().collect();
        for (index, element) in children.iter().enumerate() {
            match element {
                RedElement::Token(token)
                    if token.kind() == TokenKind::Whitespace
                        && spacing::ends_line(children.get(index + 1)) =>
                {
                    self.sink.trim_end(token.range());
                }
                RedElement::Node(content) if content.kind() == SyntaxKind::InlineContent => {
                    let resolved = self.tree.inline(self.sink.text(), content);
                    self.inline_lines(&resolved);
                }
                _ => {}
            }
        }
    }

    /// Looks through resolved inline structure for soft breaks. Code spans,
    /// math, raw HTML and destinations keep their bytes; a hard break is its
    /// own node and is never visited.
    fn inline_lines(&mut self, node: &RedNode) {
        let children: Vec<RedElement> = node.children().collect();
        for (index, element) in children.iter().enumerate() {
            match element {
                RedElement::Token(token)
                    if token.kind() == TokenKind::Whitespace
                        && spacing::ends_line(children.get(index + 1)) =>
                {
                    self.sink.trim_end(token.range());
                }
                RedElement::Node(inner) => match inner.kind() {
                    SyntaxKind::Emphasis
                    | SyntaxKind::Strong
                    | SyntaxKind::Strikethrough
                    | SyntaxKind::Highlight
                    | SyntaxKind::Superscript
                    | SyntaxKind::Subscript
                    | SyntaxKind::LinkText => self.inline_lines(inner),
                    SyntaxKind::Link => {
                        for text in inner
                            .child_nodes()
                            .filter(|child| child.kind() == SyntaxKind::LinkText)
                        {
                            self.inline_lines(&text);
                        }
                    }
                    _ => {}
                },
                RedElement::Token(_) => {}
            }
        }
    }
}
