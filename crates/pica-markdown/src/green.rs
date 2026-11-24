//! The immutable green tree.
//!
//! Green nodes store only relative byte lengths and are shared through `Arc`,
//! which is what makes incremental reuse of untouched subtrees `O(1)`. Absolute
//! positions are computed on demand by the red tree.
//! See `docs/markdown-frontend.zh-CN.md` §6.1.

use std::sync::Arc;

use bitflags::bitflags;

use crate::syntax_kind::{SyntaxKind, TokenKind};

bitflags! {
    /// Structural facts recorded on a [`GreenNode`] while parsing.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub struct NodeFlags: u16 {
        /// A fenced block reached the end of its container without a closing
        /// fence.
        const MISSING_CLOSE = 1 << 0;
        /// The subtree contains link reference or footnote definitions.
        const HAS_REFERENCES = 1 << 1;
        /// The list is tight (no blank lines between its items).
        const TIGHT_LIST = 1 << 2;
    }
}

/// A leaf of the green tree: a token kind and its length, with no text and no
/// absolute position.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GreenToken {
    /// What the token is.
    pub kind: TokenKind,
    /// The token length in UTF-8 bytes.
    pub len: u32,
}

impl GreenToken {
    /// Creates a token of `kind` spanning `len` UTF-8 bytes.
    #[must_use]
    pub const fn new(kind: TokenKind, len: u32) -> Self {
        Self { kind, len }
    }
}

/// A child of a [`GreenNode`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum GreenChild {
    /// A shared interior node.
    Node(Arc<GreenNode>),
    /// A leaf token.
    Token(GreenToken),
}

impl GreenChild {
    /// Returns the length of the child in UTF-8 bytes.
    #[must_use]
    pub fn text_len(&self) -> u32 {
        match self {
            Self::Node(node) => node.text_len(),
            Self::Token(token) => token.len,
        }
    }

    /// Returns the interior node, if this child is one.
    #[must_use]
    pub fn as_node(&self) -> Option<&Arc<GreenNode>> {
        match self {
            Self::Node(node) => Some(node),
            Self::Token(_) => None,
        }
    }

    /// Returns the token, if this child is one.
    #[must_use]
    pub fn as_token(&self) -> Option<GreenToken> {
        match self {
            Self::Node(_) => None,
            Self::Token(token) => Some(*token),
        }
    }
}

impl From<GreenToken> for GreenChild {
    fn from(token: GreenToken) -> Self {
        Self::Token(token)
    }
}

impl From<Arc<GreenNode>> for GreenChild {
    fn from(node: Arc<GreenNode>) -> Self {
        Self::Node(node)
    }
}

/// An immutable interior node of the green tree.
///
/// Equality is structural, so two trees built independently from the same
/// text compare equal. That is the property the incremental-equivalence
/// fuzzing relies on.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct GreenNode {
    kind: SyntaxKind,
    text_len: u32,
    flags: NodeFlags,
    children: Arc<[GreenChild]>,
}

impl GreenNode {
    /// Builds a shared node whose length is the sum of its children's lengths.
    ///
    /// A document is limited to `u32::MAX` bytes; lengths saturate beyond it.
    #[must_use]
    pub fn new(kind: SyntaxKind, flags: NodeFlags, children: Vec<GreenChild>) -> Arc<Self> {
        let text_len = children
            .iter()
            .fold(0_u32, |len, child| len.saturating_add(child.text_len()));
        Arc::new(Self {
            kind,
            text_len,
            flags,
            children: children.into(),
        })
    }

    /// Returns the node kind.
    #[must_use]
    pub fn kind(&self) -> SyntaxKind {
        self.kind
    }

    /// Returns the length of the node in UTF-8 bytes.
    #[must_use]
    pub fn text_len(&self) -> u32 {
        self.text_len
    }

    /// Returns the structural flags recorded while parsing.
    #[must_use]
    pub fn flags(&self) -> NodeFlags {
        self.flags
    }

    /// Returns the children in source order.
    #[must_use]
    pub fn children(&self) -> &[GreenChild] {
        &self.children
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node_length_is_the_sum_of_its_children() {
        let marker = GreenNode::new(
            SyntaxKind::HeadingMarker,
            NodeFlags::empty(),
            vec![GreenToken::new(TokenKind::HashRun, 2).into()],
        );
        let heading = GreenNode::new(
            SyntaxKind::Heading,
            NodeFlags::empty(),
            vec![
                marker.into(),
                GreenToken::new(TokenKind::Whitespace, 1).into(),
                GreenToken::new(TokenKind::Text, 6).into(),
                GreenToken::new(TokenKind::LineEnding, 2).into(),
            ],
        );
        assert_eq!(heading.text_len(), 11);
        assert_eq!(heading.children().len(), 4);
        assert_eq!(heading.kind(), SyntaxKind::Heading);
    }

    #[test]
    fn independently_built_trees_compare_structurally() {
        let build = |flags| {
            GreenNode::new(
                SyntaxKind::FencedCodeBlock,
                flags,
                vec![GreenToken::new(TokenKind::BacktickRun, 3).into()],
            )
        };
        assert_eq!(
            build(NodeFlags::MISSING_CLOSE),
            build(NodeFlags::MISSING_CLOSE)
        );
        assert_ne!(build(NodeFlags::MISSING_CLOSE), build(NodeFlags::empty()));
    }
}
