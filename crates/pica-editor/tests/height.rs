//! `HeightSumTree` and `HeightEstimator` against a plain `Vec` model.

// Tests assert with unwrap and expect on purpose; a failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_buffer::BufferOffset;
use pica_editor::{
    BlockHeight, HEIGHT_RESOLUTION, HeightError, HeightEstimator, HeightState, HeightSumTree,
    MAX_TOTAL_HEIGHT, Pixels,
};
use proptest::prelude::*;

fn block(len: u32, height: u32) -> BlockHeight {
    BlockHeight {
        len,
        height: Pixels::new(height as f32),
        state: HeightState::Estimated,
        width_epoch: 0,
    }
}

fn block_units(len: u32, units: u32) -> BlockHeight {
    BlockHeight {
        height: pixels_of_units(u64::from(units)),
        ..block(len, 0)
    }
}

fn units_of(height: Pixels) -> u64 {
    (f64::from(height.get()) / f64::from(HEIGHT_RESOLUTION)).round() as u64
}

fn pixels_of_units(units: u64) -> Pixels {
    Pixels::new((units as f64 * f64::from(HEIGHT_RESOLUTION)) as f32)
}

fn pixels_of_signed_units(units: i64) -> Pixels {
    Pixels::new((units as f64 * f64::from(HEIGHT_RESOLUTION)) as f32)
}

#[derive(Clone, Debug)]
enum Op {
    Splice(usize, usize, Vec<(u32, u32)>),
    Measure(usize, u32, u64),
}

fn op_strategy() -> impl Strategy<Value = Op> {
    prop_oneof![
        (
            0..40usize,
            0..40usize,
            prop::collection::vec((1..50u32, 256..51_200u32), 0..12)
        )
            .prop_map(|(a, b, blocks)| Op::Splice(a, b, blocks)),
        (0..40usize, 256..51_200u32, 0..4u64).prop_map(|(i, h, e)| Op::Measure(i, h, e)),
    ]
}

fn check(tree: &HeightSumTree, model: &[BlockHeight]) {
    assert_eq!(tree.block_count(), model.len());
    let total_len: usize = model.iter().map(|b| b.len as usize).sum();
    let total_height_units: u64 = model.iter().map(|b| units_of(b.height)).sum();
    assert_eq!(tree.total_len(), total_len);
    assert_eq!(tree.total_height(), pixels_of_units(total_height_units));
    assert_eq!(tree.iter().collect::<Vec<_>>(), model);

    let mut y_units = 0_u64;
    let mut offset = 0usize;
    for (index, entry) in model.iter().enumerate() {
        let y = pixels_of_units(y_units).get();
        assert_eq!(tree.get(index), Some(*entry));
        assert_eq!(tree.y_of_block(index).get(), y);
        assert_eq!(tree.offset_of_block(index), BufferOffset::new(offset));
        for probe in [
            y,
            y + entry.height.get() / 2.0,
            y + entry.height.get() - 0.5,
        ] {
            let found = tree.block_at_y(Pixels::new(probe)).unwrap();
            assert_eq!((found.0, found.1.get()), (index, y), "y {probe}");
        }
        for probe in [offset, offset + entry.len as usize - 1] {
            assert_eq!(tree.block_at_offset(BufferOffset::new(probe)), Some(index));
        }
        y_units += units_of(entry.height);
        offset += entry.len as usize;
    }
    let y = pixels_of_units(y_units).get();
    assert_eq!(tree.get(model.len()), None);
    assert_eq!(tree.y_of_block(model.len() + 3).get(), y);
    assert_eq!(
        tree.offset_of_block(model.len() + 3),
        BufferOffset::new(offset)
    );
    assert_eq!(tree.block_at_offset(BufferOffset::new(offset + 1)), None);
    match model.last() {
        None => {
            assert!(tree.block_at_y(Pixels::new(5.0)).is_none());
            assert!(tree.block_at_offset(BufferOffset::ZERO).is_none());
        }
        Some(last) => {
            let (index, top) = tree.block_at_y(Pixels::new(y + 1000.0)).unwrap();
            assert_eq!(index, model.len() - 1);
            assert_eq!(top, pixels_of_units(y_units - units_of(last.height)));
            assert_eq!(
                tree.block_at_offset(BufferOffset::new(offset)),
                Some(model.len() - 1)
            );
            let (first, top) = tree.block_at_y(Pixels::new(-10.0)).unwrap();
            assert_eq!((first, top.get()), (0, 0.0));
        }
    }
}

