//! `ScrollAnchor` round trips and scroll-anchoring compensation.

// Tests assert with unwrap and expect on purpose; a failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_buffer::BufferOffset;
use pica_editor::{
    BlockHeight, HEIGHT_RESOLUTION, HeightState, HeightSumTree, Pixels, ScrollAnchor,
};

fn pixels_of_units(units: u64) -> Pixels {
    Pixels::new((units as f64 * f64::from(HEIGHT_RESOLUTION)) as f32)
}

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

#[test]
fn repeated_fractional_measurements_follow_an_integer_prefix_model() {
    const ANCHOR_INDEX: usize = 64;
    const VIEWPORT_OFFSET_UNITS: u64 = 3_423;

    let mut model: Vec<u64> = (0..96_u64)
        .map(|index| 7_680 + (index * 257 % 2_000))
        .collect();
    let mut heights = HeightSumTree::from_blocks(model.iter().map(|&units| BlockHeight {
        len: 10,
        height: pixels_of_units(units),
        state: HeightState::Estimated,
        width_epoch: 0,
    }));
    let scroll_top = heights.y_of_block(ANCHOR_INDEX) + pixels_of_units(VIEWPORT_OFFSET_UNITS);
    let anchor = ScrollAnchor::from_scroll_top(&heights, scroll_top);
    assert_eq!(anchor.offset, BufferOffset::new(ANCHOR_INDEX * 10));
    assert_eq!(
        anchor.viewport_offset_y,
        Pixels::ZERO - pixels_of_units(VIEWPORT_OFFSET_UNITS)
    );

    for step in 0..1_024_u64 {
        let index = (step as usize * 37 + 11) % ANCHOR_INDEX;
        let delta = (step * 173 % 401) as i64 - 200;
        let measured = (model[index] as i64 + delta).max(1) as u64;
        let change = heights.set_measured(index, pixels_of_units(measured), step);
        assert_eq!(
            change,
            Some(pixels_of_units(measured) - pixels_of_units(model[index]))
        );
        model[index] = measured;

        if step % 7 == 0 {
            let below = ANCHOR_INDEX + 1 + (step as usize % (model.len() - ANCHOR_INDEX - 1));
            heights.set_measured(below, pixels_of_units(model[below] + 319), step);
            model[below] += 319;
        }

        let prefix_units: u64 = model[..ANCHOR_INDEX].iter().sum();
        let expected = pixels_of_units(prefix_units) + pixels_of_units(VIEWPORT_OFFSET_UNITS);
        assert_eq!(anchor.scroll_top(&heights), expected, "step {step}");
        assert_eq!(
            heights.y_of_block(ANCHOR_INDEX) - anchor.scroll_top(&heights),
            anchor.viewport_offset_y,
            "step {step}"
        );
    }
}
