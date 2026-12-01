//! Caret movement through folded text.

use pica_buffer::{BufferOffset, Rope};

use super::FoldSource;

/// The direction of a caret step.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Direction {
    /// Towards the start of the document.
    Left,
    /// Towards the end of the document.
    Right,
}

/// Returns the next caret position one grapheme cluster away from `offset`,
/// skipping hidden text.
///
/// A result that falls strictly inside a fold snaps to the fold's far edge in
/// the direction of travel, so the caret never rests inside hidden text.
/// `offset` is returned unchanged only at the document boundary: every step
/// moves strictly in the direction of travel, so repeated steps always reach
/// it.
#[must_use]
pub fn caret_step(
    text: &Rope,
    map: &impl FoldSource,
    offset: BufferOffset,
    direction: Direction,
) -> BufferOffset {
    match direction {
        Direction::Right => {
            let next = text.next_grapheme_boundary(offset);
            match map.fold_at(next) {
                Some(fold) if fold.range.start < next => fold.range.end,
                _ => next,
            }
        }
        Direction::Left => {
            let previous = text.prev_grapheme_boundary(offset);
            match map.fold_at(previous) {
                Some(fold) if fold.range.start < previous => fold.range.start,
                _ => previous,
            }
        }
    }
}
