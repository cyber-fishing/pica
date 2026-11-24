//! A laid-out top-level block: shaped rows per leaf with the maps needed to
//! paint it, place a caret in it and hit-test it.
//!
//! Everything is block-local (x from the text column's left edge, y from the
//! block's top) and expressed in [`BlockOffset`]s, so a cached layout stays
//! valid when the block merely moves in the document.

use std::ops::Range;

use gpui::{Pixels, Point, WrappedLine, point, px};

use crate::canvas::decor::Decoration;
use crate::canvas::geometry::{self, Rect, RowShape};
use crate::canvas::style::Surface;
use crate::canvas::textmap::{BlockOffset, ShapedIndex, TextMap};
use pica_buffer::Bias;

/// One hard line of a leaf, shaped and wrapped.
pub struct Row {
    /// The shaped line.
    pub line: WrappedLine,
    /// The leaf's shaped range the row covers.
    pub range: Range<ShapedIndex>,
    /// Top edge relative to the leaf's text origin.
    pub top: f32,
    /// Height of the row (all its visual lines).
    pub height: f32,
    /// Height of one visual line.
    pub line_height: f32,
    /// Where each visual line starts.
    pub line_starts: Vec<ShapedIndex>,
    /// How far the caret moves vertically: negative in a row shorter than a
    /// line (a blank line in Live mode), which centres it.
    pub caret_dy: f32,
}

impl RowShape for Row {
    fn range(&self) -> Range<ShapedIndex> {
        self.range.clone()
    }

    fn line_starts(&self) -> &[ShapedIndex] {
        &self.line_starts
    }

    fn x_at(&self, index: ShapedIndex) -> f32 {
        let local = index.get().saturating_sub(self.range.start.get());
        f32::from(self.line.unwrapped_layout.x_for_index(local))
    }

    fn line_height(&self) -> f32 {
        self.line_height
    }
}

/// One leaf block, laid out.
pub struct LeafLayout {
    /// The block-relative buffer range the leaf covers (see `Leaf::range`).
    pub range: Range<BlockOffset>,
    /// Top of the leaf box.
    pub top: f32,
    /// Height of the leaf box, padding included.
    pub height: f32,
    /// Left edge of the leaf box (after the container indent).
    pub box_left: f32,
    /// Left edge of the text.
    pub text_left: f32,
    /// Top of the first row.
    pub text_top: f32,
    /// The surface behind the text.
    pub surface: Option<Surface>,
    /// Draw a horizontal rule (a thematic break with its text folded).
    pub rule: bool,
    /// Container decorations.
    pub decorations: Vec<Decoration>,
    /// The shaped rows in order.
    pub rows: Vec<Row>,
    /// The shaped-text map.
    pub map: TextMap,
    /// The width a selected line break is drawn with.
    pub newline_width: f32,
    /// `true` for the last leaf of the document, which has no line break
    /// after it to select.
    pub at_document_end: bool,
}

impl LeafLayout {
    /// Whether `offset` belongs to this leaf: leaves own their start but not
    /// their end, except the last leaf of a block (`is_last`), which also owns
    /// the block end.
    #[must_use]
    pub fn owns(&self, offset: BlockOffset, is_last: bool) -> bool {
        offset >= self.range.start
            && (offset < self.range.end || (is_last && offset == self.range.end))
    }

    /// The row a shaped position is drawn in: the last row starting at or
    /// before it.
    fn row_of(&self, index: ShapedIndex) -> Option<&Row> {
        let at = self
            .rows
            .partition_point(|row| row.range.start <= index)
            .saturating_sub(1);
        self.rows.get(at)
    }

    /// The caret rectangle at `offset`, block-local, `width` wide.
    #[must_use]
    pub fn caret_rect(&self, offset: BlockOffset, width: f32) -> Option<Rect> {
        let index = self.map.to_shaped(offset);
        let row = self.row_of(index)?;
        let (x, y) = geometry::caret_origin(row, index);
        Some(Rect {
            x: self.text_left + x,
            y: self.text_top + row.top + y + row.caret_dy,
            w: width,
            h: row.line_height,
        })
    }

