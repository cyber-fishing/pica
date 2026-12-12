//! Direct RaTeX layout and `tiny-skia` glyph-outline math rasterizer.

use std::cell::OnceCell;
use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, OnceLock};

use ab_glyph::{Font, FontRef, FontVec, GlyphId, OutlineCurve};
use ratex_font::FontId;
use ratex_font_loader::{OutlineSourceId, ParsedFontSet, SystemFontResolver, outline_cache};
use ratex_layout::{LayoutOptions, layout, to_display_list, validate_layout};
use ratex_types::color::Color as RatexColor;
use ratex_types::display_item::{DisplayItem, DisplayList};
use ratex_types::math_style::MathStyle;
use ratex_types::path_command::PathCommand;
use resvg::tiny_skia::{
    FillRule, LineCap, LineJoin, Paint, PathBuilder, Pixmap, Rect, Stroke, Transform,
};
use rune::color::srgb_encode;
use rune::{Color, Pixels};

use crate::rich_islands::async_store::unpremultiply_rgba;

use super::extract::MathError;
use super::*;

/// Process-wide shared system Unicode/CJK/Emoji font resolver so large system
/// fonts (e.g., 23 MiB `Arial Unicode.ttf`) are discovered and parsed once across
/// all math worker threads instead of once per thread.
pub(super) static SHARED_SYSTEM_FONTS: OnceLock<Arc<SystemFontResolver>> = OnceLock::new();

#[must_use]
pub(super) fn shared_system_fonts() -> &'static Arc<SystemFontResolver> {
    SHARED_SYSTEM_FONTS.get_or_init(|| Arc::new(SystemFontResolver::new()))
}

pub(super) fn color_to_srgb_bytes(color: Color) -> [u8; 4] {
    let channel = |linear: f32| (srgb_encode(linear.clamp(0.0, 1.0)) * 255.0).round() as u8;
    let alpha = (color.a.clamp(0.0, 1.0) * 255.0).round() as u8;
    [channel(color.r), channel(color.g), channel(color.b), alpha]
}

pub(super) fn layout_math(
    source: &str,
    display: bool,
    color: [u8; 4],
) -> Result<DisplayList, MathError> {
    let ast = ratex_parser::parse(source).map_err(|err| MathError::Parse(err.to_string()))?;
    let style = if display {
        MathStyle::Display
    } else {
        MathStyle::Text
    };
    let [r, g, b, a] = color.map(|c| f32::from(c) / 255.0);
    let layout_options = LayoutOptions::default()
        .with_style(style)
        .with_color(RatexColor::new(r, g, b, a));
    let boxed = layout(&ast, &layout_options);
    validate_layout(&boxed).map_err(MathError::Layout)?;
    Ok(to_display_list(&boxed))
}

pub(super) fn exceeds_pixel_budget(width_px: f32, height_px: f32) -> bool {
    !width_px.is_finite()
        || !height_px.is_finite()
        || width_px > MAX_SIDE_PX
        || height_px > MAX_SIDE_PX
        || f64::from(width_px) * f64::from(height_px) > MAX_PIXELS
}

/// A rasterized formula ready to paint as native Rune [`Pixels`].
#[derive(Clone)]
pub(crate) struct MathRaster {
    /// Decoded straight-alpha RGBA pixels ready for direct GPU atlas upload.
    pub pixels: Pixels,
    /// Logical width in points (`px_w / scale` for exact 1:1 texel mapping).
    pub width: f32,
    /// Logical height in points (`px_h / scale` for exact 1:1 texel mapping).
    pub height: f32,
    /// Baseline offset from top in logical points.
    pub baseline: f32,
    /// Decoded CPU byte cost accounted against [`MAX_CACHE_BYTES`].
    pub cost: usize,
}

impl fmt::Debug for MathRaster {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MathRaster")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("baseline", &self.baseline)
            .field("cost", &self.cost)
            .finish()
    }
}

