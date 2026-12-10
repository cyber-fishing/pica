//! The immutable green tree.
//!
//! Green nodes store only relative byte lengths and are shared through `Arc`,
//! which is what makes incremental reuse of untouched subtrees `O(1)`. Absolute
//! positions are computed on demand by the red tree.
//! See `docs/markdown-frontend.zh-CN.md` §6.1.

mod blocks;
mod tokens;

use std::fmt;
use std::hash::{Hash, Hasher};
use std::mem::size_of;
use std::sync::{Arc, OnceLock};

use bitflags::bitflags;
use pica_buffer::Bias;
use pica_buffer::sum_tree::{Dimension, Item, SumTree, Summary};

use crate::syntax_kind::{SyntaxKind, TokenKind};
use blocks::PackedBlock;
pub(crate) use blocks::{BlockCache, Expansion};
use tokens::TokenRun;

const NO_LINE_ENDING: u32 = u32::MAX;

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

/// A view that keeps nodes borrowed and tokens small enough to decode inline.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ChildRef<'a> {
    Node(&'a Arc<GreenNode>),
    Token(GreenToken),
}

impl ChildRef<'_> {
    pub(crate) fn text_len(self) -> u32 {
        match self {
            Self::Node(node) => node.text_len(),
            Self::Token(token) => token.len,
        }
    }

    pub(crate) fn owned(self) -> GreenChild {
        match self {
            Self::Node(node) => GreenChild::Node(Arc::clone(node)),
            Self::Token(token) => GreenChild::Token(token),
        }
    }
}

impl<'a> From<&'a GreenChild> for ChildRef<'a> {
    fn from(child: &'a GreenChild) -> Self {
        match child {
            GreenChild::Node(node) => Self::Node(node),
            GreenChild::Token(token) => Self::Token(*token),
        }
    }
}

/// Summary used by the persistent top-level child sequence.
#[doc(hidden)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GreenChildSummary {
    pub(crate) text_len: u32,
    pub(crate) count: u32,
    first_line_ending: u32,
}

impl Default for GreenChildSummary {
    fn default() -> Self {
        Self {
            text_len: 0,
            count: 0,
            first_line_ending: NO_LINE_ENDING,
        }
    }
}

impl GreenChildSummary {
    pub(crate) fn first_line_ending(&self) -> Option<u32> {
        (self.first_line_ending != NO_LINE_ENDING).then_some(self.first_line_ending)
    }
}

impl Summary for GreenChildSummary {
    fn add_summary(&mut self, other: &Self) {
        if self.first_line_ending == NO_LINE_ENDING && other.first_line_ending != NO_LINE_ENDING {
            self.first_line_ending = self
                .text_len
                .saturating_add(other.first_line_ending)
                .min(NO_LINE_ENDING - 1);
        }
        self.text_len = self.text_len.saturating_add(other.text_len);
        self.count = self.count.saturating_add(other.count);
    }
}

impl Item for GreenChild {
    type Summary = GreenChildSummary;

    fn summary(&self) -> Self::Summary {
        let first_line_ending = match self {
            GreenChild::Node(node) => node.first_line_ending(),
            GreenChild::Token(token) if token.kind == TokenKind::LineEnding => Some(0),
            GreenChild::Token(_) => None,
        };
        GreenChildSummary {
            text_len: self.text_len(),
            count: 1,
            first_line_ending: first_line_ending
                .map_or(NO_LINE_ENDING, |offset| offset.min(NO_LINE_ENDING - 1)),
        }
    }
}

/// A child index in the persistent document sequence.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct GreenChildIndex(pub usize);

impl Dimension<GreenChildSummary> for GreenChildIndex {
    fn accumulate(&mut self, summary: &GreenChildSummary) {
        self.0 = self.0.saturating_add(summary.count as usize);
    }

    fn from_summary(summary: &GreenChildSummary) -> Self {
        Self(summary.count as usize)
    }
}

