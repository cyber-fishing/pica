//! Lossless records and bounded read-through expansion for completed blocks.

use std::mem::size_of;
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};

use super::tokens::{KIND_MASK, TokenRun, read_token, write_token};
use super::{ChildRef, Children, GreenChild, GreenNode, NodeFlags};
use crate::lru::ByteLru;
use crate::syntax_kind::SyntaxKind;

const CACHE_BYTES: usize = 2 * 1024 * 1024;
const CACHE_ENTRIES: usize = 128;
const MAX_EXPANDED_BYTES: usize = 192 * 1024;
const MAX_DEPTH: usize = 64;
const NODE_TAG: u16 = KIND_MASK;
const KIND_BITS: u16 = 6;
const KIND_FIELD: u16 = (1 << KIND_BITS) - 1;
const TAG_BITS: u16 = 5;
const TOKEN_RUN: u16 = 1 << 10;

const KINDS: [SyntaxKind; SyntaxKind::CloseMathDelim as usize + 1] = {
    use SyntaxKind::*;
    [
        Document,
        BlockQuote,
        Callout,
        CalloutHeader,
        List,
        ListItem,
        FootnoteDefinition,
        BlankLines,
        Paragraph,
        Heading,
        ThematicBreak,
        FencedCodeBlock,
        IndentedCodeBlock,
        MathBlock,
        HtmlBlock,
        LinkReferenceDefinition,
        Frontmatter,
        Table,
        TableHeaderRow,
        TableDelimiterRow,
        TableBodyRow,
        TableCell,
        ContainerPrefix,
        HeadingMarker,
        QuoteMarker,
        ListMarker,
        TaskCheckbox,
        OpenFence,
        CloseFence,
        InfoString,
        CodeBody,
        FrontmatterBody,
        OpenMathFence,
        CloseMathFence,
        MathBody,
        FootnoteMarker,
        FootnoteId,
        RefLabel,
        Destination,
        Title,
        InlineContent,
        Emphasis,
        Strong,
        Strikethrough,
        Highlight,
        Superscript,
        Subscript,
        CodeSpan,
        InlineMath,
        Link,
        Image,
        LinkText,
        Autolink,
        InlineHtml,
        FootnoteRef,
        TermRef,
        Escape,
        CharacterReference,
        HardBreak,
        SoftBreak,
        OpenDelim,
        CloseDelim,
        OpenMathDelim,
        CloseMathDelim,
    ]
};
const _: () = assert!(KINDS.len() <= KIND_FIELD as usize + 1);

#[derive(Debug)]
pub(crate) struct Expansion {
    pub(crate) children: Box<[GreenChild]>,
    owner: Weak<PackedBlock>,
}

impl Drop for Expansion {
    fn drop(&mut self) {
        if let Some(owner) = self.owner.upgrade() {
            let mut weak = owner.weak.lock().unwrap_or_else(PoisonError::into_inner);
            if std::ptr::eq(weak.as_ptr(), self) {
                *weak = Weak::new();
            }
        }
    }
}

#[derive(Debug)]
pub(crate) struct BlockCache(Mutex<ByteLru<usize, Arc<Expansion>>>);

impl Default for BlockCache {
    fn default() -> Self {
        Self(Mutex::new(ByteLru::new(CACHE_BYTES, CACHE_ENTRIES)))
    }
}

impl BlockCache {
    fn keep(&self, block: &Arc<PackedBlock>, expansion: &Arc<Expansion>) {
        let mut cache = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let key = Arc::as_ptr(block) as usize;
        if cache.get(key).is_none() {
            let weight = ByteLru::<usize, Arc<Expansion>>::weight_with_payload(
                block.expanded_bytes + size_of::<Expansion>() + 2 * size_of::<usize>(),
            );
            cache.insert(key, Arc::clone(expansion), weight);
        }
    }

    pub(crate) fn resident_bytes(&self) -> usize {
        let cache = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        cache.bytes()
    }
}

#[derive(Debug)]
pub(super) struct PackedBlock {
    words: Box<[u16]>,
    cache: Arc<BlockCache>,
    weak: Mutex<Weak<Expansion>>,
    flat: OnceLock<Arc<Expansion>>,
    first_line_ending: Option<u32>,
    expanded_bytes: usize,
}

impl PackedBlock {
    pub(super) fn pack(node: &GreenNode, cache: &Arc<BlockCache>) -> Option<Arc<Self>> {
        // Small leaves and giant blocks already have efficient layouts. In
        // particular, seeking within a giant block must not expand it first.
        if !(32..=64 * 1024).contains(&node.text_len)
            || matches!(node.children, Children::Block(_) | Children::Document(_))
            || !node
                .elements()
                .any(|child| matches!(child, ChildRef::Node(_)))
        {
            return None;
        }
        let mut words = Vec::new();
        let mut expanded_bytes = 0;
        write_children(node, &mut words, 0, &mut expanded_bytes)?;
        let bytes = size_of::<Self>() + 2 * size_of::<usize>() + size_of_val(words.as_slice());
        if bytes + 24 > expanded_bytes {
            return None;
        }
        Some(Arc::new(Self {
            words: words.into_boxed_slice(),
            cache: Arc::clone(cache),
            weak: Mutex::default(),
            flat: OnceLock::new(),
            first_line_ending: node.first_line_ending(),
            expanded_bytes: expanded_bytes
                + if matches!(node.children, Children::One(_)) {
                    size_of::<GreenChild>()
                } else {
                    0
                },
        }))
    }