    /// Where an empty leaf puts a caret: the start of its text area.
    #[must_use]
    pub fn empty_caret_rect(&self, width: f32, line_height: f32) -> Rect {
        Rect {
            x: self.text_left,
            y: self.text_top,
            w: width,
            h: line_height,
        }
    }

    /// The rectangles covering the part of `selection` inside this leaf.
    #[must_use]
    pub fn selection_rects(&self, selection: &Range<BlockOffset>) -> Vec<Rect> {
        if selection.end <= self.range.start || selection.start >= self.range.end {
            return Vec::new();
        }
        // The selection runs through the leaf's line break.
        let covers_end = selection.end >= self.range.end && !self.at_document_end;
        let from = self.map.to_shaped(selection.start.max(self.range.start));
        let to = self.map.to_shaped(selection.end.min(self.range.end));
        let mut rects = Vec::new();
        for (at, row) in self.rows.iter().enumerate() {
            let last_row = at + 1 == self.rows.len();
            let next_start = self.rows.get(at + 1).map(|next| next.range.start);
            if from > row.range.end || to < row.range.start {
                continue;
            }
            let hard_break = next_start.is_some_and(|next| next > row.range.end);
            let newline_selected = if last_row {
                covers_end
            } else {
                hard_break && to > row.range.end
            };
            let local = from..to;
            for rect in geometry::selection_rects(row, local, newline_selected, self.newline_width)
            {
                rects.push(rect.translated(self.text_left, self.text_top + row.top));
            }
        }
        rects
    }

    /// The shaped position nearest to the block-local point `(x, y)`.
    #[must_use]
    pub fn index_at(&self, x: f32, y: f32) -> ShapedIndex {
        let local_y = y - self.text_top;
        let spans = self.rows.iter().map(|row| (row.top, row.height));
        let Some(at) = crate::canvas::hit_test::pick_span(spans, local_y) else {
            return ShapedIndex::ZERO;
        };
        let Some(row) = self.rows.get(at) else {
            return ShapedIndex::ZERO;
        };
        let position: Point<Pixels> = point(px(x - self.text_left), px(local_y - row.top));
        let local = match row
            .line
            .closest_index_for_position(position, px(row.line_height))
        {
            Ok(index) | Err(index) => index,
        };
        let index = ShapedIndex::new(row.range.start.get() + local);
        index.min(row.range.end)
    }

    /// The buffer position of a shaped index, preferring the text before a
    /// fold at an index that sits on a seam.
    #[must_use]
    pub fn offset_of(&self, index: ShapedIndex) -> BlockOffset {
        self.map.to_block(index, Bias::Left)
    }
}

/// A laid-out top-level block.
pub struct BlockLayout {
    /// Total height, spacing below included.
    pub height: f32,
    /// The leaves in order.
    pub leaves: Vec<LeafLayout>,
    /// The block's extent, `0..len`.
    pub range: Range<BlockOffset>,
}

impl BlockLayout {
    /// The leaf that owns `offset`, falling back to the first or last leaf.
    #[must_use]
    pub fn leaf_for(&self, offset: BlockOffset) -> Option<&LeafLayout> {
        let last = self.leaves.len().checked_sub(1)?;
        self.leaves
            .iter()
            .enumerate()
            .find(|(at, leaf)| leaf.owns(offset, *at == last))
            .map(|(_, leaf)| leaf)
            .or_else(|| {
                self.leaves
                    .get(if offset < self.range.start { 0 } else { last })
            })
    }

    /// The leaf nearest to the block-local `y`.
    #[must_use]
    pub fn leaf_at_y(&self, y: f32) -> Option<&LeafLayout> {
        let spans = self.leaves.iter().map(|leaf| (leaf.top, leaf.height));
        crate::canvas::hit_test::pick_span(spans, y).and_then(|at| self.leaves.get(at))
    }
}
