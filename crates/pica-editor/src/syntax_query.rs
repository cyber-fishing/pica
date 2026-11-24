//! Crate-private queries over the concrete syntax tree, shared by the
//! commands, the display map and the table view: the node chain at an
//! offset, the resolved inline content around a range, and the marker
//! structure of headings and list items.

mod heading;
mod item;

use std::ops::Range;

use pica_buffer::{BufferOffset, TextSource};
use pica_markdown::{RedNode, SyntaxKind, SyntaxTree};

pub(crate) use heading::HeadingParts;
pub(crate) use item::ItemParts;

/// Returns `true` for the leaf block kinds: blocks that hold text or code and
/// have no block children.
pub(crate) fn is_leaf_block(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::BlankLines
            | SyntaxKind::Paragraph
            | SyntaxKind::Heading
            | SyntaxKind::ThematicBreak
            | SyntaxKind::FencedCodeBlock
            | SyntaxKind::IndentedCodeBlock
            | SyntaxKind::MathBlock
            | SyntaxKind::HtmlBlock
            | SyntaxKind::LinkReferenceDefinition
            | SyntaxKind::Frontmatter
            | SyntaxKind::Table
    )
}

/// Returns `true` for the container kinds whose lines carry a prefix.
pub(crate) fn is_container(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::BlockQuote | SyntaxKind::Callout | SyntaxKind::ListItem
    )
}

/// Returns the innermost nodes containing `offset`, outermost first. The
/// first one is the top-level block. The end of the document belongs to the
/// last node that ends there.
pub(crate) fn node_chain_at(tree: &SyntaxTree, offset: BufferOffset) -> Vec<RedNode> {
    let Some(top) = tree.top_level_block_at(offset) else {
        return Vec::new();
    };
    let mut chain = vec![top];
    while let Some(current) = chain.last() {
        let end = current.range().end;
        let next = current
            .child_nodes()
            .find(|child| {
                let range = child.range();
                range.start <= offset && offset < range.end
            })
            .or_else(|| {
                (offset == end)
                    .then(|| current.child_nodes().last())
                    .flatten()
                    .filter(|child| child.range().end == offset)
            });
        match next {
            Some(node) => chain.push(node),
            None => break,
        }
    }
    chain
}

/// Returns the resolved `InlineContent` node that contains `range`
/// (boundaries included), or `None` when the range is not inside one inline
/// content. A caret in the trailing whitespace of a paragraph or heading
/// line, which the syntax tree keeps outside the inline content, counts as
/// inside the content that precedes it.
pub(crate) fn inline_content_containing(
    tree: &SyntaxTree,
    text: &impl TextSource,
    range: &Range<BufferOffset>,
) -> Option<RedNode> {
    let mut pending = vec![tree.top_level_block_at(range.start)?];
    let mut trailing = None;
    while let Some(node) = pending.pop() {
        let node_range = node.range();
        if node_range.start > range.start || node_range.end < range.end {
            continue;
        }
        match node.kind() {
            SyntaxKind::InlineContent => return Some(tree.inline(text, &node)),
            SyntaxKind::Paragraph | SyntaxKind::Heading if range.is_empty() => {
                trailing = node
                    .child_nodes()
                    .filter(|child| child.kind() == SyntaxKind::InlineContent)
                    .find(|child| child.range().end <= range.start);
            }
            _ => {}
        }
        pending.extend(node.child_nodes());
    }
    let content = trailing?;
    // Only whitespace may separate the content from the caret.
    let gap = text.slice(content.range().end..range.start);
    gap.chars()
        .all(|c| c.is_whitespace() && c != '\n' && c != '\r')
        .then(|| tree.inline(text, &content))
}
