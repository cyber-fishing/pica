//! Helpers that keep every pane consistent with a changed document
//! (docs §3.1).

use std::ops::Range;
use std::sync::Arc;

use pica_buffer::{
    Bias, BufferOffset, BulkPositions, EditSpan, Rope, SelectionSet, TextEdit, transform_offset,
    transform_offset_spans,
};
use pica_markdown::{GreenNode, SyntaxTree};

use crate::pane::PaneState;

/// How offsets of the old text map to the new text: through the exact edit
/// batch of a commit, or through the exact coordinate spans of an undo or redo.
#[derive(Clone, Copy)]
pub(crate) enum Mapping<'a> {
    /// The edits of a committed transaction.
    Edits(&'a [TextEdit]),
    /// The exact coordinate spans of an undo or redo.
    Spans(&'a [EditSpan]),
    /// Logical boundaries inside coalesced replacement writes.
    Bulk(&'a BulkPositions),
}

impl Mapping<'_> {
    fn offset(&self, offset: BufferOffset, bias: Bias) -> BufferOffset {
        match self {
            Self::Edits(edits) => transform_offset(offset, bias, edits),
            Self::Spans(spans) => transform_offset_spans(offset, bias, spans),
            Self::Bulk(positions) => positions.transform(offset, bias),
        }
    }

    pub(crate) fn selections(&self, selections: &SelectionSet) -> SelectionSet {
        match self {
            Self::Edits(edits) => selections.transform(edits),
            Self::Spans(spans) => selections.transform_spans(spans),
            Self::Bulk(positions) => selections.transform_bulk(positions),
        }
    }

    /// Maps a pane's marked range, and its selections unless `keep_selections`
    /// is set (the committing pane takes explicit ones).
    pub(crate) fn remap_pane(&self, pane: &mut PaneState, text: &Rope, keep_selections: bool) {
        pane.marked_range = pane.marked_range.take().map(|range| {
            // Text inserted exactly at either edge stays outside the
            // composition, so the range never grows from the outside.
            let start = self.offset(range.start, Bias::Right);
            let end = self.offset(range.end, Bias::Left).max(start);
            start..end
        });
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