proptest! {
    #[test]
    fn matches_a_vec_model(
        initial in prop::collection::vec((1..50u32, 256..51_200u32), 0..30),
        ops in prop::collection::vec(op_strategy(), 0..40),
    ) {
        let mut model: Vec<BlockHeight> = initial.iter().map(|&(l, h)| block_units(l, h)).collect();
        let mut tree = HeightSumTree::from_blocks(model.clone());
        check(&tree, &model);
        for op in ops {
            match op {
                Op::Splice(a, b, blocks) => {
                    let new: Vec<BlockHeight> = blocks.iter().map(|&(l, h)| block_units(l, h)).collect();
                    let start = a.min(model.len());
                    let end = b.clamp(start, model.len());
                    model.splice(start..end, new.clone());
                    tree.splice(a..b, new);
                }
                Op::Measure(index, height, epoch) => {
                    let measured = pixels_of_units(u64::from(height));
                    let change = tree.set_measured(index, measured, epoch);
                    match model.get_mut(index) {
                        Some(entry) => {
                            let delta = i64::from(height) - units_of(entry.height) as i64;
                            entry.height = measured;
                            entry.state = HeightState::Measured;
                            entry.width_epoch = epoch;
                            prop_assert_eq!(change, Some(pixels_of_signed_units(delta)));
                        }
                        None => prop_assert_eq!(change, None),
                    }
                }
            }
            check(&tree, &model);
        }
    }
}

#[test]
fn fractional_heights_are_independent_of_tree_shape_and_insertion_order() {
    let blocks: Vec<BlockHeight> = (0..257_u32)
        .map(|index| block_units(index % 47 + 1, 256 + (index * 7_919 % 49_800)))
        .collect();
    let expected = HeightSumTree::from_blocks(blocks.clone());

    let mut reverse = HeightSumTree::new();
    for block in blocks.iter().rev() {
        reverse.splice(0..0, [*block]);
    }
    let mut chunked = HeightSumTree::new();
    for chunk in blocks.chunks(7) {
        let end = chunked.block_count();
        chunked.splice(end..end, chunk.iter().copied());
    }
    let mut regrouped = expected.clone();
    for start in (0..blocks.len()).step_by(5) {
        let end = (start + 5).min(blocks.len());
        let same: Vec<_> = regrouped.iter().skip(start).take(end - start).collect();
        regrouped.splice(start..end, same);
    }

    for tree in [reverse, chunked, regrouped] {
        check(&tree, &blocks);
        assert_eq!(tree.total_height(), expected.total_height());
        for y in [
            0.0,
            0.001,
            17.123,
            expected.total_height().get() / 3.0,
            expected.total_height().get(),
        ] {
            assert_eq!(
                tree.block_at_y(Pixels::new(y)),
                expected.block_at_y(Pixels::new(y))
            );
        }
    }
}

#[test]
fn invalid_heights_are_rejected_without_mutating_the_tree() {
    for value in [-0.001, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let invalid = BlockHeight {
            height: Pixels::new(value),
            ..block_units(4, 256)
        };
        assert_eq!(
            HeightSumTree::try_from_blocks([invalid]).unwrap_err(),
            HeightError::InvalidHeight
        );

        let mut tree = HeightSumTree::from_blocks([block_units(4, 257), block_units(8, 513)]);
        let before: Vec<_> = tree.iter().collect();
        assert_eq!(
            tree.try_splice(0..1, [invalid]),
            Err(HeightError::InvalidHeight)
        );
        assert_eq!(
            tree.try_set_measured(0, Pixels::new(value), 9),
            Err(HeightError::InvalidHeight)
        );
        assert_eq!(tree.iter().collect::<Vec<_>>(), before);
        check(&tree, &before);
    }

    let negative_zero = BlockHeight {
        height: Pixels::new(-0.0),
        ..block(4, 0)
    };
    assert_eq!(
        HeightSumTree::try_from_blocks([negative_zero])
            .unwrap()
            .total_height(),
        Pixels::ZERO
    );
}

