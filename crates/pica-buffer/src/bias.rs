//! Tie-breaking direction shared by seeking, clipping and offset transformation.

use serde::{Deserialize, Serialize};

/// Which side wins when a position is ambiguous.
///
/// - When clipping an offset that falls inside a character, `Left` moves it to
///   the start of that character and `Right` to its end.
/// - When transforming an offset through an insertion made exactly at that
///   offset, `Left` keeps it before the inserted text and `Right` moves it
///   after.
/// - When seeking a [`SumTree`](crate::sum_tree::SumTree), `Left` stops at the
///   first item that reaches the target and `Right` skips past items that end
///   exactly at it.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub enum Bias {
    /// Prefer the earlier position.
    #[default]
    Left,
    /// Prefer the later position.
    Right,
}

impl Bias {
    /// Returns the opposite bias.
    #[must_use]
    pub const fn invert(self) -> Self {
        match self {
            Self::Left => Self::Right,
            Self::Right => Self::Left,
        }
    }
}