/// Typesets and rasterizes `source` directly into [`MathRaster`] (`tiny-skia` → `Pixels`)
/// in a single pass with size, pixel-budget, and panic guards.
pub(crate) fn rasterize_math_direct(
    source: &str,
    display: bool,
    font_size: f32,
    color: [u8; 4],
    scale: f32,
) -> Result<MathRaster, MathError> {
    if source.len() > MAX_SOURCE_BYTES {
        return Err(MathError::TooLong {
            len: source.len(),
            max: MAX_SOURCE_BYTES,
        });
    }
    if source.trim().is_empty() {
        return Err(MathError::Empty);
    }
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        rasterize_math_direct_unguarded(source, display, font_size, color, scale)
    }))
    .unwrap_or(Err(MathError::Internal))
}

pub(super) fn rasterize_math_direct_unguarded(
    source: &str,
    display: bool,
    font_size: f32,
    color: [u8; 4],
    scale: f32,
) -> Result<MathRaster, MathError> {
    let list = layout_math(source, display, color)?;
    let em_pt = font_size.max(1.0);
    let scale = scale.clamp(0.5, 4.0);
    let logical_w = (list.width * f64::from(em_pt)) as f32 + 2.0 * RASTER_MARGIN_PT;
    let logical_h = ((list.height + list.depth) * f64::from(em_pt)) as f32 + 2.0 * RASTER_MARGIN_PT;
    let width_px = (logical_w * scale).ceil();
    let height_px = (logical_h * scale).ceil();
    if exceeds_pixel_budget(width_px, height_px) {
        return Err(MathError::Layout(format!(
            "the formula would be {width_px:.0} by {height_px:.0} pixels"
        )));
    }
    let px_w = width_px.max(1.0) as u32;
    let px_h = height_px.max(1.0) as u32;
    let mut pixmap = Pixmap::new(px_w, px_h)
        .ok_or_else(|| MathError::Raster(format!("failed to allocate {px_w}x{px_h} pixmap")))?;

    let fonts = ratex_font_loader::load_fonts_for_items_parsed("", &list.items)
        .map_err(MathError::Raster)?;
    let font_refs = build_direct_font_refs(&fonts);
    let em_px = em_pt * scale;
    let margin_px = RASTER_MARGIN_PT * scale;
    let canvas_w = px_w as f32;
    let canvas_h = px_h as f32;

    let system_fonts = shared_system_fonts();
    for item in &list.items {
        match item {
            DisplayItem::GlyphPath {
                x,
                y,
                scale: g_scale,
                font,
                char_code,
                color,
            } => {
                let gx = margin_px + (*x as f32) * em_px;
                let gy = margin_px + (*y as f32) * em_px;
                let glyph_em = (*g_scale as f32) * em_px;
                if let Some(path) =
                    build_glyph_path(gx, gy, glyph_em, font, *char_code, &font_refs, system_fonts)
                {
                    let paint = ratex_paint(color);
                    pixmap.fill_path(
                        &path,
                        &paint,
                        FillRule::Winding,
                        Transform::identity(),
                        None,
                    );
                }
            }
            DisplayItem::Line {
                x,
                y,
                width,
                thickness,
                color,
                dashed,
            } => {
                let lx = margin_px + (*x as f32) * em_px;
                let lw = (*width as f32) * em_px;
                let lh = ((*thickness as f32) * em_px).max(1.0);
                let ly = margin_px + (*y as f32) * em_px - lh * 0.5;
                let x0 = lx.max(0.0);
                let x1 = (lx + lw).min(canvas_w);
                let y0 = ly.max(0.0);
                let y1 = (ly + lh).min(canvas_h);
                if x1 <= x0 || y1 <= y0 {
                    continue;
                }
                let paint = ratex_paint(color);
                if *dashed {
                    let dash = (lh * 3.0).max(2.0);
                    let period = dash * 2.0;
                    let start_k = ((x0 - lx) / period).floor().max(0.0);
                    let mut cx = lx + start_k * period;
                    for _ in 0..MAX_DASHES {
                        if cx >= x1 {
                            break;
                        }
                        let seg0 = cx.max(x0);
                        let seg1 = (cx + dash).min(x1);
                        if seg1 > seg0
                            && let Some(rect) = Rect::from_xywh(seg0, y0, seg1 - seg0, y1 - y0)
                        {
                            pixmap.fill_rect(rect, &paint, Transform::identity(), None);
                        }
                        cx += period;
                    }
                } else if let Some(rect) = Rect::from_xywh(x0, y0, x1 - x0, y1 - y0) {
                    pixmap.fill_rect(rect, &paint, Transform::identity(), None);
                }
            }
            DisplayItem::Rect {
                x,
                y,
                width,
                height,
                color,
            } => {
                let rx = margin_px + (*x as f32) * em_px;
                let ry = margin_px + (*y as f32) * em_px;
                let rw = (*width as f32) * em_px;
                let rh = (*height as f32) * em_px;
                let x0 = rx.max(0.0);
                let y0 = ry.max(0.0);
                let x1 = (rx + rw).min(canvas_w);
                let y1 = (ry + rh).min(canvas_h);
                if x1 > x0
                    && y1 > y0
                    && let Some(rect) = Rect::from_xywh(x0, y0, x1 - x0, y1 - y0)
                {
                    let paint = ratex_paint(color);
                    pixmap.fill_rect(rect, &paint, Transform::identity(), None);
                }
            }
            DisplayItem::Path {
                x,
                y,
                commands,
                fill,
                color,
            } => {
                let ox = margin_px + (*x as f32) * em_px;
                let oy = margin_px + (*y as f32) * em_px;
                let mut pb = PathBuilder::new();
                for cmd in commands {
                    match *cmd {
                        PathCommand::MoveTo { x, y } => {
                            pb.move_to(ox + (x as f32) * em_px, oy + (y as f32) * em_px);
                        }
                        PathCommand::LineTo { x, y } => {
                            pb.line_to(ox + (x as f32) * em_px, oy + (y as f32) * em_px);
                        }
                        PathCommand::QuadTo { x1, y1, x, y } => {
                            pb.quad_to(
                                ox + (x1 as f32) * em_px,
                                oy + (y1 as f32) * em_px,
                                ox + (x as f32) * em_px,
                                oy + (y as f32) * em_px,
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
                            pb.cubic_to(
                                ox + (x1 as f32) * em_px,
                                oy + (y1 as f32) * em_px,
                                ox + (x2 as f32) * em_px,
                                oy + (y2 as f32) * em_px,
                                ox + (x as f32) * em_px,
                                oy + (y as f32) * em_px,
                            );
                        }
                        PathCommand::Close => pb.close(),
                    }
                }
                if let Some(path) = pb.finish() {
                    let paint = ratex_paint(color);
                    if *fill {
                        pixmap.fill_path(
                            &path,
                            &paint,
                            FillRule::Winding,
                            Transform::identity(),
                            None,
                        );
                    } else {
                        let stroke = Stroke {
                            width: (1.5 * scale).max(1.0),
                            line_cap: LineCap::Butt,
                            line_join: LineJoin::Miter,
                            ..Stroke::default()
                        };
                        pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
                    }
                }
            }
        }
    }

    // Unpremultiply tiny-skia's premultiplied RGBA8 into straight RGBA8 expected by `rune::Pixels`.
    let src = pixmap.data();
    let cost = src.len();
    let straight = unpremultiply_rgba(src);

    let pixels = Pixels::from_rgba(px_w, px_h, straight);
    Ok(MathRaster {
        pixels,
        width: px_w as f32 / scale,
        height: px_h as f32 / scale,
        baseline: RASTER_MARGIN_PT + (list.height * f64::from(em_pt)) as f32,
        cost,
    })
}

pub(super) fn ratex_paint(color: &RatexColor) -> Paint<'static> {
    let mut paint = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    let r = (color.r.clamp(0.0, 1.0) * 255.0).round() as u8;
    let g = (color.g.clamp(0.0, 1.0) * 255.0).round() as u8;
    let b = (color.b.clamp(0.0, 1.0) * 255.0).round() as u8;
    let a = (color.a.clamp(0.0, 1.0) * 255.0).round() as u8;
    paint.set_color_rgba8(r, g, b, a);
    paint
}

