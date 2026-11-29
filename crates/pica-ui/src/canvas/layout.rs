//! A laid-out top-level block: shaped rows per leaf with the maps needed to
//! paint it, place a caret in it and hit-test it.
//!
//! Everything is block-local (x from the text column's left edge, y from the
//! block's top) and expressed in [`BlockOffset`]s, so a cached layout stays
//! valid when the block merely moves in the document.

use std::ops::Range;
use std::sync::Arc;

use gpui::{Pixels, Point, WrappedLine, point, px};

use crate::canvas::decor::Decoration;
use crate::canvas::geometry::{self, Rect, RowShape};
use crate::canvas::grid::{Grid, TableDep};
use crate::canvas::style::Surface;
use crate::canvas::textmap::{BlockOffset, ShapedIndex, TextMap};
use crate::highlight::CodeKey;
use crate::math::inline::Placeholder;
use crate::math::{MathImage, MathKey};
use crate::media::{MediaImage, MediaKey};
use crate::mermaid::{MermaidImage, MermaidKey};
use pica_buffer::{Bias, BufferOffset};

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

/// A typeset formula placed in a leaf, in block-local coordinates.
pub struct MathBox {
    /// The image to paint.
    pub image: Arc<MathImage>,
    /// Left edge.
    pub x: f32,
    /// Top edge.
    pub y: f32,
    /// Painted width.
    pub w: f32,
    /// Painted height.
    pub h: f32,
}

/// A decoded local Markdown image placed in a leaf, in block-local coordinates.
pub struct MediaBox {
    /// The image to paint.
    pub image: Arc<MediaImage>,
    /// Left edge.
    pub x: f32,
    /// Top edge.
    pub y: f32,
    /// Painted width.
    pub w: f32,
    /// Painted height.
    pub h: f32,
}

/// An audio or video player island placed in a leaf, in block-local
/// coordinates. What it shows (state, position, frame) is read from the
/// player store at prepaint, so layout never depends on playback progress.
pub struct PlayerBox {
    /// The embedded file.
    pub key: MediaKey,
    /// Audio or video.
    pub kind: pica_media::MediaKind,
    /// Left edge.
    pub x: f32,
    /// Top edge.
    pub y: f32,
    /// Width.
    pub w: f32,
    /// Height.
    pub h: f32,
}

/// A statically rendered Mermaid diagram placed in a leaf.
pub struct MermaidBox {
    /// The image to paint.
    pub image: Arc<MermaidImage>,
    /// Left edge.
    pub x: f32,
    /// Top edge.
    pub y: f32,
    /// Painted width.
    pub w: f32,
    /// Painted height.
    pub h: f32,
}

/// What a block's layout assumed about one formula; when it no longer holds
/// the layout is stale.
pub struct MathDep {
    /// The part of the block whose being touched by a selection reveals the
    /// formula's source.
    pub range: Range<BlockOffset>,
    /// Whether the layout showed the source because of a selection.
    pub revealed: bool,
    /// The formula.
    pub key: MathKey,
    /// Whether the layout is waiting for the render of `key`.
    pub pending: bool,
}

/// A code-body scope request this layout was waiting for.
pub struct HighlightDep {
    /// Content-and-language cache key.
    pub key: CodeKey,
}

/// What a block's layout assumed about one local image.
pub struct MediaDep {
    /// The image's Markdown range relative to the top-level block.
    pub range: Range<BlockOffset>,
    /// Whether the layout showed its source because of a selection.
    pub revealed: bool,
    /// The local image key.
    pub key: MediaKey,
    /// Whether the layout is waiting for this load.
    pub pending: bool,
}

/// What a block's layout assumed about one Mermaid diagram.
pub struct MermaidDep {
    /// The fence range whose selection reveals the source.
    pub range: Range<BlockOffset>,
    /// Whether this layout showed the source.
    pub revealed: bool,
    /// Source, theme-epoch and scale key.
    pub key: MermaidKey,
    /// Whether this layout is waiting for the render.
    pub pending: bool,
}

