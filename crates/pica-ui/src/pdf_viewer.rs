//! Read-only Rune-native PDF viewer over `pica-pdf`.
//!
//! Parsing, CPU rasterisation (`hayro`), text/link extraction, and full-document
//! search all run off the UI thread (`rune::task::spawn` and `rune::Latest`),
//! while decoded RGBA buffers upload straight into `rune::ImageCache::rgba`
//! under a strict byte-budgeted LRU with document/zoom generation fencing.
//! Pages mount lazily via `El::virtual_rows` + `El::virtual_row_heights` so
//! multi-hundred-page PDFs keep memory and frame time bounded.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use pica_pdf::{
    ContinuousLayout, FileVersion, LinkTarget, PageInfo, PageText, PdfDocument, PdfLink,
    TextPosition, TextSelection, find_all, load_unless_cancelled,
};
use pica_workbench::i18n::PRIMARY_MODIFIER_LABEL;
use pica_workbench::links::{LinkAction, pdf_uri_action};
use pica_workspace::WorkspacePath;
use rune::{
    Color, Cursor, El, GrowthSpec, Image, ImageCache, InputMode, Key, KeyEvent, Latest, Live,
    MagnifyEvent, Pixels, ScrollPos, Shape, Spring, SpringPair, SurfaceFit, TextEdit, Transition,
    Tx, Waker, WheelEvent, canvas, col, el, row, text, text_input,
};
use rune_kit::{Button, ButtonVariant, ControlSize, ScrollBar as _, Spinner};

use crate::i18n::{text as i18n_text, tr};
use crate::rich_islands::budget::{BudgetAccount, CacheKind, RichIslandMemoryBudget};
use crate::theme::{WorkbenchTheme, focus_color, frosted_surface};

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

/// How PDF pages size relative to the viewport.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum PdfZoomMode {
    /// Fit each page's width to the viewport (default).
    #[default]
    FitWidth,
    /// Fit an entire page inside the viewport's width and height.
    FitPage,
    /// Explicit zoom scale clamped to [`MIN_ZOOM`]..=[`MAX_ZOOM`].
    Custom(f32),
}

impl PdfZoomMode {
    /// Constructs a clamped custom zoom mode.
    #[must_use]
    pub(crate) fn custom(scale: f32) -> Self {
        Self::Custom(Self::clamp_scale(scale))
    }

    /// Clamps `scale` into [`MIN_ZOOM`]..=[`MAX_ZOOM`]; non-finite values fall back to `1.0`.
    #[must_use]
    pub(crate) fn clamp_scale(scale: f32) -> f32 {
        if scale.is_finite() {
            scale.clamp(MIN_ZOOM, MAX_ZOOM)
        } else {
            1.0
        }
    }

    /// Resolves the logical pixels-per-point scale for a reference `page` inside `viewport`.
    #[must_use]
    pub(crate) fn scale(self, viewport: (f32, f32), margin: f32, page: (f32, f32)) -> f32 {
        match self {
            Self::FitWidth => fit_width_scale(viewport.0, margin, page.0),
            Self::FitPage => fit_page_scale(viewport, margin, page),
            Self::Custom(scale) => Self::clamp_scale(scale),
        }
    }

    /// Steps zoom in by one factor (`× 1.25`) from `current_scale`.
    #[must_use]
    pub(crate) fn zoom_in(current_scale: f32) -> Self {
        Self::stepped(current_scale, 1)
    }

    /// Steps zoom out by one factor (`÷ 1.25`) from `current_scale`.
    #[must_use]
    pub(crate) fn zoom_out(current_scale: f32) -> Self {
        Self::stepped(current_scale, -1)
    }

    /// Applies `steps` zoom increments (negative zooms out) from `current_scale`.
    #[must_use]
    pub(crate) fn stepped(current_scale: f32, steps: i32) -> Self {
        let base = if current_scale.is_finite() && current_scale > 0.0 {
            current_scale
        } else {
            1.0
        };
        Self::custom(base * ZOOM_STEP.powi(steps))
    }

    /// Resets zoom to [`Self::FitWidth`].
    #[must_use]
    pub(crate) const fn reset() -> Self {
        Self::FitWidth
    }

    /// Switches zoom to [`Self::FitPage`].
    #[must_use]
    pub(crate) const fn fit_page() -> Self {
        Self::FitPage
    }

    /// Toggles between [`Self::FitWidth`] and [`Self::FitPage`]; any custom scale returns to `FitWidth`.
    #[must_use]
    pub(crate) const fn toggle_fit(self) -> Self {
        match self {
            Self::FitWidth => Self::FitPage,
            Self::FitPage | Self::Custom(_) => Self::FitWidth,
        }
    }

    /// Scales by a trackpad pinch delta (`delta` of `0.1` means +10%).
    #[must_use]
    pub(crate) fn pinch_scale(current_scale: f32, delta: f32) -> Self {
        let base = if current_scale.is_finite() && current_scale > 0.0 {
            current_scale
        } else {
            1.0
        };
        let factor = if delta.is_finite() {
            (1.0 + delta).max(0.01)
        } else {
            1.0
        };
        Self::custom(base * factor)
    }

    /// Scales by a primary-modifier wheel delta (positive zooms in).
    #[must_use]
    pub(crate) fn wheel_zoom(current_scale: f32, delta_y: f32) -> Self {
        Self::pinch_scale(current_scale, delta_y * WHEEL_ZOOM_PER_PIXEL)
    }

    /// Rounded zoom percentage for the current mode and resolved scale.
    #[must_use]
    pub(crate) fn percent(self, resolved_scale: f32) -> u32 {
        let effective = match self {
            Self::Custom(s) => Self::clamp_scale(s),
            Self::FitWidth | Self::FitPage => Self::clamp_scale(resolved_scale),
        };
        (effective * 100.0).round() as u32
    }

    /// Localized percentage label (e.g. `"125%"`).
    #[must_use]
    pub(crate) fn percent_label(self, resolved_scale: f32) -> String {
        let pct = self.percent(resolved_scale);
        i18n_text(
            "pdf.zoom_percent",
            &[("percent".to_owned(), pct.to_string())],
            &format!("{pct}%"),
        )
    }

    /// Localized label describing the active zoom mode or custom percentage.
    #[must_use]
    pub(crate) fn mode_label(self, resolved_scale: f32) -> String {
        match self {
            Self::FitWidth => tr("pdf.zoom_fit_width"),
            Self::FitPage => tr("pdf.zoom_fit_page"),
            Self::Custom(_) => self.percent_label(resolved_scale),
        }
    }
}

/// Computes the scale that fits `page_width` inside `viewport_width` minus margins.
#[must_use]
pub(crate) fn fit_width_scale(viewport_width: f32, margin: f32, page_width: f32) -> f32 {
    let available = (viewport_width - 2.0 * margin).max(1.0);
    PdfZoomMode::clamp_scale(available / page_width.max(0.0001))
}

/// Computes the largest scale that fits a whole `page` inside `viewport` minus margins.
#[must_use]
pub(crate) fn fit_page_scale(viewport: (f32, f32), margin: f32, page: (f32, f32)) -> f32 {
    let by_width = fit_width_scale(viewport.0, margin, page.0);
    let by_height = (viewport.1 - 2.0 * margin).max(1.0) / page.1.max(0.0001);
    PdfZoomMode::clamp_scale(by_width.min(by_height))
}

/// Laddered raster scale bounded by pixel count and Rune's 8192 px texture side cap.
#[must_use]
pub(crate) fn raster_scale(logical: f32, device: f32, page: (f32, f32)) -> f32 {
    let wanted = (logical * device).max(0.01);
    let ladder = (wanted.log2() * LADDER_STEPS_PER_DOUBLING).ceil() / LADDER_STEPS_PER_DOUBLING;
    let area = (page.0 * page.1).max(1.0);
    let longest = page.0.max(page.1).max(1.0);
    let budget = (MAX_RASTER_PIXELS / area)
        .sqrt()
        .min(MAX_RASTER_DIMENSION / longest);
    ladder.exp2().min(budget).max(MIN_RASTER_SCALE)
}

fn step_down_ladder(scale: f32) -> f32 {
    scale / (1.0 / LADDER_STEPS_PER_DOUBLING).exp2()
}

fn overscan_for_scale(scale: f32) -> usize {
    if scale > OVERSCAN_MAX_SCALE {
        0
    } else {
        OVERSCAN_PAGES
    }
}

fn raster_bytes(size: (f32, f32), scale: f32) -> usize {
    let side = |pts: f32| f64::from((pts * scale).ceil().max(1.0));
    (side(size.0) * side(size.1) * 4.0) as usize
}

fn content_width(layout: &ContinuousLayout, margin: f32) -> f32 {
    layout.pages.iter().map(|p| p.width).fold(0.0_f32, f32::max) + 2.0 * margin
}

fn page_scale(layout: &ContinuousLayout, pages: &[PageInfo], index: usize) -> Option<f32> {
    let info = pages.get(index)?;
    let slot = layout.pages.get(index)?;
    Some(slot.width / info.width.max(0.0001))
}

#[derive(Clone, Copy)]
struct PageSpec {
    index: usize,
    size: (f32, f32),
    scale: f32,
}

#[derive(Clone, Copy)]
struct PlannedPage {
    index: usize,
    scale: f32,
}

fn plan_frame(required: &[PageSpec], prefetch: &[PageSpec], budget: usize) -> Vec<PlannedPage> {
    let stepped = |scale: f32, steps: usize| -> f32 {
        (0..steps)
            .fold(scale, |s, _| step_down_ladder(s))
            .max(MIN_RASTER_SCALE.min(scale))
    };
    let total = |specs: &[PageSpec], steps: usize| -> usize {
        specs
            .iter()
            .map(|spec| raster_bytes(spec.size, stepped(spec.scale, steps)))
            .sum()
    };
    let mut steps = 0;
    while total(required, steps) > budget && steps < MAX_LADDER_STEPS {
        steps += 1;
    }
    let mut used = total(required, steps);
    let mut plan: Vec<PlannedPage> = required
        .iter()
        .map(|spec| PlannedPage {
            index: spec.index,
            scale: stepped(spec.scale, steps),
        })
        .collect();
    for spec in prefetch {
        let scale = stepped(spec.scale, steps);
        let bytes = raster_bytes(spec.size, scale);
        if used.saturating_add(bytes) <= budget {
            used = used.saturating_add(bytes);
            plan.push(PlannedPage {
                index: spec.index,
                scale,
            });
        }
    }
    plan
}

/// Ordered match collection across pages.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct MatchSet {
    pages: Vec<(usize, Vec<Range<usize>>)>,
    total: usize,
}

impl MatchSet {
    fn clear(&mut self) {
        self.pages.clear();
        self.total = 0;
    }

    fn push_page(&mut self, page: usize, ranges: Vec<Range<usize>>) {
        if ranges.is_empty() {
            return;
        }
        let idx = self.pages.partition_point(|(p, _)| *p < page);
        self.total += ranges.len();
        self.pages.insert(idx, (page, ranges));
    }

    fn total(&self) -> usize {
        self.total
    }

    fn get(&self, ordinal: usize) -> Option<(usize, Range<usize>)> {
        let mut rest = ordinal;
        for (page, ranges) in &self.pages {
            if rest < ranges.len() {
                return Some((*page, ranges[rest].clone()));
            }
            rest -= ranges.len();
        }
        None
    }

    fn on_page(&self, page: usize) -> Option<(usize, &[Range<usize>])> {
        let mut before = 0;
        for (p, ranges) in &self.pages {
            if *p == page {
                return Some((before, ranges));
            }
            before += ranges.len();
        }
        None
    }

    fn first_from_page(&self, page: usize) -> Option<usize> {
        let mut before = 0;
        for (p, ranges) in &self.pages {
            if *p >= page {
                return Some(before);
            }
            before += ranges.len();
        }
        None
    }

    fn next(&self, current: usize) -> Option<usize> {
        (self.total > 0).then(|| (current + 1) % self.total)
    }

    fn previous(&self, current: usize) -> Option<usize> {
        (self.total > 0).then(|| current.checked_sub(1).unwrap_or(self.total - 1))
    }
}

struct PdfSearchResult {
    generation: u64,
    start_page: usize,
    searched_pages: usize,
    total_pages: usize,
    cancelled: bool,
    matches: Vec<(usize, Vec<Range<usize>>)>,
}

/// Runs page search using [`pica_pdf::find_all`] (with optional case-sensitive matching).
fn find_matches_on_page(page: &PageText, query: &str, case_sensitive: bool) -> Vec<Range<usize>> {
    if !case_sensitive {
        return find_all(page, query);
    }
    let needle = collapse_query_case_sensitive(query);
    if needle.is_empty() {
        return Vec::new();
    }
    let mut found = Vec::new();
    for line in page.lines() {
        let hay: Vec<char> = page.chars()[line.range.clone()]
            .iter()
            .map(|c| c.ch)
            .collect();
        let mut at = 0;
        while at + needle.len() <= hay.len() {
            if hay[at..at + needle.len()] == needle[..] {
                found.push(line.range.start + at..line.range.start + at + needle.len());
                at += needle.len();
            } else {
                at += 1;
            }
        }
    }
    found
}

fn collapse_query_case_sensitive(query: &str) -> Vec<char> {
    let mut out = Vec::new();
    for ch in query.chars() {
        let normalized = if ch.is_whitespace() { ' ' } else { ch };
        if normalized == ' ' && out.last().is_none_or(|&last| last == ' ') {
            continue;
        }
        out.push(normalized);
    }
    if out.last() == Some(&' ') {
        out.pop();
    }
    out
}

/// Per-tab in-PDF Find state powered by `rune::Latest` and `pica_pdf::find_all`.
pub(crate) struct PdfFindState {
    open: bool,
    query: TextEdit,
    case_sensitive: bool,
    matches: MatchSet,
    active: Option<usize>,
    searched_pages: usize,
    total_pages: usize,
    searching: bool,
    generation: u64,
    cancel: Option<Arc<AtomicBool>>,
    worker: Latest<PdfSearchResult>,
}

impl Default for PdfFindState {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for PdfFindState {
    fn drop(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        self.worker.cancel();
    }
}

impl PdfFindState {
    /// Creates a closed find state with default debounced `Latest` worker.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::with_debounce(FIND_DEBOUNCE)
    }

    /// Creates a closed find state with an explicit debounce duration.
    #[must_use]
    pub(crate) fn with_debounce(debounce: Duration) -> Self {
        Self {
            open: false,
            query: TextEdit::new(""),
            case_sensitive: false,
            matches: MatchSet::default(),
            active: None,
            searched_pages: 0,
            total_pages: 0,
            searching: false,
            generation: 0,
            cancel: None,
            worker: Latest::default().debounce(debounce),
        }
    }

    /// Installs the Rune runtime waker so finished searches wake `poll`.
    pub(crate) fn install_waker(&mut self, waker: Waker) {
        self.worker.set_waker(waker);
    }

    /// Whether the find bar is visible.
    #[must_use]
    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    /// Whether a background search is currently running.
    #[must_use]
    pub(crate) fn is_searching(&self) -> bool {
        self.searching
    }

    /// Current find query string.
    #[must_use]
    pub(crate) fn query_text(&self) -> &str {
        &self.query.text
    }

    /// Mutable access to the query [`TextEdit`] for `El::on_edit`.
    pub(crate) fn query_edit(&mut self) -> &mut TextEdit {
        &mut self.query
    }

    /// Whether matching is case-sensitive.
    #[must_use]
    pub(crate) fn case_sensitive(&self) -> bool {
        self.case_sensitive
    }

    /// Opens the find bar and selects all existing query text.
    pub(crate) fn open(&mut self) {
        self.open = true;
        self.query.anchor = 0;
        self.query.focus = self.query.text.len();
    }

    /// Closes the find bar, clears matches, and cancels any in-flight search.
    pub(crate) fn close(&mut self) {
        self.open = false;
        self.cancel_in_flight();
        self.matches.clear();
        self.active = None;
        self.searched_pages = 0;
        self.total_pages = 0;
        self.searching = false;
    }

    /// Sets the query text directly (selects caret at end).
    pub(crate) fn set_query(&mut self, query: &str) {
        self.query = TextEdit::new(query);
    }

    /// Toggles case sensitivity.
    pub(crate) fn toggle_case_sensitive(&mut self) {
        self.case_sensitive = !self.case_sensitive;
    }

    fn cancel_in_flight(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        self.worker.cancel();
    }

    /// Starts a cancellable background search over `document`, beginning from `start_page` (0-based).
    pub(crate) fn start_search(&mut self, document: Arc<PdfDocument>, start_page: usize) {
        self.cancel_in_flight();
        self.generation = self.generation.wrapping_add(1);
        self.matches.clear();
        self.active = None;
        self.searched_pages = 0;
        self.total_pages = document.page_count();
        let query = self.query.text.clone();
        if query.trim().is_empty() || self.total_pages == 0 {
            self.searching = false;
            return;
        }
        self.searching = true;
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = Some(Arc::clone(&cancel));
        let generation = self.generation;
        let case_sensitive = self.case_sensitive;
        let total_pages = self.total_pages;
        let start = start_page.min(total_pages.saturating_sub(1));
        self.worker.request(
            (document, query, cancel, generation, start, case_sensitive),
            |(doc, query, cancel, generation, start, case_sensitive)| {
                let count = doc.page_count();
                let order = (start..count).chain(0..start.min(count));
                let mut matches = Vec::new();
                let mut searched = 0usize;
                for page in order {
                    if cancel.load(Ordering::Relaxed) {
                        return PdfSearchResult {
                            generation,
                            start_page: start,
                            searched_pages: searched,
                            total_pages: count,
                            cancelled: true,
                            matches: Vec::new(),
                        };
                    }
                    if let Ok(page_text) = doc.page_text(page) {
                        let ranges = find_matches_on_page(&page_text, &query, case_sensitive);
                        if !ranges.is_empty() {
                            matches.push((page, ranges));
                        }
                    }
                    searched += 1;
                }
                PdfSearchResult {
                    generation,
                    start_page: start,
                    searched_pages: searched,
                    total_pages: count,
                    cancelled: cancel.load(Ordering::Relaxed),
                    matches,
                }
            },
        );
    }

