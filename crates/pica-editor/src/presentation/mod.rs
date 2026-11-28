//! Block presentation: what a canvas draws for one top-level block.
//!
//! [`present_block`] flattens a block into *leaves* (paragraphs, headings,
//! code blocks, ...), each with the stack of containers it sits in and its
//! display text split into styled [`Run`]s. It answers *what* to draw, never
//! how many pixels. The text visible in a leaf is its buffer text without
//! the folds of the [`DisplayMap`]; styles come from the resolved inline
//! tree. The cost is proportional to the size of the one block.

mod flatten;
mod link;
mod runs;
mod text;
mod types;
mod walk;

use pica_buffer::Rope;
use pica_markdown::SyntaxTree;

pub use types::{
    BlockPresentation, Container, Leaf, LeafKind, LinkTarget, ListMarker, Run, RunStyle, TokenClass,
};

use crate::DisplayMap;

/// Presents the top-level block with index `block` of `syntax`, whose text is
/// `text`, under the folds of `map`; `None` when `block` is out of range.
///
/// The leaves are contiguous and cover the block; the runs of every leaf tile
/// its text without the folds in it and without its last visible line ending. `map` should be built from the same `text`
/// and `syntax`; under [`ProjectionPolicy::RawSource`](crate::ProjectionPolicy)
/// it has no folds and every byte is visible.
#[must_use]
pub fn present_block(
    text: &Rope,
    syntax: &SyntaxTree,
    map: &DisplayMap,
    block: usize,
) -> Option<BlockPresentation> {
    let node = syntax.top_level_block(block)?;
    let range = node.range();
    let leaves = flatten::leaves(text, syntax, map, node);
    Some(BlockPresentation { range, leaves })
}

/// Like [`present_block`], but fills in the runs of only the leaves that
/// `select` picks.
///
/// `select` receives every leaf of the block with empty runs and returns the
/// ranges of leaf indices to style. The other leaves keep their range, content
/// range, kind and containers (so indices and extents are exactly those of
/// [`present_block`]) but have no runs, and the work of styling them, which
/// dominates for a huge list, is skipped. A leaf that is selected is identical
/// to the one [`present_block`] returns.
#[must_use]
pub fn present_block_selected(
    text: &Rope,
    syntax: &SyntaxTree,
    map: &DisplayMap,
    block: usize,
    select: &mut dyn FnMut(&[Leaf]) -> Vec<std::ops::Range<usize>>,
) -> Option<BlockPresentation> {
    let node = syntax.top_level_block(block)?;
    let range = node.range();
    let leaves = flatten::leaves_selected(text, syntax, map, node, select);
    Some(BlockPresentation { range, leaves })
}
