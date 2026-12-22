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

mod extract;
mod raster;
mod store;
mod store_queue;
mod svg_export;
mod view_block;
mod view_inline;

/// Maximum accepted LaTeX source length in UTF-8 bytes.
pub(crate) const MAX_SOURCE_BYTES: usize = 16 * 1024;

/// Maximum rasterized side in device pixels (safe across Metal/wgpu/WebGL2 atlases).
pub(super) const MAX_SIDE_PX: f32 = 4096.0;

/// Maximum rasterized area in device pixels (32 MiB of RGBA).
pub(super) const MAX_PIXELS: f64 = 8.0 * 1024.0 * 1024.0;

/// Safety margin around rasterized glyph overhangs / radical hooks in logical points.
pub(super) const RASTER_MARGIN_PT: f32 = 1.5;

/// Hard cap on dashed line segments for pathological `\hdashline` widths.
pub(super) const MAX_DASHES: usize = 2048;

/// Maximum number of finished math rasters retained per store.
pub(super) const CACHE_CAPACITY: usize = 2048;

/// Maximum decoded RGBA bytes retained across all cached math formulas.
pub(super) const MAX_CACHE_BYTES: usize = 48 * 1024 * 1024;

/// Relative scale factor applied to display (`$$ ... $$`) math over body text.
pub(crate) const BLOCK_MATH_SCALE: f32 = 1.05;

/// Table header cell font size (shared between `table.rs` and background CST warmup).
#[cfg(test)]
pub(crate) const TABLE_HEADER_FONT_SIZE: f32 = 12.5;

/// Table body cell font size (shared between `table.rs` and background CST warmup).
#[cfg(test)]
pub(crate) const TABLE_BODY_FONT_SIZE: f32 = 13.5;

/// Maximum waiting visible requests before oldest entries are dropped.
pub(super) const MAX_VISIBLE_WAITING: usize = 256;

/// Maximum waiting near-viewport prefetch requests.
pub(super) const MAX_PREFETCH_WAITING: usize = 256;

/// Maximum waiting background whole-document warmup requests.
pub(super) const MAX_WARMUP_WAITING: usize = 512;

/// Maximum unique formulas scanned during a single document-wide background warmup.
pub(crate) const MAX_WARMUP_SCAN_KEYS: usize = 512;

/// Maximum unique formulas scanned during a single near-viewport prefetch window.
pub(crate) const MAX_VIEWPORT_PREFETCH_KEYS: usize = 128;

#[allow(unused_imports)]
pub(crate) use self::extract::{
    HeadingPiece, InlineMathSpan, MathError, MathKey, MathPriority, block_math_body_text,
    extract_math_keys_with_sheet, heading_inline_pieces, inline_math_spans, outline_heading_style,
};
#[cfg(test)]
#[allow(unused_imports)]
pub(crate) use self::extract::{block_math_body, extract_math_keys_in_range};
#[allow(unused_imports)]
pub(crate) use self::raster::{MathRaster, rasterize_math_direct};
#[allow(unused_imports)]
pub(crate) use self::store::MathStore;
#[allow(unused_imports)]
pub(crate) use self::svg_export::render_math_svg;
#[cfg(test)]
#[allow(unused_imports)]
pub(crate) use self::view_block::{block_math_element, block_math_element_styled};
#[allow(unused_imports)]
pub(crate) use self::view_block::{
    block_math_element_styled_immediate, block_math_element_styled_numbered,
    block_math_element_styled_slot, block_math_preview_immediate, extract_latex_tag,
    strip_latex_tag,
};
#[cfg(test)]
#[allow(unused_imports)]
pub(crate) use self::view_inline::inline_math_element;
#[allow(unused_imports)]
pub(crate) use self::view_inline::{
    inline_math_box_sized, inline_math_box_sized_mode, inline_math_image_sized_mode,
};

#[cfg(test)]
#[allow(unused_imports)]
use {
    self::extract::*,
    self::raster::*,
    self::store::*,
    self::store_queue::*,
    self::view_block::*,
    self::view_inline::*,
    crate::rich_islands::budget::RichIslandMemoryBudget,
    crate::theme::WorkbenchTheme,
    pica_buffer::{BufferOffset, Rope, TextSource},
    pica_editor::{ProjectionPolicy, Run, RunStyle, ViewportProjection},
    pica_markdown::SyntaxTree,
    pica_workbench::render_queue::Slot,
    ratex_types::display_item::DisplayItem,
    rune::{Color, El, Pixels, Waker, col, text},
    std::ops::Range,
    std::sync::Arc,
};

#[cfg(test)]
#[path = "../math_tests.rs"]
mod tests;
