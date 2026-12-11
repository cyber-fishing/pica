//! Asynchronous LaTeX math typesetting via RaTeX + direct `tiny-skia` rasterization
//! into native Rune [`rune::Pixels`].
//!
//! Formulas are extracted strictly from `pica-editor` CST runs (never by re-parsing
//! Markdown `$` characters), laid out off the UI thread with `ratex-parser` +
//! `ratex-layout` inside `std::panic::catch_unwind`, and rasterized directly from
//! cached glyph outlines (`ratex-font-loader` + process-shared `SystemFontResolver`)
//! onto a `tiny-skia` pixmap in a single hop — eliminating SVG XML formatting,
//! `roxmltree`/`usvg` re-parsing, and `ImageCache` FIFO queue contention.
//!
//! Scheduling uses a self-pumping multi-core 3-tier priority pool:
//! - **Visible** (LIFO, highest): formulas currently drawn by `view()`.
//! - **Prefetch** (FIFO, medium): formulas near the active scroll viewport.
//! - **Warmup** (FIFO, lowest): off-thread whole-document CST pre-warm.
//!
//! Off-screen `Prefetch` and `Warmup` completions populate the cache silently
//! without waking the UI thread or triggering view commits; only visible formulas
//! wake the host and commit in coalesced batches.

use std::cell::OnceCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use ab_glyph::{Font, FontRef, FontVec, GlyphId, OutlineCurve};
use pica_buffer::{BufferOffset, Rope, TextSource};
use pica_editor::{
    LeafKind, ProjectionPolicy, Run, RunStyle, TableView, ViewportProjection, present_block,
};
use pica_markdown::cst::{
    InlinePiece, child_of_kind, code_span_text, inline_pieces, text_without_prefixes,
};
use pica_markdown::{RedElement, RedNode, SyntaxKind, SyntaxTree, decode_reference};
use pica_workbench::render_queue::{RenderCache, Slot};
use ratex_font::FontId;
use ratex_font_loader::{OutlineSourceId, ParsedFontSet, SystemFontResolver, outline_cache};
use ratex_layout::{LayoutOptions, layout, to_display_list, validate_layout};
use ratex_svg::{SvgOptions, render_to_svg};
use ratex_types::color::Color as RatexColor;
use ratex_types::display_item::{DisplayItem, DisplayList};
use ratex_types::math_style::MathStyle;
use ratex_types::path_command::PathCommand;
use resvg::tiny_skia::{
    FillRule, LineCap, LineJoin, Paint, PathBuilder, Pixmap, Rect, Stroke, Transform,
};
use rune::color::srgb_encode;
use rune::{Color, El, Pixels, Waker, col, el, row, task, text};
use rune_kit::{Badge, BadgeVariant};

use super::budget::{BudgetAccount, CacheKind, RichIslandMemoryBudget};
use crate::theme::WorkbenchTheme;

/// Maximum accepted LaTeX source length in UTF-8 bytes.
pub(crate) const MAX_SOURCE_BYTES: usize = 16 * 1024;

/// Maximum rasterized side in device pixels (safe across Metal/wgpu/WebGL2 atlases).
const MAX_SIDE_PX: f32 = 4096.0;

/// Maximum rasterized area in device pixels (32 MiB of RGBA).
const MAX_PIXELS: f64 = 8.0 * 1024.0 * 1024.0;

/// Safety margin around rasterized glyph overhangs / radical hooks in logical points.
const RASTER_MARGIN_PT: f32 = 1.5;

/// Hard cap on dashed line segments for pathological `\hdashline` widths.
const MAX_DASHES: usize = 2048;

/// Maximum number of finished math rasters retained per store.
const CACHE_CAPACITY: usize = 2048;

/// Maximum decoded RGBA bytes retained across all cached math formulas.
const MAX_CACHE_BYTES: usize = 48 * 1024 * 1024;

/// Relative scale factor applied to display (`$$ ... $$`) math over body text.
pub(crate) const BLOCK_MATH_SCALE: f32 = 1.05;

/// Table header cell font size (shared between `table.rs` and background CST warmup).
pub(crate) const TABLE_HEADER_FONT_SIZE: f32 = 12.5;

/// Table body cell font size (shared between `table.rs` and background CST warmup).
pub(crate) const TABLE_BODY_FONT_SIZE: f32 = 13.5;

/// Returns the `(font_size, ink_color)` used for an Outline heading row at `level`,
/// keeping Outline math rendering and background CST warmup on identical cache keys.
#[must_use]
pub(crate) fn outline_heading_style(level: u8, theme: WorkbenchTheme) -> (f32, Color) {
    match level {
        1 => (12.5, theme.ink),
        2 => (12.0, theme.ink.alpha(0.86)),
        3 => (11.5, theme.ink.alpha(0.76)),
        _ => (11.5, theme.muted),
    }
}

/// Ordered inline piece of a heading extracted strictly from `pica-markdown`'s CST.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum HeadingPiece {
    /// Decoded plain text fragment.
    Text(String),
    /// Trimmed LaTeX body of an inline math (`$...$` / `$$...$$`) span.
    InlineMath(String),
}

/// Extracts ordered plain-text and inline-math pieces from the top-level heading
/// starting at `heading_start`, strictly reusing `pica-markdown`'s resolved inline CST
/// (matching `pica_markdown::outline` without regex or a second Markdown parser).
#[must_use]
pub(crate) fn heading_inline_pieces(
    rope: &Rope,
    tree: &SyntaxTree,
    heading_start: BufferOffset,
) -> Option<Vec<HeadingPiece>> {
    let heading = tree.top_level_block_at(heading_start)?;
    if heading.kind() != SyntaxKind::Heading {
        return None;
    }
    let content = child_of_kind(&heading, SyntaxKind::InlineContent)?;
    let resolved = tree.inline(rope, &content);
    let mut pieces = Vec::new();
    collect_heading_elements(rope, &resolved.children().collect::<Vec<_>>(), &mut pieces);
    trim_heading_pieces(&mut pieces);
    Some(pieces)
}

fn push_heading_text(pieces: &mut Vec<HeadingPiece>, text: &str) {
    if text.is_empty() {
        return;
    }
    if let Some(HeadingPiece::Text(prev)) = pieces.last_mut() {
        prev.push_str(text);
    } else {
        pieces.push(HeadingPiece::Text(text.to_owned()));
    }
}

fn collect_heading_elements(
    source: &(impl TextSource + ?Sized),
    children: &[RedElement],
    out: &mut Vec<HeadingPiece>,
) {
    for piece in inline_pieces(source, children) {
        match piece {
            InlinePiece::Text(text) => push_heading_text(out, &text),
            InlinePiece::Node(node) => collect_heading_node(source, node, out),
        }
    }
}

fn collect_heading_node(
    source: &(impl TextSource + ?Sized),
    node: &RedNode,
    out: &mut Vec<HeadingPiece>,
) {
    match node.kind() {
        SyntaxKind::CodeSpan => push_heading_text(out, &code_span_text(source, node, false)),
        SyntaxKind::InlineMath => {
            if let Some(body) = child_of_kind(node, SyntaxKind::MathBody) {
                let raw = text_without_prefixes(source, &body);
                let trimmed = raw.trim();
                if !trimmed.is_empty() {
                    out.push(HeadingPiece::InlineMath(trimmed.to_owned()));
                }
            }
        }
        SyntaxKind::Link | SyntaxKind::Image => {
            if let Some(text_node) = child_of_kind(node, SyntaxKind::LinkText) {
                let children: Vec<RedElement> = text_node.children().collect();
                if let Some(inner) = children.get(1..children.len().saturating_sub(1)) {
                    collect_heading_elements(source, inner, out);
                }
            }
        }
        SyntaxKind::Autolink => {
            let raw = text_without_prefixes(source, node);
            let inner = raw
                .strip_prefix('<')
                .map_or(raw.as_str(), |rest| rest.strip_suffix('>').unwrap_or(rest));
            push_heading_text(out, inner);
        }
        SyntaxKind::Escape => {
            let raw = text_without_prefixes(source, node);
            push_heading_text(out, raw.get(1..).unwrap_or_default());
        }
        SyntaxKind::CharacterReference => {
            let raw = text_without_prefixes(source, node);
            let decoded = decode_reference(&raw);
            push_heading_text(out, decoded.as_deref().unwrap_or(&raw));
        }
        SyntaxKind::HardBreak | SyntaxKind::SoftBreak => push_heading_text(out, " "),
        SyntaxKind::InlineHtml
        | SyntaxKind::FootnoteRef
        | SyntaxKind::ContainerPrefix
        | SyntaxKind::OpenDelim
        | SyntaxKind::CloseDelim => {}
        _ => {
            let children: Vec<RedElement> = node.children().collect();
            collect_heading_elements(source, &children, out);
        }
    }
}

fn trim_heading_pieces(pieces: &mut Vec<HeadingPiece>) {
    while let Some(HeadingPiece::Text(first)) = pieces.first_mut() {
        let trimmed = first.trim_start();
        if trimmed.is_empty() {
            pieces.remove(0);
        } else {
            if trimmed.len() != first.len() {
                *first = trimmed.to_owned();
            }
            break;
        }
    }
    while let Some(HeadingPiece::Text(last)) = pieces.last_mut() {
        let trimmed = last.trim_end();
        if trimmed.is_empty() {
            pieces.pop();
        } else {
            if trimmed.len() != last.len() {
                *last = trimmed.to_owned();
            }
            break;
        }
    }
}

/// Maximum waiting visible requests before oldest entries are dropped.
const MAX_VISIBLE_WAITING: usize = 256;

/// Maximum waiting near-viewport prefetch requests.
const MAX_PREFETCH_WAITING: usize = 256;

/// Maximum waiting background whole-document warmup requests.
const MAX_WARMUP_WAITING: usize = 512;

/// Maximum unique formulas scanned during a single document-wide background warmup.
pub(crate) const MAX_WARMUP_SCAN_KEYS: usize = 512;

/// Maximum unique formulas scanned during a single near-viewport prefetch window.
pub(crate) const MAX_VIEWPORT_PREFETCH_KEYS: usize = 128;

/// Process-wide shared system Unicode/CJK/Emoji font resolver so large system
/// fonts (e.g., 23 MiB `Arial Unicode.ttf`) are discovered and parsed once across
/// all math worker threads instead of once per thread.
static SHARED_SYSTEM_FONTS: OnceLock<Arc<SystemFontResolver>> = OnceLock::new();

#[must_use]
fn shared_system_fonts() -> &'static Arc<SystemFontResolver> {
    SHARED_SYSTEM_FONTS.get_or_init(|| Arc::new(SystemFontResolver::new()))
}

/// Scheduling priority tier inside [`MathStore`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum MathPriority {
    /// Document-wide background pre-warming (silent cache fill; never wakes UI).
    Warmup = 0,
    /// Predictive near-viewport prefetch (silent cache fill; never wakes UI).
    Prefetch = 1,
    /// Currently visible in `view()` (LIFO newest-first; wakes UI on completion).
    Visible = 2,
}

/// Why a LaTeX formula could not be typeset or rasterized.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum MathError {
    /// The formula source is empty or whitespace-only.
    #[error("empty formula")]
    Empty,
    /// The formula exceeds [`MAX_SOURCE_BYTES`].
    #[error("formula is {len} bytes long, the limit is {max}")]
    TooLong {
        /// Actual byte length.
        len: usize,
        /// Configured ceiling.
        max: usize,
    },
    /// RaTeX failed to parse the formula.
    #[error("{0}")]
    Parse(String),
    /// The laid-out formula is invalid or exceeds pixel budgets.
    #[error("{0}")]
    Layout(String),
    /// Direct pixel rasterization failed.
    #[error("could not rasterise the formula: {0}")]
    Raster(String),
    /// The background worker panicked or could not start.
    #[error("the typesetter failed on this formula")]
    Internal,
}

/// An inline math span discovered from `pica-editor` CST runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct InlineMathSpan {
    /// Full buffer range including opening and closing `$` / `$$` delimiters.
    pub range: Range<BufferOffset>,
    /// Buffer range of the LaTeX body between delimiters.
    pub body: Range<BufferOffset>,
    /// Index range inside the leaf's `runs` slice.
    pub runs: Range<usize>,
    /// `true` for `$$ ... $$` display-style inline formulas.
    pub display: bool,
}