    /// Runs a synchronous search over `document` (useful for deterministic unit tests).
    pub(crate) fn search_sync(&mut self, document: &PdfDocument, start_page: usize) {
        self.cancel_in_flight();
        self.generation = self.generation.wrapping_add(1);
        self.matches.clear();
        self.active = None;
        self.total_pages = document.page_count();
        self.searched_pages = self.total_pages;
        self.searching = false;
        let query = self.query.text.trim();
        if query.is_empty() || self.total_pages == 0 {
            return;
        }
        for page in 0..self.total_pages {
            if let Ok(page_text) = document.page_text(page) {
                let ranges = find_matches_on_page(&page_text, query, self.case_sensitive);
                self.matches.push_page(page, ranges);
            }
        }
        self.active = self
            .matches
            .first_from_page(start_page)
            .or_else(|| (self.matches.total() > 0).then_some(0));
    }

    /// Drains any completed search result. Returns `(changed, active_match)` where `active_match`
    /// is the newly selected `(page, char_range)` if one exists.
    pub(crate) fn poll(&mut self) -> (bool, Option<(usize, Range<usize>)>) {
        let Some(result) = self.worker.take() else {
            return (false, None);
        };
        if result.generation != self.generation || result.cancelled {
            return (false, None);
        }
        self.searching = false;
        self.searched_pages = result.searched_pages;
        self.total_pages = result.total_pages;
        self.matches.clear();
        for (page, ranges) in result.matches {
            self.matches.push_page(page, ranges);
        }
        self.active = self
            .matches
            .first_from_page(result.start_page)
            .or_else(|| (self.matches.total() > 0).then_some(0));
        let landed = self.active_match();
        (true, landed)
    }

    /// Advances to the next match (wrapping around).
    pub(crate) fn next_match(&mut self) -> Option<(usize, Range<usize>)> {
        let next = match self.active {
            Some(current) => self.matches.next(current),
            None => self.matches.first_from_page(0),
        }?;
        self.active = Some(next);
        self.matches.get(next)
    }

    /// Moves to the previous match (wrapping around).
    pub(crate) fn prev_match(&mut self) -> Option<(usize, Range<usize>)> {
        let prev = match self.active {
            Some(current) => self.matches.previous(current),
            None => self.matches.total().checked_sub(1),
        }?;
        self.active = Some(prev);
        self.matches.get(prev)
    }

    /// Currently active match `(0-based page, char range)`.
    #[must_use]
    pub(crate) fn active_match(&self) -> Option<(usize, Range<usize>)> {
        self.active.and_then(|ordinal| self.matches.get(ordinal))
    }

    /// Zero-based index of the active match.
    #[must_use]
    pub(crate) fn active_index(&self) -> Option<usize> {
        self.active
    }

    /// One-based ordinal of the active match.
    #[must_use]
    pub(crate) fn active_ordinal(&self) -> Option<usize> {
        self.active.map(|idx| idx + 1)
    }

    /// Total number of matches across the document.
    #[must_use]
    pub(crate) fn match_count(&self) -> usize {
        self.matches.total()
    }

    /// Matches on `page` (0-based), paired with the 0-based ordinal of the first match on that page.
    #[must_use]
    pub(crate) fn matches_on_page(&self, page: usize) -> Option<(usize, &[Range<usize>])> {
        self.matches.on_page(page)
    }

    /// Localized match status string for the Find bar.
    #[must_use]
    pub(crate) fn status_label(&self) -> String {
        if self.searching {
            return i18n_text(
                "pdf_find.searching",
                &[
                    ("done".to_owned(), self.searched_pages.to_string()),
                    ("pages".to_owned(), self.total_pages.to_string()),
                ],
                &format!("Searching {} / {}", self.searched_pages, self.total_pages),
            );
        }
        if self.query.text.trim().is_empty() {
            return String::new();
        }
        let total = self.matches.total();
        if total == 0 {
            return tr("find.no_results");
        }
        match self.active_ordinal() {
            Some(active) => i18n_text(
                "find.of_total",
                &[
                    ("active".to_owned(), active.to_string()),
                    ("total".to_owned(), total.to_string()),
                ],
                &format!("{active} of {total}"),
            ),
            None => i18n_text(
                "find.found",
                &[("total".to_owned(), total.to_string())],
                &format!("{total} found"),
            ),
        }
    }
}

/// Per-tab Go-to-Page dialog state with 1-based page validation.
#[derive(Clone, Debug)]
pub(crate) struct PdfGoToState {
    open: bool,
    input: TextEdit,
    error: Option<String>,
}

impl Default for PdfGoToState {
    fn default() -> Self {
        Self::new()
    }
}

impl PdfGoToState {
    /// Creates a closed Go-to-Page dialog state.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self {
            open: false,
            input: TextEdit::new(""),
            error: None,
        }
    }

    /// Whether the dialog is open.
    #[must_use]
    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    /// Opens the dialog prefilled with 1-based `current_page` selected.
    pub(crate) fn open(&mut self, current_page: usize) {
        self.open = true;
        let initial = current_page.max(1).to_string();
        let len = initial.len();
        self.input = TextEdit::new(initial);
        self.input.anchor = 0;
        self.input.focus = len;
        self.error = None;
    }

    /// Closes the dialog and clears any validation error.
    pub(crate) fn close(&mut self) {
        self.open = false;
        self.error = None;
    }

    /// Current raw input string.
    #[must_use]
    pub(crate) fn input_text(&self) -> &str {
        &self.input.text
    }

    /// Mutable access to the input [`TextEdit`] for `El::on_edit`.
    pub(crate) fn input_edit(&mut self) -> &mut TextEdit {
        &mut self.input
    }

    /// Replaces the input text and clears stale validation error.
    pub(crate) fn set_input(&mut self, value: &str) {
        self.input = TextEdit::new(value);
        self.error = None;
    }

    /// Clears the current validation error message.
    pub(crate) fn clear_error(&mut self) {
        self.error = None;
    }

    /// Active validation error message, if any.
    #[must_use]
    pub(crate) fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Parses a 1-based page number against `page_count` (rejects 0, out-of-range, non-ASCII digits).
    #[must_use]
    pub(crate) fn parse_page(raw: &str, page_count: usize) -> Option<usize> {
        if page_count == 0 {
            return None;
        }
        let trimmed = raw.trim();
        if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        trimmed
            .parse::<usize>()
            .ok()
            .filter(|page| (1..=page_count).contains(page))
    }

    /// Validates the current input against `page_count`, recording an error message if invalid.
    pub(crate) fn validate(&mut self, page_count: usize) -> Option<usize> {
        if let Some(page) = Self::parse_page(&self.input.text, page_count) {
            self.error = None;
            Some(page)
        } else {
            self.error = Some(i18n_text(
                "pdf.goto_invalid",
                &[("count".to_owned(), page_count.to_string())],
                &format!("Enter a page from 1 to {page_count}"),
            ));
            None
        }
    }
}

/// Cache key fencing rasterised pages by document generation, zoom generation, page, and scale.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct RasterKey {
    /// Generation incremented whenever a document reloads or changes.
    pub(crate) doc_generation: u64,
    /// Generation incremented whenever zoom/scale changes.
    pub(crate) zoom_generation: u64,
    /// Zero-based page index.
    pub(crate) page: usize,
    scale_bits: u32,
}

impl RasterKey {
    /// Builds a raster cache key.
    #[must_use]
    pub(crate) fn new(doc_generation: u64, zoom_generation: u64, page: usize, scale: f32) -> Self {
        Self {
            doc_generation,
            zoom_generation,
            page,
            scale_bits: scale.to_bits(),
        }
    }
}

struct RasterEntry {
    image: Option<Image>,
    error: Option<String>,
    bytes: usize,
    used: u64,
}

struct RasterMessage {
    key: RasterKey,
    evict_generation: u64,
    outcome: Result<(Image, usize), String>,
}

/// Bounded byte-budget LRU raster cache uploading `pica_pdf::RasterPage` RGBA buffers into
/// `rune::ImageCache::rgba` on background workers, with document, zoom, and eviction generation fencing.
pub(crate) struct PdfPageCache {
    image_cache: Arc<ImageCache>,
    entries: HashMap<RasterKey, RasterEntry>,
    in_flight: HashSet<RasterKey>,
    pinned: HashSet<RasterKey>,
    doc_generation: u64,
    zoom_generation: u64,
    evict_generation: u64,
    evict_fence: Arc<AtomicU64>,
    clock: u64,
    total_bytes: usize,
    max_bytes: usize,
    budget: Option<BudgetAccount>,
    tx: Sender<RasterMessage>,
    rx: Receiver<RasterMessage>,
    waker: Option<Waker>,
}

impl Default for PdfPageCache {
    fn default() -> Self {
        Self::new()
    }
}

impl PdfPageCache {
    /// Creates a cache with the default [`MAX_RASTER_BYTES`] (64 MiB) budget.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::with_budget(MAX_RASTER_BYTES)
    }

    /// Creates a cache with a custom byte budget.
    #[must_use]
    pub(crate) fn with_budget(max_bytes: usize) -> Self {
        let (tx, rx) = mpsc::channel();
        let noop_waker: Waker = Arc::new(|| {});
        Self {
            image_cache: Arc::new(ImageCache::new(noop_waker)),
            entries: HashMap::new(),
            in_flight: HashSet::new(),
            pinned: HashSet::new(),
            doc_generation: 0,
            zoom_generation: 0,
            evict_generation: 0,
            evict_fence: Arc::new(AtomicU64::new(0)),
            clock: 0,
            total_bytes: 0,
            max_bytes: max_bytes.max(1),
            budget: None,
            tx,
            rx,
            waker: None,
        }
    }

    /// Connects this PDF page cache to the shared process-wide [`RichIslandMemoryBudget`].
    pub(crate) fn attach_memory_budget(&mut self, budget: &RichIslandMemoryBudget) {
        let account = budget.register(CacheKind::Pdf);
        account.set_bytes(self.total_bytes);
        self.budget = Some(account);
        self.evict_to_budget();
    }

    /// Installs the Rune runtime waker for both worker notifications and `ImageCache::rgba`.
    pub(crate) fn install_waker(&mut self, waker: Waker) {
        self.image_cache = Arc::new(ImageCache::new(Arc::clone(&waker)));
        self.waker = Some(waker);
    }

    /// Current document generation fence.
    #[must_use]
    pub(crate) fn doc_generation(&self) -> u64 {
        self.doc_generation
    }

    /// Current zoom/scale generation fence.
    #[must_use]
    pub(crate) fn zoom_generation(&self) -> u64 {
        self.zoom_generation
    }

    /// Current hide/eviction lifecycle fence.
    #[must_use]
    pub(crate) fn evict_generation(&self) -> u64 {
        self.evict_generation
    }

    /// Total cached RGBA bytes currently retained.
    #[must_use]
    pub(crate) fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    /// Number of cached raster entries.
    #[must_use]
    pub(crate) fn entry_count(&self) -> usize {
        self.entries.len()
    }

    /// Number of in-flight raster worker jobs.
    #[must_use]
    pub(crate) fn in_flight_count(&self) -> usize {
        self.in_flight.len()
    }

    /// Resets the cache for a new or reloaded document, dropping all prior entries and fencing
    /// out stale in-flight workers.
    pub(crate) fn reset_document(&mut self, doc_generation: u64) {
        self.doc_generation = doc_generation;
        self.zoom_generation = 0;
        self.evict_generation = self.evict_generation.wrapping_add(1);
        self.evict_fence
            .store(self.evict_generation, Ordering::Release);
        self.entries.clear();
        self.in_flight.clear();
        self.pinned.clear();
        self.total_bytes = 0;
        if let Some(budget) = &self.budget {
            budget.set_bytes(0);
        }
    }

    /// Advances the zoom generation fence when zoom or display scale changes, discarding stale
    /// in-flight rasters while allowing existing same-document pages as temporary fallbacks.
    pub(crate) fn invalidate_zoom(&mut self) {
        self.zoom_generation = self.zoom_generation.wrapping_add(1);
        self.in_flight.clear();
        self.pinned.clear();
    }

    /// Evicts all cached rasters and advances the lifecycle fence (for example when the PDF
    /// tab becomes hidden) so stale in-flight worker completions cannot refill the cache.
    pub(crate) fn evict_all(&mut self) {
        self.evict_generation = self.evict_generation.wrapping_add(1);
        self.evict_fence
            .store(self.evict_generation, Ordering::Release);
        self.entries.clear();
        self.in_flight.clear();
        self.pinned.clear();
        self.total_bytes = 0;
        if let Some(budget) = &self.budget {
            budget.set_bytes(0);
        }
    }

    /// Marks the active frame's keys so LRU eviction never removes currently visible pages.
    pub(crate) fn pin(&mut self, keys: impl IntoIterator<Item = RasterKey>) {
        self.pinned = keys.into_iter().collect();
    }

    /// Returns the Rune [`Pixels`] handle for `page` at `scale`, falling back to the most recent
    /// raster of the same document generation while a sharper zoom raster is in flight.
    #[must_use]
    pub(crate) fn pixels_for(&self, page: usize, scale: f32) -> Option<&Pixels> {
        let exact = RasterKey::new(self.doc_generation, self.zoom_generation, page, scale);
        if let Some(image) = self.entries.get(&exact).and_then(|e| e.image.as_ref()) {
            return Some(image.pixels());
        }
        self.entries
            .iter()
            .filter(|(k, e)| {
                k.doc_generation == self.doc_generation && k.page == page && e.image.is_some()
            })
            .max_by_key(|(k, e)| (e.used, k.scale_bits))
            .and_then(|(_, e)| e.image.as_ref().map(Image::pixels))
    }

    /// Whether an exact cached entry (success or error) exists for `page` at `scale`.
    #[must_use]
    pub(crate) fn has_exact(&self, page: usize, scale: f32) -> bool {
        let key = RasterKey::new(self.doc_generation, self.zoom_generation, page, scale);
        self.entries.contains_key(&key)
    }

    /// Last raster error for `page` at `scale`, if any.
    #[must_use]
    pub(crate) fn error_for(&self, page: usize, scale: f32) -> Option<&str> {
        let key = RasterKey::new(self.doc_generation, self.zoom_generation, page, scale);
        self.entries.get(&key)?.error.as_deref()
    }

    /// Touches an existing entry to refresh its LRU recency.
    pub(crate) fn touch(&mut self, key: RasterKey) {
        if self.entries.contains_key(&key) {
            let used = self.tick();
            if let Some(entry) = self.entries.get_mut(&key) {
                entry.used = used;
            }
        }
    }

    /// Spawns a background raster job via `rune::task::spawn`, uploading the rendered RGBA buffer
    /// directly into `rune::ImageCache::rgba`.
    pub(crate) fn request_page(
        &mut self,
        document: Arc<PdfDocument>,
        page: usize,
        scale: f32,
    ) -> bool {
        let key = RasterKey::new(self.doc_generation, self.zoom_generation, page, scale);
        if !self.mark_loading(key) {
            return false;
        }
        let image_cache = Arc::clone(&self.image_cache);
        let evict_generation = self.evict_generation;
        let evict_fence = Arc::clone(&self.evict_fence);
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        let spawned = rune::task::spawn("pica-pdf-raster", move || {
            if evict_fence.load(Ordering::Acquire) != evict_generation {
                return;
            }
            let outcome = match document.render_page(page, scale) {
                Ok(raster) => {
                    if evict_fence.load(Ordering::Acquire) != evict_generation {
                        return;
                    }
                    let cost = raster.cost();
                    let rgba: Arc<[u8]> = match Arc::try_unwrap(raster.pixels) {
                        Ok(vec) => Arc::from(vec),
                        Err(shared) => Arc::from(shared.as_slice()),
                    };
                    let image = image_cache.rgba(raster.width, raster.height, rgba);
                    Ok((image, cost))
                }
                Err(err) => Err(err.to_string()),
            };
            if evict_fence.load(Ordering::Acquire) != evict_generation {
                return;
            }
            let _ = tx.send(RasterMessage {
                key,
                evict_generation,
                outcome,
            });
            if let Some(waker) = waker {
                waker();
            }
        });
        if spawned.is_err() {
            self.in_flight.remove(&key);
            return false;
        }
        true
    }

    fn mark_loading(&mut self, key: RasterKey) -> bool {
        if key.doc_generation != self.doc_generation
            || key.zoom_generation != self.zoom_generation
            || self.entries.contains_key(&key)
            || self.in_flight.contains(&key)
            || self.in_flight.len() >= MAX_IN_FLIGHT_RASTERS
        {
            return false;
        }
        self.in_flight.insert(key)
    }

    /// Drains finished worker completions into the LRU cache; returns `true` if state changed.
    pub(crate) fn poll(&mut self) -> bool {
        let mut changed = false;
        while let Ok(msg) = self.rx.try_recv() {
            if self.finish_for_generation(msg.key, msg.evict_generation, msg.outcome) {
                changed = true;
            }
        }
        changed
    }

    /// Records a raster completion subject to eviction, document, and zoom generation fencing.
    pub(crate) fn finish_for_generation(
        &mut self,
        key: RasterKey,
        evict_generation: u64,
        outcome: Result<(Image, usize), String>,
    ) -> bool {
        if evict_generation != self.evict_generation {
            return false;
        }
        self.finish(key, outcome)
    }

    /// Records a raster completion subject to document/zoom generation fencing and LRU eviction.
    pub(crate) fn finish(
        &mut self,
        key: RasterKey,
        outcome: Result<(Image, usize), String>,
    ) -> bool {
        self.in_flight.remove(&key);
        if key.doc_generation != self.doc_generation || key.zoom_generation != self.zoom_generation
        {
            return false;
        }
        let used = self.tick();
        let entry = match outcome {
            Ok((image, bytes)) => RasterEntry {
                image: Some(image),
                error: None,
                bytes,
                used,
            },
            Err(error) => RasterEntry {
                image: None,
                error: Some(error),
                bytes: 0,
                used,
            },
        };
        let added_bytes = entry.bytes;
        if let Some(prev) = self.entries.insert(key, entry) {
            self.total_bytes = self.total_bytes.saturating_sub(prev.bytes);
        }
        self.total_bytes = self.total_bytes.saturating_add(added_bytes);
        self.evict_to_budget();
        true
    }

    fn tick(&mut self) -> u64 {
        self.clock = self.clock.wrapping_add(1);
        self.clock
    }

    fn evict_to_budget(&mut self) {
        let effective_max = self.budget.as_ref().map_or(self.max_bytes, |account| {
            account.effective_limit(self.max_bytes)
        });
        while self.entries.len() > MAX_CACHE_ENTRIES || self.total_bytes > effective_max {
            let Some(oldest) = self
                .entries
                .iter()
                .filter(|(k, _)| !self.pinned.contains(k))
                .min_by_key(|(_, entry)| entry.used)
                .map(|(k, _)| *k)
            else {
                break;
            };
            if let Some(removed) = self.entries.remove(&oldest) {
                self.total_bytes = self.total_bytes.saturating_sub(removed.bytes);
            }
        }
        if let Some(budget) = &self.budget {
            budget.set_bytes(self.total_bytes);
        }
    }
}