#[test]
fn individual_and_total_overflow_are_atomic() {
    let maximum = BlockHeight {
        height: MAX_TOTAL_HEIGHT,
        ..block(4, 0)
    };
    let too_large = BlockHeight {
        height: Pixels::new(MAX_TOTAL_HEIGHT.get() * 2.0),
        ..block(4, 0)
    };
    assert_eq!(
        HeightSumTree::try_from_blocks([too_large]).unwrap_err(),
        HeightError::HeightOverflow
    );
    assert_eq!(
        HeightSumTree::try_from_blocks([maximum, maximum]).unwrap_err(),
        HeightError::HeightOverflow
    );

    let mut tree = HeightSumTree::from_blocks([maximum, block_units(8, 0)]);
    let before: Vec<_> = tree.iter().collect();
    assert_eq!(
        tree.try_splice(1..1, [block_units(4, 256)]),
        Err(HeightError::HeightOverflow)
    );
    assert_eq!(
        tree.try_set_measured(1, Pixels::new(1.0), 1),
        Err(HeightError::HeightOverflow)
    );
    assert_eq!(tree.iter().collect::<Vec<_>>(), before);
    assert_eq!(tree.total_height(), MAX_TOTAL_HEIGHT);

    tree.try_splice(0..1, [block_units(4, 0)]).unwrap();
    assert_eq!(
        tree.try_set_measured(1, MAX_TOTAL_HEIGHT, 1).unwrap(),
        Some(MAX_TOTAL_HEIGHT)
    );
    assert_eq!(tree.total_height(), MAX_TOTAL_HEIGHT);
}

#[test]
fn zero_quantized_and_extreme_heights_keep_deterministic_lookups() {
    let zeros =
        HeightSumTree::from_blocks([block_units(4, 0), block_units(7, 0), block_units(9, 0)]);
    assert_eq!(zeros.total_height(), Pixels::ZERO);
    assert_eq!(zeros.y_of_block(3), Pixels::ZERO);
    assert_eq!(zeros.block_at_y(Pixels::new(-1.0)), Some((0, Pixels::ZERO)));
    assert_eq!(zeros.block_at_y(Pixels::ZERO), Some((2, Pixels::ZERO)));

    let mixed =
        HeightSumTree::from_blocks([block_units(4, 0), block_units(7, 0), block_units(9, 1)]);
    assert_eq!(mixed.block_at_y(Pixels::ZERO), Some((2, Pixels::ZERO)));
    assert_eq!(
        mixed.block_at_y(Pixels::new(f32::INFINITY)),
        Some((2, Pixels::ZERO))
    );

    let below_half = BlockHeight {
        height: Pixels::new(HEIGHT_RESOLUTION * 0.49),
        ..block(4, 0)
    };
    let half = BlockHeight {
        height: Pixels::new(HEIGHT_RESOLUTION * 1.5),
        ..block(4, 0)
    };
    let quantized = HeightSumTree::from_blocks([below_half, half]);
    assert_eq!(quantized.get(0).unwrap().height, Pixels::ZERO);
    assert_eq!(quantized.get(1).unwrap().height, pixels_of_units(2));
}

#[test]
fn empty_tree_answers_safely() {
    let tree = HeightSumTree::new();
    assert_eq!(tree.block_count(), 0);
    assert_eq!(tree.total_height(), Pixels::ZERO);
    assert_eq!(tree.get(0), None);
    assert_eq!(tree.y_of_block(0), Pixels::ZERO);
    assert_eq!(tree.offset_of_block(0), BufferOffset::ZERO);
    assert!(tree.block_at_y(Pixels::ZERO).is_none());
    assert!(tree.block_at_offset(BufferOffset::ZERO).is_none());
}