/// One entry in the document's persistent block index.
#[derive(Clone, Debug)]
pub(crate) struct BlockMeta {
    pub(crate) child: GreenChild,
}

impl Item for BlockMeta {
    type Summary = GreenChildSummary;

    fn summary(&self) -> Self::Summary {
        self.child.summary()
    }
}

#[derive(Clone, Debug)]
struct DocumentChildren {
    tree: SumTree<BlockMeta>,
    flat: OnceLock<Arc<[GreenChild]>>,
}

#[derive(Clone)]
enum Children {
    Empty,
    One(GreenChild),
    Many(Box<[GreenChild]>),
    Tokens(Box<TokenRun>),
    Block(Box<PackedBlock>),
    Document(Arc<DocumentChildren>),
}

impl Children {
    fn local(&self) -> &[GreenChild] {
        match self {
            Self::Empty | Self::Document(_) => &[],
            Self::One(child) => std::slice::from_ref(child),
            Self::Many(children) => children,
            Self::Tokens(tokens) => tokens.flat(),
            Self::Block(block) => block.flat(),
        }
    }
}

enum ChildrenIter<'a> {
    Slice(std::slice::Iter<'a, GreenChild>),
    Document(pica_buffer::sum_tree::Iter<'a, BlockMeta>),
}

impl<'a> Iterator for ChildrenIter<'a> {
    type Item = &'a GreenChild;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Slice(children) => children.next(),
            Self::Document(children) => children.next().map(|block| &block.child),
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        match self {
            Self::Slice(children) => children.size_hint(),
            Self::Document(children) => children.size_hint(),
        }
    }
}

enum ChildRefs<'a> {
    Borrowed(ChildrenIter<'a>),
    Tokens(tokens::Tokens<'a>),
}

impl<'a> Iterator for ChildRefs<'a> {
    type Item = ChildRef<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Borrowed(children) => children.next().map(ChildRef::from),
            Self::Tokens(tokens) => tokens.next().map(ChildRef::Token),
        }
    }
}

struct ChildrenDebug<'a>(&'a GreenNode);

impl fmt::Debug for ChildrenDebug<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0
            .with_elements(|children| f.debug_list().entries(children).finish())
    }
}

/// An immutable interior node of the green tree.
///
/// Equality is structural, so two trees built independently from the same
/// text compare equal. That is the property the incremental-equivalence
/// fuzzing relies on.
#[derive(Clone)]
pub struct GreenNode {
    kind: SyntaxKind,
    text_len: u32,
    flags: NodeFlags,
    children: Children,
}

impl fmt::Debug for GreenNode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GreenNode")
            .field("kind", &self.kind)
            .field("text_len", &self.text_len)
            .field("flags", &self.flags)
            .field("children", &ChildrenDebug(self))
            .finish()
    }
}

impl PartialEq for GreenNode {
    fn eq(&self, other: &Self) -> bool {
        if self.kind != other.kind || self.text_len != other.text_len || self.flags != other.flags {
            return false;
        }
        match (&self.children, &other.children) {
            (Children::Block(a), Children::Block(b)) => a.same_records(b),
            (Children::Block(_), _) | (_, Children::Block(_)) => self.with_elements(|left| {
                other.with_elements(|right| {
                    loop {
                        match (left.next(), right.next()) {
                            (Some(a), Some(b)) if a == b => {}
                            (None, None) => return true,
                            _ => return false,
                        }
                    }
                })
            }),
            _ => self.elements().eq(other.elements()),
        }
    }
}

impl Eq for GreenNode {}

impl Hash for GreenNode {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.kind.hash(state);
        self.text_len.hash(state);
        self.flags.hash(state);
        self.with_elements(|children| children.for_each(|child| child.hash(state)));
    }
}