/// Lifecycle state of a PDF tab's background document load.
#[derive(Clone, Debug)]
pub(crate) enum PdfLoadState {
    /// File bytes are being read and parsed in the background.
    Loading,
    /// Document parsed successfully and is ready to display.
    Ready(Arc<PdfDocument>),
    /// Loading was cancelled by the user or tab shutdown.
    Cancelled,
    /// Loading failed with a human-readable reason.
    Failed(String),
}

/// Host-level action emitted by PDF viewer UI or keyboard interactions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PdfAction {
    /// Open a vetted external URL (`https:`, `http:`, `mailto:`, etc.).
    OpenExternalUrl(String),
    /// The viewer jumped to a 1-based page number.
    JumpedToPage(usize),
    /// Copy selected PDF text to the system clipboard.
    CopyText(String),
    /// Retry loading a failed or cancelled PDF.
    RetryLoad,
    /// Insert a Markdown link to the current 1-based PDF page into the companion note.
    InsertPageLink {
        /// Workspace-relative PDF path.
        path: WorkspacePath,
        /// One-based page number.
        page: usize,
    },
}

/// Result of dispatching a keyboard event to [`PdfTabState::handle_key`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PdfKeyResult {
    /// Key event was not handled by the PDF viewer.
    Ignored,
    /// Key event was handled internally (navigation, zoom, find, selection, dialog).
    Handled,
    /// Key event produced a host-level [`PdfAction`].
    Action(PdfAction),
}

/// Pure link routing decision for a PDF link annotation.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum PdfLinkRoute {
    /// Internal jump to a 1-based page and optional vertical point offset from top.
    Internal {
        /// One-based destination page.
        page: usize,
        /// Distance from the page top in PDF points.
        y: Option<f32>,
    },
    /// Safe external URI approved by [`pica_workbench::links::pdf_uri_action`].
    External(String),
    /// Refused URI with its i18n reason key.
    Refused {
        /// Original URI string.
        uri: String,
        /// Translation key describing why the URI was blocked.
        reason_key: String,
    },
}

/// Routes a [`LinkTarget`] through [`pica_workbench::links::pdf_uri_action`].
#[must_use]
pub(crate) fn route_pdf_link(target: &LinkTarget) -> PdfLinkRoute {
    match target {
        LinkTarget::Page { page, y } => PdfLinkRoute::Internal {
            page: page.saturating_add(1),
            y: *y,
        },
        LinkTarget::Uri(uri) => match pdf_uri_action(uri) {
            LinkAction::OpenUrl(safe) => PdfLinkRoute::External(safe),
            LinkAction::Refuse(reason_key) => PdfLinkRoute::Refused {
                uri: uri.clone(),
                reason_key,
            },
            _ => PdfLinkRoute::Refused {
                uri: uri.clone(),
                reason_key: "links.reason_kind".to_owned(),
            },
        },
    }
}

struct LoadMessage {
    generation: u64,
    outcome: Result<Option<PdfDocument>, String>,
}

struct ExtractMessage {
    generation: u64,
    page: usize,
    outcome: Result<(Arc<PageText>, Arc<[PdfLink]>), String>,
}

/// Per-tab Rune PDF viewer state.
pub(crate) struct PdfTabState {
    root: PathBuf,
    path: WorkspacePath,
    pane_key: Option<String>,
    load_state: PdfLoadState,
    load_generation: u64,
    load_cancel: Option<Arc<AtomicBool>>,
    load_tx: Sender<LoadMessage>,
    load_rx: Receiver<LoadMessage>,
    failed_version: Option<FileVersion>,
    waker: Option<Waker>,
    layout: ContinuousLayout,
    layout_version: u64,
    current_page: usize,
    scroll_y: f32,
    scroll_x: f32,
    scroll_pos: Live<[f32; 4]>,
    last_live_scroll: [f32; 2],
    pending_scroll: Option<(Option<f32>, f32)>,
    pending_jump: Option<(usize, Option<f32>)>,
    viewport: (f32, f32),
    device_scale: f32,
    zoom: PdfZoomMode,
    cache: PdfPageCache,
    page_texts: HashMap<usize, Arc<PageText>>,
    positioned_texts: HashMap<usize, rune::PositionedText>,
    page_links: HashMap<usize, Arc<[PdfLink]>>,
    extract_in_flight: HashSet<usize>,
    extract_tx: Sender<ExtractMessage>,
    extract_rx: Receiver<ExtractMessage>,
    visible_pages: Range<usize>,
    selection: Option<TextSelection>,
    selecting: bool,
    find: PdfFindState,
    goto: PdfGoToState,
    visible: bool,
    notice: Option<String>,
}

impl Drop for PdfTabState {
    fn drop(&mut self) {
        if let Some(cancel) = self.load_cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
    }
}

impl PdfTabState {
    /// Creates a new PDF tab and starts loading `path` beneath `root` asynchronously.
    #[must_use]
    pub(crate) fn new(root: PathBuf, path: WorkspacePath) -> Self {
        Self::open(root, path, None)
    }

    /// Creates a new PDF tab with an optional runtime [`Waker`] and begins async loading.
    #[must_use]
    pub(crate) fn open(root: PathBuf, path: WorkspacePath, waker: Option<Waker>) -> Self {
        let mut tab = Self::empty(root, path, PdfLoadState::Loading);
        if let Some(waker) = waker {
            tab.install_waker(waker);
        }
        tab.reload();
        tab
    }

    /// Connects this tab's page raster cache to the shared [`RichIslandMemoryBudget`].
    pub(crate) fn attach_memory_budget(&mut self, budget: &RichIslandMemoryBudget) {
        self.cache.attach_memory_budget(budget);
    }

    /// Creates a tab already populated with a parsed [`PdfDocument`] (synchronous/test helper).
    #[must_use]
    pub(crate) fn from_document(
        root: PathBuf,
        path: WorkspacePath,
        document: Arc<PdfDocument>,
    ) -> Self {
        let mut tab = Self::empty(root, path, PdfLoadState::Ready(document));
        tab.load_generation = 1;
        tab.cache.reset_document(1);
        tab.relayout();
        tab.visible_pages = 0..tab.page_count().min(1);
        tab
    }

    fn empty(root: PathBuf, path: WorkspacePath, load_state: PdfLoadState) -> Self {
        let (load_tx, load_rx) = mpsc::channel();
        let (extract_tx, extract_rx) = mpsc::channel();
        Self {
            root,
            path,
            pane_key: None,
            load_state,
            load_generation: 0,
            load_cancel: None,
            load_tx,
            load_rx,
            failed_version: None,
            waker: None,
            layout: ContinuousLayout::new(&[], 0.0, PAGE_GAP),
            layout_version: 0,
            current_page: 1,
            scroll_y: 0.0,
            scroll_x: 0.0,
            scroll_pos: Live::new([0.0, 0.0, 0.0, 0.0]),
            last_live_scroll: [0.0, 0.0],
            pending_scroll: None,
            pending_jump: None,
            viewport: (800.0, 600.0),
            device_scale: 1.0,
            zoom: PdfZoomMode::FitWidth,
            cache: PdfPageCache::new(),
            page_texts: HashMap::new(),
            positioned_texts: HashMap::new(),
            page_links: HashMap::new(),
            extract_in_flight: HashSet::new(),
            extract_tx,
            extract_rx,
            visible_pages: 0..0,
            selection: None,
            selecting: false,
            find: PdfFindState::new(),
            goto: PdfGoToState::new(),
            visible: true,
            notice: None,
        }
    }

    /// Assigns a stable split-pane prefix (for example `"pane-1"`) so every Rune element
    /// key and scroll/focus command routes uniquely to this pane.
    pub(crate) fn set_pane_key(&mut self, pane_key: Option<String>) {
        self.pane_key = pane_key;
    }

    /// Creates a new independent split-pane viewer sharing the immutable parsed
    /// [`PdfDocument`] (and already-extracted page text/links) from `source`, while
    /// owning its own viewport, page, scroll, zoom, Find, GoTo, selection, and raster cache.
    #[must_use]
    pub(crate) fn fork_for_pane(
        source: &Self,
        pane_key: Option<String>,
        waker: Option<Waker>,
        budget: Option<&RichIslandMemoryBudget>,
    ) -> Self {
        if let PdfLoadState::Ready(doc) = &source.load_state {
            let mut tab =
                Self::from_document(source.root.clone(), source.path.clone(), Arc::clone(doc));
            tab.pane_key = pane_key;
            tab.device_scale = source.device_scale;
            tab.viewport = source.viewport;
            tab.zoom = source.zoom;
            tab.current_page = source.current_page.clamp(1, doc.page_count().max(1));
            tab.page_texts = source.page_texts.clone();
            tab.positioned_texts = source.positioned_texts.clone();
            tab.page_links = source.page_links.clone();
            tab.relayout();
            let idx = tab.current_page.saturating_sub(1);
            let y = tab.layout.page_top(idx).unwrap_or(0.0);
            tab.scroll_y = tab.clamp_scroll_y(y);
            tab.pending_scroll = Some((Some(0.0), tab.scroll_y));
            let count = doc.page_count();
            tab.visible_pages = idx.min(count)..(idx + 1).min(count);
            if let Some(waker) = waker {
                tab.install_waker(waker);
            }
            if let Some(budget) = budget {
                tab.attach_memory_budget(budget);
            }
            if tab.visible {
                tab.schedule_visible_work();
            }
            tab
        } else {
            let mut tab = Self::open(source.root.clone(), source.path.clone(), waker);
            tab.pane_key = pane_key;
            if let Some(budget) = budget {
                tab.attach_memory_budget(budget);
            }
            tab
        }
    }

    /// Scopes a base PDF element key (`"pdf-..."`) with this pane's identity when set.
    #[must_use]
    pub(crate) fn el_key(&self, suffix: &str) -> String {
        scoped_pdf_key(self.pane_key.as_deref(), suffix)
    }

    /// Pane-scoped root element key for focus routing.
    #[must_use]
    pub(crate) fn root_key(&self) -> String {
        self.el_key(PDF_ROOT_KEY)
    }

    /// Pane-scoped scroll viewport key.
    #[must_use]
    pub(crate) fn viewport_key(&self) -> String {
        self.el_key(PDF_VIEWPORT_KEY)
    }

    /// Pane-scoped Find input key.
    #[must_use]
    pub(crate) fn find_input_key(&self) -> String {
        self.el_key(PDF_FIND_INPUT_KEY)
    }

    /// Pane-scoped Go-to-Page input key.
    #[must_use]
    pub(crate) fn goto_input_key(&self) -> String {
        self.el_key(PDF_GOTO_INPUT_KEY)
    }

    /// Installs the Rune runtime waker for loading, rasterization, extraction, and Find workers.
    pub(crate) fn install_waker(&mut self, waker: Waker) {
        self.cache.install_waker(Arc::clone(&waker));
        self.find.install_waker(Arc::clone(&waker));
        self.waker = Some(waker);
    }

    /// Updates the display scale factor (e.g. `Env::scale`), fencing rasters if it changed.
    pub(crate) fn set_device_scale(&mut self, scale: f32) {
        let clamped = if scale.is_finite() && scale > 0.0 {
            scale.clamp(0.5, 4.0)
        } else {
            1.0
        };
        if (clamped - self.device_scale).abs() > 0.01 {
            self.device_scale = clamped;
            self.cache.invalidate_zoom();
            if self.visible {
                self.schedule_visible_work();
            }
        }
    }

