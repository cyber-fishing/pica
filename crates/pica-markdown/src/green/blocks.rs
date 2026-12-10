//! Lossless varint-byte records and bounded read-through expansion for completed blocks.

use std::collections::HashMap;
use std::mem::size_of;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};

static NEXT_PACKED_BLOCK_ID: AtomicU64 = AtomicU64::new(1);

use super::tokens::{NODE_BIT, TokenRun, read_token, read_varint, write_token, write_varint};
use super::{ChildRef, Children, GreenChild, GreenNode, NodeFlags};
use crate::lru::ByteLru;
use crate::syntax_kind::{SyntaxKind, TokenKind};

const CACHE_BYTES: usize = 2 * 1024 * 1024;
const CACHE_ENTRIES: usize = 128;
const MAX_EXPANDED_BYTES: usize = 192 * 1024;
const MAX_DEPTH: usize = 64;
const KIND_MASK: u8 = 0x3F;
const EXTRA_META_BIT: u8 = 0x40;
const TOKEN_RUN_BIT: u8 = 0x80;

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
const _: () = assert!(KINDS.len() <= KIND_MASK as usize + 1);

#[derive(Debug)]
pub(crate) struct Expansion {
    pub(crate) children: Box<[GreenChild]>,
}

#[derive(Debug)]
struct BlockCacheInner {
    lru: ByteLru<u64, Arc<Expansion>>,
    live: HashMap<u64, Weak<Expansion>>,
}

#[derive(Debug)]
pub(crate) struct BlockCache(Mutex<BlockCacheInner>);

impl Default for BlockCache {
    fn default() -> Self {
        Self(Mutex::new(BlockCacheInner {
            lru: ByteLru::new(CACHE_BYTES, CACHE_ENTRIES),
            live: HashMap::new(),
        }))
    }
}

impl BlockCache {
    pub(crate) fn expand(
        self: &Arc<Self>,
        block_id: u64,
        bytes: &[u8],
        retain: bool,
    ) -> Arc<Expansion> {
        // Fast conservative weight estimate in O(1) without traversing the decoded tree.
        let weight = ByteLru::<u64, Arc<Expansion>>::weight_with_payload(
            bytes.len().saturating_mul(8) + size_of::<Expansion>() + 2 * size_of::<usize>(),
        );
        {
            let mut inner = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(existing) = inner.live.get(&block_id).and_then(Weak::upgrade) {
                if retain && inner.lru.get(block_id).is_none() {
                    inner.lru.insert(block_id, Arc::clone(&existing), weight);
                }
                return existing;
            }
        }

        let created = Arc::new(Expansion {
            children: decode(bytes),
        });

        let mut inner = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(existing) = inner.live.get(&block_id).and_then(Weak::upgrade) {
            if retain && inner.lru.get(block_id).is_none() {
                inner.lru.insert(block_id, Arc::clone(&existing), weight);
            }
            return existing;
        }
        if inner.live.len() >= 1024 {
            inner.live.retain(|_, weak| weak.strong_count() > 0);
        }
        inner.live.insert(block_id, Arc::downgrade(&created));
        if retain {
            inner.lru.insert(block_id, Arc::clone(&created), weight);
        }
        created
    }

    pub(crate) fn resident_bytes(&self) -> usize {
        let inner = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        inner.lru.bytes()
    }
}

#[derive(Debug)]
pub(super) struct PackedBlock {
    // Monotonic identity preventing ABA cache aliasing if a dropped PackedBlock's
    // heap address is immediately reused by a freshly parsed block.
    id: u64,
    bytes: Box<[u8]>,
    // Populated only if a caller invokes the compatibility `GreenNode::children()` slice API.
    flat: OnceLock<Arc<Expansion>>,
}

impl Clone for PackedBlock {
    fn clone(&self) -> Self {
        Self {
            id: self.id,
            bytes: self.bytes.clone(),
            flat: OnceLock::new(),
        }
    }
}

impl PackedBlock {
    pub(super) fn pack(node: &GreenNode) -> Option<Box<Self>> {
        // Small leaves and giant blocks already have efficient layouts. In
        // particular, seeking within a giant block must not expand it first.
        if !(8..=64 * 1024).contains(&node.text_len)
            || matches!(node.children, Children::Block(_) | Children::Document(_))
            || !node
                .elements()
                .any(|child| matches!(child, ChildRef::Node(_)))
        {
            return None;
        }
        let mut bytes = Vec::with_capacity(32);
        let mut expanded_bytes = 0;
        write_children(node, &mut bytes, 0, &mut expanded_bytes)?;
        let packed_bytes = size_of::<Self>() + bytes.len();
        if packed_bytes >= expanded_bytes {
            return None;
        }
        let id = NEXT_PACKED_BLOCK_ID.fetch_add(1, Ordering::Relaxed);
        Some(Box::new(Self {
            id,
            bytes: bytes.into_boxed_slice(),
            flat: OnceLock::new(),
        }))
    }

    pub(super) fn first_line_ending(&self) -> Option<u32> {
        let mut offset = 0_u32;
        scan_first_line_ending(&self.bytes, &mut offset)
    }

    pub(super) fn same_records(&self, other: &Self) -> bool {
        self.bytes == other.bytes
    }

