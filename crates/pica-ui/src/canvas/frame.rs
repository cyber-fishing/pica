//! Which blocks are visible, and where (docs §8.3). Pure arithmetic over the
//! pane's [`HeightSumTree`] and [`ScrollAnchor`]; no gpui.

use std::ops::Range;

use pica_editor::{HeightSumTree, Pixels, ScrollAnchor};

/// One top-level block inside the viewport.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VisibleBlock {
    /// The block's index.
    pub index: usize,
    /// The y of the block's top edge relative to the viewport top; negative
    /// while the block is partly scrolled off the top.
    pub top: f32,
    /// The height the tree currently holds for the block.
    pub height: f32,
}

/// The blocks to lay out and paint for one viewport.
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    /// The scroll position, clamped to the scrollable range.
    pub scroll_top: f32,
    /// The visible blocks in document order.
    pub blocks: Vec<VisibleBlock>,
}

/// The largest scroll position: the content height minus the viewport, never
/// negative.
#[must_use]
pub fn max_scroll(heights: &HeightSumTree, viewport: f32) -> f32 {
    (heights.total_height().get() - viewport).max(0.0)
}

/// Resolves `anchor` against `heights` into the visible blocks of a viewport
/// `viewport` pixels high.
///
/// The anchor stores the first visible block and its offset, so a height that
/// changes above it moves the derived scroll position by the same amount and
/// the first visible block stays where it was on screen. The scroll position
/// is clamped to `0..=max_scroll`.
#[must_use]
pub fn compute(heights: &HeightSumTree, anchor: ScrollAnchor, viewport: f32) -> Frame {
    let scroll_top = clamp_scroll(heights, anchor.scroll_top(heights).get(), viewport);
    let mut blocks = Vec::new();
    if let Some((first, first_top)) = heights.block_at_y(Pixels::new(scroll_top)) {
        let mut top = first_top.get() - scroll_top;
        for index in first..heights.block_count() {
            if top >= viewport {
                break;
            }
            let height = heights.get(index).map_or(0.0, |block| block.height.get());
            blocks.push(VisibleBlock { index, top, height });
            top += height;
        }
    }
    Frame { scroll_top, blocks }
}

/// Returns the anchor of a viewport scrolled by `delta` pixels (positive
/// scrolls the content up) from `anchor`, clamped to the content.
#[must_use]
pub fn scroll_by(
    heights: &HeightSumTree,
    anchor: ScrollAnchor,
    delta: f32,
    viewport: f32,
) -> ScrollAnchor {
    let current = anchor.scroll_top(heights).get();
    let mut target = current + delta;
    if target == current {
        // At large document coordinates a small reveal delta can be lost to
        // f32 rounding. Preserve its direction with one representable step.
        if delta > 0.0 {
            target = current.next_up();
        } else if delta < 0.0 {
            target = current.next_down();
        }
    }
    let clamped = clamp_scroll(heights, target, viewport);
    ScrollAnchor::from_scroll_top(heights, Pixels::new(clamped))
}

/// Returns `anchor` re-expressed so that its scroll position lies in the
/// scrollable range; unchanged when it already does.
#[must_use]
pub fn clamp_anchor(heights: &HeightSumTree, anchor: ScrollAnchor, viewport: f32) -> ScrollAnchor {
    let current = anchor.scroll_top(heights).get();
    let clamped = clamp_scroll(heights, current, viewport);
    if clamped == current {
        anchor
    } else {
        ScrollAnchor::from_scroll_top(heights, Pixels::new(clamped))
    }
}

/// The sorted items intersecting a vertical viewport. Items touching either
/// viewport edge are included, matching the canvas paint rules. Both searches
/// are logarithmic, so a huge code block does not make every paint scan all of
/// its rows.
pub(crate) fn visible_range<T>(
    items: &[T],
    viewport: Range<f32>,
    top: impl Fn(&T) -> f32,
    height: impl Fn(&T) -> f32,
) -> Range<usize> {
    let start = items.partition_point(|item| top(item) + height(item) < viewport.start);
    let end = items.partition_point(|item| top(item) <= viewport.end);
    start..end.max(start)
}

