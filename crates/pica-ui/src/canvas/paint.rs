//! Painting a prepared frame. Only draws: all measuring and shaping happened
//! in prepaint, and nothing here parses or blocks.

use std::sync::Arc;

use gpui::{
    App, BorderStyle, Bounds, ContentMask, Corners, Pixels, Point, TextAlign, UnderlineStyle,
    Window, fill, point, px, quad, size, transparent_black,
};

use crate::canvas::decor::Decoration;
use crate::canvas::element::{PlacedBlock, PreparedFrame};
use crate::canvas::frame::visible_range;
use crate::canvas::geometry::Rect;
use crate::canvas::grid_paint::paint_grid;
use crate::canvas::layout::LeafLayout;
use crate::canvas::style::Surface;
use crate::theme::Theme;

/// The thickness of the marked-range underline.
const UNDERLINE_THICKNESS: f32 = 1.0;
/// Thickness of a thematic break.
const RULE_THICKNESS: f32 = 1.0;

/// Paints `frame`: background, block surfaces and decorations, selections,
/// text, the IME underline, carets and the scrollbar, in that order.
pub fn paint_frame(
    frame: &PreparedFrame,
    theme: &Theme,
    caret_visible: bool,
    scrollbar_active: bool,
    frames: &[Option<pica_media::VideoFrame>],
    window: &mut Window,
    cx: &mut App,
) {
    let mask = ContentMask {
        bounds: frame.bounds,
    };
    window.with_content_mask(Some(mask), |window| {
        window.paint_quad(fill(frame.bounds, theme.editor_background));
        let origin = frame.bounds.origin;
        for block in &frame.blocks {
            for leaf in &block.layout.leaves {
                paint_leaf_background(frame, block, leaf, theme, window);
            }
        }
        for rect in &frame.agent_decorations {
            window.paint_quad(fill(to_bounds(*rect, origin), theme.link.opacity(0.22)));
        }
        for rect in &frame.selections {
            window.paint_quad(fill(to_bounds(*rect, origin), theme.selection));
        }
        for block in &frame.blocks {
            for leaf in &block.layout.leaves {
                paint_leaf_text(frame, block, leaf, window, cx);
            }
        }
        for (player, video) in frame.players.iter().zip(frames) {
            crate::media::paint_player(player, video.as_ref(), origin, theme, window, cx);
        }
        for diagnostic in &frame.diagnostics {
            let color = match diagnostic.severity {
                pica_markdown::DiagnosticSeverity::Error => theme.math_error,
                pica_markdown::DiagnosticSeverity::Warning => theme.callout_warning,
                pica_markdown::DiagnosticSeverity::Info => theme.link,
            };
            let rect = diagnostic.rect;
            let at = point(
                origin.x + px(rect.x),
                origin.y + px(rect.y + rect.h - UNDERLINE_THICKNESS),
            );
            window.paint_underline(
                at,
                px(rect.w),
                &UnderlineStyle {
                    thickness: px(UNDERLINE_THICKNESS),
                    color: Some(color),
                    wavy: true,
                },
            );
        }
        for rect in &frame.marked {
            let line = Rect {
                y: rect.y + rect.h - UNDERLINE_THICKNESS,
                h: UNDERLINE_THICKNESS,
                ..*rect
            };
            window.paint_quad(fill(to_bounds(line, origin), theme.text));
        }
        if caret_visible {
            for rect in &frame.carets {
                window.paint_quad(fill(to_bounds(*rect, origin), theme.caret));
            }
        }
        if let Some(scrollbar) = frame.scrollbar {
            let color = if scrollbar_active {
                theme.link
            } else {
                theme.text_muted.opacity(0.55)
            };
            let radius = px(f32::from(scrollbar.thumb.size.width) / 2.0);
            window.paint_quad(quad(
                scrollbar.thumb,
                radius,
                color,
                0.0,
                transparent_black(),
                BorderStyle::default(),
            ));
        }
    });
}

pub(super) fn to_bounds(rect: Rect, origin: Point<Pixels>) -> Bounds<Pixels> {
    Bounds::new(
        point(origin.x + px(rect.x), origin.y + px(rect.y)),
        size(px(rect.w), px(rect.h)),
    )
}

/// Where a block's local coordinates start, relative to the canvas.
fn block_shift(frame: &PreparedFrame, block: &PlacedBlock) -> (f32, f32) {
    (frame.content_left, frame.padding_top + block.top)
}

fn on_screen(frame: &PreparedFrame, block: &PlacedBlock, top: f32, height: f32) -> bool {
    let y = frame.padding_top + block.top + top;
    y + height >= 0.0 && y <= f32::from(frame.bounds.size.height)
}

fn decoration_on_screen(
    frame: &PreparedFrame,
    block: &PlacedBlock,
    decoration: &Decoration,
) -> bool {
    let (top, height) = match decoration {
        Decoration::Fill { rect, .. } | Decoration::Outline { rect, .. } => (rect.y, rect.h),
        Decoration::Label { y, line_height, .. } => (*y, *line_height),
    };
    on_screen(frame, block, top, height)
}