pub(super) enum DirectFont<'a> {
    Parsed(&'a FontVec),
    Raw(Box<LazyRawFont<'a>>),
    System(&'a FontRef<'static>),
}

pub(super) struct LazyRawFont<'a> {
    bytes: &'a [u8],
    face_index: u32,
    parsed: OnceCell<Result<FontRef<'a>, ab_glyph::InvalidFont>>,
}

impl<'a> LazyRawFont<'a> {
    fn get(&self) -> Option<&FontRef<'a>> {
        self.parsed
            .get_or_init(|| FontRef::try_from_slice_and_index(self.bytes, self.face_index))
            .as_ref()
            .ok()
    }
}

impl DirectFont<'_> {
    fn glyph_id(&self, ch: char) -> GlyphId {
        match self {
            Self::Parsed(font) => font.glyph_id(ch),
            Self::Raw(raw) => raw.get().map_or(GlyphId(0), |font| font.glyph_id(ch)),
            Self::System(font) => font.glyph_id(ch),
        }
    }

    fn units_per_em(&self) -> Option<f32> {
        match self {
            Self::Parsed(font) => font.units_per_em(),
            Self::Raw(raw) => raw.get().and_then(Font::units_per_em),
            Self::System(font) => font.units_per_em(),
        }
    }

    fn h_advance_unscaled(&self, glyph_id: GlyphId) -> f32 {
        match self {
            Self::Parsed(font) => font.h_advance_unscaled(glyph_id),
            Self::Raw(raw) => raw
                .get()
                .map_or(0.0, |font| font.h_advance_unscaled(glyph_id)),
            Self::System(font) => font.h_advance_unscaled(glyph_id),
        }
    }

    fn cached_outline(
        &self,
        font_id: FontId,
        source_id: OutlineSourceId,
        glyph_id: GlyphId,
    ) -> Option<Arc<[OutlineCurve]>> {
        match self {
            Self::Parsed(font) => {
                outline_cache::get_or_compute_outline_fontvec(font_id, font, source_id, glyph_id)
            }
            Self::Raw(raw) => raw.get().and_then(|font| {
                outline_cache::get_or_compute_outline_with_source_id(
                    font_id, font, source_id, glyph_id,
                )
            }),
            Self::System(font) => outline_cache::get_or_compute_outline_with_source_id(
                font_id, font, source_id, glyph_id,
            ),
        }
    }
}

