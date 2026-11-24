//! The parsed document: full parsing and incremental reparsing.
//!
//! Incremental reparsing (spec §5.1) reuses the old top-level blocks before
//! the edit, rescans from the last point at which the old parse was in a
//! clean state, and stops at the first line where the new parse is clean
//! again and lines up with the start of an untouched old top-level block;
//! the remaining old blocks are spliced in unchanged. Because the block
//! parser only looks forward and its whole state at such a point is "only
//! the document is open", the result is identical to a full parse.

use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use pica_buffer::{BufferOffset, InputEdit, TextSource};

use crate::block::{Resume, SyncProbe, TopBlock, parse_blocks};
use crate::dialect::DialectFlags;
use crate::green::{GreenChild, GreenNode, NodeFlags};
use crate::inline::{InlineCache, parse_inline};
use crate::red::RedNode;
use crate::refs::{BlockReferences, ReferenceIndex};
use crate::syntax_kind::{SyntaxKind, TokenKind};

/// The source of reference epochs. Every new epoch comes from this one
/// process-wide counter, so two trees that hold different reference indexes
/// never share an epoch, even when they are siblings reparsed from the same
/// parent.
static NEXT_EPOCH: AtomicU64 = AtomicU64::new(0);

/// Allocates an epoch no tree has used before.
fn fresh_epoch() -> u64 {
    NEXT_EPOCH.fetch_add(1, Ordering::Relaxed)
}

/// Per-top-level-block information kept beside the green tree.
#[derive(Clone, Debug)]
struct BlockMeta {
    clean: bool,
    refs: Option<Arc<BlockReferences>>,
}

/// An immutable parsed document. Cloning it is cheap.
#[derive(Clone, Debug)]
pub struct SyntaxTree {
    green: Arc<GreenNode>,
    blocks: Arc<[BlockMeta]>,
    starts: Arc<[usize]>,
    references: Arc<ReferenceIndex>,
    reference_epoch: u64,
    dialect: DialectFlags,
    /// Resolved inline content, shared with the trees derived by `reparse`.
    inline_cache: Arc<InlineCache>,
}

impl SyntaxTree {
    /// Parses a whole document.
    #[must_use]
    pub fn parse(source: &(impl TextSource + ?Sized), dialect: DialectFlags) -> Self {
        let (top, _) = parse_blocks(source, dialect, Resume::default(), None);
        Self::assemble(top, dialect, None, false)
    }

    /// Reparses after an edit. `self` is the tree of the text before the edit
    /// and `new_source` the text after it. The result is identical to
    /// [`SyntaxTree::parse`] of `new_source`; untouched top-level blocks are
    /// shared with `self`.
    #[must_use]
    pub fn reparse(&self, new_source: &(impl TextSource + ?Sized), edit: InputEdit) -> Self {
        let (start, old_end, new_end) = (edit.start.get(), edit.old_end.get(), edit.new_end.get());
        let old_len = self.green.text_len() as usize;
        let consistent = start <= old_end
            && old_end <= old_len
            && start <= new_end
            && old_len
                .checked_sub(old_end - start)
                .and_then(|kept| kept.checked_add(new_end - start))
                == Some(new_source.len());
        let count = self.blocks.len();
        if !consistent || count == 0 || old_len >= u32::MAX as usize {
            let (top, _) = parse_blocks(new_source, self.dialect, Resume::default(), None);
            return Self::assemble(top, self.dialect, Some(self), false);
        }

        // The block containing the first changed byte, then back to the last
        // block whose first line started in a clean state.
        let mut restart = if start >= old_len {
            count - 1
        } else {
            self.starts
                .partition_point(|&block| block <= start)
                .saturating_sub(1)
        };
        // Text inserted right after a block ending in a lone `\r` may turn it
        // into `\r\n`, which changes that block.
        if restart > 0
            && self.starts.get(restart) == Some(&start)
            && self.ends_with_cr(restart - 1, new_source)
        {
            restart -= 1;
        }
        while restart > 0 && !self.blocks.get(restart).is_some_and(|meta| meta.clean) {
            restart -= 1;
        }
        let mut resume = Resume {
            position: self.starts.get(restart).copied().unwrap_or(0),
            ..Resume::default()
        };
        let mut keep = restart;
        if let Some(previous) = restart.checked_sub(1).and_then(|index| self.child(index)) {
            if previous.kind() == SyntaxKind::BlankLines {
                keep = restart - 1;
                resume.pending_blank = previous.children().to_vec();
                resume.pending_clean = self.blocks.get(keep).is_some_and(|meta| meta.clean);
            }
        }

        let mut probe = Probe {
            starts: &self.starts,
            blocks: &self.blocks,
            old_end,
            new_end,
            cursor: restart,
            synced: None,
        };
        let (parsed, _) = parse_blocks(new_source, self.dialect, resume, Some(&mut probe));
        let resume_at = probe.synced.unwrap_or(count);

        let mut top = Vec::with_capacity(keep + parsed.len() + count - resume_at);
        let reuse = |index: usize| -> Option<TopBlock> {
            Some(TopBlock {
                green: Arc::clone(self.child(index)?),
                clean: self.blocks.get(index)?.clean,
                refs: self.blocks.get(index)?.refs.clone(),
            })
        };
        top.extend((0..keep).filter_map(reuse));
        let references_touched = parsed.iter().any(|block| block.refs.is_some())
            || self
                .blocks
                .get(keep..resume_at)
                .is_some_and(|removed| removed.iter().any(|meta| meta.refs.is_some()));
        top.extend(parsed);
        top.extend((resume_at..count).filter_map(reuse));
        Self::assemble(top, self.dialect, Some(self), !references_touched)
    }

