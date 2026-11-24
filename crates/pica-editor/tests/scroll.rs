//! `ScrollAnchor` round trips and scroll-anchoring compensation.

// Tests assert with unwrap and expect on purpose; a failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_buffer::BufferOffset;
use pica_editor::{BlockHeight, HeightState, HeightSumTree, Pixels, ScrollAnchor};

fn tree(count: usize) -> HeightSumTree {
    HeightSumTree::from_blocks((0..count).map(|_| BlockHeight {
        len: 10,
        height: Pixels::new(30.0),
        state: HeightState::Estimated,
        width_epoch: 0,
    }))
}

#[test]
fn round_trips_through_scroll_top() {
    let heights = tree(20);
    for top in [0.0, 1.0, 29.5, 30.0, 95.25, 300.0, 569.0] {
        let anchor = ScrollAnchor::from_scroll_top(&heights, Pixels::new(top));
        assert!(anchor.viewport_offset_y <= Pixels::ZERO);
        assert!(
            (anchor.scroll_top(&heights).get() - top).abs() < 1e-3,
            "{top}"
        );
    }
    assert_eq!(
        ScrollAnchor::from_scroll_top(&heights, Pixels::new(95.0)).offset,
        BufferOffset::new(30)
    );
}

#[test]
fn empty_document_anchors_at_the_top() {
    let heights = HeightSumTree::new();
    let anchor = ScrollAnchor::from_scroll_top(&heights, Pixels::new(50.0));
    assert_eq!(anchor, ScrollAnchor::top());
    assert_eq!(anchor.scroll_top(&heights), Pixels::ZERO);
}

#[test]
fn heights_above_the_anchor_do_not_move_the_anchor_block() {
    let mut heights = tree(20);
    let anchor = ScrollAnchor::from_scroll_top(&heights, Pixels::new(310.0));
    let block = heights.block_at_offset(anchor.offset).unwrap();
    let on_screen = |heights: &HeightSumTree| {
        heights.y_of_block(block).get() - anchor.scroll_top(heights).get()
    };
    let before = on_screen(&heights);
    let top_before = anchor.scroll_top(&heights);

    heights.set_measured(2, Pixels::new(200.0), 1);
    heights.set_measured(5, Pixels::new(10.0), 1);
    assert_eq!(on_screen(&heights), before);
    assert_eq!(
        anchor.scroll_top(&heights).get(),
        top_before.get() + 170.0 - 20.0
    );

    heights.set_measured(block + 1, Pixels::new(500.0), 1);
    heights.set_measured(19, Pixels::new(1.0), 1);
    let top_after_above = anchor.scroll_top(&heights);
    assert_eq!(on_screen(&heights), before);
    assert_eq!(top_after_above.get(), top_before.get() + 150.0);
}