    /// Marks the tab visible or hidden. Hidden tabs evict decoded page rasters immediately.
    pub(crate) fn set_visible(&mut self, visible: bool) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        if !visible {
            self.cache.evict_all();
        } else {
            self.schedule_visible_work();
        }
    }

    /// Whether the tab is currently visible.
    #[must_use]
    pub(crate) fn is_visible(&self) -> bool {
        self.visible
    }

    /// Workspace-relative PDF path.
    #[must_use]
    pub(crate) fn path(&self) -> &WorkspacePath {
        &self.path
    }

    /// Absolute path under the workspace root.
    #[must_use]
    pub(crate) fn abs_path(&self) -> PathBuf {
        self.root.join(self.path.as_str())
    }

    /// Current async load state.
    #[must_use]
    pub(crate) fn load_state(&self) -> &PdfLoadState {
        &self.load_state
    }

    /// Loaded [`PdfDocument`], if ready.
    #[must_use]
    pub(crate) fn document(&self) -> Option<&Arc<PdfDocument>> {
        match &self.load_state {
            PdfLoadState::Ready(doc) => Some(doc),
            _ => None,
        }
    }

    /// Number of pages in the loaded PDF, or `0` while unloaded.
    #[must_use]
    pub(crate) fn page_count(&self) -> usize {
        self.document().map_or(0, |doc| doc.page_count())
    }

    /// Active 1-based page number.
    #[must_use]
    pub(crate) fn current_page(&self) -> usize {
        self.current_page
    }

    /// Active zoom mode.
    #[must_use]
    pub(crate) fn zoom(&self) -> PdfZoomMode {
        self.zoom
    }

    /// Current logical pixels-per-point scale of the reference first page.
    #[must_use]
    pub(crate) fn resolved_scale(&self) -> f32 {
        let Some((width, height)) = self.reference_page() else {
            return match self.zoom {
                PdfZoomMode::Custom(s) => PdfZoomMode::clamp_scale(s),
                PdfZoomMode::FitWidth | PdfZoomMode::FitPage => 1.0,
            };
        };
        if let Some(first) = self.layout.pages.first() {
            (first.width / width.max(0.0001)).clamp(MIN_ZOOM, MAX_ZOOM)
        } else {
            self.zoom.scale(self.viewport, PAGE_MARGIN, (width, height))
        }
    }

    /// Rounded zoom percentage for toolbar display.
    #[must_use]
    pub(crate) fn zoom_percent(&self) -> u32 {
        self.zoom.percent(self.resolved_scale())
    }

    /// Current continuous page layout.
    #[must_use]
    pub(crate) fn layout(&self) -> &ContinuousLayout {
        &self.layout
    }

    /// Current horizontal scroll offset.
    #[must_use]
    pub(crate) fn scroll_x(&self) -> f32 {
        self.scroll_x
    }

    /// Current vertical scroll offset.
    #[must_use]
    pub(crate) fn scroll_y(&self) -> f32 {
        self.scroll_y
    }

    /// Last measured viewport size `(width, height)`.
    #[must_use]
    pub(crate) fn viewport(&self) -> (f32, f32) {
        self.viewport
    }

    /// In-PDF Find state.
    #[must_use]
    pub(crate) fn find(&self) -> &PdfFindState {
        &self.find
    }

    /// Mutable access to in-PDF Find state.
    pub(crate) fn find_mut(&mut self) -> &mut PdfFindState {
        &mut self.find
    }

    /// Go-to-Page dialog state.
    #[must_use]
    pub(crate) fn goto(&self) -> &PdfGoToState {
        &self.goto
    }

    /// Mutable access to Go-to-Page dialog state.
    pub(crate) fn goto_mut(&mut self) -> &mut PdfGoToState {
        &mut self.goto
    }

    /// Bounded page raster cache.
    #[must_use]
    pub(crate) fn cache(&self) -> &PdfPageCache {
        &self.cache
    }

    /// Active text selection in page coordinates, if any.
    #[must_use]
    pub(crate) fn selection(&self) -> Option<TextSelection> {
        self.selection
    }

    /// Extracts the currently selected text across pages (non-empty only).
    #[must_use]
    pub(crate) fn selected_text(&self) -> Option<String> {
        let selection = self.selection.filter(|s| !s.is_empty())?;
        let doc = self.document()?;
        let text = doc.selection_text(&selection).ok()?;
        (!text.is_empty()).then_some(text)
    }

    /// Transient notice message (e.g. refused unsafe link URI), if any.
    #[must_use]
    pub(crate) fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// Dismisses the transient notice banner.
    pub(crate) fn clear_notice(&mut self) {
        self.notice = None;
    }

    /// Current document generation counter.
    #[must_use]
    pub(crate) fn doc_generation(&self) -> u64 {
        self.load_generation
    }

    /// Monotonic layout version bumped whenever page heights change.
    #[must_use]
    pub(crate) fn layout_version(&self) -> u64 {
        self.layout_version
    }

    /// Updates the workspace-relative path after a file or folder rename.
    pub(crate) fn rebase_path(&mut self, next: WorkspacePath) {
        self.path = next;
    }

    /// Starts (or restarts) a cancellable background load of this PDF.
    pub(crate) fn reload(&mut self) {
        if let Some(prev) = self.load_cancel.take() {
            prev.store(true, Ordering::Relaxed);
        }
        self.load_generation = self.load_generation.wrapping_add(1);
        let generation = self.load_generation;
        self.load_state = PdfLoadState::Loading;
        self.notice = None;
        self.cache.reset_document(generation);
        let cancel = Arc::new(AtomicBool::new(false));
        self.load_cancel = Some(Arc::clone(&cancel));
        let root = self.root.clone();
        let abs = self.abs_path();
        let tx = self.load_tx.clone();
        let waker = self.waker.clone();
        let spawned = rune::task::spawn("pica-pdf-load", move || {
            let outcome = load_unless_cancelled(&root, &abs, || cancel.load(Ordering::Relaxed))
                .map_err(|err| err.to_string());
            let _ = tx.send(LoadMessage {
                generation,
                outcome,
            });
            if let Some(waker) = waker {
                waker();
            }
        });
        if let Err(err) = spawned {
            self.load_cancel = None;
            self.load_state = PdfLoadState::Failed(err.to_string());
        }
    }

    /// Cancels an active background PDF load.
    pub(crate) fn cancel_load(&mut self) {
        if let Some(cancel) = self.load_cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        if matches!(self.load_state, PdfLoadState::Loading) {
            self.load_state = PdfLoadState::Cancelled;
            self.failed_version = FileVersion::of(&self.abs_path());
        }
    }

    /// Checks [`FileVersion`] for `abs_path` and reloads if the file on disk changed.
    /// Returns `true` when a reload was triggered.
    pub(crate) fn reload_if_changed(&mut self, abs_path: &Path) -> bool {
        if matches!(self.load_state, PdfLoadState::Loading) {
            return false;
        }
        let current = FileVersion::of(abs_path);
        match &self.load_state {
            PdfLoadState::Ready(doc) => {
                if doc.version() != current {
                    self.reload();
                    true
                } else {
                    false
                }
            }
            PdfLoadState::Cancelled | PdfLoadState::Failed(_) => {
                if self.failed_version.is_some() && self.failed_version == current {
                    return false;
                }
                if current.is_some() {
                    self.reload();
                    true
                } else {
                    false
                }
            }
            PdfLoadState::Loading => false,
        }
    }

    /// Drains background load, raster, text/link extraction, and Find completions.
    /// Returns `true` when visible state changed.
    pub(crate) fn poll(&mut self) -> bool {
        let mut changed = false;

        while let Ok(msg) = self.load_rx.try_recv() {
            if msg.generation != self.load_generation {
                continue;
            }
            self.load_cancel = None;
            self.apply_load_outcome(msg.outcome);
            changed = true;
        }

        if self.cache.poll() {
            changed = true;
        }

        while let Ok(msg) = self.extract_rx.try_recv() {
            if msg.generation != self.load_generation {
                continue;
            }
            self.extract_in_flight.remove(&msg.page);
            if let Ok((page_text, links)) = msg.outcome {
                if self.page_texts.len() >= MAX_EXTRACTED_PAGES {
                    let visible = self.visible_pages.clone();
                    self.page_texts.retain(|p, _| visible.contains(p));
                    self.positioned_texts.retain(|p, _| visible.contains(p));
                    self.page_links.retain(|p, _| visible.contains(p));
                }
                if let Some(info) = self
                    .document()
                    .and_then(|doc| doc.pages().get(msg.page).copied())
                    && !page_text.is_empty()
                {
                    self.positioned_texts
                        .insert(msg.page, build_positioned_text(&page_text, info));
                }
                self.page_texts.insert(msg.page, page_text);
                self.page_links.insert(msg.page, links);
                changed = true;
            }
        }

        let (find_changed, landed) = self.find.poll();
        if find_changed {
            changed = true;
            if let Some((page, range)) = landed {
                self.scroll_to_match(page, range, None);
            }
        }

        changed
    }

    /// Drains background completions and flushes any pending scroll jump into `tx`.
    pub(crate) fn poll_tx(&mut self, tx: &mut Tx) -> bool {
        let changed = self.poll();
        self.flush_pending_scroll(tx);
        changed
    }

    fn flush_pending_scroll(&mut self, tx: &mut Tx) {
        if let Some((scroll_x, scroll_y)) = self.pending_scroll.take() {
            let viewport_key = self.viewport_key();
            tx.scroll_to_y(viewport_key.clone(), scroll_y);
            if let Some(x) = scroll_x {
                tx.scroll_to_x(viewport_key, x);
            }
        }
    }

    fn apply_load_outcome(&mut self, outcome: Result<Option<PdfDocument>, String>) {
        self.page_texts.clear();
        self.positioned_texts.clear();
        self.page_links.clear();
        self.extract_in_flight.clear();
        self.visible_pages = 0..0;
        self.selection = None;
        self.selecting = false;

        match outcome {
            Ok(Some(doc)) => {
                let doc = Arc::new(doc);
                let count = doc.page_count();
                self.load_state = PdfLoadState::Ready(Arc::clone(&doc));
                self.failed_version = None;
                self.cache.reset_document(self.load_generation);
                self.relayout();
                if let Some((page, offset)) = self.pending_jump.take() {
                    self.jump_to_page_at(page, offset, None);
                } else {
                    self.current_page = self.current_page.clamp(1, count.max(1));
                    let y = self
                        .layout
                        .page_top(self.current_page.saturating_sub(1))
                        .unwrap_or(0.0);
                    self.scroll_y = self.clamp_scroll_y(y);
                    self.pending_scroll = Some((Some(0.0), self.scroll_y));
                }
                if self.find.is_open() {
                    self.find
                        .start_search(doc, self.current_page.saturating_sub(1));
                }
                if self.visible {
                    self.schedule_visible_work();
                }
            }
            Ok(None) => {
                self.load_state = PdfLoadState::Cancelled;
                self.failed_version = FileVersion::of(&self.abs_path());
                self.cache.evict_all();
                self.layout = ContinuousLayout::new(&[], 0.0, PAGE_GAP);
                self.layout_version = self.layout_version.wrapping_add(1);
            }
            Err(err) => {
                self.load_state = PdfLoadState::Failed(err);
                self.failed_version = FileVersion::of(&self.abs_path());
                self.cache.evict_all();
                self.layout = ContinuousLayout::new(&[], 0.0, PAGE_GAP);
                self.layout_version = self.layout_version.wrapping_add(1);
                self.scroll_x = 0.0;
                self.scroll_y = 0.0;
            }
        }
    }

    fn reference_page(&self) -> Option<(f32, f32)> {
        let first = self.document()?.pages().first()?;
        Some((first.width, first.height))
    }

    fn relayout(&mut self) {
        let (Some(doc), Some((width, height))) = (self.document().cloned(), self.reference_page())
        else {
            self.layout = ContinuousLayout::new(&[], 0.0, PAGE_GAP);
            self.layout_version = self.layout_version.wrapping_add(1);
            return;
        };
        let scale = self.zoom.scale(self.viewport, PAGE_MARGIN, (width, height));
        self.layout = ContinuousLayout::new(doc.pages(), scale * width, PAGE_GAP);
        self.layout_version = self.layout_version.wrapping_add(1);
    }

    fn clamp_scroll_y(&self, y: f32) -> f32 {
        let max_y = (self.layout.content_height - self.viewport.1).max(0.0);
        if y.is_finite() {
            y.clamp(0.0, max_y)
        } else {
            0.0
        }
    }

    fn clamp_scroll_x(&self, x: f32) -> f32 {
        let max_x = (content_width(&self.layout, PAGE_MARGIN) - self.viewport.0).max(0.0);
        if x.is_finite() {
            x.clamp(0.0, max_x)
        } else {
            0.0
        }
    }

    /// Updates measured viewport dimensions, preserving reading anchor on resize.
    pub(crate) fn set_viewport(&mut self, width: f32, height: f32) {
        if !width.is_finite() || !height.is_finite() || width < 1.0 || height < 1.0 {
            return;
        }
        if (self.viewport.0 - width).abs() < 0.5 && (self.viewport.1 - height).abs() < 0.5 {
            return;
        }
        let anchor = (!self.layout.pages.is_empty()).then(|| self.layout.anchor(self.scroll_y));
        self.viewport = (width, height);
        let needs_relayout = matches!(self.zoom, PdfZoomMode::FitWidth | PdfZoomMode::FitPage);
        if needs_relayout && self.document().is_some() {
            self.relayout();
            self.cache.invalidate_zoom();
            if let Some(anchor) = anchor {
                self.scroll_y = self.clamp_scroll_y(self.layout.restore(anchor));
                self.pending_scroll = Some((None, self.scroll_y));
            }
            if self.visible {
                self.schedule_visible_work();
            }
        }
    }

    /// Jumps to a 1-based `page` (clamped to `1..=page_count`). Returns the clamped 1-based page.
    pub(crate) fn jump_to_page(&mut self, page: usize) -> Option<usize> {
        self.jump_to_page_at(page, None, None)
    }

    /// Jumps to a 1-based `page` and immediately scrolls the Rune viewport via `tx`.
    pub(crate) fn jump_to_page_tx(&mut self, page: usize, tx: &mut Tx) -> Option<usize> {
        self.jump_to_page_at(page, None, Some(tx))
    }

    /// Jumps to a 1-based `page` with an optional PDF-point vertical `offset_pt` from the page top.
    pub(crate) fn jump_to_page_at(
        &mut self,
        page: usize,
        offset_pt: Option<f32>,
        tx: Option<&mut Tx>,
    ) -> Option<usize> {
        if page == 0 {
            return None;
        }
        let count = self.page_count();
        if count == 0 {
            self.pending_jump = Some((page, offset_pt));
            return None;
        }
        let clamped = page.min(count);
        let index = clamped - 1;
        self.current_page = clamped;
        let top = self.layout.page_top(index).unwrap_or(0.0);
        let extra = offset_pt
            .filter(|v| v.is_finite() && *v > 0.0)
            .and_then(|v| {
                let doc = self.document()?;
                let scale = page_scale(&self.layout, doc.pages(), index)?;
                Some(v * scale)
            })
            .unwrap_or(0.0);
        self.scroll_y = self.clamp_scroll_y(top + extra);
        if let Some(tx) = tx {
            self.pending_scroll = None;
            tx.scroll_to_y(self.viewport_key(), self.scroll_y);
        } else {
            self.pending_scroll = Some((None, self.scroll_y));
        }
        if self.visible {
            self.schedule_visible_work();
        }
        Some(clamped)
    }

    /// Applies a new zoom mode, preserving scroll anchor and fencing stale rasters.
    pub(crate) fn set_zoom(&mut self, mode: PdfZoomMode, tx: Option<&mut Tx>) {
        if self.zoom == mode {
            return;
        }
        let anchor = (!self.layout.pages.is_empty()).then(|| {
            self.sync_scroll_from_live();
            self.layout.anchor(self.scroll_y)
        });
        self.zoom = mode;
        self.relayout();
        self.cache.invalidate_zoom();
        if let Some(anchor) = anchor {
            self.scroll_y = self.clamp_scroll_y(self.layout.restore(anchor));
            self.scroll_x = self.clamp_scroll_x(self.scroll_x);
            if let Some(tx) = tx {
                self.pending_scroll = None;
                let viewport_key = self.viewport_key();
                tx.scroll_to_y(viewport_key.clone(), self.scroll_y);
                tx.scroll_to_x(viewport_key, self.scroll_x);
            } else {
                self.pending_scroll = Some((Some(self.scroll_x), self.scroll_y));
            }
        }
        if self.visible {
            self.schedule_visible_work();
        }
    }

    /// Zooms in one step.
    pub(crate) fn zoom_in(&mut self, tx: Option<&mut Tx>) {
        let next = PdfZoomMode::zoom_in(self.resolved_scale());
        self.set_zoom(next, tx);
    }

    /// Zooms out one step.
    pub(crate) fn zoom_out(&mut self, tx: Option<&mut Tx>) {
        let next = PdfZoomMode::zoom_out(self.resolved_scale());
        self.set_zoom(next, tx);
    }

    /// Resets zoom to Fit Width.
    pub(crate) fn reset_zoom(&mut self, tx: Option<&mut Tx>) {
        self.set_zoom(PdfZoomMode::reset(), tx);
    }

    /// Cycles zoom through `FitWidth → 100% → 125% → 150% → FitPage → FitWidth`.
    pub(crate) fn cycle_zoom(&mut self, tx: Option<&mut Tx>) {
        let next = match self.zoom {
            PdfZoomMode::FitWidth => PdfZoomMode::Custom(1.0),
            PdfZoomMode::Custom(s) if s < 1.125 => PdfZoomMode::Custom(1.25),
            PdfZoomMode::Custom(s) if s < 1.375 => PdfZoomMode::Custom(1.5),
            PdfZoomMode::Custom(_) => PdfZoomMode::FitPage,
            PdfZoomMode::FitPage => PdfZoomMode::FitWidth,
        };
        self.set_zoom(next, tx);
    }

    /// Sets zoom to Fit Page.
    pub(crate) fn fit_page(&mut self, tx: Option<&mut Tx>) {
        self.set_zoom(PdfZoomMode::fit_page(), tx);
    }

    /// Toggles between Fit Width and Fit Page.
    pub(crate) fn toggle_fit(&mut self, tx: Option<&mut Tx>) {
        self.set_zoom(self.zoom.toggle_fit(), tx);
    }

    /// Applies a trackpad pinch magnification delta.
    pub(crate) fn pinch_zoom(&mut self, delta: f32, tx: Option<&mut Tx>) {
        if delta.is_finite() && delta.abs() > 1e-5 {
            let next = PdfZoomMode::pinch_scale(self.resolved_scale(), delta);
            self.set_zoom(next, tx);
        }
    }

    fn sync_scroll_from_live(&mut self) {
        let [ox, oy, _vw, vh] = self.scroll_pos.get();
        if vh > 0.0 && [ox, oy] != self.last_live_scroll {
            self.last_live_scroll = [ox, oy];
            self.scroll_x = ox.max(0.0);
            self.scroll_y = oy.max(0.0);
        }
    }

    /// Called by `El::on_visible_rows` whenever mounted visible pages change.
    /// Returns `true` if `current_page` changed so the toolbar refreshes.
    pub(crate) fn on_visible_pages(&mut self, range: Range<usize>) -> bool {
        self.sync_scroll_from_live();
        self.visible_pages = range.clone();
        let next_page = self
            .layout
            .page_at_center(self.scroll_y, self.viewport.1)
            .map(|p| p + 1)
            .or_else(|| {
                (!range.is_empty()).then(|| ((range.start + range.end.saturating_sub(1)) / 2) + 1)
            });
        let mut changed = false;
        if let Some(page) = next_page
            && page != self.current_page
        {
            self.current_page = page.clamp(1, self.page_count().max(1));
            changed = true;
        }
        if self.visible {
            self.schedule_visible_work();
        }
        changed
    }

    /// Plans and dispatches background rasterization + lazy text/link extraction for visible pages.
    pub(crate) fn schedule_visible_work(&mut self) {
        let Some(doc) = self.document().cloned() else {
            return;
        };
        if doc.page_count() == 0 {
            return;
        }
        let visible_range = if !self.visible_pages.is_empty() {
            let start = self.visible_pages.start.min(doc.page_count() - 1);
            let end = self
                .visible_pages
                .end
                .saturating_sub(1)
                .min(doc.page_count() - 1);
            start..=end.max(start)
        } else if let Some(vis) = self.layout.visible_range(self.scroll_y, self.viewport.1, 0) {
            vis
        } else {
            0..=0
        };

        let overscan = overscan_for_scale(self.resolved_scale());
        let wide_start = visible_range.start().saturating_sub(overscan);
        let wide_end = (visible_range.end() + overscan).min(doc.page_count() - 1);

        let make_spec = |index: usize| -> Option<PageSpec> {
            let info = doc.pages().get(index)?;
            let scale = page_scale(&self.layout, doc.pages(), index)?;
            let size = (info.width, info.height);
            Some(PageSpec {
                index,
                size,
                scale: raster_scale(scale, self.device_scale, size),
            })
        };

        let required: Vec<PageSpec> = visible_range.clone().filter_map(make_spec).collect();
        let mut beyond: Vec<usize> = (wide_start..=wide_end)
            .filter(|idx| !visible_range.contains(idx))
            .collect();
        beyond.sort_by_key(|idx| {
            if *idx < *visible_range.start() {
                visible_range.start().saturating_sub(*idx)
            } else {
                idx.saturating_sub(*visible_range.end())
            }
        });
        let prefetch: Vec<PageSpec> = beyond.into_iter().filter_map(make_spec).collect();
        let plan = plan_frame(&required, &prefetch, FRAME_BUDGET_BYTES);

        let doc_gen = self.cache.doc_generation();
        let zoom_gen = self.cache.zoom_generation();
        let keys: Vec<RasterKey> = plan
            .iter()
            .map(|p| RasterKey::new(doc_gen, zoom_gen, p.index, p.scale))
            .collect();
        self.cache.pin(keys.iter().copied());

        for (planned, key) in plan.iter().zip(keys) {
            if self.cache.has_exact(planned.index, planned.scale) {
                self.cache.touch(key);
            } else {
                self.cache
                    .request_page(Arc::clone(&doc), planned.index, planned.scale);
            }
        }

        for page in visible_range {
            self.request_page_extract(Arc::clone(&doc), page);
        }
    }

    fn request_page_extract(&mut self, doc: Arc<PdfDocument>, page: usize) {
        if self.page_texts.contains_key(&page) && self.page_links.contains_key(&page) {
            return;
        }
        if let (Some(text), Some(links)) = (doc.cached_page_text(page), doc.cached_page_links(page))
        {
            if let Some(&info) = doc.pages().get(page)
                && !text.is_empty()
            {
                self.positioned_texts
                    .insert(page, build_positioned_text(&text, info));
            }
            self.page_texts.insert(page, text);
            self.page_links.insert(page, links);
            return;
        }
        if !self.extract_in_flight.insert(page) {
            return;
        }
        let generation = self.load_generation;
        let tx = self.extract_tx.clone();
        let waker = self.waker.clone();
        let spawned = rune::task::spawn("pica-pdf-extract", move || {
            let outcome = doc
                .page_links(page)
                .and_then(|links| doc.page_text(page).map(|text| (text, links)))
                .map_err(|err| err.to_string());
            let _ = tx.send(ExtractMessage {
                generation,
                page,
                outcome,
            });
            if let Some(waker) = waker {
                waker();
            }
        });
        if spawned.is_err() {
            self.extract_in_flight.remove(&page);
        }
    }

    fn page_text_for(&self, page: usize) -> Option<Arc<PageText>> {
        self.page_texts
            .get(&page)
            .cloned()
            .or_else(|| self.document()?.cached_page_text(page))
    }

    /// Returns cached Rune [`rune::PositionedText`] geometry for `page` (scaled automatically
    /// via `view_box`), enabling native drag-selection, copy, and AccessKit text runs.
    pub(crate) fn positioned_text_for(&self, page: usize) -> Option<rune::PositionedText> {
        if let Some(pt) = self.positioned_texts.get(&page) {
            return Some(pt.clone());
        }
        let doc = self.document()?;
        let info = *doc.pages().get(page)?;
        let text = self.page_text_for(page)?;
        if text.is_empty() {
            return None;
        }
        Some(build_positioned_text(&text, info))
    }

    fn page_links_for(&self, page: usize) -> Option<Arc<[PdfLink]>> {
        self.page_links
            .get(&page)
            .cloned()
            .or_else(|| self.document()?.cached_page_links(page))
    }

    /// Starts a text selection on 0-based `page` at `page_pt` (in PDF points).
    /// `clicks`: 1 = caret drag, 2 = word selection, 3+ = line selection.
    pub(crate) fn begin_selection_on_page(
        &mut self,
        page: usize,
        page_pt: (f32, f32),
        clicks: u32,
    ) {
        let Some(text) = self.page_text_for(page) else {
            self.selection = None;
            self.selecting = false;
            return;
        };
        let range = match clicks {
            0 | 1 => text.caret_at(page_pt).map(|caret| caret..caret),
            2 => text.char_at(page_pt).map(|idx| text.word_range(idx)),
            _ => text.char_at(page_pt).map(|idx| text.line_range(idx)),
        };
        self.selection = range.map(|r| TextSelection {
            anchor: TextPosition {
                page,
                caret: r.start,
            },
            head: TextPosition { page, caret: r.end },
        });
        self.selecting = clicks <= 1 && self.selection.is_some();
    }

    /// Extends an active drag selection on 0-based `page` to `page_pt` (in PDF points).
    /// Extends an active drag selection from `origin_page` using page-local logical
    /// coordinates `(local_x, local_y)`, seamlessly crossing vertical page boundaries
    /// so dragging onto adjacent pages selects text across pages.
    pub(crate) fn extend_selection_from_page_drag(
        &mut self,
        origin_page: usize,
        local_x: f32,
        local_y: f32,
    ) {
        if !self.selecting {
            return;
        }
        let Some(origin_slot) = self.layout.pages.get(origin_page).copied() else {
            return;
        };
        let Some(pages) = self.document().map(|doc| doc.pages()) else {
            return;
        };
        if self.layout.pages.is_empty() {
            return;
        }
        let doc_y = origin_slot.top + local_y;
        let target_page = self
            .layout
            .pages
            .iter()
            .enumerate()
            .find(|(_, slot)| doc_y <= slot.top + slot.height + PAGE_GAP * 0.5)
            .map_or(self.layout.pages.len().saturating_sub(1), |(idx, _)| idx);
        let Some(target_slot) = self.layout.pages.get(target_page).copied() else {
            return;
        };
        let Some(target_scale) = page_scale(&self.layout, pages, target_page) else {
            return;
        };
        let target_local_y = (doc_y - target_slot.top).clamp(0.0, target_slot.height);
        let target_local_x = local_x.clamp(0.0, target_slot.width);
        let scale = target_scale.max(0.0001);
        self.extend_selection_on_page(
            target_page,
            (target_local_x / scale, target_local_y / scale),
        );
    }

    pub(crate) fn extend_selection_on_page(&mut self, page: usize, page_pt: (f32, f32)) {
        if !self.selecting {
            return;
        }
        let Some(text) = self.page_text_for(page) else {
            return;
        };
        if let (Some(caret), Some(selection)) = (text.caret_at(page_pt), self.selection.as_mut()) {
            selection.head = TextPosition { page, caret };
        }
    }

    /// Finishes an active drag selection; clears empty or cancelled selections.
    pub(crate) fn end_selection(&mut self, cancelled: bool) {
        self.selecting = false;
        if cancelled || self.selection.is_some_and(|s| s.is_empty()) {
            self.selection = None;
        }
    }

    /// Selects all text on the current page.
    pub(crate) fn select_all_on_page(&mut self) -> bool {
        let page = self.current_page.saturating_sub(1);
        let text = self.page_text_for(page).or_else(|| {
            let doc = self.document()?;
            doc.page_text(page).ok()
        });
        let Some(text) = text.filter(|t| !t.is_empty()) else {
            return false;
        };
        self.page_texts.insert(page, Arc::clone(&text));
        self.selection = Some(TextSelection {
            anchor: TextPosition { page, caret: 0 },
            head: TextPosition {
                page,
                caret: text.len(),
            },
        });
        self.selecting = false;
        true
    }

    /// Clears the active text selection.
    pub(crate) fn clear_selection(&mut self) -> bool {
        self.selecting = false;
        self.selection.take().is_some()
    }

    /// Copies selected text into `tx` clipboard (when provided) and returns the copied string.
    pub(crate) fn copy_selection(&self, tx: Option<&mut Tx>) -> Option<String> {
        let copied = self.selected_text()?;
        if let Some(tx) = tx {
            tx.copy(copied.clone());
        }
        Some(copied)
    }

    /// Opens the in-PDF Find bar and focuses its input.
    pub(crate) fn open_find(&mut self, tx: Option<&mut Tx>) {
        if self.document().is_none() {
            return;
        }
        self.goto.close();
        self.find.open();
        if let Some(tx) = tx {
            tx.focus(self.find_input_key(), false);
        }
    }

    /// Closes the in-PDF Find bar and restores focus to the PDF viewer.
    pub(crate) fn close_find(&mut self, tx: Option<&mut Tx>) {
        self.find.close();
        if let Some(tx) = tx {
            tx.focus(self.root_key(), false);
        }
    }

    /// Restarts the Find search for the current query.
    pub(crate) fn trigger_find_search(&mut self) {
        if let Some(doc) = self.document().cloned() {
            self.find
                .start_search(doc, self.current_page.saturating_sub(1));
        }
    }

    /// Steps to the next (`forward == true`) or previous (`forward == false`) search match and
    /// scrolls it into view. Returns the 1-based destination page if a match was revealed.
    pub(crate) fn step_find(&mut self, forward: bool, tx: Option<&mut Tx>) -> Option<usize> {
        let (page, range) = if forward {
            self.find.next_match()?
        } else {
            self.find.prev_match()?
        };
        self.scroll_to_match(page, range, tx);
        Some(page + 1)
    }

    fn scroll_to_match(&mut self, page: usize, range: Range<usize>, tx: Option<&mut Tx>) {
        let offset_pt = self
            .page_text_for(page)
            .and_then(|text| text.range_rects(range).first().copied())
            .map(|rect| (rect.y0 - 40.0).max(0.0));
        self.jump_to_page_at(page + 1, offset_pt, tx);
    }

    /// Opens the Go-to-Page dialog prefilled with `current_page`.
    pub(crate) fn open_goto(&mut self, tx: Option<&mut Tx>) {
        if self.page_count() == 0 {
            return;
        }
        self.goto.open(self.current_page);
        if let Some(tx) = tx {
            tx.focus(self.goto_input_key(), false);
        }
    }

    /// Closes the Go-to-Page dialog.
    pub(crate) fn close_goto(&mut self, tx: Option<&mut Tx>) {
        self.goto.close();
        if let Some(tx) = tx {
            tx.focus(self.root_key(), false);
        }
    }

    /// Validates and commits the Go-to-Page dialog; returns the 1-based target page on success.
    pub(crate) fn confirm_goto(&mut self, tx: Option<&mut Tx>) -> Option<usize> {
        let page = self.goto.validate(self.page_count())?;
        self.goto.close();
        self.jump_to_page_at(page, None, tx)
    }

    /// Activates a PDF link annotation, returning a host [`PdfAction`] when applicable.
    pub(crate) fn activate_link(
        &mut self,
        target: &LinkTarget,
        tx: Option<&mut Tx>,
    ) -> Option<PdfAction> {
        match route_pdf_link(target) {
            PdfLinkRoute::Internal { page, y } => {
                self.selection = None;
                let landed = self.jump_to_page_at(page, y, tx)?;
                Some(PdfAction::JumpedToPage(landed))
            }
            PdfLinkRoute::External(url) => Some(PdfAction::OpenExternalUrl(url)),
            PdfLinkRoute::Refused { uri, reason_key } => {
                let reason = tr(&reason_key);
                self.notice = Some(i18n_text(
                    "links.not_opened",
                    &[
                        ("destination".to_owned(), uri.clone()),
                        ("reason".to_owned(), reason.clone()),
                    ],
                    &format!("Link not opened: {uri} ({reason})"),
                ));
                None
            }
        }
    }

    /// Handles PDF viewer keyboard shortcuts (`Mod+F`, `Mod+=`/`-`/`0`/`9`, `Mod+C`, `Mod+A`,
    /// `PageUp`/`PageDown`/`Home`/`End`/`Escape`, and active Find / Go-to-Page keys).
    pub(crate) fn handle_key(&mut self, event: &KeyEvent, tx: &mut Tx) -> PdfKeyResult {
        if self.goto.is_open() {
            return match event.key {
                Key::Escape => {
                    self.close_goto(Some(tx));
                    PdfKeyResult::Handled
                }
                Key::Enter => {
                    if let Some(page) = self.confirm_goto(Some(tx)) {
                        PdfKeyResult::Action(PdfAction::JumpedToPage(page))
                    } else {
                        PdfKeyResult::Handled
                    }
                }
                _ => PdfKeyResult::Ignored,
            };
        }

        let primary = event.mods.primary() || event.mods.ctrl;
        if primary && !event.mods.alt {
            if let Some(ch) = key_ascii_char(&event.key) {
                match ch {
                    'f' => {
                        self.open_find(Some(tx));
                        return PdfKeyResult::Handled;
                    }
                    '=' | '+' => {
                        self.zoom_in(Some(tx));
                        return PdfKeyResult::Handled;
                    }
                    '-' => {
                        self.zoom_out(Some(tx));
                        return PdfKeyResult::Handled;
                    }
                    '0' => {
                        self.reset_zoom(Some(tx));
                        return PdfKeyResult::Handled;
                    }
                    '9' => {
                        self.fit_page(Some(tx));
                        return PdfKeyResult::Handled;
                    }
                    'c' => {
                        if let Some(copied) = self.copy_selection(Some(tx)) {
                            return PdfKeyResult::Action(PdfAction::CopyText(copied));
                        }
                        return PdfKeyResult::Ignored;
                    }
                    'a' => {
                        if self.select_all_on_page() {
                            return PdfKeyResult::Handled;
                        }
                        return PdfKeyResult::Ignored;
                    }
                    'g' if self.find.is_open() => {
                        if let Some(page) = self.step_find(!event.mods.shift, Some(tx)) {
                            return PdfKeyResult::Action(PdfAction::JumpedToPage(page));
                        }
                        return PdfKeyResult::Handled;
                    }
                    _ => {}
                }
            }
            if matches!(event.key, Key::Up | Key::Home) {
                self.scroll_y = 0.0;
                self.current_page = 1;
                tx.scroll_to_y(self.viewport_key(), 0.0);
                return PdfKeyResult::Handled;
            }
            if matches!(event.key, Key::Down | Key::End) {
                self.scroll_y = self.clamp_scroll_y(self.layout.content_height);
                self.current_page = self.page_count().max(1);
                tx.scroll_to_bottom_instant(self.viewport_key());
                return PdfKeyResult::Handled;
            }
        }

        match event.key {
            Key::Escape => {
                if self.find.is_open() {
                    self.close_find(Some(tx));
                    PdfKeyResult::Handled
                } else if self.clear_selection() {
                    PdfKeyResult::Handled
                } else {
                    PdfKeyResult::Ignored
                }
            }
            Key::PageUp => {
                self.sync_scroll_from_live();
                let step = (self.viewport.1 * 0.9).max(1.0);
                self.scroll_y = self.clamp_scroll_y(self.scroll_y - step);
                if let Some(page) = self.layout.page_at_center(self.scroll_y, self.viewport.1) {
                    self.current_page = page + 1;
                }
                tx.scroll_page(self.viewport_key(), -1);
                PdfKeyResult::Handled
            }
            Key::PageDown => {
                self.sync_scroll_from_live();
                let step = (self.viewport.1 * 0.9).max(1.0);
                self.scroll_y = self.clamp_scroll_y(self.scroll_y + step);
                if let Some(page) = self.layout.page_at_center(self.scroll_y, self.viewport.1) {
                    self.current_page = page + 1;
                }
                tx.scroll_page(self.viewport_key(), 1);
                PdfKeyResult::Handled
            }
            Key::Home => {
                self.scroll_y = 0.0;
                self.current_page = 1;
                tx.scroll_to_y(self.viewport_key(), 0.0);
                PdfKeyResult::Handled
            }
            Key::End => {
                self.scroll_y = self.clamp_scroll_y(self.layout.content_height);
                self.current_page = self.page_count().max(1);
                tx.scroll_to_bottom_instant(self.viewport_key());
                PdfKeyResult::Handled
            }
            Key::Enter if self.find.is_open() => {
                if let Some(page) = self.step_find(!event.mods.shift, Some(tx)) {
                    PdfKeyResult::Action(PdfAction::JumpedToPage(page))
                } else {
                    PdfKeyResult::Handled
                }
            }
            _ => PdfKeyResult::Ignored,
        }
    }

    fn row_height(&self, index: usize) -> f32 {
        self.layout
            .pages
            .get(index)
            .map_or(842.0 + PAGE_GAP, |p| p.height.max(1.0) + PAGE_GAP)
    }

    fn highlight_shape(&self, page: usize, theme: WorkbenchTheme) -> Shape {
        let mut shape = Shape::new();
        let Some(doc) = self.document() else {
            return shape;
        };
        let Some(scale) = page_scale(&self.layout, doc.pages(), page) else {
            return shape;
        };
        let Some(page_text) = self.page_text_for(page) else {
            return shape;
        };

        if let Some((first_ordinal, ranges)) = self.find.matches_on_page(page) {
            let active = self.find.active_index();
            for (offset, range) in ranges.iter().enumerate() {
                let color = if active == Some(first_ordinal + offset) {
                    theme.find_active
                } else {
                    theme.find_match
                };
                for rect in page_text.range_rects(range.clone()) {
                    shape = shape.rounded_rect(
                        [
                            rect.x0 * scale,
                            rect.y0 * scale,
                            rect.width().max(1.0) * scale,
                            rect.height().max(1.0) * scale,
                        ],
                        2.0,
                        color,
                    );
                }
            }
        }

        if let Some(range) = self
            .selection
            .and_then(|sel| sel.on_page(page, page_text.len()))
        {
            for rect in page_text.range_rects(range) {
                shape = shape.rounded_rect(
                    [
                        rect.x0 * scale,
                        rect.y0 * scale,
                        rect.width().max(1.0) * scale,
                        rect.height().max(1.0) * scale,
                    ],
                    2.0,
                    theme.selection,
                );
            }
        }

        shape
    }
}

