//! Self-contained vector SVG export for RaTeX math display lists.
//!
//! Converts every glyph outline, fraction bar, radical path, and rectangle into
//! pure SVG `<path>` / `<rect>` primitives so exported `.svg` files render
//! identically in Figma, Keynote, Illustrator, browsers, and LaTeX/Typst with
//! zero external font dependencies.

use std::fmt::Write as _;

use ratex_types::color::Color as RatexColor;
use ratex_types::display_item::DisplayItem;
use ratex_types::path_command::PathCommand;
use resvg::tiny_skia::PathSegment;
use rune::Color;

use super::extract::MathError;
use super::raster::{
    build_direct_font_refs, build_glyph_path, color_to_srgb_bytes, layout_math, shared_system_fonts,
};
use super::{MAX_SOURCE_BYTES, RASTER_MARGIN_PT};

fn ratex_color_hex(color: &RatexColor) -> (String, f32) {
    let r = (color.r.clamp(0.0, 1.0) * 255.0).round() as u8;
    let g = (color.g.clamp(0.0, 1.0) * 255.0).round() as u8;
    let b = (color.b.clamp(0.0, 1.0) * 255.0).round() as u8;
    (format!("#{r:02x}{g:02x}{b:02x}"), color.a.clamp(0.0, 1.0))
}

fn push_skia_path_d(out: &mut String, path: &resvg::tiny_skia::Path) {
    for seg in path.segments() {
        match seg {
            PathSegment::MoveTo(p) => {
                let _ = write!(out, "M{:.2} {:.2}", p.x, p.y);
            }
            PathSegment::LineTo(p) => {
                let _ = write!(out, "L{:.2} {:.2}", p.x, p.y);
            }
            PathSegment::QuadTo(p1, p) => {
                let _ = write!(out, "Q{:.2} {:.2} {:.2} {:.2}", p1.x, p1.y, p.x, p.y);
            }
            PathSegment::CubicTo(p1, p2, p) => {
                let _ = write!(
                    out,
                    "C{:.2} {:.2} {:.2} {:.2} {:.2} {:.2}",
                    p1.x, p1.y, p2.x, p2.y, p.x, p.y
                );
            }
            PathSegment::Close => out.push('Z'),
        }
    }
}