    pub(super) fn first_line_ending(&self) -> Option<u32> {
        self.first_line_ending
    }

    pub(super) fn same_records(&self, other: &Self) -> bool {
        self.words == other.words
    }

    pub(super) fn expand(self: &Arc<Self>, keep: bool) -> Arc<Expansion> {
        if let Some(flat) = self.flat.get() {
            return Arc::clone(flat);
        }
        let expansion = {
            let mut weak = self.weak.lock().unwrap_or_else(PoisonError::into_inner);
            weak.upgrade().unwrap_or_else(|| {
                let expansion = Arc::new(Expansion {
                    children: decode(&self.words),
                    owner: Arc::downgrade(self),
                });
                *weak = Arc::downgrade(&expansion);
                expansion
            })
        };
        if keep {
            self.cache.keep(self, &expansion);
        }
        expansion
    }

    pub(super) fn flat(self: &Arc<Self>) -> &[GreenChild] {
        let expansion = self.flat.get_or_init(|| self.expand(false));
        &expansion.children
    }

    pub(super) fn retained_bytes(&self, seen: &mut std::collections::HashSet<usize>) -> usize {
        let address = std::ptr::from_ref(self) as usize;
        if !seen.insert(address) {
            return 0;
        }
        let mut bytes = size_of::<Self>() + 2 * size_of::<usize>() + size_of_val(&*self.words);
        if let Some(flat) = self.flat.get() {
            bytes += size_of::<Expansion>() + 2 * size_of::<usize>() + size_of_val(&*flat.children);
            for child in &flat.children {
                if let GreenChild::Node(node) = child {
                    bytes += node.retained_bytes(seen);
                }
            }
        }
        bytes
    }
}

fn write_children(
    node: &GreenNode,
    words: &mut Vec<u16>,
    depth: usize,
    expanded: &mut usize,
) -> Option<()> {
    if depth > MAX_DEPTH || *expanded > MAX_EXPANDED_BYTES {
        return None;
    }
    match &node.children {
        Children::Many(children) => *expanded += size_of_val(&**children),
        Children::Tokens(tokens) => {
            *expanded += 2 * size_of::<usize>() + tokens.retained_bytes();
            if *expanded > MAX_EXPANDED_BYTES {
                return None;
            }
            words.extend_from_slice(tokens.words());
            return Some(());
        }
        _ => {}
    }
    if *expanded > MAX_EXPANDED_BYTES {
        return None;
    }
    for child in node.elements() {
        match child {
            ChildRef::Token(token) => write_token(words, token),
            ChildRef::Node(child) => {
                let kind = child.kind() as u16;
                let flags = child.flags().bits();
                if usize::from(kind) >= KINDS.len() || flags >= TOKEN_RUN >> KIND_BITS {
                    return None;
                }
                let mut fields = (flags << KIND_BITS) | kind;
                if child.has_packed_tokens() {
                    fields |= TOKEN_RUN;
                }
                *expanded += size_of::<GreenNode>() + 2 * size_of::<usize>();
                words.push((fields << TAG_BITS) | NODE_TAG);
                let length_at = words.len();
                words.push(0);
                write_children(child, words, depth + 1, expanded)?;
                words[length_at] = u16::try_from(words.len() - length_at - 1).ok()?;
            }
        }
    }
    Some(())
}

fn decode(words: &[u16]) -> Box<[GreenChild]> {
    match read_children(words) {
        Some(children) => children.into_boxed_slice(),
        None => {
            debug_assert!(false, "corrupt packed Markdown block");
            Box::new([])
        }
    }
}

fn read_children(words: &[u16]) -> Option<Vec<GreenChild>> {
    let mut cursor = words.iter();
    let mut children = Vec::new();
    while let Some(&head) = cursor.as_slice().first() {
        if head & KIND_MASK == NODE_TAG {
            cursor.next()?;
            let fields = head >> TAG_BITS;
            let kind = *KINDS.get(usize::from(fields & KIND_FIELD))?;
            let flags = NodeFlags::from_bits((fields & !TOKEN_RUN) >> KIND_BITS)?;
            let length = usize::from(*cursor.next()?);
            let (body, rest) = cursor.as_slice().split_at_checked(length)?;
            let node = if fields & TOKEN_RUN != 0 {
                let tokens = TokenRun::from_words(body);
                let text_len = tokens
                    .iter()
                    .fold(0_u32, |len, token| len.saturating_add(token.len));
                Arc::new(GreenNode {
                    kind,
                    flags,
                    text_len,
                    children: Children::Tokens(Arc::new(tokens)),
                })
            } else {
                GreenNode::new(kind, flags, read_children(body)?)
            };
            children.push(node.into());
            cursor = rest.iter();
        } else {
            children.push(read_token(&mut cursor)?.into());
        }
    }
    Some(children)
}