    pub(super) fn expand(&self, cache: Option<&Arc<BlockCache>>, retain: bool) -> Arc<Expansion> {
        if let Some(flat) = self.flat.get() {
            return Arc::clone(flat);
        }
        if let Some(cache) = cache {
            return cache.expand(self.id, &self.bytes, retain);
        }
        Arc::new(Expansion {
            children: decode(&self.bytes),
        })
    }

    pub(super) fn flat(&self) -> &[GreenChild] {
        let expansion = self.flat.get_or_init(|| self.expand(None, false));
        &expansion.children
    }

    pub(super) fn retained_bytes(&self, seen: &mut std::collections::HashSet<usize>) -> usize {
        let address = std::ptr::from_ref(self) as usize;
        if !seen.insert(address) {
            return 0;
        }
        let mut bytes = size_of::<Self>() + size_of_val(&*self.bytes);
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

fn scan_first_line_ending(bytes: &[u8], offset: &mut u32) -> Option<u32> {
    let mut cursor = bytes.iter();
    while let Some(&head) = cursor.as_slice().first() {
        if head & NODE_BIT != 0 {
            cursor.next()?;
            if head & EXTRA_META_BIT != 0 {
                cursor.next()?;
            }
            let length = read_varint(&mut cursor)? as usize;
            let (body, rest) = cursor.as_slice().split_at_checked(length)?;
            if let Some(found) = scan_first_line_ending(body, offset) {
                return Some(found);
            }
            cursor = rest.iter();
        } else {
            let token = read_token(&mut cursor)?;
            if token.kind == TokenKind::LineEnding {
                return Some(*offset);
            }
            *offset = offset.saturating_add(token.len);
        }
    }
    None
}

fn write_children(
    node: &GreenNode,
    out: &mut Vec<u8>,
    depth: usize,
    expanded: &mut usize,
) -> Option<()> {
    if depth > MAX_DEPTH || *expanded > MAX_EXPANDED_BYTES {
        return None;
    }
    match &node.children {
        Children::Many(children) => *expanded += size_of_val(&**children),
        Children::Tokens(tokens) => {
            *expanded += tokens.retained_bytes();
            if *expanded > MAX_EXPANDED_BYTES {
                return None;
            }
            out.extend_from_slice(tokens.bytes());
            return Some(());
        }
        _ => {}
    }
    if *expanded > MAX_EXPANDED_BYTES {
        return None;
    }
    for child in node.elements() {
        match child {
            ChildRef::Token(token) => write_token(out, token),
            ChildRef::Node(child) => {
                let kind = child.kind() as u8;
                let flags = child.flags().bits();
                let is_token_run = child.has_packed_tokens();
                if usize::from(kind) >= KINDS.len() || flags >= u16::from(TOKEN_RUN_BIT) {
                    return None;
                }
                *expanded += size_of::<GreenNode>() + 2 * size_of::<usize>();
                let has_meta = flags != 0 || is_token_run;
                let head = NODE_BIT | kind | if has_meta { EXTRA_META_BIT } else { 0 };
                out.push(head);
                if has_meta {
                    let meta = (flags as u8) | if is_token_run { TOKEN_RUN_BIT } else { 0 };
                    out.push(meta);
                }
                let length_at = out.len();
                out.push(0);
                write_children(child, out, depth + 1, expanded)?;
                let body_len = u32::try_from(out.len() - length_at - 1).ok()?;
                if body_len < 128 {
                    out[length_at] = body_len as u8;
                } else {
                    let mut len_buf = Vec::with_capacity(5);
                    write_varint(&mut len_buf, body_len);
                    out.splice(length_at..=length_at, len_buf);
                }
            }
        }
    }
    Some(())
}

fn decode(bytes: &[u8]) -> Box<[GreenChild]> {
    match read_children(bytes) {
        Some(children) => children.into_boxed_slice(),
        None => {
            debug_assert!(false, "corrupt packed Markdown block");
            Box::new([])
        }
    }
}

fn read_children(bytes: &[u8]) -> Option<Vec<GreenChild>> {
    let mut cursor = bytes.iter();
    let mut children = Vec::new();
    while let Some(&head) = cursor.as_slice().first() {
        if head & NODE_BIT != 0 {
            cursor.next()?;
            let kind = *KINDS.get(usize::from(head & KIND_MASK))?;
            let (flags, is_token_run) = if head & EXTRA_META_BIT != 0 {
                let meta = *cursor.next()?;
                let flags = NodeFlags::from_bits(u16::from(meta & !TOKEN_RUN_BIT))?;
                (flags, meta & TOKEN_RUN_BIT != 0)
            } else {
                (NodeFlags::empty(), false)
            };
            let length = read_varint(&mut cursor)? as usize;
            let (body, rest) = cursor.as_slice().split_at_checked(length)?;
            let node = if is_token_run {
                let tokens = TokenRun::from_bytes(body);
                let text_len = tokens
                    .iter()
                    .fold(0_u32, |len, token| len.saturating_add(token.len));
                Arc::new(GreenNode {
                    kind,
                    flags,
                    text_len,
                    children: Children::Tokens(Box::new(tokens)),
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
