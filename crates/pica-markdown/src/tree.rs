//! The parsed document: full parsing and incremental reparsing.
//!
//! Incremental reparsing reuses the old top-level blocks before the edit,
//! rescans from the last clean parser state, and stops at the first clean line
//! aligned with an untouched old block. The document root and block metadata
//! are persistent `SumTree`s, so splicing that changed range costs
//! `O(log N + M)` instead of rebuilding every top-level array.

use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use pica_buffer::sum_tree::{Dimension, SumTree};
use pica_buffer::{Bias, BufferOffset, InputEdit, TextSource};

use crate::block::{Resume, SyncProbe, TopBlock, parse_blocks};
use crate::diagnostics::{DiagnosticCache, DiagnosticCacheStats};
use crate::dialect::DialectFlags;
use crate::green::{
    BlockCache, BlockMeta, GreenChild, GreenChildIndex as BlockIndex, GreenChildSummary, GreenNode,
    NodeFlags,
};
use crate::inline::{InlineCache, InlineCacheStats, parse_inline_snapshot};
use crate::red::RedNode;
use crate::refs::{BlockReferences, ReferenceIndex, ReferenceSnapshot};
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

/// How many ancestors a tree remembers for [`SyntaxTree::changed_blocks_since`].
const LINEAGE_DEPTH: usize = 32;

/// Identifies one parsed tree. Two trees have the same id only when one is a
/// clone of the other.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SyntaxId(u64);

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

impl SyntaxId {
    fn fresh() -> Self {
        Self(NEXT_ID.fetch_add(1, Ordering::Relaxed))
    }
}

/// The top-level blocks replaced between two trees: the blocks of the older
/// tree in `old` became the blocks of the newer tree in `new`. Every block
/// outside both ranges is the same green node (shifted by the length
/// difference of the two ranges).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockChange {
    /// The replaced blocks of the older tree.
    pub old: Range<usize>,
    /// The blocks of the newer tree that replaced them.
    pub new: Range<usize>,
}

impl BlockChange {
    /// The change of two consecutive steps: `self` from the oldest tree to
    /// a middle one, `later` from the middle one to the newest.
    fn then(&self, later: &Self) -> Self {
        let start = self.new.start.min(later.old.start);
        let end = self.new.end.max(later.old.end);
        Self {
            old: start..end - self.new.end + self.old.end,
            new: start..end - later.old.end + later.new.end,
        }
    }
}

/// One reparse in a tree's ancestry.
#[derive(Clone, Debug)]
struct LineageStep {
    from: SyntaxId,
    change: BlockChange,
}