fn key_ascii_char(key: &Key) -> Option<char> {
    match key {
        Key::Command(ch) => Some(ch.to_ascii_lowercase()),
        Key::Text(s) => {
            let mut chars = s.chars();
            let ch = chars.next()?;
            chars.next().is_none().then(|| ch.to_ascii_lowercase())
        }
        _ => None,
    }
}

fn scoped_pdf_key(pane_key: Option<&str>, suffix: &str) -> String {
    match pane_key {
        Some(prefix) if !prefix.is_empty() => format!("{prefix}-{suffix}"),
        _ => suffix.to_owned(),
    }
}

fn page_row_key(pane_key: Option<&str>, index: usize) -> String {
    scoped_pdf_key(pane_key, &format!("pdf-page-{index}"))
}

/// Builds the complete Rune-native read-only PDF viewer surface.
///
/// Includes the top PDF toolbar, optional in-PDF Find bar, optional notice banner,
/// virtualized continuous page list (`El::virtual_rows` + `El::virtual_row_heights`) with
/// `El::pixels_fit` page bitmaps, `rune::canvas` highlight overlays, interactive link hit areas,
/// loading/cancelled/failed states, and the frosted Go-to-Page dialog overlay.
pub(crate) fn view<S: 'static>(
    tab: &PdfTabState,
    theme: WorkbenchTheme,
    get: impl for<'a> Fn(&'a S) -> &'a PdfTabState + Clone + 'static,
    get_mut: impl for<'a> Fn(&'a mut S) -> &'a mut PdfTabState + Clone + 'static,
    on_action: impl Fn(&mut S, PdfAction, &mut Tx) + Clone + 'static,
) -> El {
    let kit = theme.kit();
    let key_mut = get_mut.clone();
    let key_action = on_action.clone();

    let mut column = col()
        .key(tab.el_key("pdf-column"))
        .w_full()
        .h_full()
        .fill(theme.sunken)
        .child(toolbar_view(
            tab,
            theme,
            &kit,
            get_mut.clone(),
            on_action.clone(),
        ));

    if tab.find.is_open() {
        column = column.child(find_bar_view(
            tab,
            theme,
            &kit,
            get_mut.clone(),
            on_action.clone(),
        ));
    }

    if let Some(message) = tab.notice() {
        column = column.child(notice_bar_view(tab, message, theme, &kit, get_mut.clone()));
    }

    let body = match &tab.load_state {
        PdfLoadState::Ready(_) => {
            pages_viewport_view(tab, theme, &kit, get, get_mut.clone(), on_action.clone())
        }
        PdfLoadState::Loading => state_placeholder_view(
            tab,
            theme,
            &kit,
            PlaceholderKind::Loading,
            get_mut.clone(),
            on_action.clone(),
        ),
        PdfLoadState::Cancelled => state_placeholder_view(
            tab,
            theme,
            &kit,
            PlaceholderKind::Cancelled,
            get_mut.clone(),
            on_action.clone(),
        ),
        PdfLoadState::Failed(err) => state_placeholder_view(
            tab,
            theme,
            &kit,
            PlaceholderKind::Failed(err.clone()),
            get_mut.clone(),
            on_action.clone(),
        ),
    };
    column = column.child(body);

    let mut root = el()
        .key(tab.root_key())
        .w_full()
        .h_full()
        .focusable(true)
        .on_key(move |state: &mut S, event: &KeyEvent, tx: &mut Tx| {
            match key_mut(state).handle_key(event, tx) {
                PdfKeyResult::Ignored => false,
                PdfKeyResult::Handled => true,
                PdfKeyResult::Action(action) => {
                    key_action(state, action, tx);
                    true
                }
            }
        })
        .child(column);

    if tab.goto.is_open() {
        root = root.child(goto_dialog_overlay(tab, theme, &kit, get_mut, on_action));
    }

    root
}