/// Returns the LaTeX body range of a math block leaf from its CST runs,
/// excluding fence delimiters.
#[must_use]
pub(crate) fn block_math_body(runs: &[Run]) -> Option<Range<BufferOffset>> {
    let mut body: Option<Range<BufferOffset>> = None;
    for run in runs
        .iter()
        .filter(|run| run.style.contains(RunStyle::MATH) && !run.style.contains(RunStyle::SYNTAX))
    {
        body = Some(match body {
            Some(seen) => seen.start.min(run.range.start)..seen.end.max(run.range.end),
            None => run.range.clone(),
        });
    }
    body
}

/// Returns the concatenated LaTeX body text of a math block leaf from its CST
/// runs, excluding fence delimiters (`$$`, `\[`, `\]`) and container prefixes
/// (`> `, list indentation) on every line.
#[must_use]
pub(crate) fn block_math_body_text(
    source: &(impl TextSource + ?Sized),
    runs: &[Run],
) -> Option<String> {
    let mut out = String::new();
    for run in runs
        .iter()
        .filter(|run| run.style.contains(RunStyle::MATH) && !run.style.contains(RunStyle::SYNTAX))
    {
        out.push_str(source.slice(run.range.clone()).as_ref());
    }
    let trimmed = out.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// Extracts single-line inline math spans directly from `pica-editor` runs.
#[must_use]
pub(crate) fn inline_math_spans(
    source: &(impl TextSource + ?Sized),
    runs: &[Run],
) -> Vec<InlineMathSpan> {
    let is_math = |run: &Run| run.style.contains(RunStyle::MATH);
    let is_delim = |run: &Run| run.style.contains(RunStyle::SYNTAX);
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(open) = runs
        .get(at..)
        .and_then(|rest| rest.iter().position(|run| is_math(run) && is_delim(run)))
        .map(|offset| at + offset)
    {
        at = open + 1;
        let is_display = runs.get(open).is_some_and(|first| {
            matches!(source.slice(first.range.clone()).as_ref(), "$$" | "\\[")
        });
        let mut body: Option<Range<BufferOffset>> = None;
        let mut close = None;
        for (index, run) in runs.iter().enumerate().skip(open + 1) {
            if !is_math(run) {
                break;
            }
            if is_delim(run) {
                close = Some(index);
                break;
            }
            if !is_display && source.slice(run.range.clone()).contains('\n') {
                break;
            }
            body = Some(match body {
                Some(seen) => seen.start..run.range.end,
                None => run.range.clone(),
            });
        }
        let Some(close_idx) = close else {
            continue;
        };
        let (Some(body), Some(first), Some(last)) = (body, runs.get(open), runs.get(close_idx))
        else {
            continue;
        };
        found.push(InlineMathSpan {
            range: first.range.start..last.range.end,
            body,
            runs: open..close_idx + 1,
            display: is_display,
        });
        at = close_idx + 1;
    }
    found
}

/// Content-addressed key capturing every visual parameter of a typeset formula.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct MathKey {
    /// Trimmed LaTeX source.
    pub source: Arc<str>,
    /// `true` for display (`$$`) style, `false` for inline (`$`) style.
    pub display: bool,
    /// Font size in logical points, encoded as IEEE-754 bits.
    pub font_bits: u32,
    /// Straight-alpha sRGB ink color `[r, g, b, a]`.
    pub color: [u8; 4],
    /// Display scale factor, encoded as IEEE-754 bits.
    pub scale_bits: u32,
}

impl MathKey {
    /// Constructs a canonical cache key for `source`, converting linear `color` to sRGB bytes.
    #[must_use]
    pub(crate) fn new(
        source: &str,
        display: bool,
        font_size: f32,
        color: Color,
        scale: f32,
    ) -> Self {
        let font = if font_size.is_finite() {
            font_size.max(1.0)
        } else {
            16.0
        };
        let scale = if scale.is_finite() {
            scale.clamp(0.5, 4.0)
        } else {
            1.0
        };
        Self {
            source: Arc::from(source.trim()),
            display,
            font_bits: font.to_bits(),
            color: color_to_srgb_bytes(color),
            scale_bits: scale.to_bits(),
        }
    }

    /// Canonical key matching [`block_math_element`] for a `$$ ... $$` block.
    #[must_use]
    pub(crate) fn for_block(source: &str, theme: WorkbenchTheme, scale: f32) -> Self {
        Self::new(
            source,
            true,
            theme.body.size * BLOCK_MATH_SCALE,
            theme.ink,
            scale,
        )
    }

    /// Canonical key matching [`inline_math_box_sized`] and [`inline_math_element`] for inline math.
    #[must_use]
    pub(crate) fn for_inline(source: &str, theme: WorkbenchTheme, scale: f32) -> Self {
        Self::new(source, false, theme.body.size, theme.ink, scale)
    }

    fn font_size(&self) -> f32 {
        f32::from_bits(self.font_bits)
    }

    fn scale(&self) -> f32 {
        f32::from_bits(self.scale_bits)
    }
}

fn color_to_srgb_bytes(color: Color) -> [u8; 4] {
    let channel = |linear: f32| (srgb_encode(linear.clamp(0.0, 1.0)) * 255.0).round() as u8;
    let alpha = (color.a.clamp(0.0, 1.0) * 255.0).round() as u8;
    [channel(color.r), channel(color.g), channel(color.b), alpha]
}

/// Pure SVG + logical metrics generated by RaTeX (retained for export/diagnostics tests).
#[derive(Clone, Debug, PartialEq)]
#[allow(dead_code)]
pub(crate) struct RenderedMathSvg {
    /// Complete self-contained SVG document bytes with embedded KaTeX glyph outlines.
    pub svg: Arc<[u8]>,
    /// Logical width in points.
    pub width_pt: f32,
    /// Logical height in points (ascent + descent).
    pub height_pt: f32,
    /// Distance from the top edge to the math baseline in logical points.
    pub baseline_pt: f32,
}

/// Typesets `source` into self-contained SVG bytes via RaTeX with size and panic guards.
#[allow(dead_code)]
pub(crate) fn render_math_svg(
    source: &str,
    display: bool,
    font_size: f32,
    color: [u8; 4],
    scale: f32,
) -> Result<RenderedMathSvg, MathError> {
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
        render_math_svg_unguarded(source, display, font_size, color, scale)
    }))
    .unwrap_or(Err(MathError::Internal))
}

#[allow(dead_code)]
fn render_math_svg_unguarded(
    source: &str,
    display: bool,
    font_size: f32,
    color: [u8; 4],
    scale: f32,
) -> Result<RenderedMathSvg, MathError> {
    let list = layout_math(source, display, color)?;
    let em = f64::from(font_size.max(1.0));
    let scale = scale.max(0.1);
    let width_pt = (list.width * em).ceil().max(1.0) as f32;
    let height_pt = ((list.height + list.depth) * em).ceil().max(1.0) as f32;
    let baseline_pt = (list.height * em) as f32;

    let width_px = width_pt * scale;
    let height_px = height_pt * scale;
    if exceeds_pixel_budget(width_px, height_px) {
        return Err(MathError::Layout(format!(
            "the formula would be {width_px:.0} by {height_px:.0} pixels"
        )));
    }

    let svg = render_to_svg(
        &list,
        &SvgOptions {
            font_size: em,
            padding: 0.0,
            stroke_width: 1.5,
            embed_glyphs: true,
            font_dir: String::new(),
        },
    );
    Ok(RenderedMathSvg {
        svg: Arc::from(svg.into_bytes()),
        width_pt,
        height_pt,
        baseline_pt,
    })
}

