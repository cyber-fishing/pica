//! Verification by reparse: a command applies its candidate edits to a copy
//! of the document, reparses incrementally and inspects the resulting tree
//! before it returns the transaction. A command never promises a structure
//! (a link, a heading demoted to a paragraph, a nested list item) that the
//! parser would not read back.

use std::ops::Range;

use pica_buffer::{Bias, BufferOffset, InputEdit, Rope, TextEdit, transform_offset};
use pica_markdown::{RedNode, SyntaxKind, SyntaxTree};

use crate::DocumentSession;
use crate::syntax_query::{inline_content_containing, is_container, is_leaf_block, node_chain_at};

/// The document as it would be after a batch of edits.
pub(crate) struct Preview {
    text: Rope,
    tree: SyntaxTree,
    edits: Vec<TextEdit>,
}

impl Preview {
    /// Applies `edits` to a copy of the session's text (copy-on-write) and
    /// reparses incrementally. `None` when the edits do not apply.
    pub(crate) fn new(session: &DocumentSession, edits: &[TextEdit]) -> Option<Self> {
        let mut text = session.text().clone();
        text.apply_edits(edits).ok()?;
        let hull = InputEdit::covering(edits)?;
        let tree = session.syntax().reparse(&text, hull);
        Some(Self {
            text,
            tree,
            edits: edits.to_vec(),
        })
    }

    /// Returns the text after the edits.
    pub(crate) fn text(&self) -> &Rope {
        &self.text
    }

    /// The incrementally reparsed tree after the edits.
    pub(crate) fn syntax(&self) -> &SyntaxTree {
        &self.tree
    }

    /// Maps an offset of the original text to the edited text.
    pub(crate) fn map(&self, offset: BufferOffset, bias: Bias) -> BufferOffset {
        transform_offset(offset, bias, &self.edits)
    }

    /// Returns the node chain at `offset`, outermost first.
    pub(crate) fn chain_at(&self, offset: BufferOffset) -> Vec<RedNode> {
        node_chain_at(&self.tree, offset)
    }

    /// Returns the innermost leaf block at `offset`.
    pub(crate) fn leaf_at(&self, offset: BufferOffset) -> Option<RedNode> {
        self.chain_at(offset)
            .into_iter()
            .rev()
            .find(|node| is_leaf_block(node.kind()))
    }

    /// Returns how many containers (quotes, callouts, list items) enclose
    /// `offset`.
    pub(crate) fn container_depth(&self, offset: BufferOffset) -> usize {
        self.chain_at(offset)
            .iter()
            .filter(|node| is_container(node.kind()))
            .count()
    }

    /// Returns the resolved inline content that contains `range`.
    pub(crate) fn inline_containing(&self, range: &Range<BufferOffset>) -> Option<RedNode> {
        inline_content_containing(&self.tree, &self.text, range)
    }

    /// Returns the node of `kind` with exactly `range` inside the inline
    /// content that contains it.
    pub(crate) fn inline_node(
        &self,
        kind: SyntaxKind,
        range: &Range<BufferOffset>,
    ) -> Option<RedNode> {
        let mut pending = vec![self.inline_containing(range)?];
        while let Some(node) = pending.pop() {
            if node.kind() == kind && node.range() == *range {
                return Some(node);
            }
            pending.extend(node.child_nodes());
        }
        None
    }

    /// Returns the neighbouring blocks of the leaf at `offset`; see
    /// [`neighbours`].
    pub(crate) fn neighbours_at(&self, offset: BufferOffset) -> Vec<Option<SyntaxKind>> {
        neighbours(&self.tree, &self.chain_at(offset))
    }
}

/// Returns the kinds of the non-blank children of the parent of the innermost
/// leaf block in `chain`, with `None` standing for the leaf itself. Comparing
/// the result before and after an edit shows whether the leaf merged with a
/// neighbour or another block appeared.
pub(crate) fn neighbours(tree: &SyntaxTree, chain: &[RedNode]) -> Vec<Option<SyntaxKind>> {
    let Some(position) = chain.iter().rposition(|node| is_leaf_block(node.kind())) else {
        return Vec::new();
    };
    let Some(leaf) = chain.get(position) else {
        return Vec::new();
    };
    let parent = match position.checked_sub(1).and_then(|index| chain.get(index)) {
        Some(parent) => parent.clone(),
        None => tree.root(),
    };
    parent
        .child_nodes()
        .filter(|child| {
            !matches!(
                child.kind(),
                SyntaxKind::BlankLines | SyntaxKind::ContainerPrefix
            )
        })
        .map(|child| (child != *leaf).then(|| child.kind()))
        .collect()
}
