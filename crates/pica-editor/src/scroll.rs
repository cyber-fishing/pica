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

/// The visual geometry and inverse mapping of a vertical scrollbar thumb.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollbarMetrics {
    /// Thumb distance from the top of the track.
    pub thumb_offset: Pixels,
    /// Thumb length, proportional to the visible fraction of the document.
    pub thumb_height: Pixels,
    track_height: Pixels,
    max_scroll: Pixels,
}

impl ScrollbarMetrics {
    /// Maps a thumb position back to a clamped visual scroll position.
    #[must_use]
    pub fn scroll_top_at(self, thumb_offset: Pixels) -> Pixels {
        let travel = (self.track_height - self.thumb_height).get();
        if travel <= 0.0 {
            return Pixels::ZERO;
        }
        let offset = thumb_offset.get();
        let offset = if offset.is_finite() {
            offset.clamp(0.0, travel)
        } else {
            0.0
        };
        Pixels::new(offset / travel * self.max_scroll.get())
    }
}

/// Resolves a scrollbar for a visual viewport, or `None` when everything fits.
/// The thumb never becomes smaller than `min_thumb_height`, but it always fits
/// inside the track.
#[must_use]
pub fn scrollbar_metrics(
    scroll_top: Pixels,
    content_height: Pixels,
    viewport: Pixels,
    track_height: Pixels,
    min_thumb_height: Pixels,
) -> Option<ScrollbarMetrics> {
    let values = [
        content_height.get(),
        viewport.get(),
        track_height.get(),
        min_thumb_height.get(),
    ];
    if values.into_iter().any(|value| !value.is_finite()) {
        return None;
    }
    let content = content_height.get().max(0.0);
    let viewport = viewport.get().max(0.0);
    let track = track_height.get().max(0.0);
    let max_scroll = content - viewport;
    if max_scroll <= 0.0 || track <= 0.0 {
        return None;
    }
    let minimum = min_thumb_height.get().clamp(0.0, track);
    let thumb = (track * viewport / content).clamp(minimum, track);
    let top = scroll_top.get();
    let top = if top.is_finite() {
        top.clamp(0.0, max_scroll)
    } else {
        0.0
    };
    let thumb_offset = (track - thumb) * top / max_scroll;
    Some(ScrollbarMetrics {
        thumb_offset: Pixels::new(thumb_offset),
        thumb_height: Pixels::new(thumb),
        track_height: Pixels::new(track),
        max_scroll: Pixels::new(max_scroll),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metrics(top: f32, content: f32, viewport: f32, track: f32) -> Option<ScrollbarMetrics> {
        scrollbar_metrics(
            Pixels::new(top),
            Pixels::new(content),
            Pixels::new(viewport),
            Pixels::new(track),
            Pixels::new(24.0),
        )
    }

    #[test]
    fn thumb_size_and_position_follow_the_visual_viewport() {
        let top = metrics(0.0, 1_000.0, 250.0, 400.0).expect("scrollable");
        assert_eq!(top.thumb_height.get(), 100.0);
        assert_eq!(top.thumb_offset.get(), 0.0);
        let middle = metrics(375.0, 1_000.0, 250.0, 400.0).expect("scrollable");
        assert_eq!(middle.thumb_offset.get(), 150.0);
        assert_eq!(middle.scroll_top_at(middle.thumb_offset).get(), 375.0);
        let bottom = metrics(750.0, 1_000.0, 250.0, 400.0).expect("scrollable");
        assert_eq!(bottom.thumb_offset.get(), 300.0);
    }

    #[test]
    fn minimum_thumb_still_reaches_both_ends() {
        let top = metrics(0.0, 10_000.0, 100.0, 400.0).expect("scrollable");
        assert_eq!(top.thumb_height.get(), 24.0);
        let bottom = metrics(9_900.0, 10_000.0, 100.0, 400.0).expect("scrollable");
        assert_eq!(bottom.thumb_offset.get(), 376.0);
        assert_eq!(bottom.scroll_top_at(Pixels::new(-10.0)).get(), 0.0);
        assert_eq!(bottom.scroll_top_at(Pixels::new(1_000.0)).get(), 9_900.0);
    }

    #[test]
    fn a_document_that_fits_has_no_scrollbar() {
        assert!(metrics(0.0, 0.0, 500.0, 400.0).is_none());
        assert!(metrics(0.0, 400.0, 500.0, 400.0).is_none());
        assert!(metrics(0.0, 500.0, 500.0, 400.0).is_none());
        assert!(metrics(0.0, 1_000.0, 500.0, 0.0).is_none());
    }

    #[test]
    fn invalid_geometry_cannot_escape_the_scrollable_range() {
        assert!(metrics(0.0, f32::NAN, 500.0, 400.0).is_none());
        assert!(metrics(0.0, 1_000.0, f32::INFINITY, 400.0).is_none());
        let top = metrics(f32::NAN, 1_000.0, 250.0, 400.0).expect("scrollable");
        assert_eq!(top.thumb_offset.get(), 0.0);
        assert_eq!(top.scroll_top_at(Pixels::new(f32::NAN)).get(), 0.0);
    }
}