/// Renders a LaTeX math expression into a standalone vector SVG string.
pub(crate) fn render_math_svg(
    source: &str,
    display: bool,
    em_pt: f32,
    color: Color,
) -> Result<String, MathError> {
    let trimmed = source.trim();
    if trimmed.is_empty() {
        return Err(MathError::Parse("empty formula".to_owned()));
    }
    if trimmed.len() > MAX_SOURCE_BYTES {
        return Err(MathError::Parse("formula exceeds size limit".to_owned()));
    }
    let clean = super::strip_latex_tag(trimmed);
    let srgb = color_to_srgb_bytes(color);
    let em = em_pt.clamp(8.0, 96.0);
    let list = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        layout_math(clean.as_ref(), display, srgb)
    }))
    .map_err(|_| MathError::Layout("math layout panicked".to_owned()))??;

    let pad = (RASTER_MARGIN_PT * 2.0).max(4.0);
    let width = ((list.width as f32) * em + pad * 2.0).max(4.0);
    let height = (((list.height + list.depth) as f32) * em + pad * 2.0).max(4.0);
    let fonts = ratex_font_loader::load_fonts_for_items_parsed("", &list.items)
        .map_err(MathError::Raster)?;
    let font_refs = build_direct_font_refs(&fonts);
    let system_fonts = shared_system_fonts();

    let mut svg = String::with_capacity(2048);
    let _ = writeln!(
        svg,
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width:.2}" height="{height:.2}" viewBox="0 0 {width:.2} {height:.2}">"#
    );

    for item in &list.items {
        match item {
            DisplayItem::GlyphPath {
                x,
                y,
                scale,
                font,
                char_code,
                color,
            } => {
                let gx = pad + (*x as f32) * em;
                let gy = pad + (*y as f32) * em;
                let glyph_em = (*scale as f32) * em;
                if let Some(path) =
                    build_glyph_path(gx, gy, glyph_em, font, *char_code, &font_refs, system_fonts)
                {
                    let (hex, alpha) = ratex_color_hex(color);
                    let mut d = String::new();
                    push_skia_path_d(&mut d, &path);
                    if !d.is_empty() {
                        if alpha < 0.999 {
                            let _ = writeln!(
                                svg,
                                r#"  <path d="{d}" fill="{hex}" fill-opacity="{alpha:.3}"/>"#
                            );
                        } else {
                            let _ = writeln!(svg, r#"  <path d="{d}" fill="{hex}"/>"#);
                        }
                    }
                }
            }
            DisplayItem::Line {
                x,
                y,
                width: lw_em,
                thickness,
                color,
                dashed,
            } => {
                let lx = pad + (*x as f32) * em;
                let lw = (*lw_em as f32) * em;
                let lh = ((*thickness as f32) * em).max(0.75);
                let ly = pad + (*y as f32) * em;
                let (hex, alpha) = ratex_color_hex(color);
                if *dashed {
                    let dash = (lh * 3.0).max(2.0);
                    let _ = writeln!(
                        svg,
                        r#"  <line x1="{lx:.2}" y1="{ly:.2}" x2="{:.2}" y2="{ly:.2}" stroke="{hex}" stroke-opacity="{alpha:.3}" stroke-width="{lh:.2}" stroke-dasharray="{dash:.2} {dash:.2}"/>"#,
                        lx + lw
                    );
                } else {
                    let _ = writeln!(
                        svg,
                        r#"  <rect x="{lx:.2}" y="{:.2}" width="{lw:.2}" height="{lh:.2}" fill="{hex}" fill-opacity="{alpha:.3}"/>"#,
                        ly - lh * 0.5
                    );
                }
            }
            DisplayItem::Rect {
                x,
                y,
                width: rw_em,
                height: rh_em,
                color,
            } => {
                let rx = pad + (*x as f32) * em;
                let ry = pad + (*y as f32) * em;
                let rw = (*rw_em as f32) * em;
                let rh = (*rh_em as f32) * em;
                let (hex, alpha) = ratex_color_hex(color);
                let _ = writeln!(
                    svg,
                    r#"  <rect x="{rx:.2}" y="{ry:.2}" width="{rw:.2}" height="{rh:.2}" fill="{hex}" fill-opacity="{alpha:.3}"/>"#
                );
            }
            DisplayItem::Path {
                x,
                y,
                commands,
                fill,
                color,
            } => {
                let ox = pad + (*x as f32) * em;
                let oy = pad + (*y as f32) * em;
                let mut d = String::new();
                for cmd in commands {
                    match *cmd {
                        PathCommand::MoveTo { x, y } => {
                            let _ = write!(
                                d,
                                "M{:.2} {:.2}",
                                ox + (x as f32) * em,
                                oy + (y as f32) * em
                            );
                        }
                        PathCommand::LineTo { x, y } => {
                            let _ = write!(
                                d,
                                "L{:.2} {:.2}",
                                ox + (x as f32) * em,
                                oy + (y as f32) * em
                            );
                        }
                        PathCommand::QuadTo { x1, y1, x, y } => {
                            let _ = write!(
                                d,
                                "Q{:.2} {:.2} {:.2} {:.2}",
                                ox + (x1 as f32) * em,
                                oy + (y1 as f32) * em,
                                ox + (x as f32) * em,
                                oy + (y as f32) * em
                            );
                        }
                        PathCommand::CubicTo {
                            x1,
                            y1,
                            x2,
                            y2,
                            x,
                            y,
                        } => {
                            let _ = write!(
                                d,
                                "C{:.2} {:.2} {:.2} {:.2} {:.2} {:.2}",
                                ox + (x1 as f32) * em,
                                oy + (y1 as f32) * em,
                                ox + (x2 as f32) * em,
                                oy + (y2 as f32) * em,
                                ox + (x as f32) * em,
                                oy + (y as f32) * em
                            );
                        }
                        PathCommand::Close => d.push('Z'),
                    }
                }
                if !d.is_empty() {
                    let (hex, alpha) = ratex_color_hex(color);
                    if *fill {
                        let _ = writeln!(
                            svg,
                            r#"  <path d="{d}" fill="{hex}" fill-opacity="{alpha:.3}"/>"#
                        );
                    } else {
                        let _ = writeln!(
                            svg,
                            r#"  <path d="{d}" fill="none" stroke="{hex}" stroke-opacity="{alpha:.3}" stroke-width="1.25"/>"#
                        );
                    }
                }
            }
        }
    }
    svg.push_str("</svg>\n");
    Ok(svg)
}
