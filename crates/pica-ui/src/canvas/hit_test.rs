//! From points to buffer offsets and back.
//!
//! [`pick_span`] is the pure vertical search; [`offset_at`] combines a laid
//! out block with the rope to find the nearest grapheme boundary;
//! [`caret_rect`] goes the other way.

use pica_buffer::{BufferOffset, Rope};

use crate::canvas::geometry::Rect;
use crate::canvas::layout::BlockLayout;
use crate::canvas::textmap::BlockOffset;

/// The index of the span containing `y`, where spans are `(top, height)` in
/// ascending order: a `y` above the first picks it, one past the end the
/// last, and one in a gap the span above it. `None` for no spans.
#[must_use]
pub fn pick_span(spans: impl Iterator<Item = (f32, f32)>, y: f32) -> Option<usize> {
    let mut picked = None;
    for (index, (top, _height)) in spans.enumerate() {
        if picked.is_none() || top <= y {
            picked = Some(index);
        } else {
            break;
        }
    }
    picked
}

/// The buffer offset nearest to the block-local point `(x, y)` in a block laid
/// out at `origin`, snapped to a grapheme boundary of `text`.
#[must_use]
pub fn offset_at(
    layout: &BlockLayout,
    origin: BufferOffset,
    text: &Rope,
    x: f32,
    y: f32,
) -> BufferOffset {
    let Some(leaf) = layout.leaf_at_y(y) else {
        return origin;
    };
    let offset = leaf.offset_of(leaf.index_at(x, y)).absolute(origin);
    snap_to_grapheme(text, offset)
}

/// Moves `offset` to the nearest extended grapheme cluster boundary (the
/// earlier one on a tie), so a caret never lands inside a cluster.
#[must_use]
pub fn snap_to_grapheme(text: &Rope, offset: BufferOffset) -> BufferOffset {
    let offset = offset.min(text.end());
    if text.is_grapheme_boundary(offset) {
        return offset;
    }
    let before = text.prev_grapheme_boundary(offset);
    let after = text.next_grapheme_boundary(offset);
    if offset.bytes_since(before) <= after.bytes_since(offset) {
        before
    } else {
        after
    }
}

/// The caret rectangle for `offset` in a block laid out at `origin`,
/// block-local, `width` wide.
#[must_use]
pub fn caret_rect(
    layout: &BlockLayout,
    origin: BufferOffset,
    offset: BufferOffset,
    width: f32,
) -> Option<Rect> {
    let relative = BlockOffset::relative(origin, offset);
    layout.leaf_for(relative)?.caret_rect(relative, width)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pick_span_finds_the_containing_span() {
        let spans = [(0.0, 10.0), (10.0, 20.0), (30.0, 5.0)];
        assert_eq!(pick_span(spans.into_iter(), 5.0), Some(0));
        assert_eq!(pick_span(spans.into_iter(), 10.0), Some(1));
        assert_eq!(pick_span(spans.into_iter(), 29.9), Some(1));
        assert_eq!(pick_span(spans.into_iter(), 33.0), Some(2));
    }

    #[test]
    fn pick_span_clamps_to_both_ends() {
        let spans = [(0.0, 10.0), (10.0, 10.0)];
        assert_eq!(pick_span(spans.into_iter(), -50.0), Some(0));
        assert_eq!(pick_span(spans.into_iter(), 500.0), Some(1));
        assert_eq!(pick_span(std::iter::empty(), 1.0), None);
    }

    #[test]
    fn a_gap_belongs_to_the_span_above() {
        let spans = [(0.0, 10.0), (14.0, 10.0)];
        assert_eq!(pick_span(spans.into_iter(), 12.0), Some(0));
    }

    #[test]
    fn snapping_never_lands_inside_a_cluster() {
        let text = Rope::from("a👨\u{200d}👩\u{200d}👧b e\u{301}x");
        let family_end = 1 + "👨\u{200d}👩\u{200d}👧".len();
        for offset in 0..=text.len() {
            if !text.is_char_boundary(BufferOffset::new(offset)) {
                continue;
            }
            let snapped = snap_to_grapheme(&text, BufferOffset::new(offset));
            assert!(
                text.is_grapheme_boundary(snapped),
                "{offset} -> {snapped:?}"
            );
        }
        assert_eq!(snap_to_grapheme(&text, BufferOffset::new(5)).get(), 1);
        assert_eq!(
            snap_to_grapheme(&text, BufferOffset::new(family_end - 4)).get(),
            family_end
        );
        assert_eq!(snap_to_grapheme(&text, BufferOffset::new(9999)), text.end());
    }

    #[test]
    fn snapping_a_combining_mark() {
        let text = Rope::from("e\u{301}x");
        assert_eq!(snap_to_grapheme(&text, BufferOffset::new(1)).get(), 0);
        assert_eq!(snap_to_grapheme(&text, BufferOffset::new(3)).get(), 3);
    }

    #[test]
    fn snapping_crlf_stays_whole() {
        let text = Rope::from("a\r\nb");
        assert_eq!(snap_to_grapheme(&text, BufferOffset::new(2)).get(), 1);
    }
}
