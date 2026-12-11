//! Helpers that keep every pane consistent with a changed document
//! (docs §3.1).

use std::ops::Range;
use std::sync::Arc;

use pica_buffer::{
    Bias, BufferOffset, EditSpan, Rope, SelectionSet, TextEdit, transform_offset,
    transform_offset_spans,
};
use pica_markdown::{GreenNode, SyntaxTree};

use crate::height::{BlockHeight, HeightEstimator, HeightState};
use crate::pane::PaneState;

/// How offsets of the old text map to the new text: through the exact edit
/// batch of a commit, or through the exact coordinate spans of an undo or redo.
#[derive(Clone, Copy)]
pub(crate) enum Mapping<'a> {
    /// The edits of a committed transaction.
    Edits(&'a [TextEdit]),
    /// The exact coordinate spans of an undo or redo.
    Spans(&'a [EditSpan]),
}

impl Mapping<'_> {
    fn offset(&self, offset: BufferOffset, bias: Bias) -> BufferOffset {
        match self {
            Self::Edits(edits) => transform_offset(offset, bias, edits),
            Self::Spans(spans) => transform_offset_spans(offset, bias, spans),
        }
    }

    pub(crate) fn selections(&self, selections: &SelectionSet) -> SelectionSet {
        match self {
            Self::Edits(edits) => selections.transform(edits),
            Self::Spans(spans) => selections.transform_spans(spans),
        }
    }

    /// Maps a pane's marked range and scroll anchor, and its selections unless
    /// `keep_selections` is set (the committing pane takes explicit ones).
    pub(crate) fn remap_pane(&self, pane: &mut PaneState, text: &Rope, keep_selections: bool) {
        pane.marked_range = pane.marked_range.take().map(|range| {
            // Text inserted exactly at either edge stays outside the
            // composition, so the range never grows from the outside.
            let start = self.offset(range.start, Bias::Right);
            let end = self.offset(range.end, Bias::Left).max(start);
            start..end
        });
        // Bias::Right keeps a block inserted exactly at the anchor from
        // becoming the first visible block and pushing the viewed content down.
        pane.scroll_anchor.offset = self.offset(pane.scroll_anchor.offset, Bias::Right);
        if !keep_selections {
            pane.selections = self.selections(&pane.selections).clip(text);
        }
    }
}

fn block_node(tree: &SyntaxTree, index: usize) -> Option<&Arc<GreenNode>> {
    tree.top_level_green(index)
}

fn same_block(old: &SyntaxTree, old_index: usize, new: &SyntaxTree, new_index: usize) -> bool {
    match (block_node(old, old_index), block_node(new, new_index)) {
        // Reparsing shares untouched blocks, so identity settles almost every
        // case at once; structural equality only runs for a block the parser
        // rebuilt, and fails fast on the cached length when it really differs.
        (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a == b,
        _ => false,
    }
}

/// Returns the top-level block index ranges that differ between `old` and
/// `new`: the blocks the reparse replaced, minus the structurally identical
/// green nodes at both ends of that span (a block the parser rebuilt equal).
/// The span comes from the tree lineage, so untouched blocks are never
/// visited and the cost is independent of the document size; trees without a
/// shared lineage are compared from both ends.
pub(crate) fn changed_blocks(old: &SyntaxTree, new: &SyntaxTree) -> (Range<usize>, Range<usize>) {
    let (old_count, new_count) = (old.top_level_count(), new.top_level_count());
    let (old_span, new_span) = new
        .changed_blocks_since(old.id())
        .map_or((0..old_count, 0..new_count), |change| {
            (change.old, change.new)
        });
    let shortest = old_span.len().min(new_span.len());
    let prefix = (0..shortest)
        .take_while(|&index| same_block(old, old_span.start + index, new, new_span.start + index))
        .count();
    let suffix = (0..shortest - prefix)
        .take_while(|&back| same_block(old, old_span.end - 1 - back, new, new_span.end - 1 - back))
        .count();
    (
        old_span.start + prefix..old_span.end - suffix,
        new_span.start + prefix..new_span.end - suffix,
    )
}

/// Estimates fresh heights for the top-level blocks in `blocks`.
pub(crate) fn estimate_blocks(
    text: &Rope,
    syntax: &SyntaxTree,
    estimator: HeightEstimator,
    blocks: Range<usize>,
) -> Vec<BlockHeight> {
    blocks
        .filter_map(|index| {
            let range = syntax.top_level_range(index)?;
            let len = u32::try_from(BufferOffset::range_len(&range)).unwrap_or(u32::MAX);
            let first_row = text.offset_to_point(range.start).row;
            let last_row = text.offset_to_point(range.end).row;
            Some(BlockHeight {
                len,
                height: estimator.estimate(len, last_row.saturating_sub(first_row)),
                state: HeightState::Estimated,
                width_epoch: 0,
            })
        })
        .collect()
}
