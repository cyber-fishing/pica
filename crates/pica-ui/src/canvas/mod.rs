//! The direct-painted editor canvas (docs §8): one custom element paints the
//! visible blocks of a document without a Taffy child per block.

mod build;
mod cache;
mod decor;
mod element;
mod frame;
mod frontmatter;
mod geometry;
mod grid;
mod grid_build;
mod grid_paint;
mod hit_test;
mod layout;
mod lazy;
mod lazy_heights;
mod lazy_plan;
#[cfg(test)]
mod lazy_tests;
mod lines;
mod paint;
mod shape;
mod style;
mod textmap;
mod tracking;
mod translate;
mod vertical;

pub use cache::{BlockLayoutCache, CacheStats, LayoutKey};
pub use element::{EditorCanvasElement, ScrollbarGeometry};
pub(crate) use element::{
    MIN_THUMB_HEIGHT, RIGHT_MARGIN, THUMB_WIDTH, TRACK_WIDTH, VERTICAL_MARGIN,
};
pub use frame::{Frame, VisibleBlock};
pub use geometry::Rect;
pub use grid::{Grid, GridCell, TableDep};
pub use layout::BlockLayout;
pub use lazy::LazyHeights;
pub use style::Mode;
pub use textmap::{BlockOffset, ShapedIndex};

pub(crate) use build::{BuildContext, layout_block};
pub(crate) use element::{DiagnosticUnderline, PlacedBlock, PreparedFrame};
pub(crate) use frame::{clamp_anchor, compute, scroll_by};
pub(crate) use frontmatter::row_height as frontmatter_row_height;
pub(crate) use hit_test::{
    caret_rect, line_of_caret, offset_at, offset_on_line, pick_span, snap_to_grapheme, visual_lines,
};
pub(crate) use layout::{MathDep, MediaDep, MermaidDep};
pub(crate) use lazy::{Focus, LazySource, Request, Viewing, layout_cached};
pub(crate) use textmap::LeafText;
pub(crate) use vertical::block_gap;