impl From<TopBlock> for BlockMeta {
    fn from(block: TopBlock) -> Self {
        Self {
            child: GreenChild::Node(block.green),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
struct BlockOffset(usize);

impl Dimension<GreenChildSummary> for BlockOffset {
    fn accumulate(&mut self, summary: &GreenChildSummary) {
        self.0 = self.0.saturating_add(summary.text_len as usize);
    }
}

/// An immutable parsed document. Cloning it is cheap.
#[derive(Clone, Debug)]
pub struct SyntaxTree {
    green: Arc<GreenNode>,
    blocks: SumTree<BlockMeta>,
    /// Sparse sorted table of top-level blocks that carry reference or footnote definitions.
    block_refs: Arc<[(usize, Arc<BlockReferences>)]>,
    /// Sparse sorted list of top-level blocks whose first line did not start in a clean state.
    unclean_blocks: Arc<[usize]>,
    references: Arc<ReferenceIndex>,
    reference_epoch: u64,
    dialect: DialectFlags,
    id: SyntaxId,
    /// The latest reparses that led here, newest first.
    lineage: Arc<[LineageStep]>,
    block_cache: Arc<BlockCache>,
    /// Resolved inline content, shared with the trees derived by `reparse`.
    inline_cache: Arc<InlineCache>,
    /// Per-block structural and semantic analyses, shared across reparses.
    diagnostic_cache: Arc<DiagnosticCache>,
}

impl SyntaxTree {
    /// Parses a whole document.
    #[must_use]
    pub fn parse(source: &(impl TextSource + ?Sized), dialect: DialectFlags) -> Self {
        let cache = Arc::default();
        let (top, _) = parse_blocks(source, dialect, Resume::default(), None, true);
        Self::assemble(top, dialect, None, cache)
    }

    /// Parses the suffix beginning at `position` with a clean block-parser
    /// state. The returned tree contains only that suffix and starts at zero;
    /// a nonzero position preserves the source's not-at-document-start rules.
    #[must_use]
    pub(crate) fn parse_from(
        source: &(impl TextSource + ?Sized),
        dialect: DialectFlags,
        position: usize,
    ) -> Self {
        let cache = Arc::default();
        let resume = Resume {
            position,
            ..Resume::default()
        };
        let (top, _) = parse_blocks(source, dialect, resume, None, true);
        Self::assemble(top, dialect, None, cache)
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
        let count = self.blocks.summary().count as usize;
        if !consistent || count == 0 || old_len >= u32::MAX as usize {
            let (top, _) = parse_blocks(new_source, self.dialect, Resume::default(), None, true);
            return Self::assemble(top, self.dialect, Some(self), Arc::clone(&self.block_cache));
        }

        // The block containing the first changed byte, then back to the last
        // block whose first line started in a clean state.
        let mut restart = if start >= old_len {
            count - 1
        } else {
            self.index_at(start).unwrap_or(0)
        };
        // Text inserted right after a block ending in a lone `\r` may turn it
        // into `\r\n`, which changes that block.
        if restart > 0
            && self.block_start(restart) == Some(start)
            && self.ends_with_cr(restart - 1, new_source)
        {
            restart -= 1;
        }
        while restart > 0 && !self.is_block_clean(restart) {
            restart -= 1;
        }
        // An unclosed leading frontmatter block depends on whether a later line
        // closes it or extends its header, so any edit while block 0 is an
        // unclosed frontmatter restarts from document start.
        if self.dialect.frontmatter
            && restart > 0
            && self.child(0).is_some_and(|first| {
                first.kind() == SyntaxKind::Frontmatter
                    && first.flags().contains(NodeFlags::MISSING_CLOSE)
            })
        {
            restart = 0;
        }
        let mut resume = Resume {
            position: self.block_start(restart).unwrap_or(0),
            ..Resume::default()
        };
        let mut keep = restart;
        if let Some(previous) = restart.checked_sub(1).and_then(|index| self.child(index))
            && previous.kind() == SyntaxKind::BlankLines
        {
            keep = restart - 1;
            resume.pending_blank = previous.elements().map(|child| child.owned()).collect();
            resume.pending_clean = self.is_block_clean(keep);
        }

        let mut probe = Probe {
            tree: self,
            old_end,
            new_end,
            cursor: restart,
            synced: None,
        };
        let (parsed, _) = parse_blocks(new_source, self.dialect, resume, Some(&mut probe), true);
        let resume_at = probe.synced.unwrap_or(count);
        let references_touched =
            parsed.iter().any(|block| block.refs.is_some()) || self.has_refs_in(keep..resume_at);
        self.assemble_splice(parsed, keep, resume_at, !references_touched)
    }

    fn is_block_clean(&self, index: usize) -> bool {
        index < self.top_level_count() && self.unclean_blocks.binary_search(&index).is_err()
    }

    fn has_refs_in(&self, range: Range<usize>) -> bool {
        if self.block_refs.is_empty() || range.is_empty() {
            return false;
        }
        let start = self
            .block_refs
            .partition_point(|(index, _)| *index < range.start);
        self.block_refs
            .get(start)
            .is_some_and(|(index, _)| *index < range.end)
    }

    /// Builds a tree from newly parsed top-level blocks.
    fn assemble(
        top: Vec<TopBlock>,
        dialect: DialectFlags,
        previous: Option<&Self>,
        block_cache: Arc<BlockCache>,
    ) -> Self {
        let mut block_refs = Vec::new();
        let mut unclean_blocks = Vec::new();
        for (index, block) in top.iter().enumerate() {
            if let Some(refs) = &block.refs {
                block_refs.push((index, Arc::clone(refs)));
            }
            if !block.clean {
                unclean_blocks.push(index);
            }
        }
        let blocks: SumTree<BlockMeta> = top.into_iter().map(BlockMeta::from).collect();
        let change = previous.map(|previous| BlockChange {
            old: 0..previous.top_level_count(),
            new: 0..blocks.summary().count as usize,
        });
        Self::finish(
            blocks,
            Arc::from(block_refs),
            Arc::from(unclean_blocks),
            dialect,
            previous,
            change,
            false,
            block_cache,
        )
    }

    /// Splices only the changed top-level range into the shared block index.
    fn assemble_splice(
        &self,
        parsed: Vec<TopBlock>,
        keep: usize,
        resume_at: usize,
        same_references: bool,
    ) -> Self {
        let new_len = parsed.len();
        let old_len = resume_at.saturating_sub(keep);
        let change = BlockChange {
            old: keep..resume_at,
            new: keep..keep + new_len,
        };
        let block_refs = splice_block_refs(&self.block_refs, &parsed, keep, resume_at, old_len);
        let unclean_blocks =
            splice_unclean_blocks(&self.unclean_blocks, &parsed, keep, resume_at, old_len);
        let mut blocks = self.blocks.clone();
        blocks.splice(
            BlockIndex(keep)..BlockIndex(resume_at),
            Bias::Right,
            parsed.into_iter().map(BlockMeta::from),
        );
        Self::finish(
            blocks,
            block_refs,
            unclean_blocks,
            self.dialect,
            Some(self),
            Some(change),
            same_references,
            Arc::clone(&self.block_cache),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn finish(
        blocks: SumTree<BlockMeta>,
        block_refs: Arc<[(usize, Arc<BlockReferences>)]>,
        unclean_blocks: Arc<[usize]>,
        dialect: DialectFlags,
        previous: Option<&Self>,
        change: Option<BlockChange>,
        same_references: bool,
        block_cache: Arc<BlockCache>,
    ) -> Self {
        let lineage = match (previous, change) {
            (Some(previous), Some(change)) => std::iter::once(LineageStep {
                from: previous.id,
                change,
            })
            .chain(previous.lineage.iter().cloned())
            .take(LINEAGE_DEPTH)
            .collect(),
            _ => Arc::default(),
        };
        let (references, reference_epoch) = match previous {
            Some(previous) if same_references => {
                (Arc::clone(&previous.references), previous.reference_epoch)
            }
            _ => {
                let merged =
                    ReferenceIndex::merge(block_refs.iter().map(|(_, refs)| refs.as_ref()));
                match previous {
                    Some(previous) if *previous.references == merged => {
                        (Arc::clone(&previous.references), previous.reference_epoch)
                    }
                    _ => (Arc::new(merged), fresh_epoch()),
                }
            }
        };
        Self {
            green: GreenNode::new_document(blocks.clone()),
            blocks,
            block_refs,
            unclean_blocks,
            references,
            reference_epoch,
            dialect,
            id: SyntaxId::fresh(),
            lineage,
            block_cache,
            inline_cache: previous
                .map_or_else(Arc::default, |previous| Arc::clone(&previous.inline_cache)),
            diagnostic_cache: previous.map_or_else(Arc::default, |previous| {
                Arc::clone(&previous.diagnostic_cache)
            }),
        }
    }

    /// Heap bytes retained by the green CST and its persistent root index.
    /// The source Rope, red views, and caches for expanded blocks, inline
    /// content and diagnostics are tracked separately from the stored tree.
    #[must_use]
    pub fn green_memory_bytes(&self) -> usize {
        self.green
            .retained_bytes(&mut std::collections::HashSet::new())
    }

    /// Approximate byte weight of the read-through block expansion cache.
    #[must_use]
    pub fn expanded_block_cache_bytes(&self) -> usize {
        self.block_cache.resident_bytes()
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
        RedNode::root_with_cache(
            Arc::clone(&self.green),
            Some(Arc::clone(&self.block_cache)),
            false,
        )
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
    /// the exact successful and failed reference lookups it performed. The
    /// cache is shared with trees derived by [`reparse`](Self::reparse), so an
    /// untouched paragraph survives unrelated definition edits. A node of
    /// another kind is returned unchanged.
    #[must_use]
    pub fn inline(&self, source: &(impl TextSource + ?Sized), content: &RedNode) -> RedNode {
        self.inline_with_snapshot(source, content).0
    }

    /// Resolves inline content and returns the exact reference values it used.
    /// DisplayMap retains that snapshot so unrelated definition edits do not
    /// invalidate the whole projection. Other callers normally use [`inline`](Self::inline).
    #[doc(hidden)]
    #[must_use]
    pub fn inline_with_snapshot(
        &self,
        source: &(impl TextSource + ?Sized),
        content: &RedNode,
    ) -> (RedNode, ReferenceSnapshot) {
        if content.kind() != SyntaxKind::InlineContent {
            return (content.clone(), ReferenceSnapshot::default());
        }
        let key = content.green();
        let (resolved, snapshot) =
            self.inline_cache
                .get(key, &self.references)
                .unwrap_or_else(|| {
                    let (resolved, snapshot) = parse_inline_snapshot(
                        source,
                        key,
                        content.range().start,
                        &self.references,
                        self.dialect,
                    );
                    self.inline_cache.insert(key, &resolved, snapshot.clone());
                    (resolved, snapshot)
                });
        (content.with_green(resolved), snapshot)
    }

    /// Returns the dialect the tree was parsed with.
    #[must_use]
    pub fn dialect(&self) -> DialectFlags {
        self.dialect
    }

    pub(crate) fn diagnostic_cache(&self) -> &DiagnosticCache {
        &self.diagnostic_cache
    }

    /// The document's first line ending, found through the persistent root
    /// summary without walking every block.
    pub(crate) fn first_line_ending(
        &self,
        source: &(impl TextSource + ?Sized),
    ) -> Option<&'static str> {
        let offset = BufferOffset::new(self.green.first_line_ending()? as usize);
        let ending = source.slice(offset..offset + 2);
        if ending.starts_with("\r\n") {
            Some("\r\n")
        } else if ending.starts_with('\r') {
            Some("\r")
        } else if ending.starts_with('\n') {
            Some("\n")
        } else {
            None
        }
    }

    /// The current inline-cache entry and conservative byte-weight totals.
    #[must_use]
    pub fn inline_cache_stats(&self) -> InlineCacheStats {
        self.inline_cache.stats()
    }

    /// Cache activity and conservative byte weight for structural/semantic
    /// diagnostics. Byte weights are not a substitute for process RSS.
    #[must_use]
    pub fn diagnostic_cache_stats(&self) -> DiagnosticCacheStats {
        self.diagnostic_cache.stats()
    }

    /// Returns the number of top-level blocks.
    #[must_use]
    pub fn top_level_count(&self) -> usize {
        self.blocks.summary().count as usize
    }

    /// Returns `true` when the top-level block at `index` ends with a lone
    /// `\r`. Its text is unchanged in `source`, which is read only at the
    /// byte before the block end, a character boundary because the last token
    /// is a one-byte line ending.
    fn ends_with_cr(&self, index: usize, source: &(impl TextSource + ?Sized)) -> bool {
        let Some(token) = self.child(index).and_then(|node| node.last_token()) else {
            return false;
        };
        let end = self
            .top_level_range(index)
            .map_or(0, |range| range.end.get());
        token.kind == TokenKind::LineEnding
            && token.len == 1
            && end > 0
            && source
                .chunk_at(BufferOffset::new(end - 1))
                .starts_with('\r')
    }

    fn blocks_item(&self, index: usize) -> Option<&BlockMeta> {
        let mut cursor = self.blocks.cursor();
        cursor.seek(&BlockIndex(index), Bias::Right);
        cursor.item()
    }

    fn block_start(&self, index: usize) -> Option<usize> {
        if index >= self.top_level_count() {
            return None;
        }
        let mut cursor = self.blocks.cursor();
        cursor.seek(&BlockIndex(index), Bias::Right);
        cursor.item()?;
        Some(cursor.start().text_len as usize)
    }

    fn index_at(&self, offset: usize) -> Option<usize> {
        let mut cursor = self.blocks.cursor();
        cursor.seek(&BlockOffset(offset), Bias::Right);
        cursor.item()?;
        Some(cursor.start().count as usize)
    }

    /// Returns the green node of the top-level block at `index`.
    #[must_use]
    pub fn top_level_green(&self, index: usize) -> Option<&Arc<GreenNode>> {
        self.blocks_item(index)?.child.as_node()
    }

    fn child(&self, index: usize) -> Option<&Arc<GreenNode>> {
        self.top_level_green(index)
    }

    /// Identifies this tree for [`changed_blocks_since`](Self::changed_blocks_since).
    #[must_use]
    pub fn id(&self) -> SyntaxId {
        self.id
    }

    /// The top-level blocks that differ between the tree `older` identifies
    /// and this one, composed from the reparses in between; `None` when
    /// `older` is not among this tree's recent ancestors. Blocks outside the
    /// returned ranges are the same green nodes. O(depth), independent of the
    /// document size.
    #[must_use]
    pub fn changed_blocks_since(&self, older: SyntaxId) -> Option<BlockChange> {
        if self.id == older {
            return Some(BlockChange {
                old: 0..0,
                new: 0..0,
            });
        }
        let mut composed: Option<BlockChange> = None;
        for step in self.lineage.iter() {
            let change = match &composed {
                Some(later) => step.change.then(later),
                None => step.change.clone(),
            };
            if step.from == older {
                return Some(change);
            }
            composed = Some(change);
        }
        None
    }

    /// Returns the byte range of the top-level block at `index`.
    #[must_use]
    pub fn top_level_range(&self, index: usize) -> Option<Range<BufferOffset>> {
        let mut cursor = self.blocks.cursor();
        cursor.seek(&BlockIndex(index), Bias::Right);
        let len = cursor.item()?.child.text_len() as usize;
        let start = cursor.start().text_len as usize;
        Some(BufferOffset::new(start)..BufferOffset::new(start + len))
    }

    /// Returns the index of the top-level block containing `offset`; the end
    /// of the document belongs to the last block.
    #[must_use]
    pub fn top_level_index_at(&self, offset: BufferOffset) -> Option<usize> {
        if self.top_level_count() == 0 || offset.get() > self.green.text_len() as usize {
            return None;
        }
        if offset.get() == self.green.text_len() as usize {
            return self.top_level_count().checked_sub(1);
        }
        self.index_at(offset.get())
    }

    /// The syntax kind at `index`, without constructing a red node.
    #[must_use]
    pub fn top_level_kind(&self, index: usize) -> Option<SyntaxKind> {
        self.child(index).map(|node| node.kind())
    }

    /// Whether the block's first line started with only the document open.
    pub(crate) fn top_level_clean(&self, index: usize) -> Option<bool> {
        (index < self.top_level_count()).then(|| self.is_block_clean(index))
    }

    /// Returns the red node of the top-level block at `index`.
    #[must_use]
    pub fn top_level_block(&self, index: usize) -> Option<RedNode> {
        let mut cursor = self.blocks.cursor();
        cursor.seek(&BlockIndex(index), Bias::Right);
        let green = Arc::clone(cursor.item()?.child.as_node()?);
        let root = RedNode::root_with_cache(
            Arc::clone(&self.green),
            Some(Arc::clone(&self.block_cache)),
            true,
        );
        Some(root.child_node(
            green,
            BufferOffset::new(cursor.start().text_len as usize),
            index,
            None,
        ))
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
    tree: &'a SyntaxTree,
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
            .tree
            .block_start(self.cursor)
            .is_some_and(|start| start < old_position)
        {
            self.cursor += 1;
        }
        let aligned = self.tree.block_start(self.cursor) == Some(old_position);
        let clean = self.tree.is_block_clean(self.cursor);
        // Offset 0 is special (byte order mark, frontmatter) on both sides.
        if aligned && clean && position > 0 && old_position > 0 && (!pending_blank || !line_blank) {
            self.synced = Some(self.cursor);
            return true;
        }
        false
    }
}

fn splice_block_refs(
    existing: &Arc<[(usize, Arc<BlockReferences>)]>,
    parsed: &[TopBlock],
    keep: usize,
    resume_at: usize,
    old_len: usize,
) -> Arc<[(usize, Arc<BlockReferences>)]> {
    let has_new = parsed.iter().any(|block| block.refs.is_some());
    if existing.is_empty() && !has_new {
        return Arc::clone(existing);
    }
    let new_len = parsed.len();
    let mut out = Vec::with_capacity(existing.len() + usize::from(has_new));
    for (index, refs) in existing.iter() {
        if *index < keep {
            out.push((*index, Arc::clone(refs)));
        }
    }
    for (offset, block) in parsed.iter().enumerate() {
        if let Some(refs) = &block.refs {
            out.push((keep + offset, Arc::clone(refs)));
        }
    }
    for (index, refs) in existing.iter() {
        if *index >= resume_at {
            out.push((*index - old_len + new_len, Arc::clone(refs)));
        }
    }
    Arc::from(out)
}

fn splice_unclean_blocks(
    existing: &Arc<[usize]>,
    parsed: &[TopBlock],
    keep: usize,
    resume_at: usize,
    old_len: usize,
) -> Arc<[usize]> {
    let has_new = parsed.iter().any(|block| !block.clean);
    if existing.is_empty() && !has_new {
        return Arc::clone(existing);
    }
    let new_len = parsed.len();
    let mut out = Vec::with_capacity(existing.len() + usize::from(has_new));
    for &index in existing.iter() {
        if index < keep {
            out.push(index);
        }
    }
    for (offset, block) in parsed.iter().enumerate() {
        if !block.clean {
            out.push(keep + offset);
        }
    }
    for &index in existing.iter() {
        if index >= resume_at {
            out.push(index - old_len + new_len);
        }
    }
    Arc::from(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> String {
        let block = concat!(
            "> ## 中文🙂 [label][ref]\r\n",
            ">\r\n",
            "> | Title | Value |\r\n",
            "> | --- | ---: |\r\n",
            "> | **payload** | `bar` |\r\n\r\n",
        );
        let mut source = block.repeat(140);
        source.push_str("~~~\r\n");
        source.push_str(&"x".repeat(512 * 1024));
        source.push_str("\r\n~~~\r\n\r\n[ref]: example.md\r\n");
        source
    }

    fn ordinary(source: &str) -> SyntaxTree {
        let dialect = DialectFlags::pica();
        let (blocks, _) = parse_blocks(source, dialect, Resume::default(), None, false);
        SyntaxTree::assemble(blocks, dialect, None, Arc::default())
    }

    #[test]
    fn block_expansion_preserves_structure_references_and_incremental_splices() {
        let mut source = fixture();
        let tree = SyntaxTree::parse(source.as_str(), DialectFlags::pica());
        let eager = ordinary(&source);
        let stored = tree.top_level_green(0).unwrap();
        assert!(stored.expand_block(None, false).is_some());
        assert_eq!(tree.green(), eager.green());
        assert_eq!(tree.references(), eager.references());
        assert_eq!(
            crate::diagnostics(&tree, source.as_str()),
            crate::diagnostics(&eager, source.as_str())
        );
        let layout = |tree: &SyntaxTree| {
            tree.top_level_block(0)
                .unwrap()
                .descendant_tokens()
                .into_iter()
                .map(|token| (token.green(), token.range()))
                .collect::<Vec<_>>()
        };
        assert_eq!(layout(&tree), layout(&eager));
        assert_eq!(tree.first_line_ending(source.as_str()), Some("\r\n"));

        let offset = source.find("payload").unwrap();
        source.insert(offset, '新');
        let edited = tree.reparse(
            source.as_str(),
            InputEdit {
                start: BufferOffset::new(offset),
                old_end: BufferOffset::new(offset),
                new_end: BufferOffset::new(offset + '新'.len_utf8()),
            },
        );
        assert_eq!(edited.green(), ordinary(&source).green());
        assert!(Arc::ptr_eq(
            tree.top_level_green(20).unwrap(),
            edited.top_level_green(20).unwrap()
        ));
    }

    #[test]
    fn streaming_reads_leave_the_expansion_cache_cold_and_visible_reads_are_bounded() {
        let source = fixture();
        let tree = SyntaxTree::parse(source.as_str(), DialectFlags::pica());
        for block in tree.root().child_nodes() {
            drop(block.child_nodes().next());
        }
        assert_eq!(tree.expanded_block_cache_bytes(), 0);

        let first = tree
            .top_level_block(0)
            .unwrap()
            .child_nodes()
            .next()
            .unwrap();
        for index in 1..tree.top_level_count() {
            let block = tree.top_level_block(index).unwrap();
            drop(block.child_nodes().next());
        }
        assert!((1..=2 * 1024 * 1024).contains(&tree.expanded_block_cache_bytes()));
        let revisited = tree
            .top_level_block(0)
            .unwrap()
            .child_nodes()
            .next()
            .unwrap();
        assert_eq!(first, revisited);
    }
}
