//! The arithmetic of windowed block layout: groups of leaves, their extents
//! and which of them a view needs. Pure, so it is tested without a window.
//!
//! A huge top-level block (a 50 000-item list) is cut into *groups* of
//! [`GROUP_LEAVES`] consecutive leaves. A group is the stable unit shared by
//! the layout, its remembered heights and the scroll compensation; only the
//! groups a view needs are shaped, the rest keep an estimated or previously
//! measured extent.

use std::collections::BTreeSet;
use std::ops::Range;

use pica_buffer::BufferOffset;

/// Leaves per group.
pub const GROUP_LEAVES: usize = 64;
/// Groups shaped beyond the visible ones on each side, so a scroll step does
/// not lay out again at once.
pub const OVERSCAN_GROUPS: usize = 1;

/// The number of groups `leaves` leaves form.
#[must_use]
pub fn group_count(leaves: usize) -> usize {
    leaves.div_ceil(GROUP_LEAVES)
}

/// The leaf indices of `group` among `leaves` leaves.
#[must_use]
pub fn group_leaves(group: usize, leaves: usize) -> Range<usize> {
    let start = (group * GROUP_LEAVES).min(leaves);
    start..(start + GROUP_LEAVES).min(leaves)
}

/// The top edge of every group, and the total height after the last one.
#[must_use]
pub fn tops(extents: &[f32]) -> Vec<f32> {
    let mut tops = Vec::with_capacity(extents.len() + 1);
    let mut y = 0.0;
    tops.push(y);
    for extent in extents {
        y += extent;
        tops.push(y);
    }
    tops
}

/// The groups that intersect the block-local `view`, widened by
/// [`OVERSCAN_GROUPS`] on both sides.
#[must_use]
pub fn visible_groups(extents: &[f32], view: &Range<f32>) -> Range<usize> {
    let tops = tops(extents);
    let count = extents.len();
    // The first group whose bottom edge is below the view's top.
    let first = tops
        .iter()
        .skip(1)
        .position(|bottom| *bottom > view.start)
        .unwrap_or(count);
    // One past the last group whose top edge is above the view's bottom.
    let end = tops
        .iter()
        .take(count)
        .rposition(|top| *top < view.end)
        .map_or(first, |last| last + 1)
        .max(first);
    first.saturating_sub(OVERSCAN_GROUPS)..(end + OVERSCAN_GROUPS).min(count)
}

/// The group that owns buffer position `at`, given the start offset of every
/// group.
#[must_use]
pub fn group_of(starts: &[BufferOffset], at: BufferOffset) -> usize {
    starts
        .partition_point(|start| *start <= at)
        .saturating_sub(1)
}

/// The groups a layout must have shaped: those the view needs plus the ones
/// holding an end of a revealed range (a selection or the IME composition),
/// whose caret and rectangles must be exact.
#[must_use]
pub fn needed(
    extents: &[f32],
    starts: &[BufferOffset],
    view: &Range<f32>,
    reveal: &[Range<BufferOffset>],
) -> BTreeSet<usize> {
    let mut groups: BTreeSet<usize> = visible_groups(extents, view).collect();
    let (Some(first), Some(end)) = (starts.first(), extents.len().checked_sub(1)) else {
        return groups;
    };
    for range in reveal {
        for at in [range.start, range.end] {
            if at >= *first {
                groups.insert(group_of(starts, at).min(end));
            }
        }
    }
    groups
}

/// How far content below the groups above `view_top` moved when the extents
/// changed from `old` to `new`: the sum of the changes of the groups that lay
/// entirely above the view top.
#[must_use]
pub fn drift(old: &[f32], new: &[f32], view_top: f32) -> f32 {
    let mut bottom = 0.0;
    let mut moved = 0.0;
    for (before, after) in old.iter().zip(new) {
        bottom += before;
        if bottom > view_top {
            break;
        }
        moved += after - before;
    }
    moved
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(offset: usize) -> BufferOffset {
        BufferOffset::new(offset)
    }

    #[test]
    fn groups_tile_the_leaves() {
        assert_eq!(group_count(0), 0);
        assert_eq!(group_count(64), 1);
        assert_eq!(group_count(65), 2);
        assert_eq!(group_leaves(0, 65), 0..64);
        assert_eq!(group_leaves(1, 65), 64..65);
        assert_eq!(group_leaves(2, 65), 65..65);
    }

    #[test]
    fn the_view_picks_its_groups_with_overscan() {
        let extents = vec![100.0; 10];
        // Inside group 5 only: groups 4..=6.
        assert_eq!(visible_groups(&extents, &(520.0..580.0)), 4..7);
        // Spanning groups 5 and 6.
        assert_eq!(visible_groups(&extents, &(580.0..620.0)), 4..8);
        // A view that starts above the block (the block is partly below it).
        assert_eq!(visible_groups(&extents, &(-300.0..150.0)), 0..3);
        // Clamped at both ends.
        assert_eq!(visible_groups(&extents, &(900.0..2000.0)), 8..10);
        // An edge exactly on a group boundary belongs to the group below it.
        assert_eq!(visible_groups(&extents, &(500.0..500.0)), 4..6);
    }

    #[test]
    fn a_revealed_range_adds_the_groups_of_both_ends() {
        let extents = vec![100.0; 10];
        let starts: Vec<_> = (0..10).map(|group| at(group * 1000)).collect();
        let reveal = [at(9_500)..at(9_800), at(1_200)..at(1_200)];
        let groups = needed(&extents, &starts, &(0.0..50.0), &reveal);
        assert_eq!(groups.into_iter().collect::<Vec<_>>(), vec![0, 1, 9]);
    }

    #[test]
    fn drift_counts_only_groups_wholly_above_the_view_top() {
        let old = vec![100.0, 100.0, 100.0, 100.0];
        let new = vec![130.0, 90.0, 140.0, 100.0];
        // The view top (250) is inside group 2: only groups 0 and 1 count.
        assert!((drift(&old, &new, 250.0) - 20.0).abs() < 1e-4);
        // Above every group's bottom: nothing is wholly above.
        assert_eq!(drift(&old, &new, 50.0), 0.0);
        // Below the whole block: everything counts.
        assert!((drift(&old, &new, 1000.0) - 60.0).abs() < 1e-4);
    }

    #[test]
    fn group_of_clamps_before_the_first_group() {
        let starts = [at(10), at(20)];
        assert_eq!(group_of(&starts, at(0)), 0);
        assert_eq!(group_of(&starts, at(20)), 1);
        assert_eq!(group_of(&starts, at(99)), 1);
    }
}