pub(super) struct DirectFontRef<'a> {
    font: DirectFont<'a>,
    source_id: OutlineSourceId,
}

pub(super) fn build_direct_font_refs(data: &ParsedFontSet) -> HashMap<FontId, DirectFontRef<'_>> {
    let mut refs = HashMap::new();
    for (id, font, source_id) in data.iter_with_source() {
        refs.insert(
            *id,
            DirectFontRef {
                font: DirectFont::Parsed(font),
                source_id,
            },
        );
    }
    for (id, bytes, source_id) in data.iter_raw_with_source() {
        refs.insert(
            *id,
            DirectFontRef {
                font: DirectFont::Raw(Box::new(LazyRawFont {
                    bytes,
                    face_index: ratex_font_loader::font_face_index(*id),
                    parsed: OnceCell::new(),
                })),
                source_id,
            },
        );
    }
    refs
}

pub(super) fn build_glyph_path(
    px: f32,
    py: f32,
    glyph_em: f32,
    font_name: &str,
    char_code: u32,
    font_cache: &HashMap<FontId, DirectFontRef<'_>>,
    system_fonts: &SystemFontResolver,
) -> Option<resvg::tiny_skia::Path> {
    let font_id = FontId::parse(font_name).unwrap_or(FontId::MainRegular);
    let font_entry = font_cache
        .get(&font_id)
        .or_else(|| font_cache.get(&FontId::MainRegular))?;
    let ch = ratex_font::katex_ttf_glyph_char(font_id, char_code);
    let glyph_id = font_entry.font.glyph_id(ch);

    if glyph_id.0 != 0
        && let Some(path) = outline_to_path(
            px,
            py,
            glyph_em,
            font_id,
            font_entry.source_id,
            &font_entry.font,
            glyph_id,
        )
    {
        return Some(path);
    }

    // Fall back through KaTeX MainRegular → CjkRegular → EmojiFallback → CjkFallback.
    if font_id != FontId::MainRegular
        && let Some(main) = font_cache.get(&FontId::MainRegular)
    {
        let main_gid = main.font.glyph_id(ch);
        if main_gid.0 != 0
            && let Some(path) = outline_to_path(
                px,
                py,
                glyph_em,
                FontId::MainRegular,
                main.source_id,
                &main.font,
                main_gid,
            )
        {
            return Some(path);
        }
    }

    for fallback_id in [
        FontId::CjkRegular,
        FontId::EmojiFallback,
        FontId::CjkFallback,
    ] {
        if let Some(entry) = font_cache.get(&fallback_id) {
            let gid = entry.font.glyph_id(ch);
            if gid.0 != 0
                && let Some(path) = outline_to_path(
                    px,
                    py,
                    glyph_em,
                    fallback_id,
                    entry.source_id,
                    &entry.font,
                    gid,
                )
            {
                return Some(path);
            }
            continue;
        }
        if let Ok(Some(resolved)) = system_fonts.get(fallback_id) {
            let sys_font = DirectFont::System(resolved.font());
            let gid = sys_font.glyph_id(ch);
            if gid.0 != 0
                && let Some(path) = outline_to_path(
                    px,
                    py,
                    glyph_em,
                    fallback_id,
                    resolved.source_id(),
                    &sys_font,
                    gid,
                )
            {
                return Some(path);
            }
        }
    }
    None
}