impl GreenNode {
    /// Builds a shared node whose length is the sum of its children's lengths.
    ///
    /// A document is limited to `u32::MAX` bytes; lengths saturate beyond it.
    #[must_use]
    pub fn new(kind: SyntaxKind, flags: NodeFlags, children: Vec<GreenChild>) -> Arc<Self> {
        if kind == SyntaxKind::BlankLines
            && flags.is_empty()
            && let Some(interned) = interned_blank_lines(&children)
        {
            return interned;
        }
        let text_len = children
            .iter()
            .fold(0_u32, |len, child| len.saturating_add(child.text_len()));
        let children = match children.len() {
            0 => Children::Empty,
            1 => children
                .into_iter()
                .next()
                .map_or(Children::Empty, Children::One),
            _ => TokenRun::pack(&children).map_or_else(
                || Children::Many(children.into()),
                |tokens| Children::Tokens(Box::new(tokens)),
            ),
        };
        Arc::new(Self {
            kind,
            text_len,
            flags,
            children,
        })
    }

    /// Builds the document root over the same block index used for seeks.
    pub(crate) fn new_document(tree: SumTree<BlockMeta>) -> Arc<Self> {
        let text_len = tree.summary().text_len;
        Arc::new(Self {
            kind: SyntaxKind::Document,
            text_len,
            flags: NodeFlags::empty(),
            children: Children::Document(Arc::new(DocumentChildren {
                tree,
                flat: OnceLock::new(),
            })),
        })
    }

    pub(crate) fn pack_block(node: &mut Arc<Self>) {
        if let Some(node) = Arc::get_mut(node)
            && let Some(packed) = PackedBlock::pack(node)
        {
            node.children = Children::Block(packed);
        }
    }

    pub(crate) fn expand_block(
        &self,
        cache: Option<&Arc<BlockCache>>,
        retain: bool,
    ) -> Option<Arc<Expansion>> {
        match &self.children {
            Children::Block(block) => Some(block.expand(cache, retain)),
            _ => None,
        }
    }

    fn document(&self) -> Option<&DocumentChildren> {
        match &self.children {
            Children::Document(document) => Some(document),
            _ => None,
        }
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

    /// Returns the relative byte offset of the first line-ending token.
    pub(crate) fn first_line_ending(&self) -> Option<u32> {
        if let Some(document) = self.document() {
            return document.tree.summary().first_line_ending();
        }
        if let Children::Block(block) = &self.children {
            return block.first_line_ending();
        }
        let mut base = 0_u32;
        for child in self.elements() {
            let first = match child {
                ChildRef::Node(node) => node.first_line_ending(),
                ChildRef::Token(token) if token.kind == TokenKind::LineEnding => Some(0),
                ChildRef::Token(_) => None,
            };
            if let Some(offset) = first {
                return Some(base.saturating_add(offset));
            }
            base = base.saturating_add(child.text_len());
        }
        None
    }

    pub(crate) fn last_token(&self) -> Option<GreenToken> {
        self.with_elements(|children| match children.last()? {
            ChildRef::Node(node) => node.last_token(),
            ChildRef::Token(token) => Some(token),
        })
    }

    /// Heap bytes retained by this green tree and its persistent root index.
    pub(crate) fn retained_bytes(&self, seen: &mut std::collections::HashSet<usize>) -> usize {
        let at = std::ptr::from_ref(self) as usize;
        if !seen.insert(at) {
            return 0;
        }
        let mut bytes = 2 * size_of::<usize>() + size_of::<Self>();
        if let Some(document) = self.document() {
            bytes += 2 * size_of::<usize>() + size_of::<DocumentChildren>();
            bytes += document.tree.retained_bytes();
            if let Some(flat) = document.flat.get() {
                bytes += (2 * size_of::<usize>()) + flat.len() * size_of::<GreenChild>();
            }
            for block in document.tree.iter() {
                if let GreenChild::Node(node) = &block.child {
                    bytes += node.retained_bytes(seen);
                }
            }
        } else if let Children::Tokens(tokens) = &self.children {
            bytes += tokens.retained_bytes();
        } else if let Children::Block(block) = &self.children {
            bytes += block.retained_bytes(seen);
        } else {
            if let Children::Many(children) = &self.children {
                bytes += size_of_val(&**children);
            }
            for child in self.elements() {
                if let ChildRef::Node(node) = child {
                    bytes += node.retained_bytes(seen);
                }
            }
        }
        bytes
    }

    /// Returns the children in source order.
    ///
    /// A document root, packed block or packed token run materializes a compatibility
    /// slice on first use. Red-tree traversal works directly on compact data.
    #[must_use]
    pub fn children(&self) -> &[GreenChild] {
        if let Some(document) = self.document() {
            return document
                .flat
                .get_or_init(|| {
                    document
                        .tree
                        .iter()
                        .map(|block| block.child.clone())
                        .collect()
                })
                .as_ref();
        }
        self.children.local()
    }

    /// Iterates over borrowed children without flattening a document root.
    /// On a packed block or token run, this materializes the borrowed compatibility
    /// slice, like [`children`](Self::children).
    pub fn children_iter(&self) -> impl Iterator<Item = &GreenChild> + '_ {
        self.borrowed_children()
    }

