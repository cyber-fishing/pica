//! Read-only Rune-native PDF viewer over `pica-pdf`.
//!
//! Parsing, CPU rasterisation (`hayro`), text/link extraction, and full-document
//! search all run off the UI thread (`rune::task::spawn` and `rune::Latest`),
//! while decoded RGBA buffers upload straight into `rune::ImageCache::rgba`
//! under a strict byte-budgeted LRU with document/zoom generation fencing.
//! Pages mount lazily via `El::virtual_rows` + `El::virtual_row_heights` so
//! multi-hundred-page PDFs keep memory and frame time bounded.

mod cache;
mod find;
mod layout;
mod state;
mod state_input;
mod state_nav;
mod view;
mod view_pages;

use std::time::Duration;

/// Root element key for the PDF viewer surface.
pub(crate) const PDF_ROOT_KEY: &str = "pdf-viewer";
/// Scroll viewport key for the continuous page list.
pub(crate) const PDF_VIEWPORT_KEY: &str = "pdf-viewport";
/// Virtual list container key holding mounted PDF pages.
pub(crate) const PDF_PAGES_KEY: &str = "pdf-pages";
/// Key of the in-PDF Find query field.
pub(crate) const PDF_FIND_INPUT_KEY: &str = "pdf-find-input";
/// Key of the Go-to-Page numeric input field.
pub(crate) const PDF_GOTO_INPUT_KEY: &str = "pdf-goto-input";

/// Minimum manual zoom scale (25%).
pub(crate) const MIN_ZOOM: f32 = 0.25;
/// Maximum manual zoom scale (400%).
pub(crate) const MAX_ZOOM: f32 = 4.0;
/// Maximum decoded RGBA bytes kept in [`PdfPageCache`] (64 MiB).
pub(crate) const MAX_RASTER_BYTES: usize = 64 * 1024 * 1024;
/// Maximum distinct raster entries kept in [`PdfPageCache`].
pub(crate) const MAX_CACHE_ENTRIES: usize = 32;

const ZOOM_STEP: f32 = 1.25;
const WHEEL_ZOOM_PER_PIXEL: f32 = 0.005;
const PAGE_MARGIN: f32 = 16.0;
const PAGE_GAP: f32 = 12.0;
const OVERSCAN_PAGES: usize = 1;
const OVERSCAN_MAX_SCALE: f32 = 2.0;
const MAX_IN_FLIGHT_RASTERS: usize = 8;
const MAX_RASTER_PIXELS: f32 = 8.0 * 1024.0 * 1024.0;
const MAX_RASTER_DIMENSION: f32 = 8_192.0;
const LADDER_STEPS_PER_DOUBLING: f32 = 4.0;
const FRAME_BUDGET_BYTES: usize = (MAX_RASTER_BYTES / 4) * 3;
const MIN_RASTER_SCALE: f32 = 0.05;
const MAX_LADDER_STEPS: usize = 64;
const MAX_EXTRACTED_PAGES: usize = 64;
const FIND_DEBOUNCE: Duration = Duration::from_millis(120);

#[allow(unused_imports)]
pub(crate) use self::cache::{PdfPageCache, RasterKey};
#[allow(unused_imports)]
pub(crate) use self::find::{PdfFindState, PdfGoToState};
#[allow(unused_imports)]
pub(crate) use self::layout::{PdfZoomMode, fit_page_scale, fit_width_scale, raster_scale};
#[allow(unused_imports)]
pub(crate) use self::state::{
    PdfAction, PdfKeyResult, PdfLinkRoute, PdfLoadState, PdfTabState, route_pdf_link,
};
#[allow(unused_imports)]
pub(crate) use self::view::view;
#[allow(unused_imports)]
pub(crate) use self::view_pages::build_positioned_text;

#[cfg(test)]
#[allow(unused_imports)]
use self::layout::{PageSpec, plan_frame};
#[cfg(test)]
#[allow(unused_imports)]
use crate::rich_islands::budget::RichIslandMemoryBudget;
#[cfg(test)]
#[allow(unused_imports)]
use crate::theme::WorkbenchTheme;
#[cfg(test)]
#[allow(unused_imports)]
use pica_pdf::{LinkTarget, PdfDocument};
#[cfg(test)]
#[allow(unused_imports)]
use pica_workspace::WorkspacePath;
#[cfg(test)]
#[allow(unused_imports)]
use rune::{El, ImageCache, Key, KeyEvent, Tx};
#[cfg(test)]
#[allow(unused_imports)]
use std::path::PathBuf;
#[cfg(test)]
#[allow(unused_imports)]
use std::sync::Arc;

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "../pdf_viewer_tests.rs"]
pub(crate) mod tests;