pub(super) fn outline_to_path(
    px: f32,
    py: f32,
    em: f32,
    font_id: FontId,
    source_id: OutlineSourceId,
    font: &DirectFont<'_>,
    glyph_id: GlyphId,
) -> Option<resvg::tiny_skia::Path> {
    let curves = font.cached_outline(font_id, source_id, glyph_id)?;
    let units_per_em = font.units_per_em().unwrap_or(1000.0);
    if !units_per_em.is_finite() || units_per_em <= 0.0 {
        return None;
    }
    let mut scale = em / units_per_em;
    if font_id == FontId::EmojiFallback {
        let actual_advance_em = font.h_advance_unscaled(glyph_id) / units_per_em;
        if actual_advance_em > 1.01 {
            scale *= 1.0 / actual_advance_em;
        }
    }

    let mut pb = PathBuilder::new();
    let mut last_end: Option<(f32, f32)> = None;
    for curve in curves.iter() {
        let (start, end) = match curve {
            OutlineCurve::Line(p0, p1) => (
                (px + p0.x * scale, py - p0.y * scale),
                (px + p1.x * scale, py - p1.y * scale),
            ),
            OutlineCurve::Quad(p0, _, p2) => (
                (px + p0.x * scale, py - p0.y * scale),
                (px + p2.x * scale, py - p2.y * scale),
            ),
            OutlineCurve::Cubic(p0, _, _, p3) => (
                (px + p0.x * scale, py - p0.y * scale),
                (px + p3.x * scale, py - p3.y * scale),
            ),
        };
        let need_move = match last_end {
            None => true,
            Some((lx, ly)) => (lx - start.0).abs() > 0.01 || (ly - start.1).abs() > 0.01,
        };
        if need_move {
            if last_end.is_some() {
                pb.close();
            }
            pb.move_to(start.0, start.1);
        }
        match curve {
            OutlineCurve::Line(_, p1) => {
                pb.line_to(px + p1.x * scale, py - p1.y * scale);
            }
            OutlineCurve::Quad(_, p1, p2) => {
                pb.quad_to(
                    px + p1.x * scale,
                    py - p1.y * scale,
                    px + p2.x * scale,
                    py - p2.y * scale,
                );
            }
            OutlineCurve::Cubic(_, p1, p2, p3) => {
                pb.cubic_to(
                    px + p1.x * scale,
                    py - p1.y * scale,
                    px + p2.x * scale,
                    py - p2.y * scale,
                    px + p3.x * scale,
                    py - p3.y * scale,
                );
            }
        }
        last_end = Some(end);
    }
    if last_end.is_some() {
        pb.close();
    }
    pb.finish()
}
