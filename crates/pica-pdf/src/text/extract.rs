//! Collects positioned Unicode glyphs from a page's content stream.
//!
//! The page is interpreted by hayro with a device that ignores every paint
//! operation and records only glyph runs. Work is bounded by
//! [`MAX_GLYPHS_PER_PAGE`]: once the cap is reached further glyphs are
//! dropped, so a hostile content stream cannot grow memory without limit.

use hayro::hayro_interpret::font::{Glyph, GlyphRun};
use hayro::hayro_interpret::hayro_syntax::object::Dict;
use hayro::hayro_interpret::hayro_syntax::page::Page;
use hayro::hayro_interpret::kurbo::{Affine, BezPath, Rect};
use hayro::hayro_interpret::{
    BlendMode, ClipPath, Context, Device, DrawMode, DrawProps, Image, ImageDrawProps,
    InterpreterCache, InterpreterSettings, RenderContent, SoftMask, TransformExt as _,
    interpret_page,
};

use super::geometry::{Frame, TextRect};

/// Glyphs kept from one page; the rest are ignored.
pub const MAX_GLYPHS_PER_PAGE: usize = 200_000;
/// Characters kept per glyph. A ToUnicode map may send one code to a long
/// string; real fonts map to a ligature or a few letters at most.
pub const MAX_CHARS_PER_GLYPH: usize = 8;
/// Characters kept from one page.
pub const MAX_CHARS_PER_PAGE: usize = 400_000;
/// Decoded content streams larger than this are not interpreted for text.
pub const MAX_CONTENT_BYTES: usize = 8 * 1024 * 1024;

const UNITS_PER_EM: f64 = 1000.0;
/// Advance used when a font reports none, in thousandths of an em.
const DEFAULT_ADVANCE: f64 = 500.0;
const DESCENT: f64 = -0.2;
const ASCENT: f64 = 0.85;

/// One glyph with its Unicode text and page-space box.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct RawGlyph {
    pub(super) text: String,
    pub(super) rect: TextRect,
    pub(super) frame: Frame,
    /// The font size in page points.
    pub(super) em: f32,
}

pub(super) fn collect_glyphs(page: &Page<'_>) -> Vec<RawGlyph> {
    // hayro has no way to abort an interpreter run, so the work is bounded up
    // front: an oversized content stream is skipped, and only the page
    // content (not annotation appearance streams) is interpreted.
    if page
        .page_stream()
        .is_none_or(|stream| stream.len() > MAX_CONTENT_BYTES)
    {
        return Vec::new();
    }
    let base = page.initial_transform(true).to_kurbo();
    let (width, height) = page.render_dimensions();
    let cache = InterpreterCache::new();
    let mut context = Context::new(
        base,
        Rect::new(0.0, 0.0, f64::from(width), f64::from(height)),
        &cache,
        page.xref(),
        InterpreterSettings {
            render_content: RenderContent::PAGE,
            ..InterpreterSettings::default()
        },
    );
    let mut collector = Collector::default();
    interpret_page(page, &mut context, &mut collector);
    collector.glyphs
}

#[derive(Default)]
struct Collector {
    glyphs: Vec<RawGlyph>,
    chars: usize,
    /// Identifies the previous run so a fill-and-stroke run is kept once.
    previous: Option<(usize, [u64; 6])>,
}

impl Collector {
    fn push(&mut self, glyph: &Glyph<'_>, transform: Affine) {
        let Some(unicode) = glyph.as_unicode() else {
            return;
        };
        let text = match unicode {
            hayro::hayro_interpret::hayro_cmap::BfString::Char(ch) => ch.to_string(),
            hayro::hayro_interpret::hayro_cmap::BfString::String(text) => text,
        };
        let text: String = text.chars().take(MAX_CHARS_PER_GLYPH).collect();
        if text.is_empty() {
            return;
        }
        let count = text.chars().count();
        if self.chars + count > MAX_CHARS_PER_PAGE {
            return;
        }
        self.chars += count;
        let advance = match glyph {
            Glyph::Outline(outline) => outline.advance_width(),
            Glyph::Type3(_) => None,
        }
        .map_or(DEFAULT_ADVANCE, f64::from)
        .max(1.0);
        let corners = [
            (0.0, DESCENT * UNITS_PER_EM),
            (advance, ASCENT * UNITS_PER_EM),
        ]
        .map(|(x, y)| transform * hayro::hayro_interpret::kurbo::Point::new(x, y));
        let rect = TextRect {
            x0: corners[0].x.min(corners[1].x) as f32,
            y0: corners[0].y.min(corners[1].y) as f32,
            x1: corners[0].x.max(corners[1].x) as f32,
            y1: corners[0].y.max(corners[1].y) as f32,
        };
        let [a, b, c, d, _, _] = transform.as_coeffs();
        let em = (c.hypot(d) * UNITS_PER_EM) as f32;
        if !rect.is_finite() || !em.is_finite() || em <= 0.0 {
            return;
        }
        self.glyphs.push(RawGlyph {
            text,
            rect,
            frame: Frame::of_direction(a, b),
            em,
        });
    }
}

impl<'a> Device<'a> for Collector {
    fn draw_glyph_run(&mut self, run: &GlyphRun<'_, 'a>, props: DrawProps<'a>, _: &DrawMode) {
        let glyphs = run.glyphs();
        let Some(first) = glyphs.first() else {
            return;
        };
        let signature = (
            glyphs.len(),
            (props.transform * first.transform())
                .as_coeffs()
                .map(f64::to_bits),
        );
        if self.previous == Some(signature) {
            return;
        }
        self.previous = Some(signature);
        for glyph in glyphs {
            if self.glyphs.len() >= MAX_GLYPHS_PER_PAGE {
                return;
            }
            self.push(glyph, props.transform * glyph.transform());
        }
    }

    fn draw_path(&mut self, _: &BezPath, _: DrawProps<'a>, _: &DrawMode) {}
    fn push_clip_path(&mut self, _: &ClipPath) {}
    fn push_transparency_group(&mut self, _: f32, _: Option<SoftMask<'a>>, _: BlendMode) {}
    fn draw_image(&mut self, _: Image<'a, '_>, _: ImageDrawProps<'a>) {}
    fn pop_clip(&mut self) {}
    fn pop_transparency_group(&mut self) {}
    fn begin_marked_content(&mut self, _: &[u8], _: Option<&Dict<'_>>) {}
}
