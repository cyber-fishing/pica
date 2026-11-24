//! `HeightSumTree` and `HeightEstimator` against a plain `Vec` model.

// Tests assert with unwrap and expect on purpose; a failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_buffer::BufferOffset;
use pica_editor::{BlockHeight, HeightEstimator, HeightState, HeightSumTree, Pixels};
use proptest::prelude::*;

fn block(len: u32, height: u32) -> BlockHeight {
    BlockHeight {
        len,
        height: Pixels::new(height as f32),
        state: HeightState::Estimated,
        width_epoch: 0,
    }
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
            prop::collection::vec((1..50u32, 1..200u32), 0..12)
        )
            .prop_map(|(a, b, blocks)| Op::Splice(a, b, blocks)),
        (0..40usize, 1..200u32, 0..4u64).prop_map(|(i, h, e)| Op::Measure(i, h, e)),
    ]
}

fn check(tree: &HeightSumTree, model: &[BlockHeight]) {
    assert_eq!(tree.block_count(), model.len());
    let total_len: usize = model.iter().map(|b| b.len as usize).sum();
    let total_height: f32 = model.iter().map(|b| b.height.get()).sum();
    assert_eq!(tree.total_len(), total_len);
    assert_eq!(tree.total_height().get(), total_height);
    assert_eq!(tree.iter().collect::<Vec<_>>(), model);

    let mut y = 0.0_f32;
    let mut offset = 0usize;
    for (index, entry) in model.iter().enumerate() {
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
        y += entry.height.get();
        offset += entry.len as usize;
    }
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
            assert_eq!((index, top.get()), (model.len() - 1, y - last.height.get()));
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
        initial in prop::collection::vec((1..50u32, 1..200u32), 0..30),
        ops in prop::collection::vec(op_strategy(), 0..40),
    ) {
        let mut model: Vec<BlockHeight> = initial.iter().map(|&(l, h)| block(l, h)).collect();
        let mut tree = HeightSumTree::from_blocks(model.clone());
        check(&tree, &model);
        for op in ops {
            match op {
                Op::Splice(a, b, blocks) => {
                    let new: Vec<BlockHeight> = blocks.iter().map(|&(l, h)| block(l, h)).collect();
                    let start = a.min(model.len());
                    let end = b.clamp(start, model.len());
                    model.splice(start..end, new.clone());
                    tree.splice(a..b, new);
                }
                Op::Measure(index, height, epoch) => {
                    let change = tree.set_measured(index, Pixels::new(height as f32), epoch);
                    match model.get_mut(index) {
                        Some(entry) => {
                            let delta = height as f32 - entry.height.get();
                            entry.height = Pixels::new(height as f32);
                            entry.state = HeightState::Measured;
                            entry.width_epoch = epoch;
                            prop_assert_eq!(change, Some(Pixels::new(delta)));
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