fn toolbar_view<S: 'static>(
    tab: &PdfTabState,
    theme: WorkbenchTheme,
    kit: &rune_kit::Kit,
    get_mut: impl for<'a> Fn(&'a mut S) -> &'a mut PdfTabState + Clone + 'static,
    on_action: impl Fn(&mut S, PdfAction, &mut Tx) + Clone + 'static,
) -> El {
    let ready = tab.document().is_some();
    let count = tab.page_count();
    let current = tab.current_page();
    let page_label = if ready {
        i18n_text(
            "pdf.page_status",
            &[
                ("page".to_owned(), current.to_string()),
                ("count".to_owned(), count.to_string()),
            ],
            &format!("Page {current} / {count}"),
        )
    } else {
        tab.path.file_name().to_owned()
    };

    let prev_mut = get_mut.clone();
    let prev_act = on_action.clone();
    let next_mut = get_mut.clone();
    let next_act = on_action.clone();
    let goto_mut = get_mut.clone();
    let zoom_out_mut = get_mut.clone();
    let zoom_pct_mut = get_mut.clone();
    let zoom_in_mut = get_mut.clone();
    let fit_w_mut = get_mut.clone();
    let fit_p_mut = get_mut.clone();
    let find_mut = get_mut.clone();
    let link_mut = get_mut;
    let link_act = on_action;

    let toggle_fit_tip = i18n_text(
        "pdf.zoom_toggle_fit",
        &[("modifier".to_owned(), PRIMARY_MODIFIER_LABEL.to_owned())],
        &format!(
            "Toggle Fit Width / Fit Page ({PRIMARY_MODIFIER_LABEL}+0 / {PRIMARY_MODIFIER_LABEL}+9)"
        ),
    );
    let zoom_pct = tab.zoom.percent_label(tab.resolved_scale());

    let left = row()
        .items_center()
        .gap(4.0)
        .child(
            Button::new("‹")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .disabled(!ready || current <= 1)
                .help(tr("review.previous"))
                .on_press_tx(move |state: &mut S, tx| {
                    let target = prev_mut(state).current_page().saturating_sub(1);
                    if let Some(landed) = prev_mut(state).jump_to_page_tx(target, tx) {
                        prev_act(state, PdfAction::JumpedToPage(landed), tx);
                    }
                })
                .build(kit)
                .key(tab.el_key("pdf-prev-page")),
        )
        .child(
            Button::new(page_label)
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .disabled(!ready)
                .help(tr("pdf.goto_title"))
                .on_press_tx(move |state: &mut S, tx| {
                    goto_mut(state).open_goto(Some(tx));
                })
                .build(kit)
                .key(tab.el_key("pdf-page-indicator")),
        )
        .child(
            Button::new("›")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .disabled(!ready || current >= count)
                .help(tr("review.next"))
                .on_press_tx(move |state: &mut S, tx| {
                    let target = next_mut(state).current_page().saturating_add(1);
                    if let Some(landed) = next_mut(state).jump_to_page_tx(target, tx) {
                        next_act(state, PdfAction::JumpedToPage(landed), tx);
                    }
                })
                .build(kit)
                .key(tab.el_key("pdf-next-page")),
        );

    let center = row()
        .items_center()
        .gap(4.0)
        .child(
            Button::new("−")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .disabled(!ready)
                .help(tr("menu.zoom_out"))
                .on_press_tx(move |state: &mut S, tx| {
                    zoom_out_mut(state).zoom_out(Some(tx));
                })
                .build(kit)
                .key(tab.el_key("pdf-zoom-out")),
        )
        .child(
            Button::new(zoom_pct)
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .disabled(!ready)
                .help(toggle_fit_tip)
                .on_press_tx(move |state: &mut S, tx| {
                    zoom_pct_mut(state).toggle_fit(Some(tx));
                })
                .build(kit)
                .key(tab.el_key("pdf-zoom-percent")),
        )
        .child(
            Button::new("+")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .disabled(!ready)
                .help(tr("menu.zoom_in"))
                .on_press_tx(move |state: &mut S, tx| {
                    zoom_in_mut(state).zoom_in(Some(tx));
                })
                .build(kit)
                .key(tab.el_key("pdf-zoom-in")),
        )
        .child(
            Button::new(tr("pdf.zoom_fit_width"))
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .disabled(!ready)
                .pressed(matches!(tab.zoom, PdfZoomMode::FitWidth))
                .on_press_tx(move |state: &mut S, tx| {
                    fit_w_mut(state).reset_zoom(Some(tx));
                })
                .build(kit)
                .key(tab.el_key("pdf-fit-width")),
        )
        .child(
            Button::new(tr("pdf.zoom_fit_page"))
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .disabled(!ready)
                .pressed(matches!(tab.zoom, PdfZoomMode::FitPage))
                .on_press_tx(move |state: &mut S, tx| {
                    fit_p_mut(state).fit_page(Some(tx));
                })
                .build(kit)
                .key(tab.el_key("pdf-fit-page")),
        );

    let right = row()
        .items_center()
        .gap(4.0)
        .child(
            Button::new(tr("find.placeholder_find"))
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .disabled(!ready)
                .pressed(tab.find.is_open())
                .on_press_tx(move |state: &mut S, tx| {
                    let pdf = find_mut(state);
                    if pdf.find.is_open() {
                        pdf.close_find(Some(tx));
                    } else {
                        pdf.open_find(Some(tx));
                    }
                })
                .build(kit)
                .key(tab.el_key("pdf-find-toggle")),
        )
        .child(
            Button::new(tr("menu.insert_pdf_page_link"))
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .disabled(!ready)
                .on_press_tx(move |state: &mut S, tx| {
                    let pdf = link_mut(state);
                    let action = PdfAction::InsertPageLink {
                        path: pdf.path.clone(),
                        page: pdf.current_page,
                    };
                    link_act(state, action, tx);
                })
                .build(kit)
                .key(tab.el_key("pdf-insert-page-link")),
        );

    row()
        .key(tab.el_key("pdf-toolbar"))
        .w_full()
        .px(10.0)
        .py(6.0)
        .gap(8.0)
        .items_center()
        .justify_between()
        .fill(theme.paper)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule)
        .child(left)
        .child(center)
        .child(right)
}

fn find_bar_view<S: 'static>(
    tab: &PdfTabState,
    theme: WorkbenchTheme,
    kit: &rune_kit::Kit,
    get_mut: impl for<'a> Fn(&'a mut S) -> &'a mut PdfTabState + Clone + 'static,
    on_action: impl Fn(&mut S, PdfAction, &mut Tx) + Clone + 'static,
) -> El {
    let edit_mut = get_mut.clone();
    let change_mut = get_mut.clone();
    let key_mut = get_mut.clone();
    let key_act = on_action.clone();
    let case_mut = get_mut.clone();
    let prev_mut = get_mut.clone();
    let prev_act = on_action.clone();
    let next_mut = get_mut.clone();
    let next_act = on_action;
    let close_mut = get_mut;

    let field = text_input(&tab.find.query, theme.ui)
        .key(tab.find_input_key())
        .single_line()
        .input_mode(InputMode::Search)
        .placeholder(tr("find.placeholder_find"), theme.muted)
        .color(theme.ink)
        .caret(theme.accent, theme.selection)
        .grow(1.0)
        .min_w(160.0)
        .px(8.0)
        .py(5.0)
        .radius(5.0)
        .fill(theme.paper)
        .outline(1.0, 0.0, theme.rule)
        .focus_ring(1.5, 1.0, focus_color(theme))
        .on_edit(move |state: &mut S| edit_mut(state).find.query_edit())
        .on_input_change(move |state: &mut S, _tx| {
            change_mut(state).trigger_find_search();
        })
        .on_input_key(move |state: &mut S, event: &KeyEvent, tx| match event.key {
            Key::Escape => {
                key_mut(state).close_find(Some(tx));
                true
            }
            Key::Enter => {
                if let Some(page) = key_mut(state).step_find(!event.mods.shift, Some(tx)) {
                    key_act(state, PdfAction::JumpedToPage(page), tx);
                }
                true
            }
            _ => false,
        });

    let status = tab.find.status_label();

    row()
        .key(tab.el_key("pdf-find-bar"))
        .w_full()
        .px(10.0)
        .py(6.0)
        .gap(6.0)
        .items_center()
        .fill(theme.raised)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule)
        .child(field)
        .child(
            Button::new("Aa")
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .pressed(tab.find.case_sensitive())
                .help(tr("find.case"))
                .on_press_tx(move |state: &mut S, _tx| {
                    let pdf = case_mut(state);
                    pdf.find.toggle_case_sensitive();
                    pdf.trigger_find_search();
                })
                .build(kit)
                .key(tab.el_key("pdf-find-case")),
        )
        .child(
            text(status)
                .key(tab.el_key("pdf-find-status"))
                .font(theme.detail)
                .color(theme.muted)
                .px(4.0),
        )
        .child(
            Button::new("↑")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .disabled(tab.find.match_count() == 0)
                .help(tr("find.previous"))
                .on_press_tx(move |state: &mut S, tx| {
                    if let Some(page) = prev_mut(state).step_find(false, Some(tx)) {
                        prev_act(state, PdfAction::JumpedToPage(page), tx);
                    }
                })
                .build(kit)
                .key(tab.el_key("pdf-find-prev")),
        )
        .child(
            Button::new("↓")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .disabled(tab.find.match_count() == 0)
                .help(tr("find.next"))
                .on_press_tx(move |state: &mut S, tx| {
                    if let Some(page) = next_mut(state).step_find(true, Some(tx)) {
                        next_act(state, PdfAction::JumpedToPage(page), tx);
                    }
                })
                .build(kit)
                .key(tab.el_key("pdf-find-next")),
        )
        .child(
            Button::new("×")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .help(tr("find.close"))
                .on_press_tx(move |state: &mut S, tx| {
                    close_mut(state).close_find(Some(tx));
                })
                .build(kit)
                .key(tab.el_key("pdf-find-close")),
        )
}

fn notice_bar_view<S: 'static>(
    tab: &PdfTabState,
    message: &str,
    theme: WorkbenchTheme,
    kit: &rune_kit::Kit,
    get_mut: impl for<'a> Fn(&'a mut S) -> &'a mut PdfTabState + Clone + 'static,
) -> El {
    row()
        .key(tab.el_key("pdf-notice"))
        .w_full()
        .px(12.0)
        .py(6.0)
        .gap(8.0)
        .items_center()
        .justify_between()
        .fill(theme.warning.alpha(if theme.dark { 0.16 } else { 0.12 }))
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule)
        .child(
            text(message.to_owned())
                .font(theme.detail)
                .color(theme.ink)
                .truncate(),
        )
        .child(
            Button::new("×")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .help(tr("status.notice_close"))
                .on_press_tx(move |state: &mut S, _tx| {
                    get_mut(state).clear_notice();
                })
                .build(kit)
                .key(tab.el_key("pdf-notice-close")),
        )
}

fn pages_viewport_view<S: 'static>(
    tab: &PdfTabState,
    theme: WorkbenchTheme,
    kit: &rune_kit::Kit,
    get: impl for<'a> Fn(&'a S) -> &'a PdfTabState + Clone + 'static,
    get_mut: impl for<'a> Fn(&'a mut S) -> &'a mut PdfTabState + Clone + 'static,
    on_action: impl Fn(&mut S, PdfAction, &mut Tx) + Clone + 'static,
) -> El {
    let page_count = tab.page_count();
    let est_h = tab
        .layout
        .pages
        .first()
        .map_or(842.0 + PAGE_GAP, |p| p.height.max(1.0) + PAGE_GAP);
    let list_width = content_width(&tab.layout, PAGE_MARGIN).max(tab.viewport.0);
    let doc_gen = tab.doc_generation();
    let layout_ver = tab.layout_version();

    let get_heights = get.clone();
    let get_build = get;
    let build_mut = get_mut.clone();
    let build_action = on_action;
    let visible_mut = get_mut.clone();
    let layout_mut = get_mut.clone();
    let magnify_mut = get_mut.clone();
    let wheel_mut = get_mut;
    let scroll_live = tab.scroll_pos.clone();
    let row_pane_key = tab.pane_key.clone();

    let list = col()
        .key(tab.el_key(PDF_PAGES_KEY))
        .selection_group(true)
        .w(list_width)
        .pt(PAGE_GAP)
        .growth(GrowthSpec::default())
        .virtual_rows(
            page_count,
            est_h,
            move |_state: &S, index: usize| {
                Cow::Owned(page_row_key(row_pane_key.as_deref(), index))
            },
            move |state: &S, index: usize| {
                build_page_row(
                    get_build(state),
                    index,
                    theme,
                    build_mut.clone(),
                    build_action.clone(),
                )
            },
        )
        .virtual_row_heights(move |state: &S, index: usize| get_heights(state).row_height(index))
        .virtual_rows_version(doc_gen)
        .virtual_row_heights_version(layout_ver)
        .virtual_overscan(1.5, 0.75)
        .on_visible_rows(move |state: &mut S, range: Range<usize>| {
            visible_mut(state).on_visible_pages(range)
        });

    col()
        .key(tab.viewport_key())
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .fill(theme.sunken)
        .scroll_xy()
        .scroll_resize_proportion(true)
        .scroll_edge_fade(14.0)
        .on_layout_tx(move |state: &mut S, rect: [f32; 4], tx: &mut Tx| {
            let pdf = layout_mut(state);
            let (pw, ph) = pdf.viewport;
            if (pw - rect[2]).abs() < 0.5 && (ph - rect[3]).abs() < 0.5 {
                tx.live_only();
            } else {
                pdf.set_viewport(rect[2], rect[3]);
            }
        })
        .on_scroll_offset(move |pos: ScrollPos| {
            scroll_live.set([
                pos.offset[0],
                pos.offset[1],
                pos.viewport[0],
                pos.viewport[1],
            ]);
        })
        .on_magnify(move |state: &mut S, event: MagnifyEvent, tx: &mut Tx| {
            magnify_mut(state).pinch_zoom(event.delta, Some(tx));
            true
        })
        .on_wheel(move |state: &mut S, event: WheelEvent, tx: &mut Tx| {
            if (event.mods.primary() || event.mods.ctrl) && event.dy.abs() > 0.0 {
                let pdf = wheel_mut(state);
                let next = PdfZoomMode::wheel_zoom(pdf.resolved_scale(), event.dy);
                pdf.set_zoom(next, Some(tx));
                true
            } else {
                false
            }
        })
        .child(list)
        .scroll_bars_xy(kit)
}

/// Builds Rune's immutable [`rune::PositionedText`] overlay from `pica-pdf`'s
/// extracted page-space characters and lines, normalized to `page_info`'s PDF point
/// view box so zooming scales character hit boxes with zero rebuilds.
#[must_use]
pub(crate) fn build_positioned_text(
    page_text: &PageText,
    page_info: PageInfo,
) -> rune::PositionedText {
    let chars = page_text.chars();
    let lines = page_text.lines();
    let mut content = String::with_capacity(chars.len() + lines.len());
    let mut rects: Vec<[f32; 4]> = Vec::with_capacity(chars.len() + lines.len());
    for (line_idx, line) in lines.iter().enumerate() {
        if line_idx > 0 {
            content.push('\n');
            rects.push([0.0; 4]);
        }
        let start = line.range.start.min(chars.len());
        let end = line.range.end.min(chars.len());
        for tc in &chars[start..end] {
            content.push(tc.ch);
            rects.push([
                tc.rect.x0,
                tc.rect.y0,
                tc.rect.width().max(0.0),
                tc.rect.height().max(0.0),
            ]);
        }
    }
    rune::PositionedText::new(content, rects).view_box(page_info.width, page_info.height)
}

fn build_page_row<S: 'static>(
    tab: &PdfTabState,
    page: usize,
    theme: WorkbenchTheme,
    get_mut: impl for<'a> Fn(&'a mut S) -> &'a mut PdfTabState + Clone + 'static,
    on_action: impl Fn(&mut S, PdfAction, &mut Tx) + Clone + 'static,
) -> El {
    let slot = tab
        .layout
        .pages
        .get(page)
        .copied()
        .unwrap_or(pica_pdf::PageLayout {
            top: 0.0,
            width: 612.0,
            height: 792.0,
        });
    let scale = tab
        .document()
        .and_then(|doc| page_scale(&tab.layout, doc.pages(), page))
        .unwrap_or(1.0)
        .max(0.0001);
    let target_raster_scale = tab
        .document()
        .and_then(|doc| doc.pages().get(page))
        .map_or(scale * tab.device_scale, |info| {
            raster_scale(scale, tab.device_scale, (info.width, info.height))
        });

    let mut page_surface = el()
        .key(tab.el_key(&format!("pdf-page-surface-{page}")))
        .size(slot.width, slot.height)
        .fill(Color::WHITE)
        .shadow(
            2.0,
            10.0,
            Color::BLACK.alpha(if theme.dark { 0.36 } else { 0.14 }),
        );

    if let Some(pixels) = tab.cache.pixels_for(page, target_raster_scale) {
        page_surface = page_surface.child(
            el().key(tab.el_key(&format!("pdf-page-raster-{page}")))
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .pixels_fit(pixels, SurfaceFit::Fit),
        );
    }

    let highlights = tab.highlight_shape(page, theme);
    if !highlights.is_empty() {
        page_surface = page_surface.child(
            canvas(highlights)
                .key(tab.el_key(&format!("pdf-page-highlights-{page}")))
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)),
        );
    }

    let root_key = tab.root_key();
    if let Some(positioned) = tab.positioned_text_for(page) {
        let sel_mut = get_mut.clone();
        page_surface = page_surface.child(
            rune::positioned_text(&positioned)
                .key(tab.el_key(&format!("pdf-page-text-{page}")))
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .selection_color(theme.selection)
                .on_selection_change(move |state: &mut S, _change, tx: &mut Tx| {
                    let _ = sel_mut(state).clear_selection();
                    tx.focus(root_key.clone(), false);
                }),
        );
    } else {
        page_surface = page_surface.on_background_press_tx(move |_state: &mut S, tx: &mut Tx| {
            tx.focus(root_key.clone(), false);
        });
    }

    if let Some(links) = tab.page_links_for(page) {
        for (link_idx, link) in links.iter().enumerate() {
            let x = (link.rect.x0 * scale).clamp(0.0, slot.width);
            let y = (link.rect.y0 * scale).clamp(0.0, slot.height);
            let w = (link.rect.width() * scale)
                .max(4.0)
                .min((slot.width - x).max(1.0));
            let h = (link.rect.height() * scale)
                .max(4.0)
                .min((slot.height - y).max(1.0));
            let target = link.target.clone();
            let link_mut = get_mut.clone();
            let link_act = on_action.clone();
            let tip = match &link.target {
                LinkTarget::Uri(uri) => uri.clone(),
                LinkTarget::Page { page: dest, .. } => format!("Page {}", dest + 1),
            };
            page_surface = page_surface.child(
                el().key(tab.el_key(&format!("pdf-link-{page}-{link_idx}")))
                    .absolute(x, y)
                    .size(w.max(1.0), h.max(1.0))
                    .radius(2.0)
                    .cursor(Cursor::Pointer)
                    .hover_fill(theme.accent.alpha(0.16))
                    .help(tip)
                    .on_press_tx(move |state: &mut S, tx: &mut Tx| {
                        if let Some(action) = link_mut(state).activate_link(&target, Some(tx)) {
                            link_act(state, action, tx);
                        }
                    }),
            );
        }
    }

    col()
        .w_full()
        .h(slot.height + PAGE_GAP)
        .pb(PAGE_GAP)
        .items_center()
        .child(page_surface)
}