fn layout_math(source: &str, display: bool, color: [u8; 4]) -> Result<DisplayList, MathError> {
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

fn exceeds_pixel_budget(width_px: f32, height_px: f32) -> bool {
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

fn rasterize_math_direct_unguarded(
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
    let mut straight = vec![0u8; cost];
    for (s, d) in src
        .as_chunks::<4>()
        .0
        .iter()
        .zip(straight.as_chunks_mut::<4>().0)
    {
        let a = s[3];
        if a == 0 {
            continue;
        }
        if a == 255 {
            d.copy_from_slice(s);
        } else {
            let a_u32 = u32::from(a);
            let half = a_u32 / 2;
            d[0] = ((u32::from(s[0]) * 255 + half) / a_u32).min(255) as u8;
            d[1] = ((u32::from(s[1]) * 255 + half) / a_u32).min(255) as u8;
            d[2] = ((u32::from(s[2]) * 255 + half) / a_u32).min(255) as u8;
            d[3] = a;
        }
    }

    let pixels = Pixels::from_rgba(px_w, px_h, straight);
    Ok(MathRaster {
        pixels,
        width: px_w as f32 / scale,
        height: px_h as f32 / scale,
        baseline: RASTER_MARGIN_PT + (list.height * f64::from(em_pt)) as f32,
        cost,
    })
}

fn ratex_paint(color: &RatexColor) -> Paint<'static> {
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

enum DirectFont<'a> {
    Parsed(&'a FontVec),
    Raw(Box<LazyRawFont<'a>>),
    System(&'a FontRef<'static>),
}

struct LazyRawFont<'a> {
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

struct DirectFontRef<'a> {
    font: DirectFont<'a>,
    source_id: OutlineSourceId,
}

fn build_direct_font_refs(data: &ParsedFontSet) -> HashMap<FontId, DirectFontRef<'_>> {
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

fn build_glyph_path(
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

fn outline_to_path(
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

/// Scans `block_range` of an immutable CoW `(rope, tree)` using `pica-editor`'s
/// canonical CST block projection and returns deduplicated [`MathKey`]s matching
/// `block_math_element_styled`, `inline_math_box_sized`, tables, and Outline headings.
/// Blocks without `'$'` are skipped in O(bytes) without invoking inline CST projection.
#[must_use]
pub(crate) fn extract_math_keys_with_sheet(
    rope: &Rope,
    tree: &SyntaxTree,
    block_range: Range<usize>,
    theme: WorkbenchTheme,
    sheet: &crate::layout_engine::DocumentStyleSheet,
    scale: f32,
    max_keys: usize,
) -> Vec<MathKey> {
    let total = tree.top_level_count();
    let start = block_range.start.min(total);
    let end = block_range.end.min(total);
    if start >= end || max_keys == 0 {
        return Vec::new();
    }
    let projection = ViewportProjection::new(rope, tree, ProjectionPolicy::LiveWysiwyg, &[], None);
    let mut keys = Vec::new();
    let mut seen: HashSet<MathKey> = HashSet::new();

    for idx in start..end {
        if keys.len() >= max_keys {
            break;
        }
        let Some(range) = tree.top_level_range(idx) else {
            continue;
        };
        let block_slice = rope.slice(range);
        if !block_slice.contains('$')
            && !block_slice.contains("\\(")
            && !block_slice.contains("\\[")
        {
            continue;
        }
        let Some(block) = present_block(rope, tree, &projection, idx) else {
            continue;
        };
        for leaf in &block.leaves {
            if keys.len() >= max_keys {
                break;
            }
            if matches!(leaf.kind, LeafKind::MathBlock) {
                if let Some(raw_src) = block_math_body_text(rope, &leaf.runs) {
                    let src = strip_latex_tag(&raw_src);
                    if !src.trim().is_empty() {
                        let key = MathKey::new(
                            src.as_ref(),
                            true,
                            sheet.math_block.font.size,
                            sheet.math_block.color,
                            scale,
                        );
                        if seen.insert(key.clone()) {
                            keys.push(key);
                        }
                    }
                }
            } else if matches!(leaf.kind, LeafKind::Table) {
                let header_end = TableView::at(tree, leaf.content_range.start)
                    .and_then(|tv| {
                        (0..tv.display_column_count())
                            .filter_map(|c| tv.cell_range(0, c))
                            .map(|r| r.end)
                            .max()
                    })
                    .unwrap_or(leaf.content_range.start);
                for span in inline_math_spans(rope, &leaf.runs) {
                    if keys.len() >= max_keys {
                        break;
                    }
                    let src = rope.slice(span.body.clone());
                    if !src.trim().is_empty() {
                        let font_size = if span.body.end <= header_end {
                            sheet.table_header_font.size
                        } else {
                            sheet.table_body_font.size
                        };
                        let key =
                            MathKey::new(&src, span.display, font_size, sheet.table.color, scale);
                        if seen.insert(key.clone()) {
                            keys.push(key);
                        }
                    }
                }
            } else {
                let inline_size = sheet.inline_math_size(&leaf.kind);
                let leaf_color = sheet.block_for_leaf(&leaf.kind).color;
                let outline_style = match leaf.kind {
                    LeafKind::Heading { level } => Some(outline_heading_style(level, theme)),
                    _ => None,
                };
                for span in inline_math_spans(rope, &leaf.runs) {
                    if keys.len() >= max_keys {
                        break;
                    }
                    let src = rope.slice(span.body);
                    if !src.trim().is_empty() {
                        let key = MathKey::new(&src, span.display, inline_size, leaf_color, scale);
                        if seen.insert(key.clone()) {
                            keys.push(key);
                        }
                        if let Some((out_size, out_color)) = outline_style
                            && keys.len() < max_keys
                        {
                            let out_key = MathKey::new(&src, false, out_size, out_color, scale);
                            if seen.insert(out_key.clone()) {
                                keys.push(out_key);
                            }
                        }
                    }
                }
            }
        }
    }
    keys
}

/// Convenience wrapper over [`extract_math_keys_with_sheet`] using default typography & styles.
#[cfg(test)]
#[must_use]
pub(crate) fn extract_math_keys_in_range(
    rope: &Rope,
    tree: &SyntaxTree,
    block_range: Range<usize>,
    theme: WorkbenchTheme,
    scale: f32,
    max_keys: usize,
) -> Vec<MathKey> {
    let sheet = crate::layout_engine::DocumentStyleSheet::resolve(
        theme,
        &pica_settings::TypographySettings::default(),
        &pica_settings::SyntaxStylesSettings::default(),
    );
    extract_math_keys_with_sheet(rope, tree, block_range, theme, &sheet, scale, max_keys)
}

struct LandedRaster {
    key: MathKey,
    outcome: Result<Arc<MathRaster>, Arc<str>>,
}

struct MathInner {
    cache: RenderCache<MathKey, Arc<MathRaster>>,
    /// LIFO newest-first queue for currently visible formulas.
    visible_queue: VecDeque<MathKey>,
    /// FIFO queue for predictive near-viewport formulas.
    prefetch_queue: VecDeque<MathKey>,
    /// FIFO queue for whole-document background warmup formulas.
    warmup_queue: VecDeque<MathKey>,
    /// Highest queued priority of each waiting key (enables O(1) promotion without scanning deques).
    queued: HashMap<MathKey, MathPriority>,
    /// Keys currently being rasterized by a worker loop.
    in_flight: HashSet<MathKey>,
    /// Keys requested as visible by `view()` that are waiting for a UI commit once ready.
    visible_pending: HashSet<MathKey>,
    /// Finished visible formulas awaiting `poll_deferred(true)` promotion.
    landed_visible: Vec<LandedRaster>,
    /// Running worker loops currently draining the queues.
    active_workers: usize,
    /// Maximum worker concurrency for this store.
    max_workers: usize,
    /// Coalesces UI wakes while `landed_visible` is already non-empty.
    waker_notified: bool,
    /// Theme/typography epoch.
    epoch: u64,
    /// Monotonic generation bumped on epoch change or `clear()` to discard stale jobs.
    generation: u64,
}

impl MathInner {
    fn queued_count(&self) -> usize {
        self.queued.len()
    }

    fn has_high_priority_work(&self) -> bool {
        !self.visible_queue.is_empty() || !self.prefetch_queue.is_empty()
    }

    fn worker_target(&self) -> usize {
        if self.has_high_priority_work() {
            self.max_workers
        } else {
            // Keep one thread of headroom when only low-priority background warmup is active.
            self.max_workers.saturating_sub(1).max(2)
        }
    }

    fn enqueue(&mut self, key: MathKey, priority: MathPriority) {
        if let Some(&existing) = self.queued.get(&key) {
            if existing >= priority {
                return;
            }
            // Promote to the higher-priority tier; the lower-tier stub will be skipped on pop.
            self.queued.insert(key.clone(), priority);
            self.push_to_tier(key, priority);
            return;
        }
        if self.in_flight.contains(&key) {
            return;
        }
        self.queued.insert(key.clone(), priority);
        self.push_to_tier(key, priority);
    }

    fn push_to_tier(&mut self, key: MathKey, priority: MathPriority) {
        match priority {
            MathPriority::Visible => {
                self.visible_queue.push_back(key);
                while self.visible_queue.len() > MAX_VISIBLE_WAITING {
                    if let Some(evicted) = self.visible_queue.pop_front()
                        && self.queued.get(&evicted) == Some(&MathPriority::Visible)
                    {
                        self.queued.remove(&evicted);
                        self.visible_pending.remove(&evicted);
                        if !self.in_flight.contains(&evicted) {
                            self.cache.forget_pending(&evicted);
                        }
                    }
                }
            }
            MathPriority::Prefetch => {
                self.prefetch_queue.push_back(key);
                while self.prefetch_queue.len() > MAX_PREFETCH_WAITING {
                    if let Some(evicted) = self.prefetch_queue.pop_front()
                        && self.queued.get(&evicted) == Some(&MathPriority::Prefetch)
                    {
                        self.queued.remove(&evicted);
                        if !self.in_flight.contains(&evicted)
                            && !self.visible_pending.contains(&evicted)
                        {
                            self.cache.forget_pending(&evicted);
                        }
                    }
                }
            }
            MathPriority::Warmup => {
                self.warmup_queue.push_back(key);
                while self.warmup_queue.len() > MAX_WARMUP_WAITING {
                    if let Some(evicted) = self.warmup_queue.pop_front()
                        && self.queued.get(&evicted) == Some(&MathPriority::Warmup)
                    {
                        self.queued.remove(&evicted);
                        if !self.in_flight.contains(&evicted)
                            && !self.visible_pending.contains(&evicted)
                        {
                            self.cache.forget_pending(&evicted);
                        }
                    }
                }
            }
        }
    }

    fn pop_next(&mut self) -> Option<(MathKey, u64)> {
        while let Some(key) = self.visible_queue.pop_back() {
            if self.queued.get(&key) == Some(&MathPriority::Visible) {
                self.queued.remove(&key);
                self.in_flight.insert(key.clone());
                return Some((key, self.generation));
            }
        }
        while let Some(key) = self.prefetch_queue.pop_front() {
            if self.queued.get(&key) == Some(&MathPriority::Prefetch) {
                self.queued.remove(&key);
                self.in_flight.insert(key.clone());
                return Some((key, self.generation));
            }
        }
        while let Some(key) = self.warmup_queue.pop_front() {
            if self.queued.get(&key) == Some(&MathPriority::Warmup) {
                self.queued.remove(&key);
                self.in_flight.insert(key.clone());
                return Some((key, self.generation));
            }
        }
        None
    }

    fn workers_to_spawn(&mut self) -> usize {
        let pending = self.queued_count();
        if pending == 0 {
            return 0;
        }
        let target = self.worker_target().min(self.active_workers + pending);
        let to_spawn = target.saturating_sub(self.active_workers);
        self.active_workers += to_spawn;
        to_spawn
    }

    fn cancel_queued_and_stale(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        for key in self.queued.drain().map(|(k, _)| k) {
            self.cache.forget_pending(&key);
        }
        for key in self.in_flight.drain() {
            self.cache.forget_pending(&key);
        }
        for item in self.landed_visible.drain(..) {
            self.cache.forget_pending(&item.key);
        }
        self.visible_queue.clear();
        self.prefetch_queue.clear();
        self.warmup_queue.clear();
        self.visible_pending.clear();
        self.waker_notified = false;
    }
}

struct MathShared {
    inner: Mutex<MathInner>,
    waker: Arc<Mutex<Option<Waker>>>,
    budget: BudgetAccount,
    ready_epoch: AtomicU64,
}

/// Asynchronous, bounded, theme-epoch-aware cache of RaTeX formulas rasterized
/// directly via `tiny-skia` into [`rune::Pixels`].
///
/// Cheap to clone; all clones share one 3-tier priority pool, one byte-budgeted
/// LRU cache, and one lazy `Option<Waker>` installed once `AppSpec::setup` runs.
#[derive(Clone)]
pub(crate) struct MathStore {
    shared: Arc<MathShared>,
}

impl Default for MathStore {
    fn default() -> Self {
        Self::new()
    }
}

impl MathStore {
    /// Creates an empty math store with its own standalone memory budget.
    #[must_use]
    pub(crate) fn new() -> Self {
        let budget = RichIslandMemoryBudget::default();
        Self::with_budget(&budget)
    }

    /// Creates an empty math store registered against the shared `budget`.
    #[must_use]
    pub(crate) fn with_budget(budget: &RichIslandMemoryBudget) -> Self {
        let max_workers = std::thread::available_parallelism().map_or(4, |n| n.get().clamp(4, 8));
        Self {
            shared: Arc::new(MathShared {
                inner: Mutex::new(MathInner {
                    cache: RenderCache::with_cost_limit(CACHE_CAPACITY, MAX_CACHE_BYTES),
                    visible_queue: VecDeque::new(),
                    prefetch_queue: VecDeque::new(),
                    warmup_queue: VecDeque::new(),
                    queued: HashMap::new(),
                    in_flight: HashSet::new(),
                    visible_pending: HashSet::new(),
                    landed_visible: Vec::new(),
                    active_workers: 0,
                    max_workers,
                    waker_notified: false,
                    epoch: 0,
                    generation: 1,
                }),
                waker: Arc::new(Mutex::new(None)),
                budget: budget.register(CacheKind::Math),
                ready_epoch: AtomicU64::new(0),
            }),
        }
    }

    /// Returns total decoded RGBA bytes currently retained in the math raster cache.
    #[must_use]
    pub(crate) fn resident_bytes(&self) -> usize {
        lock(&self.shared.inner).cache.total_cost()
    }

    /// Evicts oldest cached math rasters until resident bytes are at or below `max_bytes`.
    pub(crate) fn trim_to_bytes(&self, max_bytes: usize) -> usize {
        let (evicted, _remaining) = {
            let mut inner = lock(&self.shared.inner);
            let evicted = inner.cache.trim_to_cost(max_bytes);
            let remaining = inner.cache.total_cost();
            self.shared.budget.set_bytes(remaining);
            (evicted, remaining)
        };
        if evicted > 0 {
            self.shared.ready_epoch.fetch_add(1, Ordering::AcqRel);
        }
        evicted
    }

    /// Monotonic counter incremented whenever any visible formula commits or resets.
    #[must_use]
    pub(crate) fn ready_epoch(&self) -> u64 {
        self.shared.ready_epoch.load(Ordering::Acquire)
    }

    /// Current generation counter (bumped on epoch change or `clear`).
    #[must_use]
    pub(crate) fn generation(&self) -> u64 {
        lock(&self.shared.inner).generation
    }

    /// Installs or replaces the Rune waker provided by `AppSpec::setup`.
    pub(crate) fn install_waker(&self, waker: Waker) {
        *lock(&self.shared.waker) = Some(waker);
    }

    /// Releases excess queue and scratch-table capacity during Rune window rest
    /// without dropping rendered formula entries.
    pub(crate) fn trim_idle_capacity(&self) {
        let mut inner = lock(&self.shared.inner);
        let cap_for = |len: usize, floor: usize| (len.saturating_mul(2)).max(floor);
        let vc = cap_for(inner.visible_queue.len(), 16);
        if inner.visible_queue.capacity() > vc {
            inner.visible_queue.shrink_to(vc);
        }
        let pc = cap_for(inner.prefetch_queue.len(), 16);
        if inner.prefetch_queue.capacity() > pc {
            inner.prefetch_queue.shrink_to(pc);
        }
        let wc = cap_for(inner.warmup_queue.len(), 16);
        if inner.warmup_queue.capacity() > wc {
            inner.warmup_queue.shrink_to(wc);
        }
        let qc = cap_for(inner.queued.len(), 16);
        if inner.queued.capacity() > qc {
            inner.queued.shrink_to(qc);
        }
        let fc = cap_for(inner.in_flight.len(), 16);
        if inner.in_flight.capacity() > fc {
            inner.in_flight.shrink_to(fc);
        }
        let vpc = cap_for(inner.visible_pending.len(), 16);
        if inner.visible_pending.capacity() > vpc {
            inner.visible_pending.shrink_to(vpc);
        }
        let lc = cap_for(inner.landed_visible.len(), 16);
        if inner.landed_visible.capacity() > lc {
            inner.landed_visible.shrink_to(lc);
        }
    }

    /// Synchronizes the theme/typography epoch, abandoning stale waiting and in-flight work.
    pub(crate) fn sync_epoch(&self, epoch: u64) {
        let mut inner = lock(&self.shared.inner);
        if inner.epoch == epoch {
            return;
        }
        inner.epoch = epoch;
        inner.cancel_queued_and_stale();
        self.shared.ready_epoch.fetch_add(1, Ordering::AcqRel);
    }

    /// Looks up `key` for a currently visible formula, scheduling or promoting
    /// direct off-thread rasterization at [`MathPriority::Visible`] on a cache miss.
    #[must_use]
    pub(crate) fn lookup(&self, key: &MathKey) -> Slot<Arc<MathRaster>> {
        let to_spawn = {
            let mut inner = lock(&self.shared.inner);
            if let Some(slot) = inner.cache.get(key) {
                match slot {
                    Slot::Ready(_) | Slot::Failed(_) => return slot,
                    Slot::Pending => {
                        // A formula already warming/prefetching just scrolled on screen:
                        // register it as visible-pending and promote it ahead of background work.
                        inner.visible_pending.insert(key.clone());
                        if inner.queued.contains_key(key) {
                            inner.enqueue(key.clone(), MathPriority::Visible);
                        }
                        inner.workers_to_spawn()
                    }
                }
            } else {
                inner.cache.begin(key);
                inner.visible_pending.insert(key.clone());
                inner.enqueue(key.clone(), MathPriority::Visible);
                inner.workers_to_spawn()
            }
        };
        self.spawn_workers(to_spawn);
        Slot::Pending
    }

    /// Synchronous `<1ms` fast-path lookup used exclusively for the single formula
    /// actively being edited under the caret so its micro-popover updates on the very
    /// same frame with zero worker-wakeup lag.
    #[must_use]
    pub(crate) fn lookup_immediate(&self, key: &MathKey) -> Slot<Arc<MathRaster>> {
        /// Maximum LaTeX byte length eligible for synchronous active-caret rasterization.
        const IMMEDIATE_MAX_BYTES: usize = 2048;

        {
            let mut inner = lock(&self.shared.inner);
            if let Some(slot @ (Slot::Ready(_) | Slot::Failed(_))) = inner.cache.get(key) {
                return slot;
            }
        }
        if key.source.len() > IMMEDIATE_MAX_BYTES {
            return self.lookup(key);
        }
        let outcome = rasterize_math_direct(
            &key.source,
            key.display,
            key.font_size(),
            key.color,
            key.scale(),
        )
        .map(Arc::new)
        .map_err(|err| Arc::<str>::from(err.to_string()));

        let slot = {
            let mut inner = lock(&self.shared.inner);
            inner.visible_pending.remove(key);
            inner.queued.remove(key);
            let _ = inner.cache.begin(key);
            let (slot, inserted_cost) = match outcome {
                Ok(raster) => {
                    let cost = raster.cost;
                    let ready = Slot::Ready(raster);
                    inner
                        .cache
                        .finish_with_cost(key.clone(), ready.clone(), cost);
                    (ready, cost)
                }
                Err(msg) => {
                    let failed = Slot::Failed(msg);
                    inner.cache.finish_with_cost(key.clone(), failed.clone(), 0);
                    (failed, 0)
                }
            };
            // Respect the shared process memory budget by trimming older cached math
            // entries, while keeping the just-rasterized active-caret formula resident
            // (so cross-island enforcement can fairly evict stale entries from other caches).
            let effective_limit = self
                .shared
                .budget
                .effective_limit(MAX_CACHE_BYTES)
                .max(inserted_cost.min(MAX_CACHE_BYTES));
            inner.cache.trim_to_cost(effective_limit);
            let total_bytes = inner.cache.total_cost();
            self.shared.budget.set_bytes(total_bytes);
            slot
        };
        self.shared.ready_epoch.fetch_add(1, Ordering::AcqRel);
        slot
    }

    /// Enqueues off-screen formulas at `priority` (`Prefetch` or `Warmup`).
    /// Completions populate the cache silently without waking the UI thread.
    pub(crate) fn prefetch_batch(&self, keys: Vec<MathKey>, priority: MathPriority) {
        if keys.is_empty() {
            return;
        }
        let to_spawn = {
            let mut inner = lock(&self.shared.inner);
            for key in keys {
                if let Some(slot) = inner.cache.get(&key) {
                    if matches!(slot, Slot::Pending) && inner.queued.contains_key(&key) {
                        inner.enqueue(key, priority);
                    }
                    continue;
                }
                if inner.cache.begin(&key) {
                    if priority == MathPriority::Visible {
                        inner.visible_pending.insert(key.clone());
                    }
                    inner.enqueue(key, priority);
                }
            }
            inner.workers_to_spawn()
        };
        self.spawn_workers(to_spawn);
    }

    /// Spawns a lightweight background CST scan over `block_range` of an immutable
    /// CoW `(rope, tree)` and feeds discovered formulas into [`Self::prefetch_batch`].
    /// Set `reverse` when scrolling upward so blocks closest to the viewport edge
    /// enter the FIFO prefetch queue first. Performs zero work on the UI thread.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn schedule_cst_prefetch(
        &self,
        rope: Rope,
        tree: SyntaxTree,
        block_range: Range<usize>,
        theme: WorkbenchTheme,
        sheet: crate::layout_engine::DocumentStyleSheet,
        scale: f32,
        priority: MathPriority,
        max_keys: usize,
        reverse: bool,
    ) {
        let store = self.clone();
        let expected_gen = self.generation();
        let _ = task::spawn("pica-math-scan", move || {
            if store.generation() != expected_gen {
                return;
            }
            let mut keys = extract_math_keys_with_sheet(
                &rope,
                &tree,
                block_range,
                theme,
                &sheet,
                scale,
                max_keys,
            );
            if reverse {
                keys.reverse();
            }
            if keys.is_empty() || store.generation() != expected_gen {
                return;
            }
            store.prefetch_batch(keys, priority);
        });
    }

    /// Returns `true` when `source` is already rasterized as a ready inline
    /// math widget at `(font_size, color, scale)`, without enqueueing background work.
    #[must_use]
    pub(crate) fn is_inline_sized_ready(
        &self,
        source: &str,
        display: bool,
        font_size: f32,
        color: Color,
        scale: f32,
    ) -> bool {
        let trimmed = source.trim();
        if trimmed.is_empty() {
            return false;
        }
        let key = MathKey::new(trimmed, display, font_size, color, scale);
        let mut inner = lock(&self.shared.inner);
        matches!(inner.cache.get(&key), Some(Slot::Ready(_)))
    }

    /// Promotes completed visible formulas into the cache and returns `true`
    /// when any visible slot changed.
    pub(crate) fn poll(&self) -> bool {
        self.poll_deferred(true)
    }

    /// Like [`Self::poll`], but when `allow_commit` is `false` (during an active scroll),
    /// holds finished visible promotions until scrolling settles while background workers
    /// continue rasterizing both visible and off-screen formulas at full speed.
    pub(crate) fn poll_deferred(&self, allow_commit: bool) -> bool {
        if !allow_commit {
            return false;
        }
        let changed = {
            let mut inner = lock(&self.shared.inner);
            inner.waker_notified = false;
            let landed = std::mem::take(&mut inner.landed_visible);
            if landed.is_empty() {
                false
            } else {
                for item in landed {
                    inner.visible_pending.remove(&item.key);
                    match item.outcome {
                        Ok(raster) => {
                            let cost = raster.cost;
                            inner
                                .cache
                                .finish_with_cost(item.key, Slot::Ready(raster), cost);
                        }
                        Err(msg) => {
                            inner.cache.finish_with_cost(item.key, Slot::Failed(msg), 0);
                        }
                    }
                }
                let effective_limit = self.shared.budget.effective_limit(MAX_CACHE_BYTES);
                inner.cache.trim_to_cost(effective_limit);
                let total_bytes = inner.cache.total_cost();
                self.shared.budget.set_bytes(total_bytes);
                true
            }
        };
        if changed {
            self.shared.ready_epoch.fetch_add(1, Ordering::AcqRel);
        }
        changed
    }

    /// Returns `true` when finished visible rasters or failures are waiting to commit.
    #[must_use]
    pub(crate) fn has_deferred_ready(&self) -> bool {
        !lock(&self.shared.inner).landed_visible.is_empty()
    }

    /// Returns `true` when any visible formula is still in flight, queued, or waiting to commit.
    /// Pure off-screen `Prefetch`/`Warmup` work returns `false` so silent pre-warming never
    /// triggers unnecessary UI wake timers.
    #[must_use]
    pub(crate) fn has_visible_work(&self) -> bool {
        let inner = lock(&self.shared.inner);
        !inner.visible_pending.is_empty() || !inner.landed_visible.is_empty()
    }

    /// Clears all cached formulas, waiting requests, and in-flight rasters.
    pub(crate) fn clear(&self) {
        {
            let mut inner = lock(&self.shared.inner);
            inner.epoch = inner.epoch.wrapping_add(1);
            inner.cancel_queued_and_stale();
            inner.cache.clear();
            self.shared.budget.set_bytes(0);
        }
        self.shared.ready_epoch.fetch_add(1, Ordering::AcqRel);
    }

    /// Returns `true` when no queued, in-flight, or unpromoted math work remains.
    #[must_use]
    pub(crate) fn is_settled(&self) -> bool {
        let inner = lock(&self.shared.inner);
        inner.queued.is_empty() && inner.in_flight.is_empty() && inner.landed_visible.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn isolate_gate(&self) {
        // Each `MathStore` already owns its own isolated worker pool.
    }

    fn spawn_workers(&self, count: usize) {
        for _ in 0..count {
            let store = self.clone();
            if task::spawn("pica-math-worker", move || store.worker_loop()).is_err() {
                let mut inner = lock(&self.shared.inner);
                inner.active_workers = inner.active_workers.saturating_sub(1);
            }
        }
    }

    fn worker_loop(&self) {
        struct WorkerGuard<'a> {
            store: &'a MathStore,
            active: bool,
        }
        impl Drop for WorkerGuard<'_> {
            fn drop(&mut self) {
                if !self.active {
                    return;
                }
                let to_spawn = {
                    let mut inner = lock(&self.store.shared.inner);
                    inner.active_workers = inner.active_workers.saturating_sub(1);
                    inner.workers_to_spawn()
                };
                self.store.spawn_workers(to_spawn);
            }
        }

        let mut guard = WorkerGuard {
            store: self,
            active: true,
        };

        loop {
            let job = {
                let mut inner = lock(&self.shared.inner);
                if let Some(job) = inner.pop_next() {
                    job
                } else {
                    inner.active_workers = inner.active_workers.saturating_sub(1);
                    guard.active = false;
                    return;
                }
            };
            let (key, generation) = job;
            let outcome = rasterize_math_direct(
                &key.source,
                key.display,
                key.font_size(),
                key.color,
                key.scale(),
            )
            .map(Arc::new)
            .map_err(|err| Arc::<str>::from(err.to_string()));
            self.complete_job(key, generation, outcome);
        }
    }

    fn complete_job(
        &self,
        key: MathKey,
        generation: u64,
        outcome: Result<Arc<MathRaster>, Arc<str>>,
    ) {
        let should_wake = {
            let mut inner = lock(&self.shared.inner);
            if generation != inner.generation {
                // Epoch changed or store cleared while this worker was running.
                return;
            }
            inner.in_flight.remove(&key);
            if inner.visible_pending.contains(&key) {
                inner.landed_visible.push(LandedRaster { key, outcome });
                if !inner.waker_notified {
                    inner.waker_notified = true;
                    true
                } else {
                    false
                }
            } else {
                // Off-screen Prefetch/Warmup: silently insert directly into the LRU cache
                // with zero UI wake and zero view commit.
                match outcome {
                    Ok(raster) => {
                        let cost = raster.cost;
                        inner.cache.finish_with_cost(key, Slot::Ready(raster), cost);
                    }
                    Err(msg) => {
                        inner.cache.finish_with_cost(key, Slot::Failed(msg), 0);
                    }
                }
                let effective_limit = self.shared.budget.effective_limit(MAX_CACHE_BYTES);
                inner.cache.trim_to_cost(effective_limit);
                let total = inner.cache.total_cost();
                self.shared.budget.set_bytes(total);
                return;
            }
        };
        if should_wake {
            self.wake();
        }
    }

    fn wake(&self) {
        let waker = lock(&self.shared.waker).clone();
        if let Some(wake) = waker {
            wake();
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Renders a display (`$$ ... $$`) math block element using resolved stylesheet
/// box metrics (`font_size`, `color`, `background`, `padding_x`, `padding_y`, `radius`).
#[must_use]
pub(crate) fn block_math_element_styled(
    store: &MathStore,
    source: &str,
    theme: WorkbenchTheme,
    sheet: &crate::layout_engine::DocumentStyleSheet,
    scale: f32,
) -> El {
    block_math_element_styled_numbered(store, source, theme, sheet, scale, None, None, None)
}

/// Strips all explicit `\tag{...}` and `\tag*{...}` directives from display-math
/// TeX before sending it to RaTeX when Pica renders the right-aligned equation
/// tag slot itself (prevents RaTeX from printing duplicate or unparsed tags).
#[must_use]
pub(crate) fn strip_latex_tag(source: &str) -> std::borrow::Cow<'_, str> {
    if !source.contains("\\tag{") && !source.contains("\\tag*{") {
        return std::borrow::Cow::Borrowed(source);
    }
    let mut current = source.to_owned();
    loop {
        let next_tag = match (current.find("\\tag*{"), current.find("\\tag{")) {
            (Some(a), Some(b)) if a < b => Some((a, "\\tag*{".len())),
            (Some(a), None) => Some((a, "\\tag*{".len())),
            (_, Some(b)) => Some((b, "\\tag{".len())),
            (None, None) => None,
        };
        let Some((start, prefix_len)) = next_tag else {
            break;
        };
        let rest = &current[start + prefix_len..];
        let Some(close) = rest.find('}') else {
            break;
        };
        let end = start + prefix_len + close + 1;
        let mut out = String::with_capacity(current.len());
        out.push_str(current[..start].trim_end_matches([' ', '\t']));
        let tail = current[end..].trim_start_matches([' ', '\t']);
        if !tail.is_empty() {
            if !out.is_empty() && !out.ends_with('\n') && !tail.starts_with('\n') {
                out.push(' ');
            }
            out.push_str(tail);
        }
        current = out;
    }
    std::borrow::Cow::Owned(current)
}

/// Renders a display (`$$ ... $$`) math block with an optional right-aligned
/// automatic equation number such as `(1)`, `(2)`, or explicit `\tag{...}`.
///
/// When `avail_width` is supplied, wide equations first collapse the left balancing
/// spacer and then proportionally scale down (up to `0.76×`) before falling back to
/// horizontal scrolling, preventing multi-line equations from clipping mid-symbol.
#[allow(clippy::too_many_arguments)]
#[must_use]
pub(crate) fn block_math_element_styled_numbered(
    store: &MathStore,
    source: &str,
    theme: WorkbenchTheme,
    sheet: &crate::layout_engine::DocumentStyleSheet,
    scale: f32,
    eq_label: Option<&str>,
    eq_key: Option<String>,
    avail_width: Option<f32>,
) -> El {
    block_math_element_impl(
        store,
        source,
        theme,
        sheet,
        scale,
        eq_label,
        eq_key,
        avail_width,
        false,
    )
}

/// Immediate (`<1ms`) styled display-math document block renderer for synchronous
/// full-width previews (such as the Style Studio showcase) that preserve full
/// `MathBlock` surface chrome (background, border, radius).
#[allow(clippy::too_many_arguments)]
#[must_use]
pub(crate) fn block_math_element_styled_immediate(
    store: &MathStore,
    source: &str,
    theme: WorkbenchTheme,
    sheet: &crate::layout_engine::DocumentStyleSheet,
    scale: f32,
    eq_label: Option<&str>,
    avail_width: Option<f32>,
) -> El {
    block_math_element_impl(
        store,
        source,
        theme,
        sheet,
        scale,
        eq_label,
        None,
        avail_width,
        true,
    )
}

/// Immediate (`<1ms`) display-math renderer for the single active `$$ ... $$` block
/// floating Live Preview overlay (`anchored_fit`) under the caret.
///
/// Computes an explicit content-fitted width clamped to `avail_width` so the
/// formula never collapses to `0px` inside shrink-to-fit overlays, enables
/// horizontal scrolling only inside a fixed-width lane when the formula genuinely
/// overflows, and omits duplicate inner box chrome because the outer overlay card
/// owns the solid surface fill and border.
#[allow(clippy::too_many_arguments)]
#[must_use]
pub(crate) fn block_math_preview_immediate(
    store: &MathStore,
    source: &str,
    theme: WorkbenchTheme,
    sheet: &crate::layout_engine::DocumentStyleSheet,
    scale: f32,
    eq_label: Option<&str>,
    avail_width: Option<f32>,
) -> El {
    let render_source = if eq_label.is_some() {
        strip_latex_tag(source)
    } else {
        std::borrow::Cow::Borrowed(source)
    };
    let trimmed = render_source.trim();
    let mb = sheet.math_block;
    let key = MathKey::new(trimmed, true, mb.font.size, mb.color, scale);
    let slot = store.lookup_immediate(&key);
    block_math_floating_preview_from_slot(slot, trimmed, theme, sheet, eq_label, avail_width)
}

fn preview_tag_width(tag: &str) -> f32 {
    let glyph_w: f32 = tag
        .chars()
        .map(|c| if c.is_ascii() { 7.8 } else { 13.0 })
        .sum();
    (glyph_w + 10.0).clamp(40.0, 140.0)
}

fn estimate_preview_text_width(text_str: &str, font_size: f32) -> f32 {
    text_str
        .chars()
        .map(|c| {
            if c.is_ascii() {
                font_size * 0.62
            } else {
                font_size * 1.05
            }
        })
        .sum()
}

fn build_floating_preview_tag(tag: &str, tag_w: f32, theme: WorkbenchTheme) -> El {
    row()
        .key("math-preview-eq-num")
        .w(tag_w)
        .min_w(tag_w)
        .max_w(tag_w)
        .shrink_by(0.0)
        .justify_end()
        .items_center()
        .child(
            text(tag.to_owned())
                .max_w(tag_w)
                .min_w(0.0)
                .font(rune::TextStyle::new(12.5, 440.0).lh(16.0).mono())
                .color(theme.muted.alpha(0.88))
                .truncate()
                .a11y_hidden(),
        )
}

fn block_math_floating_preview_from_slot(
    slot: Slot<Arc<MathRaster>>,
    trimmed: &str,
    theme: WorkbenchTheme,
    sheet: &crate::layout_engine::DocumentStyleSheet,
    eq_label: Option<&str>,
    avail_width: Option<f32>,
) -> El {
    let mb = sheet.math_block;
    let font_size = mb.font.size;
    let max_box_w = avail_width.unwrap_or(620.0).floor().max(120.0);
    let pad_x = mb.padding_x.clamp(12.0, 16.0).round();
    let pad_y = mb.padding_y.clamp(8.0, 12.0).round();
    let gap = 10.0;
    let inner_max_w = (max_box_w - pad_x * 2.0).floor().max(96.0);
    let max_tag_w = (inner_max_w - 72.0 - gap).clamp(36.0, 140.0);
    let tag_w = eq_label.map_or(0.0, |tag| preview_tag_width(tag).min(max_tag_w).ceil());
    let tag_cost = if eq_label.is_some() { tag_w + gap } else { 0.0 };
    let max_lane_w = (inner_max_w - tag_cost).floor().max(48.0);

    match slot {
        Slot::Ready(raster) => {
            let fit_ratio = if raster.width > max_lane_w && raster.width > 1.0 {
                (max_lane_w / raster.width).clamp(0.76, 1.0)
            } else {
                1.0
            };
            let raw_draw_w = (raster.width * fit_ratio).max(1.0);
            let overflows_x = raw_draw_w > max_lane_w + 0.5;
            let draw_w = if overflows_x {
                raw_draw_w
            } else {
                raw_draw_w.min(max_lane_w)
            };
            let draw_h = (raster.height * fit_ratio).max(1.0);
            let min_lane_w = 48.0_f32.min(max_lane_w);
            let lane_w = if overflows_x {
                max_lane_w
            } else {
                draw_w.ceil().clamp(min_lane_w, max_lane_w)
            };
            let target_w = (pad_x * 2.0 + lane_w + tag_cost).min(max_box_w);

            let raster_el = el()
                .key("math-raster-px")
                .w(draw_w)
                .h(draw_h)
                .shrink_by(0.0)
                .pixels(&raster.pixels)
                .a11y_hidden();

            let lane = if overflows_x {
                row()
                    .key("math-preview-scroll-x")
                    .w(lane_w)
                    .min_w(lane_w)
                    .max_w(lane_w)
                    .shrink_by(0.0)
                    .items_center()
                    .scroll_x()
                    .child(raster_el)
            } else {
                row()
                    .w(lane_w)
                    .min_w(lane_w)
                    .max_w(lane_w)
                    .shrink_by(0.0)
                    .justify_center()
                    .items_center()
                    .child(raster_el)
            };

            let mut container = row()
                .role("img")
                .label(match eq_label {
                    Some(tag) => format!("Math formula {tag}: {trimmed}"),
                    None => format!("Math formula: {trimmed}"),
                })
                .w(target_w)
                .px(pad_x)
                .py(pad_y)
                .items_center()
                .child(lane);
            if let Some(tag) = eq_label {
                container = container
                    .gap(gap)
                    .child(build_floating_preview_tag(tag, tag_w, theme));
            }
            container
        }
        Slot::Pending => {
            let est_text_w = estimate_preview_text_width(trimmed, theme.source.size);
            let min_lane_w = 120.0_f32.min(max_lane_w);
            let lane_w = est_text_w.ceil().clamp(min_lane_w, max_lane_w);
            let target_w = (pad_x * 2.0 + lane_w + tag_cost).min(max_box_w);

            let lane = row()
                .w(lane_w)
                .min_w(lane_w)
                .max_w(lane_w)
                .shrink_by(0.0)
                .justify_center()
                .items_center()
                .child(
                    text(trimmed)
                        .max_w(lane_w)
                        .min_w(0.0)
                        .font(theme.source)
                        .color(theme.muted)
                        .truncate()
                        .a11y_hidden(),
                );

            let mut container = row()
                .role("img")
                .label(format!("Typesetting math formula: {trimmed}"))
                .busy(true)
                .w(target_w)
                .min_h((font_size * 1.8).max(32.0))
                .px(pad_x)
                .py(pad_y)
                .items_center()
                .child(lane);
            if let Some(tag) = eq_label {
                container = container
                    .gap(gap)
                    .child(build_floating_preview_tag(tag, tag_w, theme));
            }
            container
        }
        Slot::Failed(err) => {
            let kit = theme.kit();
            let badge = Badge::new("LaTeX")
                .variant(BadgeVariant::Warning)
                .mono()
                .build(&kit);
            let src_display = if trimmed.is_empty() {
                "(empty formula)"
            } else {
                trimmed
            };
            let err_line_w = 64.0 + estimate_preview_text_width(err.as_ref(), theme.detail.size);
            let src_line_w = estimate_preview_text_width(src_display, theme.source.size);
            let desired_w = err_line_w.max(src_line_w) + pad_x * 2.0;
            let target_w = desired_w.ceil().clamp(220.0_f32.min(max_box_w), max_box_w);
            col()
                .role("region")
                .label(format!("Math formula error: {err}"))
                .w(target_w)
                .px(pad_x)
                .py(pad_y)
                .gap(6.0)
                .child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .gap(8.0)
                        .items_center()
                        .child(badge)
                        .child(
                            text(err.as_ref())
                                .font(theme.detail)
                                .color(theme.muted)
                                .wrap_anywhere()
                                .min_w(0.0)
                                .shrink(),
                        ),
                )
                .child(
                    text(src_display)
                        .w_full()
                        .min_w(0.0)
                        .font(theme.source)
                        .color(theme.ink)
                        .wrap_anywhere(),
                )
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn block_math_element_impl(
    store: &MathStore,
    source: &str,
    theme: WorkbenchTheme,
    sheet: &crate::layout_engine::DocumentStyleSheet,
    scale: f32,
    eq_label: Option<&str>,
    eq_key: Option<String>,
    avail_width: Option<f32>,
    immediate: bool,
) -> El {
    let render_source = if eq_label.is_some() {
        strip_latex_tag(source)
    } else {
        std::borrow::Cow::Borrowed(source)
    };
    let trimmed = render_source.trim();
    let mb = sheet.math_block;
    let font_size = mb.font.size;
    let key = MathKey::new(trimmed, true, font_size, mb.color, scale);
    let bg = mb
        .background
        .unwrap_or_else(|| theme.sunken.alpha(if theme.dark { 0.52 } else { 0.38 }));
    let approx_tag_w = eq_label.map_or(0.0, |tag| {
        ((tag.chars().count() as f32) * 7.6 + 8.0).clamp(40.0, 128.0)
    });
    let inner_avail = avail_width.map(|aw| (aw - mb.padding_x * 2.0).max(120.0));
    let build_numbered_row = |center_child: El, content_w: Option<f32>| -> El {
        let scroll_lane = row()
            .grow(1.0)
            .min_w(0.0)
            .items_center()
            .scroll_x()
            .child(el().grow(1.0).min_w(0.0))
            .child(center_child)
            .child(el().grow(1.0).min_w(0.0));
        if let Some(tag) = eq_label {
            let left_spacer_w = match (inner_avail, content_w) {
                (Some(iw), Some(cw)) => {
                    let free = iw - (approx_tag_w + 6.0) - cw;
                    if free >= approx_tag_w + 6.0 {
                        approx_tag_w
                    } else {
                        (free * 0.5).clamp(0.0, approx_tag_w)
                    }
                }
                _ => approx_tag_w,
            };
            let mut tag_el = row()
                .min_w(approx_tag_w.min(40.0))
                .max_w(128.0)
                .shrink_by(0.0)
                .justify_end()
                .items_center()
                .child(
                    text(tag.to_owned())
                        .font(rune::TextStyle::new(12.5, 440.0).lh(16.0).mono())
                        .color(theme.muted.alpha(0.88))
                        .truncate()
                        .a11y_hidden(),
                );
            if let Some(k) = eq_key {
                tag_el = tag_el.key(k);
            }
            let mut r = row().w_full().min_w(0.0).items_center().gap(6.0);
            if left_spacer_w >= 1.0 {
                r = r.child(el().w(left_spacer_w).shrink());
            }
            r.child(scroll_lane).child(tag_el)
        } else {
            scroll_lane
        }
    };
    let slot = if immediate {
        store.lookup_immediate(&key)
    } else {
        store.lookup(&key)
    };
    match slot {
        Slot::Ready(raster) => {
            let max_lane_w = inner_avail.map(|iw| {
                let tag_cost = if eq_label.is_some() {
                    approx_tag_w + 8.0
                } else {
                    0.0
                };
                (iw - tag_cost).max(96.0)
            });
            let fit_ratio = match max_lane_w {
                Some(lane_w) if raster.width > lane_w && raster.width > 1.0 => {
                    (lane_w / raster.width).clamp(0.76, 1.0)
                }
                _ => 1.0,
            };
            let draw_w = (raster.width * fit_ratio).max(1.0);
            let draw_h = (raster.height * fit_ratio).max(1.0);
            row()
                .role("img")
                .label(match eq_label {
                    Some(tag) => format!("Math formula {tag}: {trimmed}"),
                    None => format!("Math formula: {trimmed}"),
                })
                .w_full()
                .px(mb.padding_x)
                .py(mb.padding_y)
                .items_center()
                .fill(bg)
                .border(1.0, mb.accent_color)
                .radius(mb.radius)
                .child(build_numbered_row(
                    el().key("math-raster-px")
                        .w(draw_w)
                        .h(draw_h)
                        .shrink_by(0.0)
                        .pixels(&raster.pixels)
                        .a11y_hidden(),
                    Some(draw_w),
                ))
        }
        Slot::Pending => row()
            .role("img")
            .label(format!("Typesetting math formula: {trimmed}"))
            .busy(true)
            .w_full()
            .min_h((font_size * 1.8).max(32.0))
            .px(mb.padding_x)
            .py(mb.padding_y.min(10.0))
            .items_center()
            .fill(bg)
            .border(1.0, mb.accent_color)
            .radius(mb.radius)
            .child(build_numbered_row(
                text(trimmed)
                    .font(theme.source)
                    .color(theme.muted)
                    .a11y_hidden(),
                None,
            )),
        Slot::Failed(err) => {
            let kit = theme.kit();
            let badge = Badge::new("LaTeX")
                .variant(BadgeVariant::Warning)
                .mono()
                .build(&kit);
            col()
                .role("region")
                .label(format!("Math formula error: {err}"))
                .w_full()
                .px(mb.padding_x)
                .py(mb.padding_y.min(10.0))
                .gap(6.0)
                .fill(theme.sunken)
                .border(1.0, theme.warning.alpha(0.45))
                .radius(mb.radius)
                .child(
                    row().w_full().gap(8.0).items_center().child(badge).child(
                        text(err.as_ref())
                            .font(theme.detail)
                            .color(theme.muted)
                            .wrap_anywhere()
                            .shrink(),
                    ),
                )
                .child(
                    text(if trimmed.is_empty() {
                        "(empty formula)"
                    } else {
                        trimmed
                    })
                    .font(theme.source)
                    .color(theme.ink)
                    .wrap_anywhere(),
                )
        }
    }
}

/// Renders a display (`$$ ... $$`) math block element using default typography metrics.
#[cfg(test)]
#[must_use]
pub(crate) fn block_math_element(
    store: &MathStore,
    source: &str,
    theme: WorkbenchTheme,
    scale: f32,
) -> El {
    let sheet = crate::layout_engine::DocumentStyleSheet::resolve(
        theme,
        &pica_settings::TypographySettings::default(),
        &pica_settings::SyntaxStylesSettings::default(),
    );
    block_math_element_styled(store, source, theme, &sheet, scale)
}

/// Renders a ready inline (`$ ... $`) math formula at an explicit `(font_size, color)`
/// with its exact logical `(width, height, baseline, element)` for native Rune
/// [`rune::InlineBox`] embedding inside paragraphs, table cells, and Outline headings.
#[must_use]
pub(crate) fn inline_math_box_sized(
    store: &MathStore,
    source: &str,
    font_size: f32,
    color: Color,
    scale: f32,
) -> Option<(f32, f32, f32, El)> {
    inline_math_box_sized_mode(store, source, false, font_size, color, scale, false)
}

/// Renders an inline (`$...$`) or inline-display (`$$...$$`) math formula, with optional
/// synchronous `<1ms` rasterization (`immediate == true`) for active-caret micro-popovers.
#[must_use]
pub(crate) fn inline_math_box_sized_mode(
    store: &MathStore,
    source: &str,
    display: bool,
    font_size: f32,
    color: Color,
    scale: f32,
    immediate: bool,
) -> Option<(f32, f32, f32, El)> {
    let trimmed = source.trim();
    if trimmed.is_empty() {
        return None;
    }
    let key = MathKey::new(trimmed, display, font_size, color, scale);
    let slot = if immediate {
        store.lookup_immediate(&key)
    } else {
        store.lookup(&key)
    };
    match slot {
        Slot::Ready(raster) => {
            let w = raster.width.max(1.0);
            let h = raster.height.max(1.0);
            let baseline = raster.baseline.clamp(0.0, h);
            let element = el()
                .role("img")
                .label(trimmed.to_owned())
                .w(w)
                .h(h)
                .pixels(&raster.pixels);
            Some((w, h, baseline, element))
        }
        Slot::Pending | Slot::Failed(_) => None,
    }
}

/// Builds a native Rune [`rune::InlineImage`] for a cached inline formula raster,
/// exposing fractional `ascent` / `descent` baseline metrics and `.bleed(RASTER_MARGIN_PT)`
/// so rendering margin overhangs never inflate the enclosing text line's height.
#[must_use]
pub(crate) fn inline_math_image_sized_mode(
    store: &MathStore,
    source: &str,
    display: bool,
    font_size: f32,
    color: Color,
    scale: f32,
    immediate: bool,
) -> Option<rune::InlineImage> {
    let trimmed = source.trim();
    if trimmed.is_empty() {
        return None;
    }
    let key = MathKey::new(trimmed, display, font_size, color, scale);
    let slot = if immediate {
        store.lookup_immediate(&key)
    } else {
        store.lookup(&key)
    };
    match slot {
        Slot::Ready(raster) => {
            let bleed = RASTER_MARGIN_PT;
            let inner_w = (raster.width - 2.0 * bleed).max(1.0);
            let inner_ascent = (raster.baseline - bleed).max(0.0);
            let inner_descent = (raster.height - raster.baseline - bleed).max(0.0);
            Some(
                rune::InlineImage::new(raster.pixels.clone(), inner_w, inner_ascent, inner_descent)
                    .bleed(bleed)
                    .label(trimmed.to_owned()),
            )
        }
        Slot::Pending | Slot::Failed(_) => None,
    }
}

/// Renders an inline (`$ ... $`) math element reusable in Live paragraphs and Outline headings.
///
/// Returns `None` while the formula is still typesetting (so callers keep displaying
/// crisp inline text without layout jumps) or when `source` is blank. Returns `Some(El)`
/// when the raster is ready or when RaTeX fails (rendering a compact source chip with a
/// muted error badge).
#[must_use]
pub(crate) fn inline_math_element(
    store: &MathStore,
    source: &str,
    theme: WorkbenchTheme,
    scale: f32,
) -> Option<El> {
    let trimmed = source.trim();
    if trimmed.is_empty() {
        return None;
    }
    let key = MathKey::for_inline(trimmed, theme, scale);
    match store.lookup(&key) {
        Slot::Ready(raster) => Some(
            el().role("img")
                .label(trimmed.to_owned())
                .w(raster.width)
                .h(raster.height)
                .pixels(&raster.pixels),
        ),
        Slot::Pending => None,
        Slot::Failed(err) => {
            let kit = theme.kit();
            let badge = Badge::new("!")
                .variant(BadgeVariant::Warning)
                .mono()
                .build(&kit);
            Some(
                row()
                    .role("img")
                    .label(format!("Invalid formula {trimmed}: {err}"))
                    .help(err.as_ref().to_owned())
                    .px(4.0)
                    .py(1.0)
                    .gap(4.0)
                    .items_center()
                    .fill(theme.sunken)
                    .border(1.0, theme.warning.alpha(0.4))
                    .radius(4.0)
                    .child(badge)
                    .child(
                        text(trimmed)
                            .font(theme.detail)
                            .color(theme.muted)
                            .a11y_hidden(),
                    ),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::thread;
    use std::time::{Duration, Instant};

    use pica_buffer::Rope;
    use pica_editor::{DisplayMap, LeafKind, ProjectionPolicy, present_block};
    use pica_markdown::{DialectFlags, SyntaxTree};
    use rune::{Cx, Env, Runtime};

    use super::*;

    fn settle(store: &MathStore) {
        let start = Instant::now();
        while !store.is_settled() {
            store.poll();
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "math store did not settle in time"
            );
            thread::sleep(Duration::from_millis(2));
        }
        store.poll();
    }

    #[test]
    fn ratex_generates_valid_svg_with_logical_metrics() {
        for formula in [
            "x^2 + y^2 = z^2",
            r"\frac{a}{b}",
            r"\int_0^\infty e^{-x^2}\,dx = \frac{\sqrt{\pi}}{2}",
            r"\sum_{i=1}^n i",
        ] {
            let svg = render_math_svg(formula, true, 18.0, [20, 20, 20, 255], 2.0)
                .expect("valid formula renders to SVG");
            let text = std::str::from_utf8(&svg.svg).expect("UTF-8 SVG");
            assert!(text.contains("<svg"), "{formula} must emit SVG root");
            assert!(svg.width_pt > 4.0 && svg.height_pt > 4.0);
            assert!(svg.baseline_pt > 0.0 && svg.baseline_pt <= svg.height_pt);
        }
    }

    #[test]
    fn direct_rasterizer_renders_complex_math_and_cjk_to_pixels() {
        for formula in [
            "x^2 + y^2 = z^2",
            r"\frac{-b \pm \sqrt{b^2 - 4ac}}{2a}",
            r"\int_0^\infty e^{-x^2}\,dx = \frac{\sqrt{\pi}}{2}",
            r"\begin{pmatrix} a & b \\ c & d \end{pmatrix}",
            r"\text{速度 } v = \frac{\Delta s}{\Delta t}",
        ] {
            let raster = rasterize_math_direct(formula, true, 18.0, [235, 235, 240, 255], 2.0)
                .expect("valid formula directly rasterizes");
            assert!(raster.width > 4.0 && raster.height > 4.0);
            assert!(raster.baseline > 0.0 && raster.baseline <= raster.height);
            assert!(raster.cost > 0);
            let (pw, ph) = raster.pixels.size();
            assert!(pw > 4 && ph > 4, "{formula} produced empty pixel buffer");
        }
    }

    #[test]
    fn invalid_empty_oversized_and_pathological_formulas_fail_without_panicking() {
        assert_eq!(
            rasterize_math_direct("   \n\t", true, 16.0, [0, 0, 0, 255], 1.0).unwrap_err(),
            MathError::Empty
        );
        let huge = "x".repeat(MAX_SOURCE_BYTES + 1);
        assert_eq!(
            rasterize_math_direct(&huge, true, 16.0, [0, 0, 0, 255], 1.0).unwrap_err(),
            MathError::TooLong {
                len: MAX_SOURCE_BYTES + 1,
                max: MAX_SOURCE_BYTES,
            }
        );
        assert!(matches!(
            rasterize_math_direct(r"\frac{", true, 16.0, [0, 0, 0, 255], 1.0),
            Err(MathError::Parse(_))
        ));
        let nested = format!("{}x{}", r"\frac{".repeat(500), "}{1}".repeat(500));
        let _ = rasterize_math_direct(&nested, true, 16.0, [0, 0, 0, 255], 1.0);
    }

    #[test]
    fn math_store_direct_rasterizes_and_wakes() {
        let store = MathStore::new();
        let wakes = Arc::new(AtomicUsize::new(0));
        store.install_waker({
            let wakes = Arc::clone(&wakes);
            Arc::new(move || {
                wakes.fetch_add(1, Ordering::SeqCst);
            })
        });

        let theme = WorkbenchTheme::new(false);
        let key = MathKey::for_block(r"\frac{\pi}{2}", theme, 2.0);
        assert!(matches!(store.lookup(&key), Slot::Pending));

        settle(&store);
        assert!(wakes.load(Ordering::SeqCst) >= 1, "worker must wake host");

        match store.lookup(&key) {
            Slot::Ready(raster) => {
                assert!(raster.width > 4.0);
                assert!(raster.height > 4.0);
                assert!(raster.cost > 0);
            }
            other => panic!("expected Ready math raster, got {other:?}"),
        }
    }

    #[test]
    fn offscreen_prefetch_populates_cache_silently_without_waking_ui() {
        let store = MathStore::new();
        let wakes = Arc::new(AtomicUsize::new(0));
        store.install_waker({
            let wakes = Arc::clone(&wakes);
            Arc::new(move || {
                wakes.fetch_add(1, Ordering::SeqCst);
            })
        });

        let theme = WorkbenchTheme::new(true);
        let md = "正文 $a^2 + b^2 = c^2$ 以及 $e^{i\\pi} + 1 = 0$。\n\n$$\n\\sum_{k=1}^{n} k = \\frac{n(n+1)}{2}\n$$\n";
        let rope = Rope::from(md);
        let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
        let keys = extract_math_keys_in_range(
            &rope,
            &tree,
            0..tree.top_level_count(),
            theme,
            2.0,
            MAX_WARMUP_SCAN_KEYS,
        );
        assert_eq!(keys.len(), 3);

        store.prefetch_batch(keys.clone(), MathPriority::Warmup);
        assert!(
            !store.has_visible_work(),
            "off-screen warmup must not advertise visible work"
        );
        let start = Instant::now();
        while !store.is_settled() {
            assert!(
                !store.poll(),
                "off-screen prefetch must never trigger a UI commit"
            );
            assert!(start.elapsed() < Duration::from_secs(10));
            thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(
            wakes.load(Ordering::SeqCst),
            0,
            "silent off-screen prefetch must not wake UI"
        );
        for key in &keys {
            assert!(
                matches!(store.lookup(key), Slot::Ready(_)),
                "scrolled-to formula must hit warm cache on frame 0"
            );
        }
    }

    #[test]
    fn visible_lookup_promotes_queued_warmup_job_and_renders_large_batch_quickly() {
        let store = MathStore::new();
        let theme = WorkbenchTheme::new(true);
        let keys: Vec<MathKey> = (1..=60)
            .map(|i| {
                MathKey::for_inline(
                    &format!(r"\sum_{{k=1}}^{{{i}}} \frac{{x^k}}{{k!}}"),
                    theme,
                    2.0,
                )
            })
            .collect();
        let start = Instant::now();
        store.prefetch_batch(keys.clone(), MathPriority::Warmup);
        // Simulate scrolling straight to the last formula while warmup is underway.
        let target = keys.last().expect("non-empty").clone();
        let _ = store.lookup(&target);
        settle(&store);
        let elapsed = start.elapsed();
        assert!(
            matches!(store.lookup(&target), Slot::Ready(_)),
            "promoted formula must resolve Ready"
        );
        assert!(
            elapsed < Duration::from_secs(5),
            "60 direct-rasterized formulas took unexpectedly long: {elapsed:?}"
        );
    }

    #[test]
    fn sync_epoch_and_clear_drop_stale_entries() {
        let store = MathStore::new();
        let theme = WorkbenchTheme::new(true);
        let key = MathKey::for_block("E = mc^2", theme, 1.0);
        let _ = store.lookup(&key);
        settle(&store);
        assert!(matches!(store.lookup(&key), Slot::Ready(_)));

        store.sync_epoch(2);
        store.clear();
        assert!(matches!(store.lookup(&key), Slot::Pending));
        settle(&store);
        assert!(matches!(store.lookup(&key), Slot::Ready(_)));
    }

    #[test]
    fn cst_extracts_block_and_inline_math_with_cjk_neighbors() {
        let md = "公式 $\\alpha + \\beta$ 与中文 $$x^2$$ 结束\n\n$$\n\\sum_{i=1}^n i\n$$\n";
        let rope = Rope::from(md);
        let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
        let map = DisplayMap::build(&rope, &tree, ProjectionPolicy::LiveWysiwyg, &[], None);

        let para = present_block(&rope, &tree, &map, 0).expect("paragraph");
        let inline = inline_math_spans(&rope, &para.leaves[0].runs);
        assert_eq!(inline.len(), 2);
        assert_eq!(rope.slice(inline[0].body.clone()), r"\alpha + \beta");
        assert!(!inline[0].display);
        assert_eq!(rope.slice(inline[1].body.clone()), "x^2");
        assert!(inline[1].display);

        let math_block = (0..tree.top_level_count())
            .filter_map(|i| present_block(&rope, &tree, &map, i))
            .find(|b| {
                b.leaves
                    .first()
                    .is_some_and(|l| matches!(l.kind, LeafKind::MathBlock))
            })
            .expect("math block");
        assert!(matches!(math_block.leaves[0].kind, LeafKind::MathBlock));
        let body = block_math_body(&math_block.leaves[0].runs).expect("block body");
        assert_eq!(rope.slice(body).trim(), r"\sum_{i=1}^n i");
    }

    #[test]
    fn block_and_inline_elements_render_ready_and_error_fallbacks_in_runtime() {
        struct State {
            store: MathStore,
            source: String,
            inline: bool,
        }
        fn view(s: &State, _cx: &mut Cx<State>) -> El {
            let theme = WorkbenchTheme::new(false);
            if s.inline {
                inline_math_element(&s.store, &s.source, theme, 1.0)
                    .unwrap_or_else(|| text("pending"))
            } else {
                block_math_element(&s.store, &s.source, theme, 1.0)
            }
        }

        let store = MathStore::new();
        let theme = WorkbenchTheme::new(false);
        let _ = block_math_element(&store, r"\frac{", theme, 1.0);
        let _ = inline_math_element(&store, "x^2", theme, 1.0);
        settle(&store);

        let mut rt_err = Runtime::new(
            State {
                store: store.clone(),
                source: r"\frac{".to_owned(),
                inline: false,
            },
            view,
            (600.0, 200.0),
            Env::new(false, 1.0),
        );
        rt_err.frame(0.0);
        assert!(
            rt_err
                .elements()
                .iter()
                .any(|el| el.label.as_deref().is_some_and(|l| l.contains("error"))),
            "failed block formula exposes error fallback"
        );

        let mut rt_ok = Runtime::new(
            State {
                store,
                source: "x^2".to_owned(),
                inline: true,
            },
            view,
            (400.0, 100.0),
            Env::new(false, 1.0),
        );
        rt_ok.frame(0.0);
        assert!(
            rt_ok
                .elements()
                .iter()
                .any(|el| el.role == "img" && el.label.as_deref() == Some("x^2")),
            "ready inline math renders as an accessible img element"
        );
    }

    #[test]
    fn poll_deferred_advances_background_rasterization_without_mid_scroll_commits() {
        let store = MathStore::new();
        let theme = WorkbenchTheme::new(false);
        let k1 = MathKey::for_inline("a^2 + b^2 = c^2", theme, 1.0);
        let k2 = MathKey::for_inline(r"\frac{1}{2}", theme, 1.0);
        assert!(matches!(store.lookup(&k1), Slot::Pending));
        assert!(matches!(store.lookup(&k2), Slot::Pending));

        // While scrolling (`allow_commit = false`), background direct rasterization
        // advances to completion, yet poll_deferred never commits (`false`).
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            assert!(
                !store.poll_deferred(false),
                "deferred poll must never commit view mid-scroll"
            );
            if store.has_deferred_ready() {
                break;
            }
            thread::sleep(Duration::from_millis(2));
        }
        assert!(
            store.has_deferred_ready(),
            "background math must become ready while deferred"
        );
        assert!(
            matches!(store.lookup(&k1), Slot::Pending)
                || matches!(store.lookup(&k2), Slot::Pending)
        );

        // Once scrolling settles (`allow_commit = true`), one poll promotes ready formulas.
        assert!(store.poll_deferred(true));
        settle(&store);
        assert!(matches!(store.lookup(&k1), Slot::Ready(_)));
        assert!(matches!(store.lookup(&k2), Slot::Ready(_)));
    }

    #[test]
    fn extract_math_keys_in_range_warms_table_cells_and_outline_headings() {
        let md = "# 微分方程 $y'' + y = 0$\n\n### 均值定理 $f'(c)$\n\n| 函数 $f(x)$ | 导数 |\n| --- | --- |\n| $x^2$ | $2x$ |\n";
        let rope = Rope::from(md);
        let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
        let theme = WorkbenchTheme::new(true);
        let keys =
            extract_math_keys_in_range(&rope, &tree, 0..tree.top_level_count(), theme, 2.0, 64);

        let sheet = crate::layout_engine::DocumentStyleSheet::resolve(
            theme,
            &pica_settings::TypographySettings::default(),
            &pica_settings::SyntaxStylesSettings::default(),
        );
        let (h1_sz, h1_col) = outline_heading_style(1, theme);
        let (h3_sz, h3_col) = outline_heading_style(3, theme);
        let h1_body_sz = sheet.inline_math_size(&LeafKind::Heading { level: 1 });
        let h3_body_sz = sheet.inline_math_size(&LeafKind::Heading { level: 3 });
        let expected = [
            MathKey::new("y'' + y = 0", false, h1_body_sz, sheet.h1.color, 2.0),
            MathKey::new("y'' + y = 0", false, h1_sz, h1_col, 2.0),
            MathKey::new("f'(c)", false, h3_body_sz, sheet.h3.color, 2.0),
            MathKey::new("f'(c)", false, h3_sz, h3_col, 2.0),
            MathKey::new(
                "f(x)",
                false,
                sheet.table_header_font.size,
                sheet.table.color,
                2.0,
            ),
            MathKey::new(
                "x^2",
                false,
                sheet.table_body_font.size,
                sheet.table.color,
                2.0,
            ),
            MathKey::new(
                "2x",
                false,
                sheet.table_body_font.size,
                sheet.table.color,
                2.0,
            ),
        ];
        for key in expected {
            assert!(
                keys.contains(&key),
                "expected pre-warm key `{}` (font_size={}, display={}) in {keys:?}",
                key.source,
                key.font_size(),
                key.display
            );
        }
    }

    #[test]
    fn multiline_aligned_equation_preserves_uniform_glyph_scale_across_rows() {
        for env in ["aligned", "align*", "gather*"] {
            let body = if env == "gather*" {
                "v_\\pi(s) = \\mathbb{E}_\\pi[G_t \\mid S_t = s] \\\\\n\
                 v_\\pi(s) = \\mathbb{E}_\\pi[R_{t+1} + \\gamma G_{t+1} \\mid S_t = s] \\\\\n\
                 v_\\pi(s) = \\sum_a \\pi(a \\mid s) \\sum_{s', r} p(s', r \\mid s, a) \\left[ r + \\gamma \\mathbb{E}_\\pi[G_{t+1} \\mid S_{t+1} = s'] \\right] \\\\\n\
                 v_\\pi(s) = \\sum_a \\pi(a \\mid s) \\sum_{s', r} p(s', r \\mid s, a) [r + \\gamma v_\\pi(s')], \\quad \\forall s"
            } else {
                "v_\\pi(s) &\\doteq \\mathbb{E}_\\pi[G_t \\mid S_t = s] \\\\\n\
                 &= \\mathbb{E}_\\pi[R_{t+1} + \\gamma G_{t+1} \\mid S_t = s] \\\\\n\
                 &= \\sum_a \\pi(a \\mid s) \\sum_{s', r} p(s', r \\mid s, a) \\left[ r + \\gamma \\mathbb{E}_\\pi[G_{t+1} \\mid S_{t+1} = s'] \\right] \\\\\n\
                 &= \\sum_a \\pi(a \\mid s) \\sum_{s', r} p(s', r \\mid s, a) [r + \\gamma v_\\pi(s')], \\quad \\forall s"
            };
            let tex = format!("\\begin{{{env}}}\n{body}\n\\end{{{env}}}");
            let Ok(list) = layout_math(&tex, true, [230, 232, 238, 255]) else {
                continue;
            };
            // Collect base-level '=' (char_code == 61) or 's' (char_code == 115) scales ordered by y.
            let mut eq_by_y: Vec<(f64, f64)> = list
                .items
                .iter()
                .filter_map(|it| match it {
                    DisplayItem::GlyphPath {
                        y,
                        scale,
                        char_code: 61,
                        ..
                    } => Some((*y, *scale)),
                    _ => None,
                })
                .collect();
            eq_by_y.sort_by(|a, b| a.0.total_cmp(&b.0));
            assert!(
                eq_by_y.len() >= 4,
                "expected '=' glyphs on all 4 rows of {env}, got {eq_by_y:?}"
            );
            let first_scale = eq_by_y[0].1;
            for (row_y, sc) in &eq_by_y {
                assert!(
                    (*sc - first_scale).abs() < 1e-4,
                    "row glyph scale drifted in {env} at y={row_y:.3}: expected {first_scale}, got {sc} (all: {eq_by_y:?})"
                );
            }
        }
    }

    #[test]
    fn system_font_resolver_is_shared_across_worker_threads() {
        let main_ptr = Arc::as_ptr(shared_system_fonts()) as usize;
        let handles: Vec<_> = (0..4)
            .map(|_| std::thread::spawn(|| Arc::as_ptr(shared_system_fonts()) as usize))
            .collect();
        for handle in handles {
            assert_eq!(handle.join().unwrap(), main_ptr);
        }
    }

    #[test]
    fn immediate_math_raster_accounts_into_shared_budget_and_enforces_fair_eviction() {
        let budget = RichIslandMemoryBudget::new(16 * 1024 * 1024);
        let store = MathStore::with_budget(&budget);
        store.isolate_gate();
        let theme = WorkbenchTheme::new(false);

        let k1 = MathKey::new("E = mc^2", false, 16.0, theme.ink, 2.0);
        let k2 = MathKey::new("\\frac{a+b}{c+d}", true, 18.0, theme.ink, 2.0);
        let k_invalid = MathKey::new("\\definitelyNotATexCmd{", false, 16.0, theme.ink, 2.0);

        // Immediate-only path must record resident bytes into the shared budget immediately
        // without any async completion or poll_deferred call.
        assert!(matches!(store.lookup_immediate(&k1), Slot::Ready(_)));
        let r1 = store.resident_bytes();
        assert!(r1 > 0);
        assert_eq!(budget.snapshot().math_bytes, r1);
        assert!(!store.poll_deferred(true));
        assert_eq!(budget.snapshot().math_bytes, r1);

        // Repeat lookup must not double-count.
        assert!(matches!(store.lookup_immediate(&k1), Slot::Ready(_)));
        assert_eq!(store.resident_bytes(), r1);
        assert_eq!(budget.snapshot().math_bytes, r1);

        // Failed immediate slot adds zero cost and keeps exact parity.
        let _ = store.lookup_immediate(&k_invalid);
        assert_eq!(store.resident_bytes(), r1);
        assert_eq!(budget.snapshot().math_bytes, r1);

        // Interleaving immediate + async lookup keeps budget invariant across commit, trim, clear.
        assert!(matches!(store.lookup(&k2), Slot::Pending));
        settle(&store);
        assert!(matches!(store.lookup(&k2), Slot::Ready(_)));
        let r_both = store.resident_bytes();
        assert!(r_both > r1);
        assert_eq!(budget.snapshot().math_bytes, r_both);

        let _ = store.trim_to_bytes(r1);
        assert_eq!(budget.snapshot().math_bytes, store.resident_bytes());
        assert!(store.resident_bytes() <= r1);

        store.clear();
        assert_eq!(store.resident_bytes(), 0);
        assert_eq!(budget.snapshot().math_bytes, 0);

        // Cross-island fair eviction: immediate math pushing combined bytes past hub limit
        // triggers eviction on next poll without needing any unrelated async math job.
        let probe_mermaid = crate::rich_islands::MermaidStore::new();
        let _ = probe_mermaid.render_card("probe", "flowchart LR\n  A --> B", theme, 640.0);
        let probe_start = Instant::now();
        while !probe_mermaid.is_settled() {
            let _ = probe_mermaid.poll();
            assert!(probe_start.elapsed() < Duration::from_secs(10));
            thread::sleep(Duration::from_millis(2));
        }
        let _ = probe_mermaid.poll();
        let one_mermaid_bytes = probe_mermaid.resident_bytes();
        assert!(one_mermaid_bytes > 0);

        let hub = crate::rich_islands::RichIslandHub::with_budget_for_test(
            one_mermaid_bytes.saturating_add(1024),
        );
        let _ = hub
            .mermaid
            .render_card("m1", "flowchart LR\n  A --> B", theme, 640.0);
        let start = Instant::now();
        while !hub.mermaid.is_settled() {
            hub.poll(1.0);
            assert!(start.elapsed() < Duration::from_secs(10));
            thread::sleep(Duration::from_millis(2));
        }
        hub.poll(1.0);
        let mermaid_before = hub.mermaid.resident_bytes();
        assert_eq!(mermaid_before, one_mermaid_bytes);

        // Insert immediate math formulas until combined budget exceeds the ceiling.
        for i in 0..8 {
            let k = MathKey::new(
                &format!("\\sum_{{k=1}}^{{{}}} \\frac{{x^k}}{{k!}} + {i}", i + 10),
                true,
                22.0,
                theme.ink,
                2.0,
            );
            assert!(matches!(hub.math.lookup_immediate(&k), Slot::Ready(_)));
            assert_eq!(hub.budget.snapshot().math_bytes, hub.math.resident_bytes());
        }
        assert!(
            hub.budget.over_budget_bytes() > 0,
            "immediate math bytes must visibly push hub over shared budget"
        );
        let _ = hub.poll(1.0);
        assert_eq!(hub.budget.snapshot().math_bytes, hub.math.resident_bytes());
        assert_eq!(
            hub.mermaid.resident_bytes(),
            0,
            "shared budget enforcement must fairly evict Mermaid when immediate math overflows"
        );
        assert!(
            hub.budget.total_bytes() <= hub.budget.limit_bytes(),
            "shared budget must stay within ceiling after enforcement: {:?}",
            hub.budget.snapshot()
        );
    }

    #[test]
    fn floating_preview_ready_pending_and_failed_never_collapse_under_shrink_to_fit() {
        enum PreviewCase {
            ReadyUnnumbered,
            PendingNumbered,
            Failed,
        }
        struct State {
            store: MathStore,
            case: PreviewCase,
        }
        fn view(s: &State, _cx: &mut Cx<State>) -> El {
            let theme = WorkbenchTheme::new(true);
            let sheet = crate::layout_engine::DocumentStyleSheet::resolve(
                theme,
                &pica_settings::TypographySettings::default(),
                &pica_settings::SyntaxStylesSettings::default(),
            );
            let inner = match s.case {
                PreviewCase::ReadyUnnumbered => block_math_preview_immediate(
                    &s.store,
                    r"A_t \doteq \arg\max_a \left[ Q_t(a) + c \sqrt{\frac{\ln t}{N_t(a)}} \right]",
                    theme,
                    &sheet,
                    1.0,
                    None,
                    Some(638.0),
                ),
                PreviewCase::PendingNumbered => block_math_floating_preview_from_slot(
                    Slot::Pending,
                    r"\sum_{i=1}^n x_i^2",
                    theme,
                    &sheet,
                    Some("(3)"),
                    Some(638.0),
                ),
                PreviewCase::Failed => block_math_floating_preview_from_slot(
                    Slot::Failed(Arc::from("unexpected end of input")),
                    r"\frac{",
                    theme,
                    &sheet,
                    None,
                    Some(638.0),
                ),
            };
            // Mount inside a shrink-to-fit card (only `max_w`, no explicit `w`) matching `anchored_fit`.
            col()
                .w_full()
                .h_full()
                .items_start()
                .child(col().key("shrink-card").max_w(640.0).child(inner))
        }

        let store = MathStore::new();
        for (label, case, min_w) in [
            ("ready-unnumbered", PreviewCase::ReadyUnnumbered, 120.0),
            ("pending-numbered", PreviewCase::PendingNumbered, 120.0),
            ("failed", PreviewCase::Failed, 180.0),
        ] {
            let mut rt = Runtime::new(
                State {
                    store: store.clone(),
                    case,
                },
                view,
                (800.0, 240.0),
                Env::new(true, 1.0),
            );
            rt.frame(0.0);
            let els = rt.elements();
            let card = els
                .iter()
                .find(|e| e.key.as_deref() == Some("shrink-card"))
                .unwrap_or_else(|| panic!("missing shrink-card for {label}"));
            assert!(
                card.rect[2] >= min_w && card.rect[3] >= 24.0,
                "{label} floating preview collapsed under shrink-to-fit: {:?}",
                card.rect
            );
            if label == "ready-unnumbered" {
                let px = els
                    .iter()
                    .find(|e| e.key.as_deref() == Some("math-raster-px"))
                    .expect("math-raster-px must mount");
                assert!(
                    px.rect[2] >= 100.0 && px.visible[2] >= 100.0 && px.rect[3] >= 16.0,
                    "unnumbered floating preview raster must be wide and visible: rect={:?}, vis={:?}",
                    px.rect,
                    px.visible
                );
            }
        }
    }
}