#[test]
fn stale_marking_only_touches_other_epochs() {
    let mut tree = HeightSumTree::from_blocks([block(4, 10), block(4, 10), block(4, 10)]);
    tree.set_measured(0, Pixels::new(12.0), 7);
    tree.set_measured(1, Pixels::new(12.0), 6);
    tree.mark_stale_except(7);
    let states: Vec<HeightState> = tree.iter().map(|b| b.state).collect();
    assert_eq!(
        states,
        [
            HeightState::Measured,
            HeightState::Stale,
            HeightState::Estimated
        ]
    );
    assert_eq!(tree.get(1).unwrap().height, Pixels::new(12.0));
}

#[test]
fn stale_marking_leaves_estimated_entries_estimated() {
    let mut tree = HeightSumTree::from_blocks([block(4, 10), block(4, 10), block(4, 10)]);
    tree.set_measured(1, Pixels::new(12.0), 3);
    tree.set_measured(2, Pixels::new(12.0), 9);
    tree.mark_stale_except(9);
    let entries: Vec<(HeightState, u64)> = tree.iter().map(|b| (b.state, b.width_epoch)).collect();
    assert_eq!(
        entries,
        [
            (HeightState::Estimated, 0),
            (HeightState::Stale, 3),
            (HeightState::Measured, 9)
        ]
    );
}

#[test]
fn width_epochs_are_derived_without_destroying_old_measurements() {
    let mut tree = HeightSumTree::from_blocks([block(4, 10), block(4, 10), block(4, 10)]);
    tree.set_measured(0, Pixels::new(20.0), 1);
    tree.set_measured(1, Pixels::new(30.0), 2);
    tree.mark_stale_except(7);
    assert_eq!(tree.get(0).unwrap().state, HeightState::Stale);
    assert_eq!(tree.get(1).unwrap().state, HeightState::Stale);
    assert_eq!(tree.get(2).unwrap().state, HeightState::Estimated);
    assert_eq!(tree.total_height(), Pixels::new(60.0));

    // Remeasuring one leaf does not rebuild or change any other leaf.
    assert_eq!(
        tree.set_measured(1, Pixels::new(32.0), 7),
        Some(Pixels::new(2.0))
    );
    assert_eq!(tree.get(1).unwrap().state, HeightState::Measured);
    tree.mark_stale_except(1);
    assert_eq!(tree.get(0).unwrap().state, HeightState::Measured);
    assert_eq!(tree.get(1).unwrap().state, HeightState::Stale);
    assert_eq!(tree.get(0).unwrap().width_epoch, 1);
}

#[test]
fn explicit_stale_state_does_not_become_measured_on_epoch_reuse() {
    let mut tree = HeightSumTree::from_blocks([BlockHeight {
        state: HeightState::Stale,
        ..block(4, 10)
    }]);
    tree.mark_stale_except(0);
    assert_eq!(tree.get(0).unwrap().state, HeightState::Stale);
}

#[test]
fn set_measured_reports_the_signed_height_change() {
    let mut tree = HeightSumTree::from_blocks([block(4, 10)]);
    assert_eq!(
        tree.set_measured(0, Pixels::new(4.0), 1),
        Some(Pixels::new(-6.0))
    );
    assert_eq!(tree.set_measured(1, Pixels::new(4.0), 1), None);
}

#[test]
fn estimator_is_cheap_and_monotonic() {
    let estimator = HeightEstimator {
        line_height: Pixels::new(20.0),
        bytes_per_line: 10,
        block_spacing: Pixels::new(4.0),
    };
    assert_eq!(estimator.estimate(0, 0), Pixels::new(24.0));
    assert_eq!(estimator.estimate(10, 0), Pixels::new(24.0));
    assert_eq!(estimator.estimate(11, 0), Pixels::new(44.0));
    assert_eq!(estimator.estimate(5, 3), Pixels::new(64.0));
    let degenerate = HeightEstimator {
        bytes_per_line: 0,
        ..estimator
    };
    assert_eq!(degenerate.estimate(3, 0), Pixels::new(64.0));
}
