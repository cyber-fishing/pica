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
