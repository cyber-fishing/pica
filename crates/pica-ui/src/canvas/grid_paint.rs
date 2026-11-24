//! Painting the chrome of a rendered table: row backgrounds, the border and
//! the rules. The cell text is painted like the text of any leaf.

use gpui::{Bounds, Pixels, Point, Window, fill};

use crate::canvas::geometry::Rect;
use crate::canvas::grid::Grid;
use crate::canvas::paint::to_bounds;
use crate::theme::Theme;

/// Paints the backgrounds and rules of `grid`. `(dx, dy)` moves block
/// coordinates to the canvas, `origin` is the canvas's top-left corner and
/// `height` its height: rows and rules outside it are skipped.
pub(super) fn paint_grid(
    grid: &Grid,
    theme: &Theme,
    (dx, dy): (f32, f32),
    origin: Point<Pixels>,
    height: f32,
    window: &mut Window,
) {
    let (Some(left), Some(right)) = (grid.column_edges.first(), grid.column_edges.last()) else {
        return;
    };
    let width = (right - left).max(0.0);
    let thickness = theme.table_rule_width;
    let visible = |top: f32, extent: f32| dy + top + extent >= 0.0 && dy + top <= height;
    let paint = |rect: Rect, color, window: &mut Window| {
        let bounds: Bounds<Pixels> = to_bounds(rect.translated(dx, dy), origin);
        window.paint_quad(fill(bounds, color));
    };
    for (row, edges) in grid.row_edges.windows(2).enumerate() {
        let (Some(top), Some(bottom)) = (edges.first(), edges.get(1)) else {
            continue;
        };
        if !visible(*top, bottom - top) {
            continue;
        }
        let color = if row == 0 {
            Some(theme.table_header_background)
        } else if row % 2 == 0 {
            Some(theme.table_zebra)
        } else {
            None
        };
        if let Some(color) = color {
            let rect = Rect {
                x: *left,
                y: *top,
                w: width,
                h: bottom - top,
            };
            paint(rect, color, window);
        }
    }
    let (Some(top), Some(bottom)) = (grid.row_edges.first(), grid.row_edges.last()) else {
        return;
    };
    let last = grid.row_edges.len().saturating_sub(1);
    for (at, edge) in grid.row_edges.iter().enumerate() {
        if !visible(*edge, thickness) {
            continue;
        }
        // The outer rules sit inside the table so its extent stays exact.
        let y = if at == last { edge - thickness } else { *edge };
        let rect = Rect {
            x: *left,
            y,
            w: width,
            h: thickness,
        };
        paint(rect, theme.table_rule, window);
    }
    if !visible(*top, bottom - top) {
        return;
    }
    let last = grid.column_edges.len().saturating_sub(1);
    for (at, edge) in grid.column_edges.iter().enumerate() {
        let x = if at == last { edge - thickness } else { *edge };
        let rect = Rect {
            x,
            y: *top,
            w: thickness,
            h: bottom - top,
        };
        paint(rect, theme.table_rule, window);
    }
}
