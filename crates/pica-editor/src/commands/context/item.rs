//! The parts of a list item that commands act on.

use std::ops::Range;

use pica_buffer::{BufferOffset, Rope, TextSource};
use pica_markdown::{RedElement, RedNode, SyntaxKind, TokenKind};

/// The marker region of a `ListItem`, read from its children.
#[derive(Clone, Debug)]
pub(crate) struct ItemParts {
    /// The `ListMarker` node's range.
    pub(crate) marker: Range<BufferOffset>,
    /// The end of the whitespace after the marker (the content column of the
    /// item); equals `marker.end` when there is none.
    pub(crate) gap_end: BufferOffset,
    /// The `TaskCheckbox` range of a task item.
    pub(crate) checkbox: Option<Range<BufferOffset>>,
    /// Where the item's text starts: after the marker, the gap, the checkbox
    /// and the whitespace that follows it.
    pub(crate) content_start: BufferOffset,
}

impl ItemParts {
    /// Reads the marker region of `item`, or `None` for a node without a
    /// list marker.
    pub(crate) fn of(item: &RedNode) -> Option<Self> {
        let mut children = item.children().skip_while(
            |child| !matches!(child, RedElement::Node(node) if node.kind() == SyntaxKind::ListMarker),
        );
        let marker = children.next()?.range();
        let mut gap_end = marker.end;
        let mut checkbox = None;
        let mut content_start = marker.end;
        let mut rest = children.peekable();
        if let Some(RedElement::Token(token)) = rest.peek() {
            if token.kind() == TokenKind::Whitespace {
                gap_end = token.range().end;
                content_start = gap_end;
                rest.next();
            }
        }
        if let Some(RedElement::Node(node)) = rest.peek() {
            if node.kind() == SyntaxKind::TaskCheckbox {
                let range = node.range();
                content_start = range.end;
                checkbox = Some(range);
                rest.next();
                // The whitespace after the checkbox opens the paragraph.
                if let Some(RedElement::Node(paragraph)) = rest.next() {
                    if let Some(RedElement::Token(space)) = paragraph.children().next() {
                        if space.kind() == TokenKind::Whitespace {
                            content_start = space.range().end;
                        }
                    }
                }
            }
        }
        Some(Self {
            marker,
            gap_end,
            checkbox,
            content_start,
        })
    }

    /// Returns `true` when the item has no text: only a marker, or a marker
    /// followed by a bare `[ ]` / `[x]` that is not a task checkbox because
    /// nothing follows it.
    pub(crate) fn is_empty(&self, item: &RedNode, text: &Rope) -> bool {
        let mut blocks = item.child_nodes().filter(|child| {
            !matches!(
                child.kind(),
                SyntaxKind::ListMarker
                    | SyntaxKind::TaskCheckbox
                    | SyntaxKind::BlankLines
                    | SyntaxKind::ContainerPrefix
            )
        });
        match (blocks.next(), blocks.next()) {
            (None, _) => true,
            (Some(block), None) => {
                block.kind() == SyntaxKind::Paragraph
                    && block
                        .child_nodes()
                        .find(|child| child.kind() == SyntaxKind::InlineContent)
                        .is_some_and(|content| is_bare_checkbox(&content, text))
            }
            _ => false,
        }
    }

    /// Returns the item's first block node: the paragraph, heading or nested
    /// block that follows the marker region.
    pub(crate) fn first_block(item: &RedNode) -> Option<RedNode> {
        item.child_nodes().find(|child| {
            !matches!(
                child.kind(),
                SyntaxKind::ListMarker | SyntaxKind::TaskCheckbox | SyntaxKind::ContainerPrefix
            )
        })
    }
}

/// Returns `true` when `content` is exactly `[ ]`, `[x]` or `[X]`.
fn is_bare_checkbox(content: &RedNode, text: &Rope) -> bool {
    let tokens = content.descendant_tokens();
    match tokens.as_slice() {
        [open, mid, close] => {
            open.kind() == TokenKind::OpenBracket
                && close.kind() == TokenKind::CloseBracket
                && match mid.kind() {
                    TokenKind::Whitespace => true,
                    TokenKind::Text => matches!(text.slice(mid.range()).as_ref(), "x" | "X"),
                    _ => false,
                }
        }
        _ => false,
    }
}
