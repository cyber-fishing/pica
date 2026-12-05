//! A rendered table: cells laid out in rows and columns, and the geometry to
//! hit-test, place a caret in and select over it.
//!
//! Every cell is a small [`LeafLayout`] of its own whose coordinates are
//! block-local, so painting, caret placement and hit-testing of cell text reuse
//! the code of ordinary leaves.

use std::ops::Range;

use crate::canvas::geometry::Rect;
use crate::canvas::layout::LeafLayout;
use crate::canvas::textmap::BlockOffset;

/// One cell of a rendered table.
pub struct GridCell {
    /// The row, `0` for the header.
    pub row: usize,
    /// The column.
    pub column: usize,
    /// The shaped cell text, positioned in block coordinates. Its `range` is
    /// the cell's content range (empty for an empty or missing cell).
    pub text: LeafLayout,
    /// The row is too short to hold this cell: it has no source position
    /// of its own and must be added before the caret can go in.
    pub missing: bool,
}

/// What a table's layout assumed about the selection: when the table is
/// revealed or hidden by it the layout is stale.
pub struct TableDep {
    /// The part of the table a selection end must lie in to reveal it.
    pub range: Range<BlockOffset>,
    /// Whether the layout showed the source because of a selection.
    pub revealed: bool,
}

/// The grid of a rendered table.
pub struct Grid {
    /// The cells in row-major order, `columns` per row.
    pub cells: Vec<GridCell>,
    /// The left edge of every column and the right edge of the last one,
    /// block-local.
    pub column_edges: Vec<f32>,
    /// The top edge of every row and the bottom edge of the last one,
    /// block-local.
    pub row_edges: Vec<f32>,
    /// The number of columns.
    pub columns: usize,
    /// The height of one text line, for the caret of an empty cell.
    pub line_height: f32,
}

impl Grid {
    /// The painted table's outer edges in block coordinates.
    pub(crate) fn bounds(&self) -> Option<Rect> {
        let (&x, &right) = self.column_edges.first().zip(self.column_edges.last())?;
        let (&y, &bottom) = self.row_edges.first().zip(self.row_edges.last())?;
        Some(Rect {
            x,
            y,
            w: right - x,
            h: bottom - y,
        })
    }

    /// The box of `cell` including its padding, block-local.
    #[must_use]
    pub fn cell_rect(&self, cell: &GridCell) -> Rect {
        let (left, right) = edges(&self.column_edges, cell.column);
        let (top, bottom) = edges(&self.row_edges, cell.row);
        Rect {
            x: left,
            y: top,
            w: (right - left).max(0.0),
            h: (bottom - top).max(0.0),
        }
    }

    /// The cell a buffer position belongs to: the last cell starting at or
    /// before it, so a position on a pipe or in the padding belongs to the
    /// cell before it and one before the first cell to the first.
    #[must_use]
    pub fn cell_for(&self, offset: BlockOffset) -> Option<&GridCell> {
        let after = self
            .cells
            .partition_point(|cell| cell.text.range.start <= offset);
        self.cells.get(after.saturating_sub(1))
    }

    /// The caret rectangle at `offset`, `width` wide.
    #[must_use]
    pub fn caret_rect(&self, offset: BlockOffset, width: f32) -> Option<Rect> {
        let cell = self.cell_for(offset)?;
        cell.text
            .caret_rect(offset, width)
            .or_else(|| Some(cell.text.empty_caret_rect(width, self.line_height)))
    }

    /// The rectangles covering the part of `selection` over the grid: a cell
    /// the selection covers entirely is filled, a cell it only reaches into
    /// is covered along its text.
    #[must_use]
    pub fn selection_rects(&self, selection: &Range<BlockOffset>) -> Vec<Rect> {
        let mut rects = Vec::new();
        for cell in &self.cells {
            let range = &cell.text.range;
            if range.start == range.end {
                // An empty cell has no text to cover: it is filled when the
                // selection runs past it on both sides.
                if selection.start < range.start && range.start < selection.end {
                    rects.push(self.cell_rect(cell));
                }
            } else if selection.start <= range.start && selection.end >= range.end {
                rects.push(self.cell_rect(cell));
            } else {
                rects.extend(cell.text.selection_rects(selection));
            }
        }
        rects
    }

    /// The buffer position nearest to the block-local point `(x, y)`: the
    /// cell under it (a point outside the grid picks the nearest cell) and
    /// the position in that cell's text nearest to it.
    #[must_use]
    pub fn offset_at(&self, x: f32, y: f32) -> BlockOffset {
        self.cell_at(x, y)
            .map_or(BlockOffset::ZERO, |cell| cell.text.offset_at(x, y))
    }

    /// The cell under the block-local point `(x, y)`; a point outside the
    /// grid picks the nearest cell.
    #[must_use]
    pub fn cell_at(&self, x: f32, y: f32) -> Option<&GridCell> {
        let column = band(&self.column_edges, x);
        let row = band(&self.row_edges, y);
        self.cells.get(row * self.columns + column)
    }
}

/// The left and right (or top and bottom) edge of band `at`.
fn edges(all: &[f32], at: usize) -> (f32, f32) {
    let low = all.get(at).copied().unwrap_or(0.0);
    (low, all.get(at + 1).copied().unwrap_or(low))
}