enum PlaceholderKind {
    Loading,
    Cancelled,
    Failed(String),
}

fn state_placeholder_view<S: 'static>(
    tab: &PdfTabState,
    theme: WorkbenchTheme,
    kit: &rune_kit::Kit,
    kind: PlaceholderKind,
    get_mut: impl for<'a> Fn(&'a mut S) -> &'a mut PdfTabState + Clone + 'static,
    on_action: impl Fn(&mut S, PdfAction, &mut Tx) + Clone + 'static,
) -> El {
    let mut box_col = col()
        .key(tab.el_key("pdf-placeholder"))
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .center()
        .gap(10.0)
        .px(24.0);

    match kind {
        PlaceholderKind::Loading => {
            box_col = box_col
                .child(Spinner::new().size(22.0).color(theme.accent).build(kit))
                .child(text(tr("pdf.loading")).font(theme.ui).color(theme.muted));
        }
        PlaceholderKind::Cancelled => {
            box_col = box_col
                .child(
                    text(tr("tasks.cancelled"))
                        .font(theme.ui)
                        .color(theme.muted),
                )
                .child(
                    Button::new(tr("tasks.retry"))
                        .variant(ButtonVariant::Neutral)
                        .control_size(ControlSize::Regular)
                        .on_press_tx(move |state: &mut S, tx| {
                            get_mut(state).reload();
                            on_action(state, PdfAction::RetryLoad, tx);
                        })
                        .build(kit)
                        .key(tab.el_key("pdf-retry-load")),
                );
        }
        PlaceholderKind::Failed(error) => {
            let message = i18n_text(
                "pdf.load_failed",
                &[("error".to_owned(), error.clone())],
                &format!("Cannot display PDF: {error}"),
            );
            box_col = box_col
                .child(
                    text(message)
                        .font(theme.ui)
                        .color(theme.error)
                        .wrap_anywhere()
                        .max_w(480.0),
                )
                .child(
                    Button::new(tr("tasks.retry"))
                        .variant(ButtonVariant::Neutral)
                        .control_size(ControlSize::Regular)
                        .on_press_tx(move |state: &mut S, tx| {
                            get_mut(state).reload();
                            on_action(state, PdfAction::RetryLoad, tx);
                        })
                        .build(kit)
                        .key(tab.el_key("pdf-retry-load")),
                );
        }
    }

    box_col
}

fn goto_dialog_overlay<S: 'static>(
    tab: &PdfTabState,
    theme: WorkbenchTheme,
    kit: &rune_kit::Kit,
    get_mut: impl for<'a> Fn(&'a mut S) -> &'a mut PdfTabState + Clone + 'static,
    on_action: impl Fn(&mut S, PdfAction, &mut Tx) + Clone + 'static,
) -> El {
    let count = tab.page_count();
    let label = i18n_text(
        "pdf.goto_label",
        &[("count".to_owned(), count.to_string())],
        &format!("Page (1–{count})"),
    );

    let edit_mut = get_mut.clone();
    let change_mut = get_mut.clone();
    let submit_mut = get_mut.clone();
    let submit_act = on_action.clone();
    let key_mut = get_mut.clone();
    let cancel_mut = get_mut.clone();
    let confirm_mut = get_mut.clone();
    let confirm_act = on_action;
    let scrim_mut = get_mut;

    let input = text_input(&tab.goto.input, theme.ui)
        .key(tab.goto_input_key())
        .single_line()
        .input_mode(InputMode::Numeric)
        .autofocus()
        .select_all_on_focus(true)
        .color(theme.ink)
        .caret(theme.accent, theme.selection)
        .w_full()
        .px(10.0)
        .py(8.0)
        .radius(6.0)
        .fill(theme.paper)
        .border(1.0, focus_color(theme))
        .on_edit(move |state: &mut S| edit_mut(state).goto.input_edit())
        .on_input_change(move |state: &mut S, _tx| {
            change_mut(state).goto.clear_error();
        })
        .on_submit(move |state: &mut S, tx| {
            if let Some(page) = submit_mut(state).confirm_goto(Some(tx)) {
                submit_act(state, PdfAction::JumpedToPage(page), tx);
            }
        })
        .on_input_key(move |state: &mut S, event: &KeyEvent, tx| match event.key {
            Key::Escape => {
                key_mut(state).close_goto(Some(tx));
                true
            }
            _ => false,
        });

    let mut card_content = col()
        .key(tab.el_key("pdf-goto-card"))
        .w(320.0)
        .px(16.0)
        .py(14.0)
        .gap(10.0)
        .transition(
            Transition::scale(0.97)
                .combined(Transition::opacity())
                .springs(SpringPair::new(Spring::SNAPPY, Spring::SMOOTH)),
        )
        .child(text(tr("pdf.goto_title")).font(theme.ui).color(theme.ink))
        .child(text(label).font(theme.detail).color(theme.muted))
        .child(input);

    if let Some(err) = tab.goto.error() {
        card_content = card_content.child(
            text(err.to_owned())
                .key(tab.el_key("pdf-goto-error"))
                .font(theme.detail)
                .color(theme.error),
        );
    }

    card_content = card_content.child(
        row()
            .w_full()
            .justify_end()
            .gap(8.0)
            .child(
                Button::new(tr("files.cancel"))
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Regular)
                    .on_press_tx(move |state: &mut S, tx| {
                        cancel_mut(state).close_goto(Some(tx));
                    })
                    .build(kit)
                    .key(tab.el_key("pdf-goto-cancel")),
            )
            .child(
                Button::new(tr("pdf.goto_confirm"))
                    .variant(ButtonVariant::Submit)
                    .control_size(ControlSize::Regular)
                    .on_press_tx(move |state: &mut S, tx| {
                        if let Some(page) = confirm_mut(state).confirm_goto(Some(tx)) {
                            confirm_act(state, PdfAction::JumpedToPage(page), tx);
                        }
                    })
                    .build(kit)
                    .key(tab.el_key("pdf-goto-confirm")),
            ),
    );

    let card = frosted_surface(card_content, theme, 10.0).hit();

    col()
        .key(tab.el_key("pdf-goto-overlay"))
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .items_center()
        .pt(84.0)
        .child(
            el().key(tab.el_key("pdf-goto-scrim"))
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .fill(Color::BLACK.alpha(if theme.dark { 0.36 } else { 0.16 }))
                .on_background_press_tx(move |state: &mut S, tx| {
                    scrim_mut(state).close_goto(Some(tx));
                }),
        )
        .child(card)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
pub(crate) mod tests {
    use super::*;
    use pica_workspace::WorkspaceSession;
    use rune::{Cx, Env, Mods, Runtime};
    use tempfile::TempDir;

    const TEST_RESOURCES: &str = "<< /Font << /F1 << /Type /Font /Subtype /Type1 \
         /BaseFont /Helvetica /Encoding /WinAnsiEncoding >> /F2 5 0 R >> >>";

    const TEST_TO_UNICODE: &str = "/CIDInit /ProcSet findresource begin 12 dict begin begincmap \
        /CMapName /Adobe-Identity-UCS def /CMapType 2 def \
        1 begincodespacerange <0000> <FFFF> endcodespacerange \
        2 beginbfchar <0001> <4F60> <0002> <597D> endbfchar \
        endcmap CMapName currentdict /CMap defineresource pop end end";