    /// Builds the tree from its top-level blocks. With `previous`, the
    /// reference epoch is inherited from that tree when the index is
    /// unchanged; with `same_references` its index is known to be unchanged and
    /// is shared without merging.
    fn assemble(
        top: Vec<TopBlock>,
        dialect: DialectFlags,
        previous: Option<&Self>,
        same_references: bool,
    ) -> Self {
        let mut starts = Vec::with_capacity(top.len());
        let mut children = Vec::with_capacity(top.len());
        let mut blocks = Vec::with_capacity(top.len());
        let mut offset = 0_usize;
        for block in top {
            starts.push(offset);
            offset += block.green.text_len() as usize;
            children.push(GreenChild::Node(block.green));
            blocks.push(BlockMeta {
                clean: block.clean,
                refs: block.refs,
            });
        }
        let (references, reference_epoch) = match previous {
            Some(previous) if same_references => {
                (Arc::clone(&previous.references), previous.reference_epoch)
            }
            _ => {
                let merged =
                    ReferenceIndex::merge(blocks.iter().filter_map(|meta| meta.refs.as_deref()));
                match previous {
                    Some(previous) if *previous.references == merged => {
                        (Arc::clone(&previous.references), previous.reference_epoch)
                    }
                    _ => (Arc::new(merged), fresh_epoch()),
                }
            }
        };
        Self {
            green: GreenNode::new(SyntaxKind::Document, NodeFlags::empty(), children),
            blocks: blocks.into(),
            starts: starts.into(),
            references,
            reference_epoch,
            dialect,
            inline_cache: previous
                .map_or_else(Arc::default, |previous| Arc::clone(&previous.inline_cache)),
        }
    }

    /// Returns the green `Document` node; its children are the top-level
    /// blocks.
    #[must_use]
    pub fn green(&self) -> &Arc<GreenNode> {
        &self.green
    }

    /// Returns the red root node.
    #[must_use]
    pub fn root(&self) -> RedNode {
        RedNode::new_root(Arc::clone(&self.green))
    }

    /// Returns the document-level reference index.
    #[must_use]
    pub fn references(&self) -> &ReferenceIndex {
        &self.references
    }

    /// Returns the epoch of [`SyntaxTree::references`]. A tree gets a new,
    /// process-unique epoch exactly when its reference index differs from its
    /// parent's (or when it is parsed from scratch); a reparse that leaves
    /// the references unchanged keeps the epoch. Equal epochs therefore imply
    /// equal references, which is what keeps the shared inline cache sound.
    /// Epochs are identifiers: only equality is meaningful, not their order.
    #[must_use]
    pub fn reference_epoch(&self) -> u64 {
        self.reference_epoch
    }

    /// Resolves the inline structure of `content`, an `InlineContent` node of
    /// this tree, and returns it as a node at the same position whose green
    /// tree holds the inline nodes. `source` is the text this tree was parsed
    /// from.
    ///
    /// Results are cached by the identity of the unresolved green node and
    /// the [`reference_epoch`](Self::reference_epoch), and the cache is shared
    /// with the trees derived by [`reparse`](Self::reparse), so a paragraph an
    /// edit did not touch is not resolved again. A node of another kind is
    /// returned unchanged.
    #[must_use]
    pub fn inline(&self, source: &(impl TextSource + ?Sized), content: &RedNode) -> RedNode {
        if content.kind() != SyntaxKind::InlineContent {
            return content.clone();
        }
        let key = content.green();
        let resolved = self
            .inline_cache
            .get(key, self.reference_epoch)
            .unwrap_or_else(|| {
                let resolved = parse_inline(
                    source,
                    key,
                    content.range().start,
                    &self.references,
                    self.dialect,
                );
                self.inline_cache
                    .insert(key, self.reference_epoch, &resolved);
                resolved
            });
        content.with_green(resolved)
    }

