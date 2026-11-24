//! Caret and selection geometry over wrapped rows. Pure, no gpui.
//!
//! A *row* is one hard line of a leaf (the text between two `\n`, or one
//! chunk of an overlong line). Shaping may wrap it into several *visual
//! lines*. The functions here turn text positions into rectangles in the
//! row's own coordinates, with the origin at the top-left of its first visual
//! line.

use std::ops::Range;

use crate::canvas::textmap::ShapedIndex;

/// An axis-aligned rectangle in logical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    /// Left edge.
    pub x: f32,
    /// Top edge.
    pub y: f32,
    /// Width.
    pub w: f32,
    /// Height.
    pub h: f32,
}

impl Rect {
    /// The same rectangle moved by `(dx, dy)`.
    #[must_use]
    pub fn translated(self, dx: f32, dy: f32) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            ..self
        }
    }
}

/// What the geometry needs to know about one shaped row.
pub trait RowShape {
    /// The shaped range the row covers, in the leaf's shaped coordinates.
    fn range(&self) -> Range<ShapedIndex>;

    /// Where each visual line starts, ascending, the first being the row's
    /// start.
    fn line_starts(&self) -> &[ShapedIndex];

    /// The x of `index` measured from the row's unwrapped start. `index` is in
    /// the leaf's shaped coordinates and lies inside [`RowShape::range`].
    fn x_at(&self, index: ShapedIndex) -> f32;

    /// The height of one visual line.
    fn line_height(&self) -> f32;
}

/// The visual line a position belongs to: the last one that starts at or
/// before it, so a position at a wrap seam is drawn at the start of the lower
/// line.
fn visual_line_of(row: &impl RowShape, index: ShapedIndex) -> usize {
    row.line_starts()
        .partition_point(|&start| start <= index)
        .saturating_sub(1)
}

fn line_bounds(row: &impl RowShape, line: usize) -> Range<ShapedIndex> {
    let starts = row.line_starts();
    let range = row.range();
    let start = starts.get(line).copied().unwrap_or(range.start);
    let end = starts.get(line + 1).copied().unwrap_or(range.end);
    start..end
}

fn x_in_line(row: &impl RowShape, line: usize, index: ShapedIndex) -> f32 {
    row.x_at(index) - row.x_at(line_bounds(row, line).start)
}

/// The top-left of the caret at `index` in the row's coordinates: `(x, y)`.
#[must_use]
pub fn caret_origin(row: &impl RowShape, index: ShapedIndex) -> (f32, f32) {
    let range = row.range();
    let index = index.clamp(range.start, range.end);
    let line = visual_line_of(row, index);
    (x_in_line(row, line, index), line as f32 * row.line_height())
}