/// The reserved geometry and bounded model of a metadata card.
#[derive(Clone, Debug)]
pub struct FrontmatterDep {
    /// The structured fields and publication state.
    pub summary: pica_editor::FrontmatterSummary,
    /// Height of one row, shared with the overlay.
    pub row_height: f32,
    /// Width of the whole atomic surface, used for selections.
    pub width: f32,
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
    /// The typeset formulas painted over this leaf.
    pub math: Vec<MathBox>,
    /// The local Markdown images painted in this leaf.
    pub media: Vec<MediaBox>,
    /// The audio and video players placed in this leaf.
    pub players: Vec<PlayerBox>,
    /// The static Mermaid diagram painted in this leaf.
    pub mermaid: Vec<MermaidBox>,
    /// The grid of a table shown rendered; the leaf has no rows then.
    pub grid: Option<Grid>,
    /// What a table's layout assumed about the selection.
    pub table: Option<TableDep>,
    /// A valid frontmatter block presented as a bounded metadata card. Its
    /// source remains mapped as one atomic object while the island paints the
    /// structured fields above this reserved surface.
    pub frontmatter: Option<FrontmatterDep>,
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
        if let Some(frontmatter) = &self.frontmatter {
            return Some(Rect {
                x: self.text_left,
                y: self.text_top,
                w: width,
                h: frontmatter.row_height,
            });
        }
        if let Some(grid) = &self.grid {
            return grid.caret_rect(offset, width);
        }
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
        if let Some(frontmatter) = &self.frontmatter {
            return vec![Rect {
                x: self.box_left,
                y: self.top,
                w: frontmatter.width,
                h: self.height,
            }];
        }
        if let Some(grid) = &self.grid {
            return grid.selection_rects(selection);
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

    /// The images of the inline formulas in `placeholders`, each centred on
    /// the room reserved for it and sitting on the text baseline.
    #[must_use]
    pub fn place_inline(&self, placeholders: &[Placeholder]) -> Vec<MathBox> {
        let mut boxes = Vec::with_capacity(placeholders.len());
        for placeholder in placeholders {
            let Some(row) = self.row_of(placeholder.range.start) else {
                continue;
            };
            let (x, line_top) = geometry::caret_origin(row, placeholder.range.start);
            let reserved = (row.x_at(placeholder.range.end.min(row.range.end))
                - row.x_at(placeholder.range.start))
            .max(0.0);
            let layout = &row.line.unwrapped_layout;
            let (ascent, descent) = (f32::from(layout.ascent), f32::from(layout.descent));
            let padding = (row.line_height - ascent - descent) / 2.0;
            let image = &placeholder.image;
            boxes.push(MathBox {
                image: Arc::clone(image),
                x: self.text_left + x + (reserved - image.width) / 2.0,
                y: self.text_top + row.top + line_top + padding + ascent - image.baseline,
                w: image.width,
                h: image.height,
            });
        }
        boxes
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

    /// The buffer position nearest to the block-local point `(x, y)`: in the
    /// text row nearest to it, or in the nearest cell of a rendered table.
    #[must_use]
    pub fn offset_at(&self, x: f32, y: f32) -> BlockOffset {
        if self.frontmatter.is_some() {
            return self.range.start;
        }
        if let Some(grid) = &self.grid {
            return grid.offset_at(x, y);
        }
        let y = match (self.rows.first(), self.rows.last()) {
            (Some(first), Some(last)) => {
                // A point in the padding or the gap below still picks its
                // nearest line.
                let top = self.text_top + first.top;
                let bottom = self.text_top + last.top + last.height;
                y.clamp(top, (bottom - 0.5).max(top))
            }
            _ => y,
        };
        self.offset_of(self.index_at(x, y))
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
    /// The formulas the layout depends on.
    pub math: Vec<MathDep>,
    /// The local Markdown images the layout depends on.
    pub media: Vec<MediaDep>,
    /// The Mermaid diagrams the layout depends on.
    pub mermaid: Vec<MermaidDep>,
    /// A pending Tree-sitter scope request, if this is a supported code block.
    pub highlight: Option<HighlightDep>,
    /// Only the leaves of some groups are shaped (a huge block laid out by
    /// window); the others are placeholders. Not a whole layout.
    pub windowed: bool,
}

impl BlockLayout {
    /// Whether the layout still matches what it was made for: the same
    /// formulas, local images and tables are revealed by `reveal` (the
    /// selections), and async formula images use the current display scale. `origin`
    /// is where the block starts.
    #[must_use]
    pub fn is_current(
        &self,
        origin: BufferOffset,
        reveal: &[Range<BufferOffset>],
        scale_bits: u32,
    ) -> bool {
        let formulas = self.math.iter().all(|dep| {
            let range = dep.range.start.absolute(origin)..dep.range.end.absolute(origin);
            dep.key.scale_bits == scale_bits
                && crate::math::source::touched(reveal, &range) == dep.revealed
        });
        let media = self.media.iter().all(|dep| {
            let range = dep.range.start.absolute(origin)..dep.range.end.absolute(origin);
            crate::math::source::touched(reveal, &range) == dep.revealed
        });
        let mermaid = self.mermaid.iter().all(|dep| {
            let range = dep.range.start.absolute(origin)..dep.range.end.absolute(origin);
            dep.key.scale_bits == scale_bits
                && crate::math::source::touched(reveal, &range) == dep.revealed
        });
        formulas
            && media
            && mermaid
            && self
                .leaves
                .iter()
                .filter_map(|leaf| leaf.table.as_ref())
                .all(|dep| {
                    let range = dep.range.start.absolute(origin)..dep.range.end.absolute(origin);
                    crate::table::reveal::is_revealed(reveal, &range) == dep.revealed
                })
    }

    /// Whether the layout is waiting for the render of `key`.
    #[must_use]
    pub fn waits_on(&self, key: &MathKey) -> bool {
        self.math.iter().any(|dep| dep.pending && dep.key == *key)
    }

    /// Whether the layout is waiting for the local image load of `key`.
    #[must_use]
    pub fn waits_on_media(&self, key: &MediaKey) -> bool {
        self.media.iter().any(|dep| dep.pending && dep.key == *key)
    }

    /// Whether the layout is waiting for the Mermaid render of `key`.
    #[must_use]
    pub fn waits_on_mermaid(&self, key: &MermaidKey) -> bool {
        self.mermaid
            .iter()
            .any(|dep| dep.pending && dep.key == *key)
    }

    /// Whether the layout is waiting for the code-body scopes of `key`.
    #[must_use]
    pub fn waits_on_highlight(&self, key: &CodeKey) -> bool {
        self.highlight
            .as_ref()
            .is_some_and(|dependency| dependency.key == *key)
    }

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