fn paint_leaf_background(
    frame: &PreparedFrame,
    block: &PlacedBlock,
    leaf: &LeafLayout,
    theme: &Theme,
    window: &mut Window,
) {
    if !on_screen(frame, block, leaf.top, leaf.height)
        && !leaf
            .decorations
            .iter()
            .any(|decoration| decoration_on_screen(frame, block, decoration))
    {
        return;
    }
    let (dx, dy) = block_shift(frame, block);
    let origin = frame.bounds.origin;
    let corner = px(theme.corner_radius);
    if let Some(surface) = leaf.surface {
        let color = match surface {
            Surface::Code => theme.code_background,
            Surface::Table => theme.table_background,
        };
        let rect = Rect {
            x: leaf.box_left,
            y: leaf.top,
            w: (frame.content_width - leaf.box_left).max(0.0),
            h: leaf.height,
        }
        .translated(dx, dy);
        window.paint_quad(quad(
            to_bounds(rect, origin),
            corner,
            color,
            0.0,
            transparent_black(),
            BorderStyle::default(),
        ));
    }
    if let Some(grid) = &leaf.grid {
        let viewport = f32::from(frame.bounds.size.height);
        paint_grid(grid, theme, (dx, dy), origin, viewport, window);
    }
    if leaf.rule {
        let rect = Rect {
            x: leaf.box_left,
            y: leaf.top + (leaf.height - RULE_THICKNESS) / 2.0,
            w: (frame.content_width - leaf.box_left).max(0.0),
            h: RULE_THICKNESS,
        }
        .translated(dx, dy);
        window.paint_quad(fill(to_bounds(rect, origin), theme.rule));
    }
    for decoration in &leaf.decorations {
        paint_decoration(decoration, (dx, dy), origin, window);
    }
}

fn paint_decoration(
    decoration: &Decoration,
    (dx, dy): (f32, f32),
    origin: Point<Pixels>,
    window: &mut Window,
) {
    match decoration {
        Decoration::Fill {
            rect,
            color,
            radius,
        } => {
            window.paint_quad(quad(
                to_bounds(rect.translated(dx, dy), origin),
                px(*radius),
                *color,
                0.0,
                transparent_black(),
                BorderStyle::default(),
            ));
        }
        Decoration::Outline {
            rect,
            color,
            width,
            radius,
        } => {
            window.paint_quad(quad(
                to_bounds(rect.translated(dx, dy), origin),
                px(*radius),
                transparent_black(),
                px(*width),
                *color,
                BorderStyle::default(),
            ));
        }
        Decoration::Label { .. } => {}
    }
}

fn paint_leaf_text(
    frame: &PreparedFrame,
    block: &PlacedBlock,
    leaf: &LeafLayout,
    window: &mut Window,
    cx: &mut App,
) {
    if !on_screen(frame, block, leaf.top, leaf.height) {
        return;
    }
    if let Some(grid) = &leaf.grid {
        for cell in &grid.cells {
            paint_leaf_text(frame, block, &cell.text, window, cx);
        }
    }
    let (dx, dy) = block_shift(frame, block);
    let origin = frame.bounds.origin;
    for decoration in &leaf.decorations {
        if let Decoration::Label {
            x,
            y,
            line_height,
            line,
        } = decoration
        {
            let at = point(origin.x + px(dx + x), origin.y + px(dy + y));
            line.paint(at, px(*line_height), TextAlign::Left, None, window, cx)
                .ok();
        }
    }
    let height = f32::from(frame.bounds.size.height);
    let row_base = dy + leaf.text_top;
    let visible = visible_range(
        &leaf.rows,
        -row_base..height - row_base,
        |row| row.top,
        |row| row.height,
    );
    for row in &leaf.rows[visible] {
        let top = row_base + row.top;
        let at = point(origin.x + px(dx + leaf.text_left), origin.y + px(top));
        let line_height = px(row.line_height);
        row.line
            .paint_background(at, line_height, TextAlign::Left, None, window, cx)
            .ok();
        row.line
            .paint(at, line_height, TextAlign::Left, None, window, cx)
            .ok();
    }
    // Atomic images cover their reserved room after the text, so adjacent
    // glyphs cannot paint over a formula at a run boundary.
    for math in &leaf.math {
        if !on_screen(frame, block, math.y, math.h) {
            continue;
        }
        let bounds = Bounds::new(
            point(origin.x + px(dx + math.x), origin.y + px(dy + math.y)),
            size(px(math.w), px(math.h)),
        );
        window
            .paint_image(
                bounds,
                bounds,
                Corners::default(),
                Arc::clone(&math.image.image),
                0,
                false,
            )
            .ok();
    }
    for media in &leaf.media {
        if !on_screen(frame, block, media.y, media.h) {
            continue;
        }
        let bounds = Bounds::new(
            point(origin.x + px(dx + media.x), origin.y + px(dy + media.y)),
            size(px(media.w), px(media.h)),
        );
        window
            .paint_image(
                bounds,
                bounds,
                Corners::default(),
                Arc::clone(&media.image.image),
                0,
                false,
            )
            .ok();
    }
    for mermaid in &leaf.mermaid {
        if !on_screen(frame, block, mermaid.y, mermaid.h) {
            continue;
        }
        let bounds = Bounds::new(
            point(origin.x + px(dx + mermaid.x), origin.y + px(dy + mermaid.y)),
            size(px(mermaid.w), px(mermaid.h)),
        );
        window
            .paint_image(
                bounds,
                bounds,
                Corners::default(),
                Arc::clone(&mermaid.image.image),
                0,
                false,
            )
            .ok();
    }
}
