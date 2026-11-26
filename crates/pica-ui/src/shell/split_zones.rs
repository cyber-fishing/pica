//! Where a drag lands on an editor pane (no gpui windows, only geometry).
//!
//! The outer quarter of the pane on each side opens a new pane there, the
//! rest drops into the pane itself. Once the window holds as many panes as it
//! may, the edges fall back to the pane itself.

use gpui::{Bounds, Pixels, Point};

/// The share of a pane's width each edge zone covers.
pub(super) const EDGE_SHARE: f32 = 0.25;

/// The side of a pane a new pane is opened on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Side {
    Left,
    Right,
}

/// The part of a pane a drag is over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DropZone {
    /// A new pane on the left of this one.
    Left,
    /// This pane.
    Center,
    /// A new pane on the right of this one.
    Right,
}

impl DropZone {
    /// The side a new pane opens on, or `None` for the pane itself.
    pub(crate) fn side(self) -> Option<Side> {
        match self {
            Self::Left => Some(Side::Left),
            Self::Center => None,
            Self::Right => Some(Side::Right),
        }
    }

    /// The horizontal span the result occupies, as `(start, width)` fractions
    /// of the pane: half of it for a new pane, all of it for the pane itself.
    pub(crate) fn span(self) -> (f32, f32) {
        match self {
            Self::Left => (0.0, 0.5),
            Self::Center => (0.0, 1.0),
            Self::Right => (0.5, 0.5),
        }
    }
}

/// The zone of the pane at `bounds` that `point` is in. With `can_split`
/// false (the pane cap is reached) every point is the centre.
pub(crate) fn zone_at(bounds: Bounds<Pixels>, point: Point<Pixels>, can_split: bool) -> DropZone {
    let width = bounds.size.width.as_f32();
    if !can_split || width <= 0.0 {
        return DropZone::Center;
    }
    let share = (point.x - bounds.origin.x).as_f32() / width;
    if share < EDGE_SHARE {
        DropZone::Left
    } else if share > 1.0 - EDGE_SHARE {
        DropZone::Right
    } else {
        DropZone::Center
    }
}

/// The zone a dragged tab may take on the pane it is over, or `None` when the
/// drop would change nothing: onto the pane it already is in, or onto the edge
/// of its own pane when it is the only tab there (a new pane would just
/// replace the old one).
pub(crate) fn tab_zone(zone: DropZone, same_pane: bool, alone: bool) -> Option<DropZone> {
    let useless = same_pane && (zone == DropZone::Center || alone);
    (!useless).then_some(zone)
}

/// The panes beside `source` among `count`, nearest first: those on its right,
/// then those on its left.
pub(crate) fn beside_order(source: usize, count: usize) -> Vec<usize> {
    (source + 1..count)
        .chain((0..source.min(count)).rev())
        .collect()
}

#[cfg(test)]
mod tests {
    use gpui::{point, px, size};

    use super::*;

    fn pane() -> Bounds<Pixels> {
        Bounds::new(point(px(100.0), px(0.0)), size(px(400.0), px(300.0)))
    }

    fn zone(x: f32, can_split: bool) -> DropZone {
        zone_at(pane(), point(px(x), px(50.0)), can_split)
    }

    #[test]
    fn the_outer_quarters_are_edges() {
        assert_eq!(zone(101.0, true), DropZone::Left);
        assert_eq!(zone(199.0, true), DropZone::Left);
        assert_eq!(zone(300.0, true), DropZone::Center);
        assert_eq!(zone(401.0, true), DropZone::Right);
        assert_eq!(zone(499.0, true), DropZone::Right);
    }

    #[test]
    fn the_boundaries_belong_to_the_centre() {
        assert_eq!(zone(200.0, true), DropZone::Center);
        assert_eq!(zone(400.0, true), DropZone::Center);
    }

    #[test]
    fn at_the_cap_the_edges_fall_back_to_the_pane() {
        assert_eq!(zone(101.0, false), DropZone::Center);
        assert_eq!(zone(499.0, false), DropZone::Center);
    }

    #[test]
    fn a_collapsed_pane_is_the_centre() {
        let flat = Bounds::new(point(px(0.0), px(0.0)), size(px(0.0), px(10.0)));
        assert_eq!(
            zone_at(flat, point(px(0.0), px(1.0)), true),
            DropZone::Center
        );
    }

    #[test]
    fn the_highlight_covers_what_the_result_occupies() {
        assert_eq!(DropZone::Left.span(), (0.0, 0.5));
        assert_eq!(DropZone::Right.span(), (0.5, 0.5));
        assert_eq!(DropZone::Center.span(), (0.0, 1.0));
        assert_eq!(DropZone::Left.side(), Some(Side::Left));
        assert_eq!(DropZone::Center.side(), None);
    }

    #[test]
    fn a_tab_never_lands_where_it_already_is() {
        assert_eq!(tab_zone(DropZone::Center, true, false), None);
        assert_eq!(tab_zone(DropZone::Left, true, true), None);
        assert_eq!(tab_zone(DropZone::Left, true, false), Some(DropZone::Left));
        assert_eq!(
            tab_zone(DropZone::Center, false, true),
            Some(DropZone::Center)
        );
        assert_eq!(
            tab_zone(DropZone::Right, false, true),
            Some(DropZone::Right)
        );
    }

    #[test]
    fn neighbours_come_right_first_then_left() {
        assert_eq!(beside_order(0, 1), Vec::<usize>::new());
        assert_eq!(beside_order(0, 3), vec![1, 2]);
        assert_eq!(beside_order(1, 4), vec![2, 3, 0]);
        assert_eq!(beside_order(3, 4), vec![2, 1, 0]);
    }
}