    fn borrowed_children(&self) -> ChildrenIter<'_> {
        if let Some(document) = self.document() {
            ChildrenIter::Document(document.tree.iter())
        } else {
            ChildrenIter::Slice(self.children.local().iter())
        }
    }

    pub(crate) fn elements(&self) -> impl Iterator<Item = ChildRef<'_>> + '_ {
        match &self.children {
            Children::Tokens(tokens) => ChildRefs::Tokens(tokens.iter()),
            _ => ChildRefs::Borrowed(self.borrowed_children()),
        }
    }

    fn with_elements<R>(
        &self,
        read: impl FnOnce(&mut dyn Iterator<Item = ChildRef<'_>>) -> R,
    ) -> R {
        if let Some(expanded) = self.expand_block(None, false) {
            read(&mut expanded.children.iter().map(ChildRef::from))
        } else {
            read(&mut self.elements())
        }
    }

    pub(crate) fn has_packed_tokens(&self) -> bool {
        matches!(self.children, Children::Tokens(_))
    }

    /// Returns one child. Document children are looked up in the persistent
    /// top-level tree without first flattening the whole document.
    #[must_use]
    pub fn child(&self, index: usize) -> Option<&GreenChild> {
        if let Some(document) = self.document() {
            let mut cursor = document.tree.cursor();
            cursor.seek(&GreenChildIndex(index), Bias::Right);
            cursor.item().map(|block| &block.child)
        } else {
            self.children.local().get(index)
        }
    }
}

