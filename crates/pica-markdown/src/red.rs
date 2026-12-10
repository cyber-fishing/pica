//! The red tree: an on-demand view of the green tree with parent pointers
//! and absolute [`BufferOffset`]s. See `docs/markdown-frontend.zh-CN.md` §6.2.

use std::fmt;
use std::ops::Range;
use std::sync::Arc;

use pica_buffer::BufferOffset;

use crate::green::{BlockCache, ChildRef, Expansion, GreenNode, GreenToken, NodeFlags};
use crate::syntax_kind::{SyntaxKind, TokenKind};

#[derive(Debug)]
struct RedData {
    green: Arc<GreenNode>,
    parent: Option<RedNode>,
    offset: BufferOffset,
    index: usize,
    block_cache: Option<Arc<BlockCache>>,
    cache_blocks: bool,
    // Keep sibling identities stable while a child of a decoded block lives,
    // including when its block is evicted from the read-through cache.
    expansion: Option<Arc<Expansion>>,
}

/// An interior node with its absolute position and its parent.
///
/// Red nodes are created on demand while navigating; cloning one is cheap.
#[derive(Clone)]
pub struct RedNode(Arc<RedData>);

/// A leaf token with its absolute position and its parent node.
#[derive(Clone)]
pub struct RedToken {
    parent: RedNode,
    token: GreenToken,
    offset: BufferOffset,
    index: usize,
}

/// A child of a [`RedNode`].
#[derive(Clone, Debug)]
pub enum RedElement {
    /// An interior node.
    Node(RedNode),
    /// A leaf token.
    Token(RedToken),
}

impl RedElement {
    /// Returns the absolute byte range of the element.
    #[must_use]
    pub fn range(&self) -> Range<BufferOffset> {
        match self {
            Self::Node(node) => node.range(),
            Self::Token(token) => token.range(),
        }
    }
}

impl RedNode {
    /// Creates the root of a red tree at offset `0`.
    #[must_use]
    pub fn new_root(green: Arc<GreenNode>) -> Self {
        Self::root_with_cache(green, None, false)
    }

    pub(crate) fn root_with_cache(
        green: Arc<GreenNode>,
        block_cache: Option<Arc<BlockCache>>,
        cache_blocks: bool,
    ) -> Self {
        Self(Arc::new(RedData {
            green,
            parent: None,
            offset: BufferOffset::ZERO,
            index: 0,
            block_cache,
            cache_blocks,
            expansion: None,
        }))
    }

    /// Creates the red view of a child of `self`.
    pub(crate) fn child_node(
        &self,
        green: Arc<GreenNode>,
        offset: BufferOffset,
        index: usize,
        expansion: Option<Arc<Expansion>>,
    ) -> Self {
        Self(Arc::new(RedData {
            green,
            parent: Some(self.clone()),
            offset,
            index,
            block_cache: self.0.block_cache.clone(),
            cache_blocks: self.0.cache_blocks,
            expansion,
        }))
    }

    /// Returns a node with the same parent, position and index whose green
    /// tree is `green`; used to put a resolved inline tree where the
    /// unresolved one was.
    pub(crate) fn with_green(&self, green: Arc<GreenNode>) -> Self {
        Self(Arc::new(RedData {
            green,
            parent: self.0.parent.clone(),
            offset: self.0.offset,
            index: self.0.index,
            block_cache: self.0.block_cache.clone(),
            cache_blocks: self.0.cache_blocks,
            expansion: self.0.expansion.clone(),
        }))
    }

    /// Returns the node kind.
    #[must_use]
    pub fn kind(&self) -> SyntaxKind {
        self.0.green.kind()
    }

    /// Returns the structural flags.
    #[must_use]
    pub fn flags(&self) -> NodeFlags {
        self.0.green.flags()
    }

    /// Returns the underlying green node.
    #[must_use]
    pub fn green(&self) -> &Arc<GreenNode> {
        &self.0.green
    }

    /// Returns the absolute byte range of the node.
    #[must_use]
    pub fn range(&self) -> Range<BufferOffset> {
        self.0.offset..self.0.offset + self.0.green.text_len() as usize
    }

    /// Returns the parent node, or `None` for the root.
    #[must_use]
    pub fn parent(&self) -> Option<&Self> {
        self.0.parent.as_ref()
    }

    /// Returns the position of this node among its parent's children.
    #[must_use]
    pub fn index_in_parent(&self) -> usize {
        self.0.index
    }