fn clamp_scroll(heights: &HeightSumTree, scroll_top: f32, viewport: f32) -> f32 {
    if scroll_top.is_nan() {
        return 0.0;
    }
    scroll_top.clamp(0.0, max_scroll(heights, viewport))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pica_editor::{BlockHeight, HeightState};

    fn tree(heights: &[f32]) -> HeightSumTree {
        HeightSumTree::from_blocks(heights.iter().map(|&height| BlockHeight {
            len: 10,
            height: Pixels::new(height),
            state: HeightState::Estimated,
            width_epoch: 0,
        }))
    }

    #[test]
    fn empty_document_has_no_blocks() {
        let frame = compute(&tree(&[]), ScrollAnchor::top(), 500.0);
        assert!(frame.blocks.is_empty());
        assert_eq!(frame.scroll_top, 0.0);
        assert_eq!(max_scroll(&tree(&[]), 500.0), 0.0);
    }

    #[test]
    fn visible_range_covers_the_viewport() {
        let heights = tree(&[100.0; 10]);
        let frame = compute(&heights, ScrollAnchor::top(), 250.0);
        let indices: Vec<usize> = frame.blocks.iter().map(|block| block.index).collect();
        assert_eq!(indices, vec![0, 1, 2]);
        assert_eq!(frame.blocks[2].top, 200.0);
    }

    #[test]
    fn one_huge_block_is_the_only_visible_block_at_any_scroll() {
        let heights = tree(&[100_000.0]);
        let anchor = scroll_by(&heights, ScrollAnchor::top(), 60_000.0, 800.0);
        let frame = compute(&heights, anchor, 800.0);
        assert_eq!(frame.blocks.len(), 1);
        assert_eq!(frame.blocks[0].top, -60_000.0);
        assert_eq!(frame.scroll_top, 60_000.0);
    }

    #[test]
    fn scrolling_past_the_end_clamps() {
        let heights = tree(&[100.0; 5]);
        let anchor = scroll_by(&heights, ScrollAnchor::top(), 1.0e9, 300.0);
        assert_eq!(anchor.scroll_top(&heights).get(), 200.0);
        let frame = compute(&heights, anchor, 300.0);
        assert_eq!(frame.blocks.last().map(|block| block.index), Some(4));
        let back = scroll_by(&heights, anchor, -1.0e9, 300.0);
        assert_eq!(back.scroll_top(&heights).get(), 0.0);
    }

    #[test]
    fn short_document_never_scrolls() {
        let heights = tree(&[40.0, 40.0]);
        let anchor = scroll_by(&heights, ScrollAnchor::top(), 500.0, 600.0);
        assert_eq!(compute(&heights, anchor, 600.0).scroll_top, 0.0);
    }

    #[test]
    fn nan_scroll_is_treated_as_the_top() {
        let heights = tree(&[100.0; 5]);
        let anchor = scroll_by(&heights, ScrollAnchor::top(), f32::NAN, 200.0);
        assert_eq!(anchor.scroll_top(&heights).get(), 0.0);
    }

    #[test]
    fn small_nonzero_deltas_progress_at_large_coordinates() {
        let heights = tree(&[100.0; 300]);
        let current = 17_714.908_f32;
        let delta = 0.000_366_210_94_f32;
        assert_eq!(current + delta, current);
        assert_eq!(current - delta, current);
        let anchor = ScrollAnchor::from_scroll_top(&heights, Pixels::new(current));
        assert!(
            scroll_by(&heights, anchor, delta, 576.0)
                .scroll_top(&heights)
                .get()
                > current
        );
        assert!(
            scroll_by(&heights, anchor, -delta, 576.0)
                .scroll_top(&heights)
                .get()
                < current
        );
    }

    #[test]
    fn anchor_keeps_the_first_block_still_when_heights_above_change() {
        let mut heights = tree(&[100.0; 20]);
        let anchor = scroll_by(&heights, ScrollAnchor::top(), 1_050.0, 400.0);
        let before = compute(&heights, anchor, 400.0);
        assert_eq!(before.blocks[0].index, 10);
        assert_eq!(before.blocks[0].top, -50.0);

        // A block above the anchor is measured 30px taller than its estimate.
        heights.set_measured(3, Pixels::new(130.0), 1);
        let after = compute(&heights, anchor, 400.0);
        assert_eq!(after.blocks[0].index, 10);
        assert_eq!(after.blocks[0].top, -50.0);
        assert_eq!(after.scroll_top, before.scroll_top + 30.0);

        // And 60px shorter.
        heights.set_measured(3, Pixels::new(70.0), 1);
        let shrunk = compute(&heights, anchor, 400.0);
        assert_eq!(shrunk.blocks[0].top, -50.0);
        assert_eq!(shrunk.scroll_top, before.scroll_top - 30.0);
    }

    #[test]
    fn block_internal_paint_uses_only_rows_intersecting_the_viewport() {
        let rows: Vec<(f32, f32)> = (0..10_000)
            .map(|index| (index as f32 * 20.0, 20.0))
            .collect();
        let visible = visible_range(&rows, 50_005.0..50_305.0, |row| row.0, |row| row.1);
        assert_eq!(visible, 2_500..2_516);
        assert!(visible.len() <= 18);
        assert!(
            rows[visible.clone()]
                .iter()
                .all(|&(top, height)| top + height >= 50_005.0 && top <= 50_305.0)
        );
        assert!(
            visible_range(&[], 0.0..100.0, |row: &(f32, f32)| row.0, |row| { row.1 }).is_empty()
        );
    }

    #[test]
    fn clamp_anchor_pulls_an_overscrolled_anchor_back() {
        let mut heights = tree(&[100.0; 5]);
        let anchor = scroll_by(&heights, ScrollAnchor::top(), 1.0e9, 300.0);
        // Blocks shrink: the old position is now past the end.
        for index in 0..5 {
            heights.set_measured(index, Pixels::new(60.0), 1);
        }
        let clamped = clamp_anchor(&heights, anchor, 300.0);
        assert_eq!(clamped.scroll_top(&heights).get(), 0.0);
        assert_eq!(clamp_anchor(&heights, clamped, 300.0), clamped);
    }
}
