//! Building a map from a syntax tree, from scratch or by splicing the blocks
//! an edit replaced into the previous map.
//!
//! A splice shares untouched blocks with the previous map. It computes edited
//! blocks again, refreshes blocks touched by old or new reveal ranges, and,
//! after a reference-index change, recomputes only blocks whose exact reference
//! snapshots no longer match. That exceptional dependency check is a block
//! scan; the ordinary edit path only seeks the affected ranges.

use std::collections::BTreeSet;
use std::ops::Range;
use std::sync::Arc;

use pica_buffer::sum_tree::SumTree;
use pica_buffer::{Bias, Rope};
use pica_markdown::{RedNode, SyntaxTree};

use super::block::{BlockEntry, BytesDim, IndexDim};
use super::candidates::BlockCache;
use super::reveal::RevealSet;
use super::{DisplayMap, rules};
use crate::ProjectionPolicy;

impl DisplayMap {
    /// Computes every block of `syntax`.
    pub(super) fn fresh(
        text: &Rope,
        syntax: &SyntaxTree,
        policy: ProjectionPolicy,
        reveal: RevealSet,
    ) -> Self {
        let tree = syntax
            .root()
            .child_nodes()
            .map(|block| project_block(text, syntax, &block, &reveal))
            .collect();
        Self {
            policy,
            buffer_len: text.len(),
            reference_epoch: syntax.reference_epoch(),
            syntax_id: Some(syntax.id()),
            reveal,
            tree,
        }
    }

    /// Derives the map of `syntax` from `self`, or `None` when `self` is not
    /// an ancestor map that can be reused. A changed reference epoch causes a
    /// snapshot scan, not a blanket rebuild: only blocks whose exact reference
    /// values changed lose their cached candidates.
    pub(super) fn spliced(
        &self,
        text: &Rope,
        syntax: &SyntaxTree,
        reveal: &RevealSet,
    ) -> Option<Self> {
        if !self.policy.is_rendered() {
            return None;
        }
        let references_changed = self.reference_epoch != syntax.reference_epoch();
        let change = syntax.changed_blocks_since(self.syntax_id?)?;
        let (old, new) = (change.old, change.new);
        let blocks = self.tree.summary().blocks;
        if old.end > blocks || blocks - old.len() + new.len() != syntax.top_level_count() {
            return None;
        }
        let replacements: Option<Vec<_>> = new
            .clone()
            .map(|index| computed_entry(text, syntax, index, reveal))
            .collect();

        let mut recompute = BTreeSet::new();
        if references_changed {
            for (index, entry) in self.tree.iter().enumerate() {
                if old.contains(&index) {
                    continue;
                }
                let valid = entry.cache.as_ref().is_some_and(|cache| {
                    cache
                        .references
                        .iter()
                        .all(|snapshot| snapshot.matches(syntax.references()))
                });
                if !valid {
                    recompute.insert(if index < old.start {
                        index
                    } else {
                        index - old.end + new.end
                    });
                }
            }
        }

        // Blocks the old reveal touched, in the indexes of the new tree.
        let mut stale = BTreeSet::new();
        for span in self.reveal.spans() {
            for index in touching(&self.tree, span) {
                if index < old.start {
                    stale.insert(index);
                } else if index >= old.end {
                    stale.insert(index - old.end + new.end);
                }
            }
        }
        let mut tree = self.tree.clone();
        tree.splice(
            IndexDim(old.start)..IndexDim(old.end),
            Bias::Right,
            replacements?,
        );
        for span in reveal.spans() {
            stale.extend(touching(&tree, span));
        }
        for &index in &recompute {
            if !new.contains(&index) {
                let replaced = computed_entry(text, syntax, index, reveal)?;
                tree.splice(
                    IndexDim(index)..IndexDim(index + 1),
                    Bias::Right,
                    [replaced],
                );
            }
        }
        for index in stale
            .into_iter()
            .filter(|index| !new.contains(index) && !recompute.contains(index))
        {
            refresh(&mut tree, index, reveal)?;
        }
        Some(Self {
            policy: self.policy,
            buffer_len: text.len(),
            reference_epoch: syntax.reference_epoch(),
            syntax_id: Some(syntax.id()),
            reveal: reveal.clone(),
            tree,
        })
    }

    /// How many of this map's blocks are the very blocks (same cached
    /// candidates) of `other`; a measure of how much a rebuild shared.
    #[must_use]
    pub fn shared_block_count(&self, other: &Self) -> usize {
        let theirs: std::collections::HashSet<_> = other
            .tree
            .iter()
            .filter_map(|entry| entry.cache.as_ref().map(Arc::as_ptr))
            .collect();
        self.tree
            .iter()
            .filter_map(|entry| entry.cache.as_ref().map(Arc::as_ptr))
            .filter(|ours| theirs.contains(ours))
            .count()
    }
}

/// Runs the rules on block `index` and applies `reveal`.
fn computed_entry(
    text: &Rope,
    syntax: &SyntaxTree,
    index: usize,
    reveal: &RevealSet,
) -> Option<BlockEntry> {
    Some(project_block(
        text,
        syntax,
        &syntax.top_level_block(index)?,
        reveal,
    ))
}

fn project_block(
    text: &Rope,
    syntax: &SyntaxTree,
    block: &RedNode,
    reveal: &RevealSet,
) -> BlockEntry {
    let range = block.range();
    let (candidates, references) = rules::block_candidates(text, syntax, block);
    let cache = Arc::new(BlockCache::new(candidates, references));
    revealed_entry(
        cache,
        range.start.get(),
        range.end.get() - range.start.get(),
        reveal,
    )
}

/// The entry of a block that starts at `start`, with the folds `reveal` leaves.
fn revealed_entry(
    cache: Arc<BlockCache>,
    start: usize,
    len: usize,
    reveal: &RevealSet,
) -> BlockEntry {
    let folds = if reveal.touches(start, start + len) {
        Arc::new(cache.folds_without_revealed(start, reveal))
    } else {
        Arc::clone(&cache.default_folds)
    };
    BlockEntry::new(len, folds, Some(cache))
}

/// The indexes of the blocks that a reveal `span` touches (both ends
/// inclusive, as [`RevealSet::touches`] defines it).
fn touching(tree: &SumTree<BlockEntry>, span: &Range<usize>) -> Range<usize> {
    let mut first = tree.cursor();
    first.seek(&BytesDim(span.start), Bias::Left);
    if first.item().is_none() {
        return 0..0;
    }
    let mut last = tree.cursor();
    last.seek(&BytesDim(span.end), Bias::Right);
    let end = if last.item().is_some() {
        last.start().blocks + 1
    } else {
        tree.summary().blocks
    };
    first.start().blocks..end
}

/// Recomputes the folds of block `index` under `reveal`; `None` when the block
/// has no cached candidates to recompute from.
fn refresh(tree: &mut SumTree<BlockEntry>, index: usize, reveal: &RevealSet) -> Option<()> {
    let replaced = {
        let mut cursor = tree.cursor();
        cursor.seek(&IndexDim(index), Bias::Right);
        let entry = cursor.item()?;
        let cache = Arc::clone(entry.cache.as_ref()?);
        let replaced = revealed_entry(cache, cursor.start().bytes, entry.len, reveal);
        if Arc::ptr_eq(&replaced.folds, &entry.folds) {
            return Some(());
        }
        replaced
    };
    tree.splice(
        IndexDim(index)..IndexDim(index + 1),
        Bias::Right,
        [replaced],
    );
    Some(())
}