    /// Iterates from this node up to the root, starting with this node.
    pub fn ancestors(&self) -> impl Iterator<Item = Self> {
        std::iter::successors(Some(self.clone()), |node| node.parent().cloned())
    }

    /// Iterates over the children (nodes and tokens) in source order.
    pub fn children(&self) -> impl Iterator<Item = RedElement> + '_ {
        let mut offset = self.0.offset;
        let decoded = self
            .0
            .green
            .expand_block(self.0.block_cache.as_ref(), self.0.cache_blocks);
        let mut local = decoded.is_none().then(|| self.0.green.elements());
        let mut index = 0;
        std::iter::from_fn(move || {
            let child = match &decoded {
                Some(block) => ChildRef::from(block.children.get(index)?),
                None => local.as_mut()?.next()?,
            };
            let element = self.element(child, offset, index, decoded.as_ref());
            offset += child.text_len() as usize;
            index += 1;
            Some(element)
        })
    }

    /// Iterates over the child nodes in source order.
    pub fn child_nodes(&self) -> impl Iterator<Item = Self> + '_ {
        (!self.0.green.has_packed_tokens())
            .then(|| self.children())
            .into_iter()
            .flatten()
            .filter_map(|child| match child {
                RedElement::Node(node) => Some(node),
                RedElement::Token(_) => None,
            })
    }

    fn element(
        &self,
        child: ChildRef<'_>,
        offset: BufferOffset,
        index: usize,
        decoded: Option<&Arc<Expansion>>,
    ) -> RedElement {
        match child {
            ChildRef::Node(green) => RedElement::Node(self.child_node(
                Arc::clone(green),
                offset,
                index,
                decoded.cloned(),
            )),
            ChildRef::Token(token) => RedElement::Token(RedToken {
                parent: self.clone(),
                token,
                offset,
                index,
            }),
        }
    }

    /// Returns every leaf token of the subtree in source order.
    #[must_use]
    pub fn descendant_tokens(&self) -> Vec<RedToken> {
        let mut tokens = Vec::new();
        let mut stack = vec![self.children().collect::<Vec<_>>().into_iter()];
        while let Some(level) = stack.last_mut() {
            match level.next() {
                None => {
                    stack.pop();
                }
                Some(RedElement::Token(token)) => tokens.push(token),
                Some(RedElement::Node(node)) => {
                    stack.push(node.children().collect::<Vec<_>>().into_iter());
                }
            }
        }
        tokens
    }

    /// Returns the token containing `offset` (`start <= offset < end`); at the
    /// end of the node, returns its last token.
    #[must_use]
    pub fn token_at_offset(&self, offset: BufferOffset) -> Option<RedToken> {
        let range = self.range();
        if offset < range.start || offset > range.end {
            return None;
        }
        let mut node = self.clone();
        loop {
            let mut last = None;
            let mut found = None;
            for child in node.children() {
                let child_range = child.range();
                if child_range.start <= offset && offset < child_range.end {
                    found = Some(child);
                    break;
                }
                if child_range.end > child_range.start {
                    last = Some(child);
                }
            }
            match found.or(if offset == node.range().end {
                last
            } else {
                None
            })? {
                RedElement::Token(token) => return Some(token),
                RedElement::Node(child) => node = child,
            }
        }
    }
}

impl PartialEq for RedNode {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0.green, &other.0.green) && self.0.offset == other.0.offset
    }
}

impl Eq for RedNode {}

impl fmt::Debug for RedNode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let range = self.range();
        write!(
            f,
            "{:?}@{}..{}",
            self.kind(),
            range.start.get(),
            range.end.get()
        )
    }
}

impl RedToken {
    /// Returns the token kind.
    #[must_use]
    pub fn kind(&self) -> TokenKind {
        self.token.kind
    }

    /// Returns the underlying green token.
    #[must_use]
    pub fn green(&self) -> GreenToken {
        self.token
    }

    /// Returns the absolute byte range of the token.
    #[must_use]
    pub fn range(&self) -> Range<BufferOffset> {
        self.offset..self.offset + self.token.len as usize
    }

    /// Returns the node that contains the token.
    #[must_use]
    pub fn parent(&self) -> &RedNode {
        &self.parent
    }

    /// Returns the position of this token among its parent's children.
    #[must_use]
    pub fn index_in_parent(&self) -> usize {
        self.index
    }
}

impl fmt::Debug for RedToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let range = self.range();
        write!(
            f,
            "{:?}@{}..{}",
            self.kind(),
            range.start.get(),
            range.end.get()
        )
    }
}