    /// Returns the dialect the tree was parsed with.
    #[must_use]
    pub fn dialect(&self) -> DialectFlags {
        self.dialect
    }

    /// Returns the number of top-level blocks.
    #[must_use]
    pub fn top_level_count(&self) -> usize {
        self.blocks.len()
    }

    /// Returns `true` when the top-level block at `index` ends with a lone
    /// `\r`. Its text is unchanged in `source`, which is read only at the
    /// byte before the block end, a character boundary because the last token
    /// is a one-byte line ending.
    fn ends_with_cr(&self, index: usize, source: &(impl TextSource + ?Sized)) -> bool {
        let Some(mut node) = self.child(index) else {
            return false;
        };
        let token = loop {
            match node.children().last() {
                Some(GreenChild::Node(child)) => node = child,
                Some(GreenChild::Token(token)) => break *token,
                None => return false,
            }
        };
        let end = self.starts.get(index).copied().unwrap_or(0)
            + self.child(index).map_or(0, |n| n.text_len() as usize);
        token.kind == TokenKind::LineEnding
            && token.len == 1
            && end > 0
            && source
                .chunk_at(BufferOffset::new(end - 1))
                .starts_with('\r')
    }

    /// Returns the green node of the top-level block at `index`.
    fn child(&self, index: usize) -> Option<&Arc<GreenNode>> {
        self.green.children().get(index)?.as_node()
    }

    /// Returns the byte range of the top-level block at `index`.
    #[must_use]
    pub fn top_level_range(&self, index: usize) -> Option<Range<BufferOffset>> {
        let start = *self.starts.get(index)?;
        let len = self.child(index)?.text_len() as usize;
        Some(BufferOffset::new(start)..BufferOffset::new(start + len))
    }

    /// Returns the index of the top-level block containing `offset`; the end
    /// of the document belongs to the last block.
    #[must_use]
    pub fn top_level_index_at(&self, offset: BufferOffset) -> Option<usize> {
        let index = self
            .starts
            .partition_point(|&start| start <= offset.get())
            .checked_sub(1)?;
        let range = self.top_level_range(index)?;
        let at_end = index + 1 == self.blocks.len() && offset == range.end;
        (offset < range.end || at_end).then_some(index)
    }

    /// Returns the red node of the top-level block at `index`.
    #[must_use]
    pub fn top_level_block(&self, index: usize) -> Option<RedNode> {
        let green = Arc::clone(self.child(index)?);
        let start = *self.starts.get(index)?;
        Some(
            self.root()
                .child_node(green, BufferOffset::new(start), index),
        )
    }

    /// Returns the red node of the top-level block containing `offset`.
    #[must_use]
    pub fn top_level_block_at(&self, offset: BufferOffset) -> Option<RedNode> {
        self.top_level_block(self.top_level_index_at(offset)?)
    }
}

/// Stops a resumed parse at the first clean line aligned with an untouched
/// old top-level block.
struct Probe<'a> {
    starts: &'a [usize],
    blocks: &'a [BlockMeta],
    old_end: usize,
    new_end: usize,
    cursor: usize,
    synced: Option<usize>,
}

impl SyncProbe for Probe<'_> {
    fn should_stop(&mut self, position: usize, line_blank: bool, pending_blank: bool) -> bool {
        let Some(old_position) = position
            .checked_sub(self.new_end)
            .map(|after| after + self.old_end)
        else {
            return false;
        };
        while self
            .starts
            .get(self.cursor)
            .is_some_and(|&start| start < old_position)
        {
            self.cursor += 1;
        }
        let aligned = self.starts.get(self.cursor) == Some(&old_position);
        let clean = self.blocks.get(self.cursor).is_some_and(|meta| meta.clean);
        // Offset 0 is special (byte order mark, frontmatter) on both sides.
        if aligned && clean && position > 0 && old_position > 0 && (!pending_blank || !line_blank) {
            self.synced = Some(self.cursor);
            return true;
        }
        false
    }
}