/// The rectangles covering `selection` within the row, one per visual line it
/// touches. When `newline_selected` (the selection runs on past the row's end,
/// selecting the line break) the row's last visual line is extended by
/// `newline_width`, and an empty row gets a rectangle of that width, so
/// selected line breaks show.
#[must_use]
pub fn selection_rects(
    row: &impl RowShape,
    selection: Range<ShapedIndex>,
    newline_selected: bool,
    newline_width: f32,
) -> Vec<Rect> {
    let range = row.range();
    let start = selection.start.max(range.start);
    let end = selection.end.min(range.end);
    let mut rects = Vec::new();
    if start > end {
        return rects;
    }
    let height = row.line_height();
    let final_line = row.line_starts().len().saturating_sub(1);
    let first = visual_line_of(row, start);
    let last = visual_line_of(row, end);
    for line in first..=last {
        let bounds = line_bounds(row, line);
        let from = start.max(bounds.start);
        let to = end.min(bounds.end).max(from);
        let x0 = x_in_line(row, line, from);
        let mut x1 = x_in_line(row, line, to);
        if newline_selected && line == final_line {
            x1 += newline_width;
        }
        if x1 > x0 {
            rects.push(Rect {
                x: x0,
                y: line as f32 * height,
                w: x1 - x0,
                h: height,
            });
        }
    }
    rects
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fixed-pitch row: every byte is 10 wide; wraps given explicitly.
    struct Fake {
        range: Range<ShapedIndex>,
        starts: Vec<ShapedIndex>,
    }

    impl Fake {
        fn new(len: usize, wraps: &[usize]) -> Self {
            let mut starts = vec![ShapedIndex::new(0)];
            starts.extend(wraps.iter().map(|&w| ShapedIndex::new(w)));
            Self {
                range: ShapedIndex::new(0)..ShapedIndex::new(len),
                starts,
            }
        }
    }

    impl RowShape for Fake {
        fn range(&self) -> Range<ShapedIndex> {
            self.range.clone()
        }
        fn line_starts(&self) -> &[ShapedIndex] {
            &self.starts
        }
        fn x_at(&self, index: ShapedIndex) -> f32 {
            index.get() as f32 * 10.0
        }
        fn line_height(&self) -> f32 {
            20.0
        }
    }

    fn range(a: usize, b: usize) -> Range<ShapedIndex> {
        ShapedIndex::new(a)..ShapedIndex::new(b)
    }

    #[test]
    fn caret_on_an_unwrapped_row() {
        let row = Fake::new(10, &[]);
        assert_eq!(caret_origin(&row, ShapedIndex::new(3)), (30.0, 0.0));
        assert_eq!(caret_origin(&row, ShapedIndex::new(10)), (100.0, 0.0));
        assert_eq!(caret_origin(&row, ShapedIndex::new(99)), (100.0, 0.0));
    }

    #[test]
    fn caret_at_a_wrap_seam_is_on_the_lower_line() {
        let row = Fake::new(30, &[10, 20]);
        assert_eq!(caret_origin(&row, ShapedIndex::new(9)), (90.0, 0.0));
        assert_eq!(caret_origin(&row, ShapedIndex::new(10)), (0.0, 20.0));
        assert_eq!(caret_origin(&row, ShapedIndex::new(25)), (50.0, 40.0));
        assert_eq!(caret_origin(&row, ShapedIndex::new(30)), (100.0, 40.0));
    }

    #[test]
    fn selection_inside_one_visual_line() {
        let row = Fake::new(30, &[10, 20]);
        let rects = selection_rects(&row, range(2, 5), false, 4.0);
        assert_eq!(
            rects,
            vec![Rect {
                x: 20.0,
                y: 0.0,
                w: 30.0,
                h: 20.0
            }]
        );
    }

    #[test]
    fn selection_across_wrapped_lines_has_one_rect_per_line() {
        let row = Fake::new(30, &[10, 20]);
        let rects = selection_rects(&row, range(5, 25), false, 4.0);
        assert_eq!(
            rects,
            vec![
                Rect {
                    x: 50.0,
                    y: 0.0,
                    w: 50.0,
                    h: 20.0
                },
                Rect {
                    x: 0.0,
                    y: 20.0,
                    w: 100.0,
                    h: 20.0
                },
                Rect {
                    x: 0.0,
                    y: 40.0,
                    w: 50.0,
                    h: 20.0
                },
            ]
        );
    }

    #[test]
    fn selection_ending_at_a_seam_adds_no_empty_rect() {
        let row = Fake::new(30, &[10, 20]);
        let rects = selection_rects(&row, range(5, 10), false, 4.0);
        assert_eq!(
            rects,
            vec![Rect {
                x: 50.0,
                y: 0.0,
                w: 50.0,
                h: 20.0
            }]
        );
    }

    #[test]
    fn selection_is_clipped_to_the_row() {
        let row = Fake::new(10, &[]);
        let rects = selection_rects(&row, range(0, 500), false, 4.0);
        assert_eq!(
            rects,
            vec![Rect {
                x: 0.0,
                y: 0.0,
                w: 100.0,
                h: 20.0
            }]
        );
        assert!(selection_rects(&row, range(20, 30), false, 4.0).is_empty());
    }

    #[test]
    fn selected_newline_extends_the_last_visual_line() {
        let row = Fake::new(10, &[]);
        let rects = selection_rects(&row, range(4, 10), true, 4.0);
        assert_eq!(
            rects,
            vec![Rect {
                x: 40.0,
                y: 0.0,
                w: 64.0,
                h: 20.0
            }]
        );
        let wrapped = Fake::new(20, &[10]);
        let rects = selection_rects(&wrapped, range(0, 20), true, 4.0);
        assert_eq!(rects.last().map(|r| r.w), Some(104.0));
        assert_eq!(rects.first().map(|r| r.w), Some(100.0));
    }

    #[test]
    fn an_empty_row_inside_a_selection_shows_the_newline() {
        let row = Fake::new(0, &[]);
        let rects = selection_rects(&row, range(0, 0), true, 4.0);
        assert_eq!(
            rects,
            vec![Rect {
                x: 0.0,
                y: 0.0,
                w: 4.0,
                h: 20.0
            }]
        );
        assert!(selection_rects(&row, range(0, 0), false, 4.0).is_empty());
    }

    #[test]
    fn empty_selection_has_no_rect() {
        let row = Fake::new(10, &[]);
        assert!(selection_rects(&row, range(3, 3), false, 4.0).is_empty());
    }

    #[test]
    fn rects_translate() {
        let rect = Rect {
            x: 1.0,
            y: 2.0,
            w: 3.0,
            h: 4.0,
        }
        .translated(10.0, 20.0);
        assert_eq!(
            rect,
            Rect {
                x: 11.0,
                y: 22.0,
                w: 3.0,
                h: 4.0
            }
        );
    }
}
