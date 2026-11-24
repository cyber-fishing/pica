//! Scroll anchoring (docs §8.3).
//!
//! A pane never stores a raw scroll position. It stores the first visible
//! block and where that block's top edge sits in the viewport, and derives the
//! scroll position from the block heights whenever it is needed. A height that
//! changes above the anchor block (an async image or diagram finishing layout,
//! a width change) therefore moves the scroll position by exactly the same
//! amount and the visible content does not jump.

use pica_buffer::BufferOffset;

use crate::height::HeightSumTree;
use crate::pixels::Pixels;

/// The first visible block and its position relative to the viewport top.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollAnchor {
    /// The start offset of the first visible block, in buffer coordinates so
    /// edits elsewhere map it like any other position.
    pub offset: BufferOffset,
    /// Where the top edge of that block sits relative to the viewport top;
    /// zero or negative while the block is partly scrolled off the top.
    pub viewport_offset_y: Pixels,
}

impl ScrollAnchor {
    /// The anchor of a viewport scrolled to the very top.
    #[must_use]
    pub const fn top() -> Self {
        Self {
            offset: BufferOffset::ZERO,
            viewport_offset_y: Pixels::ZERO,
        }
    }

    /// Returns the anchor describing a viewport whose top is at `scroll_top`.
    /// An empty document always gives [`ScrollAnchor::top`].
    #[must_use]
    pub fn from_scroll_top(heights: &HeightSumTree, scroll_top: Pixels) -> Self {
        let Some((index, top)) = heights.block_at_y(scroll_top) else {
            return Self::top();
        };
        Self {
            offset: heights.offset_of_block(index),
            viewport_offset_y: top - scroll_top,
        }
    }

    /// Returns the scroll position this anchor resolves to against the
    /// current `heights`.
    #[must_use]
    pub fn scroll_top(&self, heights: &HeightSumTree) -> Pixels {
        let Some(index) = heights.block_at_offset(self.offset) else {
            return Pixels::ZERO - self.viewport_offset_y;
        };
        heights.y_of_block(index) - self.viewport_offset_y
    }
}
