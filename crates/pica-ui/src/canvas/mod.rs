//! The direct-painted editor canvas (docs §8): one custom element paints the
//! visible blocks of a document without a Taffy child per block.

mod build;
mod cache;
mod decor;
mod element;
mod frame;
mod geometry;
mod hit_test;
mod layout;
mod lines;
mod paint;
mod style;
mod textmap;

pub use cache::{BlockLayoutCache, CacheStats, LayoutKey};
pub use element::EditorCanvasElement;
pub use frame::{Frame, VisibleBlock};
pub use geometry::Rect;
pub use layout::BlockLayout;
pub use style::Mode;
pub use textmap::{BlockOffset, ShapedIndex};

pub(crate) use build::{BuildContext, layout_block};
pub(crate) use element::{PlacedBlock, PreparedFrame};
pub(crate) use frame::{clamp_anchor, compute, scroll_by};
pub(crate) use hit_test::{
    caret_rect, line_of_caret, offset_at, offset_on_line, pick_span, snap_to_grapheme, visual_lines,
};
pub(crate) use layout::MathDep;
pub(crate) use textmap::LeafText;