/// The band of `edges` containing `at`; one outside them picks the first or
/// last band.
fn band(edges: &[f32], at: f32) -> usize {
    let bands = edges.len().saturating_sub(1);
    let inside = edges.partition_point(|edge| *edge <= at);
    inside.saturating_sub(1).min(bands.saturating_sub(1))
}

#[cfg(test)]
mod tests {
    use pica_buffer::{BufferOffset, Rope};

    use super::*;
    use crate::canvas::textmap::LeafText;

    #[test]
    fn a_point_picks_its_band_and_outside_points_the_nearest_one() {
        let edges = [10.0, 50.0, 90.0, 120.0];
        assert_eq!(band(&edges, 10.0), 0);
        assert_eq!(band(&edges, 49.9), 0);
        assert_eq!(band(&edges, 50.0), 1);
        assert_eq!(band(&edges, 119.0), 2);
        assert_eq!(band(&edges, -5.0), 0);
        assert_eq!(band(&edges, 500.0), 2);
        assert_eq!(band(&[], 5.0), 0);
        assert_eq!(band(&[3.0], 5.0), 0);
    }

    #[test]
    fn edges_of_a_missing_band_are_empty() {
        assert_eq!(edges(&[1.0, 4.0], 0), (1.0, 4.0));
        assert_eq!(edges(&[1.0, 4.0], 1), (4.0, 4.0));
        assert_eq!(edges(&[], 0), (0.0, 0.0));
    }

    /// A grid of one row whose cells' contents are `ranges` in `| a |  | b |`.
    fn grid(ranges: &[Range<usize>]) -> Grid {
        let rope = Rope::from("| a |  | b |");
        let cells = ranges
            .iter()
            .enumerate()
            .map(|(column, range)| GridCell {
                row: 0,
                column,
                text: LeafLayout {
                    range: BlockOffset::relative(BufferOffset::ZERO, BufferOffset::new(range.start))
                        ..BlockOffset::relative(BufferOffset::ZERO, BufferOffset::new(range.end)),
                    top: 0.0,
                    height: 20.0,
                    box_left: column as f32 * 40.0,
                    text_left: column as f32 * 40.0 + 5.0,
                    text_top: 2.0,
                    surface: None,
                    rule: false,
                    decorations: Vec::new(),
                    rows: Vec::new(),
                    map: LeafText::build(
                        &rope,
                        BufferOffset::ZERO,
                        BufferOffset::new(range.start),
                        &[],
                        None,
                    )
                    .map,
                    math: Vec::new(),
                    media: Vec::new(),
                    players: Vec::new(),
                    fences: Vec::new(),
                    grid: None,
                    table: None,
                    frontmatter: None,
                    newline_width: 6.0,
                    at_document_end: true,
                },
                missing: false,
            })
            .collect();
        Grid {
            cells,
            column_edges: vec![0.0, 40.0, 80.0, 120.0],
            row_edges: vec![0.0, 20.0],
            columns: ranges.len(),
            line_height: 16.0,
        }
    }

    fn span(start: usize, end: usize) -> Range<BlockOffset> {
        BlockOffset::relative(BufferOffset::ZERO, BufferOffset::new(start))
            ..BlockOffset::relative(BufferOffset::ZERO, BufferOffset::new(end))
    }

    #[test]
    fn a_selection_covering_cells_fills_exactly_those_cells() {
        let grid = grid(&[2..3, 6..6, 9..10]);
        let all = grid.selection_rects(&span(0, 12));
        assert_eq!(all.len(), 3, "the empty cell is filled too");
        assert_eq!(all[0].x, 0.0);
        assert_eq!(all[2].x, 80.0);
        assert!(all.iter().all(|rect| rect.w == 40.0 && rect.h == 20.0));

        let tail = grid.selection_rects(&span(5, 12));
        assert_eq!(tail.len(), 2, "the empty cell and the last one: {tail:?}");
        assert_eq!(tail[1].x, 80.0);
        assert!(grid.selection_rects(&span(10, 12)).is_empty());
    }

    #[test]
    fn a_caret_belongs_to_the_last_cell_starting_before_it() {
        let grid = grid(&[2..3, 6..6, 9..10]);
        let cell = |at: usize| {
            grid.cell_for(BlockOffset::relative(
                BufferOffset::ZERO,
                BufferOffset::new(at),
            ))
            .map(|cell| cell.column)
        };
        assert_eq!(cell(0), Some(0), "before the first cell");
        assert_eq!(cell(3), Some(0));
        assert_eq!(cell(5), Some(0), "on a pipe");
        assert_eq!(cell(6), Some(1));
        assert_eq!(cell(10), Some(2));
    }

    #[test]
    fn a_point_picks_the_cell_under_it() {
        let grid = grid(&[2..3, 6..6, 9..10]);
        let offset = |x: f32, y: f32| grid.offset_at(x, y).get();
        assert_eq!(offset(10.0, 5.0), 2);
        assert_eq!(offset(50.0, 5.0), 6);
        assert_eq!(offset(1000.0, 500.0), 9, "outside picks the nearest cell");
        assert_eq!(offset(-9.0, -9.0), 2);
    }
}