    /// Minimal valid multi-page PDF fixture with Helvetica text, CJK ToUnicode font,
    /// internal GoTo link, and external URI links (no external files required).
    pub(crate) fn build_fixture_pdf(pages: &[(&str, &str)]) -> Vec<u8> {
        let kids = (0..pages.len())
            .map(|i| format!("{} 0 R", 7 + i * 2))
            .collect::<Vec<_>>()
            .join(" ");
        let mut objects = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
            format!("<< /Type /Pages /Kids [{kids}] /Count {} >>", pages.len()),
            format!(
                "<< /Length {} >>\nstream\n{TEST_TO_UNICODE}\nendstream",
                TEST_TO_UNICODE.len()
            ),
            "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /Arial \
             /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /DW 1000 >>"
                .to_owned(),
            "<< /Type /Font /Subtype /Type0 /BaseFont /Arial /Encoding /Identity-H \
             /DescendantFonts [4 0 R] /ToUnicode 3 0 R >>"
                .to_owned(),
            "<< >>".to_owned(),
        ];
        for (idx, (content, annots)) in pages.iter().enumerate() {
            let content_id = 8 + idx * 2;
            let annot_entry = if annots.is_empty() {
                String::new()
            } else {
                format!(" /Annots [{annots}]")
            };
            objects.push(format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] \
                 /Resources {TEST_RESOURCES} /Contents {content_id} 0 R{annot_entry} >>"
            ));
            objects.push(format!(
                "<< /Length {} >>\nstream\n{content}\nendstream",
                content.len()
            ));
        }

        let mut bytes = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (index, object) in objects.iter().enumerate() {
            offsets.push(bytes.len());
            bytes.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
        }
        let xref = bytes.len();
        bytes.extend_from_slice(
            format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
        );
        for offset in offsets {
            bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        bytes.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                objects.len() + 1
            )
            .as_bytes(),
        );
        bytes
    }

    fn workspace_pdf_fixture(pages: &[(&str, &str)]) -> (TempDir, PathBuf, WorkspacePath, Vec<u8>) {
        let dir = TempDir::new().expect("temp dir");
        let bytes = build_fixture_pdf(pages);
        let file_path = dir.path().join("guide.pdf");
        std::fs::write(&file_path, &bytes).expect("write pdf");
        let session =
            WorkspaceSession::open(dir.path(), pica_workspace::WorkspaceConfig::default())
                .expect("open workspace");
        let ws_path = session.resolve("guide.pdf").expect("resolve pdf");
        (dir, session.root().to_path_buf(), ws_path, bytes)
    }

    fn wait_until(mut predicate: impl FnMut() -> bool) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !predicate() {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for background PDF task"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn zoom_mode_math_clamps_steps_pinches_and_formats_labels() {
        assert_eq!(PdfZoomMode::clamp_scale(0.01), MIN_ZOOM);
        assert_eq!(PdfZoomMode::clamp_scale(99.0), MAX_ZOOM);
        assert_eq!(PdfZoomMode::clamp_scale(f32::NAN), 1.0);
        assert_eq!(PdfZoomMode::clamp_scale(f32::INFINITY), 1.0);

        let page = (200.0, 400.0);
        assert!((PdfZoomMode::FitWidth.scale((232.0, 100.0), 16.0, page) - 1.0).abs() < 1e-5);
        assert!((PdfZoomMode::FitPage.scale((1000.0, 432.0), 16.0, page) - 1.0).abs() < 1e-5);
        assert!((PdfZoomMode::FitPage.scale((232.0, 2000.0), 16.0, page) - 1.0).abs() < 1e-5);

        assert_eq!(
            PdfZoomMode::zoom_in(MAX_ZOOM),
            PdfZoomMode::Custom(MAX_ZOOM)
        );
        assert_eq!(
            PdfZoomMode::zoom_out(MIN_ZOOM),
            PdfZoomMode::Custom(MIN_ZOOM)
        );
        assert_eq!(PdfZoomMode::zoom_in(1.0), PdfZoomMode::Custom(1.25));
        assert_eq!(PdfZoomMode::zoom_out(1.25), PdfZoomMode::Custom(1.0));
        assert_eq!(PdfZoomMode::pinch_scale(1.0, 0.2), PdfZoomMode::Custom(1.2));
        assert_eq!(
            PdfZoomMode::pinch_scale(1.0, -5.0),
            PdfZoomMode::Custom(MIN_ZOOM)
        );
        assert_eq!(PdfZoomMode::reset(), PdfZoomMode::FitWidth);
        assert_eq!(PdfZoomMode::fit_page(), PdfZoomMode::FitPage);
        assert_eq!(PdfZoomMode::FitWidth.toggle_fit(), PdfZoomMode::FitPage);
        assert_eq!(PdfZoomMode::FitPage.toggle_fit(), PdfZoomMode::FitWidth);
        assert_eq!(PdfZoomMode::Custom(1.5).toggle_fit(), PdfZoomMode::FitWidth);
        assert_eq!(PdfZoomMode::Custom(1.5).percent(1.0), 150);
        assert!(PdfZoomMode::Custom(1.5).percent_label(1.0).contains("150"));
    }

    #[test]
    fn goto_state_validates_one_based_bounds_and_rejects_non_ascii_inputs() {
        assert_eq!(PdfGoToState::parse_page("1", 10), Some(1));
        assert_eq!(PdfGoToState::parse_page(" 10 ", 10), Some(10));
        assert_eq!(PdfGoToState::parse_page("0", 10), None);
        assert_eq!(PdfGoToState::parse_page("11", 10), None);
        assert_eq!(PdfGoToState::parse_page("-2", 10), None);
        assert_eq!(PdfGoToState::parse_page("", 10), None);
        assert_eq!(PdfGoToState::parse_page("第2页", 10), None);
        assert_eq!(PdfGoToState::parse_page("2️⃣", 10), None);
        assert_eq!(PdfGoToState::parse_page("1", 0), None);

        let mut goto = PdfGoToState::new();
        goto.open(3);
        assert!(goto.is_open());
        assert_eq!(goto.input_text(), "3");
        assert_eq!(goto.validate(5), Some(3));
        assert!(goto.error().is_none());

        goto.set_input("99");
        assert_eq!(goto.validate(5), None);
        assert!(goto.error().is_some());
        goto.close();
        assert!(!goto.is_open());
        assert!(goto.error().is_none());
    }

    #[test]
    fn raster_cache_enforces_byte_budget_pins_and_generation_fencing() {
        let img_cache = ImageCache::new(Arc::new(|| {}));
        let tiny_img = || img_cache.rgba(1, 1, vec![255, 255, 255, 255]);

        let mut cache = PdfPageCache::with_budget(100);
        cache.reset_document(1);

        let k0 = RasterKey::new(1, 0, 0, 1.0);
        let k1 = RasterKey::new(1, 0, 1, 1.0);
        let k2 = RasterKey::new(1, 0, 2, 1.0);
        assert!(cache.finish(k0, Ok((tiny_img(), 60))));
        assert!(cache.finish(k1, Ok((tiny_img(), 60))));
        // Exceeded 100-byte budget -> oldest unpinned entry (k0) was evicted.
        assert_eq!(cache.entry_count(), 1);
        assert_eq!(cache.total_bytes(), 60);
        assert!(!cache.has_exact(0, 1.0));
        assert!(cache.has_exact(1, 1.0));

        // Pinned entry survives even when over budget.
        cache.pin([k1]);
        assert!(cache.finish(k2, Ok((tiny_img(), 60))));
        assert!(cache.has_exact(1, 1.0));
        assert!(!cache.has_exact(2, 1.0));

        // Zoom generation fence rejects stale zoom completions while keeping same-doc fallback.
        cache.invalidate_zoom();
        assert_eq!(cache.zoom_generation(), 1);
        assert!(
            cache.pixels_for(1, 2.0).is_some(),
            "same-doc fallback stays"
        );
        let stale_zoom = RasterKey::new(1, 0, 3, 1.0);
        assert!(!cache.finish(stale_zoom, Ok((tiny_img(), 20))));
        assert!(!cache.has_exact(3, 1.0));

        // Document generation fence rejects stale doc completions and clears all entries.
        cache.reset_document(2);
        assert_eq!(cache.entry_count(), 0);
        assert_eq!(cache.total_bytes(), 0);
        let stale_doc = RasterKey::new(1, 0, 0, 1.0);
        assert!(!cache.finish(stale_doc, Ok((tiny_img(), 20))));
        assert_eq!(cache.entry_count(), 0);
    }

    #[test]
    fn find_state_cycles_forward_backward_and_supports_case_and_cjk() {
        let bytes = build_fixture_pdf(&[
            ("BT /F1 12 Tf 20 170 Td (Alpha alpha ALPHA) Tj ET", ""),
            ("BT /F2 14 Tf 20 150 Td <00010002> Tj ET", ""),
            ("BT /F1 12 Tf 20 170 Td (alpha end) Tj ET", ""),
        ]);
        let doc = Arc::new(pica_pdf::parse(Arc::new(bytes)).expect("parse pdf"));

        let mut find = PdfFindState::with_debounce(Duration::ZERO);
        find.open();
        find.set_query("alpha");
        find.search_sync(&doc, 0);
        assert_eq!(find.match_count(), 4);
        assert_eq!(find.active_ordinal(), Some(1));
        assert_eq!(find.active_match().map(|(p, _)| p), Some(0));

        // Cycle forward across pages and wrap around.
        assert_eq!(find.next_match().map(|(p, _)| p), Some(0));
        assert_eq!(find.next_match().map(|(p, _)| p), Some(0));
        assert_eq!(find.next_match().map(|(p, _)| p), Some(2));
        assert_eq!(find.next_match().map(|(p, _)| p), Some(0));
        // Cycle backward wraps to last match on page 2.
        assert_eq!(find.prev_match().map(|(p, _)| p), Some(2));

        // Case-sensitive search narrows matches.
        find.toggle_case_sensitive();
        assert!(find.case_sensitive());
        find.set_query("Alpha");
        find.search_sync(&doc, 0);
        assert_eq!(find.match_count(), 1);
        assert_eq!(find.active_ordinal(), Some(1));

        // CJK search through ToUnicode map.
        find.toggle_case_sensitive();
        find.set_query("你好");
        find.search_sync(&doc, 0);
        assert_eq!(find.match_count(), 1);
        assert_eq!(find.active_match().map(|(p, _)| p), Some(1));

        // Async Latest worker completes cleanly.
        find.set_query("alpha");
        find.start_search(Arc::clone(&doc), 2);
        wait_until(|| find.poll().0);
        assert!(!find.is_searching());
        assert_eq!(find.match_count(), 4);
        assert_eq!(find.active_match().map(|(p, _)| p), Some(2));
    }

    #[test]
    fn pdf_link_routing_screens_external_uris_and_resolves_internal_pages() {
        assert_eq!(
            route_pdf_link(&LinkTarget::Uri("https://example.com/docs".to_owned())),
            PdfLinkRoute::External("https://example.com/docs".to_owned())
        );
        assert!(matches!(
            route_pdf_link(&LinkTarget::Uri("javascript:alert(1)".to_owned())),
            PdfLinkRoute::Refused { .. }
        ));
        assert!(matches!(
            route_pdf_link(&LinkTarget::Uri("file:///etc/passwd".to_owned())),
            PdfLinkRoute::Refused { .. }
        ));
        assert_eq!(
            route_pdf_link(&LinkTarget::Page {
                page: 2,
                y: Some(42.0),
            }),
            PdfLinkRoute::Internal {
                page: 3,
                y: Some(42.0),
            }
        );
    }

    #[test]
    fn async_load_layout_page_jump_selection_reload_and_visibility_eviction() {
        let link_annot = "<< /Type /Annot /Subtype /Link /Rect [10 10 100 50] /Dest [9 0 R /Fit] >> \
                          << /Type /Annot /Subtype /Link /Rect [110 10 200 50] /A << /S /URI /URI (https://example.org) >> >> \
                          << /Type /Annot /Subtype /Link /Rect [210 10 290 50] /A << /S /URI /URI (javascript:alert\\(1\\)) >> >>";
        let (_dir, root, ws_path, _) = workspace_pdf_fixture(&[
            (
                "BT /F1 12 Tf 20 170 Td (First page Hello) Tj ET",
                link_annot,
            ),
            ("BT /F1 12 Tf 20 170 Td (Second page World) Tj ET", ""),
            ("BT /F1 12 Tf 20 170 Td (Third page End) Tj ET", ""),
        ]);

        let mut tab = PdfTabState::new(root.clone(), ws_path);
        wait_until(|| {
            tab.poll();
            matches!(tab.load_state(), PdfLoadState::Ready(_))
        });

        assert_eq!(tab.page_count(), 3);
        assert_eq!(tab.current_page(), 1);
        assert_eq!(tab.layout().pages.len(), 3);

        // Page jump clamps to bounds and ignores page 0.
        assert_eq!(tab.jump_to_page(0), None);
        assert_eq!(tab.jump_to_page(2), Some(2));
        assert_eq!(tab.current_page(), 2);
        assert_eq!(tab.jump_to_page(99), Some(3));
        assert_eq!(tab.current_page(), 3);

        // Select all & copy via keyboard shortcuts.
        let mut tx = Tx::default();
        let mod_a = KeyEvent {
            key: Key::Command('a'),
            mods: Mods {
                cmd: true,
                ..Mods::default()
            },
        };
        assert_eq!(tab.handle_key(&mod_a, &mut tx), PdfKeyResult::Handled);
        let mod_c = KeyEvent {
            key: Key::Command('c'),
            mods: Mods {
                cmd: true,
                ..Mods::default()
            },
        };
        assert_eq!(
            tab.handle_key(&mod_c, &mut tx),
            PdfKeyResult::Action(PdfAction::CopyText("Third page End".to_owned()))
        );

        // Verify real link annotations parsed from page 0 of the fixture PDF.
        let parsed_links = tab
            .document()
            .expect("ready document")
            .page_links(0)
            .expect("page links");
        assert_eq!(parsed_links.len(), 3);
        assert!(matches!(
            parsed_links[0].target,
            LinkTarget::Page { page: 1, .. }
        ));

        // Link activation: internal jump, safe external URL, refused unsafe URL.
        assert_eq!(
            tab.activate_link(&parsed_links[0].target, Some(&mut tx)),
            Some(PdfAction::JumpedToPage(2))
        );
        assert_eq!(tab.current_page(), 2);
        assert_eq!(
            tab.activate_link(&parsed_links[1].target, Some(&mut tx)),
            Some(PdfAction::OpenExternalUrl("https://example.org".to_owned()))
        );
        assert_eq!(
            tab.activate_link(&parsed_links[2].target, Some(&mut tx)),
            None
        );
        assert!(tab.notice().is_some());

        // Word and drag selection on extracted page text.
        let p0_text = tab
            .document()
            .expect("ready document")
            .page_text(0)
            .expect("page 0 text");
        let first_char = p0_text.chars()[0].rect;
        let last_char = p0_text.chars()[4].rect;
        tab.begin_selection_on_page(
            0,
            (
                (first_char.x0 + first_char.x1) * 0.5,
                (first_char.y0 + first_char.y1) * 0.5,
            ),
            2,
        );
        assert_eq!(tab.selected_text().as_deref(), Some("First"));
        tab.begin_selection_on_page(0, (first_char.x0, (first_char.y0 + first_char.y1) * 0.5), 1);
        tab.extend_selection_on_page(0, (last_char.x1, (last_char.y0 + last_char.y1) * 0.5));
        tab.end_selection(false);
        assert_eq!(tab.selected_text().as_deref(), Some("First"));

        // Keyboard shortcuts for zoom, page nav, find, and escape.
        let mod_plus = KeyEvent {
            key: Key::Command('='),
            mods: Mods {
                cmd: true,
                ..Mods::default()
            },
        };
        assert_eq!(tab.handle_key(&mod_plus, &mut tx), PdfKeyResult::Handled);
        assert!(matches!(tab.zoom(), PdfZoomMode::Custom(_)));
        let mod_zero = KeyEvent {
            key: Key::Command('0'),
            mods: Mods {
                cmd: true,
                ..Mods::default()
            },
        };
        assert_eq!(tab.handle_key(&mod_zero, &mut tx), PdfKeyResult::Handled);
        assert_eq!(tab.zoom(), PdfZoomMode::FitWidth);
        let mod_nine = KeyEvent {
            key: Key::Command('9'),
            mods: Mods {
                cmd: true,
                ..Mods::default()
            },
        };
        assert_eq!(tab.handle_key(&mod_nine, &mut tx), PdfKeyResult::Handled);
        assert_eq!(tab.zoom(), PdfZoomMode::FitPage);
        let home = KeyEvent {
            key: Key::Home,
            mods: Mods::default(),
        };
        assert_eq!(tab.handle_key(&home, &mut tx), PdfKeyResult::Handled);
        assert_eq!(tab.current_page(), 1);
        let end = KeyEvent {
            key: Key::End,
            mods: Mods::default(),
        };
        assert_eq!(tab.handle_key(&end, &mut tx), PdfKeyResult::Handled);
        assert_eq!(tab.current_page(), 3);

        // Wait for at least one raster to land, then verify hiding evicts rasters.
        tab.schedule_visible_work();
        wait_until(|| {
            tab.poll();
            tab.cache().entry_count() > 0
        });
        assert!(tab.cache().total_bytes() > 0);
        tab.set_visible(false);
        assert_eq!(tab.cache().entry_count(), 0);
        assert_eq!(tab.cache().total_bytes(), 0);
        tab.set_visible(true);

        // Disk reload detection via FileVersion.
        let abs = root.join("guide.pdf");
        assert!(!tab.reload_if_changed(&abs));
        let updated =
            build_fixture_pdf(&[("BT /F1 12 Tf 20 170 Td (Updated single page) Tj ET", "")]);
        std::fs::write(&abs, updated).expect("overwrite pdf");
        assert!(tab.reload_if_changed(&abs));
        wait_until(|| {
            tab.poll();
            tab.page_count() == 1
        });
        assert_eq!(tab.page_count(), 1);
    }

    #[test]
    fn headless_rune_runtime_mounts_virtualized_pdf_view_and_dialogs() {
        struct Harness {
            tab: PdfTabState,
            actions: Vec<PdfAction>,
        }

        let (_dir, root, ws_path, bytes) = workspace_pdf_fixture(&[
            ("BT /F1 12 Tf 20 170 Td (Page One) Tj ET", ""),
            ("BT /F1 12 Tf 20 170 Td (Page Two) Tj ET", ""),
        ]);
        let doc = Arc::new(pica_pdf::parse(Arc::new(bytes)).expect("parse pdf"));
        let tab = PdfTabState::from_document(root, ws_path, doc);

        fn harness_view(state: &Harness, _cx: &mut Cx<Harness>) -> El {
            let theme = WorkbenchTheme::new(false);
            view(
                &state.tab,
                theme,
                |s: &Harness| &s.tab,
                |s: &mut Harness| &mut s.tab,
                |s: &mut Harness, action, _tx| s.actions.push(action),
            )
        }

        let mut rt = Runtime::new(
            Harness {
                tab,
                actions: Vec::new(),
            },
            harness_view,
            (800.0, 600.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);

        let keys: Vec<String> = rt.elements().into_iter().filter_map(|e| e.key).collect();
        assert!(keys.iter().any(|k| k == PDF_ROOT_KEY));
        assert!(keys.iter().any(|k| k == PDF_VIEWPORT_KEY));
        assert!(keys.iter().any(|k| k == "pdf-toolbar"));
        assert!(keys.iter().any(|k| k == "pdf-page-0"));

        // Open Find bar and Go-to-Page dialog via Runtime::update and confirm they render.
        rt.update(|s, tx| {
            s.tab.open_find(Some(tx));
            s.tab.open_goto(Some(tx));
        });
        rt.frame(1.0 / 60.0);
        let keys_after: Vec<String> = rt.elements().into_iter().filter_map(|e| e.key).collect();
        assert!(keys_after.iter().any(|k| k == "pdf-find-bar"));
        assert!(keys_after.iter().any(|k| k == "pdf-goto-overlay"));

        // Escape dismisses Go-to-Page first, then Find bar.
        rt.update(|s, tx| {
            let esc = KeyEvent {
                key: Key::Escape,
                mods: Mods::default(),
            };
            assert_eq!(s.tab.handle_key(&esc, tx), PdfKeyResult::Handled);
            assert!(!s.tab.goto().is_open());
            assert!(s.tab.find().is_open());
            assert_eq!(s.tab.handle_key(&esc, tx), PdfKeyResult::Handled);
            assert!(!s.tab.find().is_open());
        });
        rt.frame(1.0 / 60.0);
        rt.settle_all();
        rt.frame(1.0 / 60.0);
        let keys_closed: Vec<String> = rt
            .elements()
            .into_iter()
            .filter(|e| !e.exiting)
            .filter_map(|e| e.key)
            .collect();
        assert!(!keys_closed.iter().any(|k| k == "pdf-goto-overlay"));
        assert!(!keys_closed.iter().any(|k| k == "pdf-find-bar"));

        // Verify Cancelled placeholder renders Retry button cleanly.
        rt.update(|s, _tx| {
            s.tab.load_state = PdfLoadState::Cancelled;
        });
        rt.frame(1.0 / 60.0);
        let keys_cancelled: Vec<String> = rt.elements().into_iter().filter_map(|e| e.key).collect();
        assert!(keys_cancelled.iter().any(|k| k == "pdf-retry-load"));
    }

    #[test]
    fn positioned_text_layer_mounts_over_pdf_page_and_preserves_geometry() {
        struct Harness {
            tab: PdfTabState,
            actions: Vec<PdfAction>,
        }

        let (_dir, root, ws_path, bytes) = workspace_pdf_fixture(&[(
            "BT /F1 12 Tf 20 170 Td (Hello Rune PDF) Tj 0 -18 Td (Second Line) Tj ET",
            "",
        )]);
        let doc = Arc::new(pica_pdf::parse(Arc::new(bytes)).expect("parse pdf"));
        let page0 = doc.page_text(0).expect("page 0 text");
        let info0 = doc.pages()[0];

        let pt = build_positioned_text(&page0, info0);
        assert!(pt.text().contains("Hello Rune PDF"));
        assert_eq!(pt.char_count(), pt.text().chars().count());
        assert!(pt.bounds()[2] > 0.0 && pt.bounds()[3] > 0.0);

        let mut tab = PdfTabState::from_document(root, ws_path, Arc::clone(&doc));
        tab.set_viewport(800.0, 600.0);
        assert!(tab.positioned_text_for(0).is_some());

        fn harness_view(state: &Harness, _cx: &mut rune::Cx<Harness>) -> El {
            view(
                &state.tab,
                WorkbenchTheme::new(false),
                |s: &Harness| &s.tab,
                |s: &mut Harness| &mut s.tab,
                |s: &mut Harness, action, _| s.actions.push(action),
            )
        }

        let mut rt = Runtime::new(
            Harness {
                tab,
                actions: Vec::new(),
            },
            harness_view,
            (800.0, 600.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let keys: Vec<String> = rt.elements().into_iter().filter_map(|e| e.key).collect();
        assert!(
            keys.iter().any(|k| k == "pdf-page-text-0"),
            "PDF page 0 must mount rune::positioned_text layer: {keys:?}"
        );
    }

    #[test]
    fn hidden_pdf_in_flight_raster_completions_never_refill_cache_or_budget() {
        let (_dir, root, ws_path, bytes) = workspace_pdf_fixture(&[
            ("BT /F1 12 Tf 20 170 Td (Page One Content) Tj ET", ""),
            ("BT /F1 12 Tf 20 170 Td (Page Two Content) Tj ET", ""),
            ("BT /F1 12 Tf 20 170 Td (Page Three Content) Tj ET", ""),
            ("BT /F1 12 Tf 20 170 Td (Page Four Content) Tj ET", ""),
        ]);
        let doc = Arc::new(pica_pdf::parse(Arc::new(bytes)).expect("parse pdf"));
        let budget = RichIslandMemoryBudget::new(64 * 1024 * 1024);
        let mut tab = PdfTabState::from_document(root, ws_path, Arc::clone(&doc));
        tab.attach_memory_budget(&budget);
        tab.set_viewport(800.0, 2000.0);

        // 1. Trigger concurrent in-flight page rasters, then hide BEFORE workers finish.
        tab.on_visible_pages(0..4);
        let stale_evict_gen = tab.cache.evict_generation();
        let stale_doc_gen = tab.cache.doc_generation();
        let stale_zoom_gen = tab.cache.zoom_generation();
        assert!(tab.cache.in_flight_count() > 0);

        tab.set_visible(false);
        assert_eq!(tab.cache.entry_count(), 0);
        assert_eq!(tab.cache.total_bytes(), 0);
        assert_eq!(budget.snapshot().pdf_bytes, 0);

        // Directly deliver both stale Ok and stale Err completions matching doc/zoom generation
        // but carrying the pre-hide eviction fence: neither may enter the cache.
        let image_cache = ImageCache::new(Arc::new(|| {}));
        let rgba: Arc<[u8]> = Arc::from([255_u8, 255, 255, 255]);
        let tiny = image_cache.rgba(1, 1, rgba);
        let stale_ok = RasterKey::new(stale_doc_gen, stale_zoom_gen, 0, 1.0);
        let stale_err = RasterKey::new(stale_doc_gen, stale_zoom_gen, 1, 1.0);
        assert!(
            !tab.cache
                .finish_for_generation(stale_ok, stale_evict_gen, Ok((tiny, 4096)))
        );
        assert!(!tab.cache.finish_for_generation(
            stale_err,
            stale_evict_gen,
            Err("worker failed".to_owned())
        ));

        // Drain real background workers while hidden and verify raster cache + budget stay strictly zero.
        let drain_until = std::time::Instant::now() + Duration::from_millis(250);
        while std::time::Instant::now() < drain_until {
            assert!(
                !tab.cache.poll(),
                "hidden PDF raster cache must not accept stale in-flight completions"
            );
            let _ = tab.poll();
            assert_eq!(tab.cache.entry_count(), 0);
            assert_eq!(tab.cache.total_bytes(), 0);
            assert_eq!(budget.snapshot().pdf_bytes, 0);
            std::thread::sleep(Duration::from_millis(5));
        }

        // 2. Zoom change + hide: workers from new zoom batch must also never refill cache.
        tab.set_visible(true);
        tab.zoom_in(None);
        tab.set_visible(false);
        let drain_zoom = std::time::Instant::now() + Duration::from_millis(150);
        while std::time::Instant::now() < drain_zoom {
            let _ = tab.poll();
            assert_eq!(tab.cache.entry_count(), 0);
            assert_eq!(tab.cache.total_bytes(), 0);
            assert_eq!(budget.snapshot().pdf_bytes, 0);
            std::thread::sleep(Duration::from_millis(5));
        }

        // 3. Reload + hide: old generation and reload while hidden must not refill raster cache.
        tab.set_visible(true);
        tab.reload();
        tab.set_visible(false);
        wait_until(|| {
            let _ = tab.poll();
            matches!(tab.load_state(), PdfLoadState::Ready(_))
        });
        assert_eq!(tab.cache.entry_count(), 0);
        assert_eq!(tab.cache.total_bytes(), 0);
        assert_eq!(budget.snapshot().pdf_bytes, 0);

        // 4. Making visible again reschedules cleanly at the new generation and populates cache.
        tab.set_visible(true);
        tab.on_visible_pages(0..2);
        wait_until(|| {
            tab.poll();
            tab.cache.entry_count() > 0
        });
        assert!(tab.cache.total_bytes() > 0);
        assert_eq!(budget.snapshot().pdf_bytes, tab.cache.total_bytes());
    }
}
