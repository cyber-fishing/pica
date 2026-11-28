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
    let groups = visible_groups(extents, view).collect();
    with_revealed(groups, starts, extents.len(), reveal)
}

/// The groups caret motion around `group` needs: it and its neighbours
/// (a step off its first or last line lands in one of them), plus the groups
/// of the revealed ranges.
#[must_use]
pub fn needed_around(
    group: usize,
    starts: &[BufferOffset],
    count: usize,
    reveal: &[Range<BufferOffset>],
) -> BTreeSet<usize> {
    let groups = (group.saturating_sub(1)..(group + 2).min(count)).collect();
    with_revealed(groups, starts, count, reveal)
}

fn with_revealed(
    mut groups: BTreeSet<usize>,
    starts: &[BufferOffset],
    count: usize,
    reveal: &[Range<BufferOffset>],
) -> BTreeSet<usize> {
    let (Some(first), Some(end)) = (starts.first(), count.checked_sub(1)) else {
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

/// What one layout of a block measured: the extent and start offset of every
/// group, and how many leaves the block had.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Measured {
    /// The extent of every group.
    pub extents: Vec<f32>,
    /// The buffer offset where every group starts.
    pub starts: Vec<BufferOffset>,
    /// The number of leaves.
    pub leaves: usize,
}

/// The extents of an edited block, taken over from what was measured before
/// the edit.
#[derive(Clone, Debug, PartialEq)]
pub struct Carried {
    /// The extent of every group of the edited block.
    pub extents: Vec<f32>,
    /// The groups before this one start where they did and keep their leaves.
    unchanged: usize,
    /// How far the leaves from the first changed group on moved.
    shift: isize,
}

impl Measured {
    /// Carries the extents over to a block with `starts` and `leaves` leaves,
    /// whose groups would be `estimate` without any memory. A group before
    /// the first one that starts elsewhere keeps its extent; later ones take
    /// the extent of the leaves they now hold, spread evenly over the groups
    /// those leaves had. An item inserted or removed therefore moves what
    /// follows by about its own height instead of resetting every group.
    #[must_use]
    pub fn carry(&self, starts: &[BufferOffset], leaves: usize, estimate: &[f32]) -> Carried {
        let unchanged = self
            .starts
            .iter()
            .zip(starts)
            .take_while(|(old, new)| old == new)
            .count();
        let shift = leaves as isize - self.leaves as isize;
        let extents = estimate
            .iter()
            .enumerate()
            .map(|(group, estimated)| {
                if group < unchanged
                    && let Some(known) = self.extents.get(group)
                {
                    return *known;
                }
                self.shifted_extent(group_leaves(group, leaves), shift, *estimated)
            })
            .collect();
        Carried {
            extents,
            unchanged,
            shift,
        }
    }

    /// The extent of the new leaves `new`, which held the old leaves `new -
    /// shift`; leaves that did not exist before count at `estimated / len`.
    fn shifted_extent(&self, new: Range<usize>, shift: isize, estimated: f32) -> f32 {
        let len = new.len();
        if len == 0 {
            return 0.0;
        }
        let from = (new.start as isize - shift).max(0) as usize;
        let to = ((new.end as isize - shift).max(0) as usize).min(self.leaves);
        let mut total = 0.0;
        let mut covered = 0;
        for group in from / GROUP_LEAVES..group_count(to) {
            let span = group_leaves(group, self.leaves);
            let overlap = span.start.max(from)..span.end.min(to);
            let Some(extent) = self.extents.get(group) else {
                continue;
            };
            covered += overlap.len();
            total += extent * overlap.len() as f32 / span.len().max(1) as f32;
        }
        total + estimated * (len - covered.min(len)) as f32 / len as f32
    }
}

impl Carried {
    /// The leaf of the edited block where the content of old group `group`
    /// begins.
    #[must_use]
    pub fn leaf_of(&self, group: usize) -> usize {
        let leaf = group * GROUP_LEAVES;
        if group < self.unchanged {
            leaf
        } else {
            (leaf as isize + self.shift).max(0) as usize
        }
    }
}

/// How far the content at the old block-local `view_top` moved: the new top
/// of the leaf that begins its group, `top_of` (`None` past the last leaf),
/// against that group's old top. `total` is the new height of all groups.
#[must_use]
pub fn drift(
    old: &Measured,
    carried: &Carried,
    view_top: f32,
    total: f32,
    top_of: impl Fn(usize) -> Option<f32>,
) -> f32 {
    let old_tops = tops(&old.extents);
    let count = old.extents.len();
    let group = old_tops
        .iter()
        .skip(1)
        .position(|bottom| *bottom > view_top)
        .unwrap_or(count);
    let now = if group < count {
        top_of(carried.leaf_of(group)).unwrap_or(total)
    } else {
        total
    };
    now - old_tops.get(group).copied().unwrap_or(0.0)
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

    fn measured(extents: &[f32], leaves: usize) -> Measured {
        Measured {
            extents: extents.to_vec(),
            starts: (0..extents.len()).map(|group| at(group * 1000)).collect(),
            leaves,
        }
    }

    #[test]
    fn extents_before_the_edit_are_kept_and_the_rest_follows_the_leaves() {
        let old = measured(&[100.0, 200.0, 300.0, 400.0], 4 * GROUP_LEAVES);
        // One leaf inserted into group 1: its start is unchanged, later ones
        // move by a byte or more.
        let starts = [at(0), at(1000), at(2010), at(3010), at(4010)];
        let estimate = [1.0; 5];
        let carried = old.carry(&starts, 4 * GROUP_LEAVES + 1, &estimate);
        let per_leaf = |extent: f32| extent / GROUP_LEAVES as f32;
        assert_eq!(&carried.extents[..2], &[100.0, 200.0]);
        // Group 2 now holds the last old leaf of group 1 and 63 of group 2.
        let expected = per_leaf(200.0) + 63.0 * per_leaf(300.0);
        assert!((carried.extents[2] - expected).abs() < 1e-3);
        // The inserted leaf adds about one leaf to the whole.
        let total: f32 = carried.extents.iter().sum();
        let before: f32 = old.extents.iter().sum();
        assert!((total - before - per_leaf(200.0)).abs() < 1e-2, "{total}");
        assert_eq!(carried.leaf_of(1), GROUP_LEAVES);
        assert_eq!(carried.leaf_of(2), 2 * GROUP_LEAVES + 1);
    }

    #[test]
    fn a_removed_leaf_pulls_the_following_groups_up() {
        let old = measured(&[100.0, 100.0, 100.0], 3 * GROUP_LEAVES);
        let starts = [at(0), at(990), at(1990)];
        let carried = old.carry(&starts, 3 * GROUP_LEAVES - 1, &[1.0; 3]);
        let total: f32 = carried.extents.iter().sum();
        assert!((total - (300.0 - 100.0 / GROUP_LEAVES as f32)).abs() < 1e-2);
        assert_eq!(carried.leaf_of(2), 2 * GROUP_LEAVES - 1);
    }

    #[test]
    fn drift_is_the_move_of_the_group_at_the_view_top() {
        let old = measured(&[100.0, 100.0, 100.0, 100.0], 4 * GROUP_LEAVES);
        let carried = old.carry(&old.starts, 4 * GROUP_LEAVES, &[1.0; 4]);
        let new_tops = [0.0, 130.0, 220.0, 360.0];
        let top_of = |leaf: usize| new_tops.get(leaf / GROUP_LEAVES).copied();
        // The view top (250) is inside group 2: groups 0 and 1 changed by
        // +30 and -10, so group 2 starts 20 lower.
        assert!((drift(&old, &carried, 250.0, 460.0, top_of) - 20.0).abs() < 1e-4);
        assert_eq!(drift(&old, &carried, 50.0, 460.0, top_of), 0.0);
        // Below the whole block: the total moved.
        assert!((drift(&old, &carried, 1000.0, 460.0, top_of) - 60.0).abs() < 1e-4);
    }

    #[test]
    fn group_of_clamps_before_the_first_group() {
        let starts = [at(10), at(20)];
        assert_eq!(group_of(&starts, at(0)), 0);
        assert_eq!(group_of(&starts, at(20)), 1);
        assert_eq!(group_of(&starts, at(99)), 1);
    }
}