fn interned_blank_lines(children: &[GreenChild]) -> Option<Arc<GreenNode>> {
    let count = children.len();
    if !(1..=4).contains(&count) {
        return None;
    }
    let first = children.first()?.as_token()?;
    if first.kind != TokenKind::LineEnding || !(1..=2).contains(&first.len) {
        return None;
    }
    if !children.iter().all(|child| child.as_token() == Some(first)) {
        return None;
    }
    static CACHE: OnceLock<[Arc<GreenNode>; 8]> = OnceLock::new();
    let table = CACHE.get_or_init(|| {
        std::array::from_fn(|slot| {
            let line_len = if slot < 4 { 1_u32 } else { 2_u32 };
            let repeat = (slot % 4) + 1;
            let token = GreenToken::new(TokenKind::LineEnding, line_len);
            let children = if repeat == 1 {
                Children::One(GreenChild::Token(token))
            } else {
                let vec = vec![GreenChild::Token(token); repeat];
                TokenRun::pack(&vec).map_or_else(
                    || Children::Many(vec.into()),
                    |tokens| Children::Tokens(Box::new(tokens)),
                )
            };
            Arc::new(GreenNode {
                kind: SyntaxKind::BlankLines,
                text_len: line_len * (repeat as u32),
                flags: NodeFlags::empty(),
                children,
            })
        })
    });
    let idx = if first.len == 1 { 0 } else { 4 } + (count - 1);
    Some(Arc::clone(&table[idx]))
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

    #[test]
    fn document_traversal_does_not_retain_a_compatibility_flat() {
        fn document() -> Arc<GreenNode> {
            GreenNode::new_document(
                (0..128)
                    .map(|_| BlockMeta {
                        child: GreenNode::new(
                            SyntaxKind::Paragraph,
                            NodeFlags::empty(),
                            vec![GreenToken::new(TokenKind::Text, 1).into()],
                        )
                        .into(),
                    })
                    .collect(),
            )
        }

        let root = document();
        let before = root.retained_bytes(&mut Default::default());
        assert_eq!(root.children_iter().count(), 128);
        assert_eq!(
            crate::red::RedNode::new_root(Arc::clone(&root))
                .children()
                .count(),
            128
        );
        let other = document();
        assert_eq!(root, other);
        let hash = |node: &Arc<GreenNode>| {
            let mut state = std::collections::hash_map::DefaultHasher::new();
            node.hash(&mut state);
            state.finish()
        };
        assert_eq!(hash(&root), hash(&other));
        assert_eq!(root.retained_bytes(&mut Default::default()), before);
        assert!(root.document().unwrap().flat.get().is_none());

        // The old slice API remains available to non-hot compatibility users.
        assert_eq!(root.children().len(), 128);
        assert!(root.document().unwrap().flat.get().is_some());
        assert!(root.retained_bytes(&mut Default::default()) > before);
    }

    #[test]
    fn packed_children_match_the_unpacked_tree_without_allocating_a_flat_slice() {
        use crate::{DialectFlags, RedElement, RedNode, ReferenceIndex, parse_inline, tokenize};
        use pica_buffer::BufferOffset;

        let input = "段落 text *with emphasis* 🙂\r\n";
        let children: Vec<_> = tokenize(input).map(GreenChild::Token).collect();
        let packed = GreenNode::new(
            SyntaxKind::InlineContent,
            NodeFlags::empty(),
            children.clone(),
        );
        let unpacked = Arc::new(GreenNode {
            kind: packed.kind,
            text_len: packed.text_len,
            flags: packed.flags,
            children: Children::Many(children.into()),
        });
        assert!(packed.has_packed_tokens());
        assert_eq!(packed, unpacked);
        let hash = |node: &GreenNode| {
            let mut state = std::collections::hash_map::DefaultHasher::new();
            node.hash(&mut state);
            state.finish()
        };
        assert_eq!(hash(&packed), hash(&unpacked));
        assert_eq!(packed.first_line_ending(), unpacked.first_line_ending());

        let packed_red = RedNode::new_root(Arc::clone(&packed));
        let unpacked_red = RedNode::new_root(Arc::clone(&unpacked));
        let spans = |root: &RedNode| {
            root.children()
                .filter_map(|child| match child {
                    RedElement::Token(token) => Some((token.kind(), token.range())),
                    RedElement::Node(_) => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(spans(&packed_red), spans(&unpacked_red));
        assert!(packed_red.child_nodes().next().is_none());
        let resolved = |node: &GreenNode| {
            parse_inline(
                input,
                node,
                BufferOffset::ZERO,
                &ReferenceIndex::default(),
                DialectFlags::pica(),
            )
        };
        let bytes = packed.retained_bytes(&mut Default::default());
        assert_eq!(resolved(&packed), resolved(&unpacked));
        assert_eq!(packed.retained_bytes(&mut Default::default()), bytes);
        assert_eq!(packed.children(), unpacked.children());
        assert!(packed.retained_bytes(&mut Default::default()) > bytes);
    }
}
