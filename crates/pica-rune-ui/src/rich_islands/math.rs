//! Asynchronous LaTeX math typesetting via RaTeX + native Rune SVG rasterization.
//!
//! Formulas are extracted strictly from `pica-editor` CST runs (never by re-parsing
//! Markdown `$` characters), laid out off the UI thread with `ratex-parser` +
//! `ratex-layout` + `ratex-svg` inside `std::panic::catch_unwind`, and rasterized
//! natively through [`rune::ImageCache::svg`].

use std::collections::HashMap;
use std::fmt;
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use pica_buffer::{BufferOffset, TextSource};
use pica_editor::{Run, RunStyle};
use pica_workbench::render_queue::{RenderCache, RenderQueue, Slot};
use ratex_layout::{LayoutOptions, layout, to_display_list, validate_layout};
use ratex_svg::{SvgOptions, render_to_svg};
use ratex_types::color::Color as RatexColor;
use ratex_types::math_style::MathStyle;
use rune::color::srgb_encode;
use rune::{Color, El, Image, ImageCache, Pixels, Waker, col, el, row, task, text};
use rune_kit::{Badge, BadgeVariant};

use crate::theme::WorkbenchTheme;

/// Maximum accepted LaTeX source length in UTF-8 bytes.
pub(crate) const MAX_SOURCE_BYTES: usize = 16 * 1024;

/// Maximum rasterized side in device pixels (matches Rune's SVG ceiling).
const MAX_SIDE_PX: f32 = 4096.0;

/// Maximum rasterized area in device pixels (32 MiB of RGBA).
const MAX_PIXELS: f64 = 8.0 * 1024.0 * 1024.0;

/// Maximum number of finished math rasters retained per store.
const CACHE_CAPACITY: usize = 256;

/// Maximum decoded RGBA bytes retained across all cached math formulas.
const MAX_CACHE_BYTES: usize = 32 * 1024 * 1024;

/// Relative scale factor applied to display (`$$ ... $$`) math over body text.
const BLOCK_MATH_SCALE: f32 = 1.15;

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
    /// Rune's SVG rasterizer rejected the generated SVG.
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
            if source.slice(run.range.clone()).contains('\n') {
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
            display: BufferOffset::range_len(&first.range) >= 2,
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

/// Pure SVG + logical metrics generated off-thread by RaTeX before Rune rasterization.
#[derive(Clone, Debug, PartialEq)]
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

fn render_math_svg_unguarded(
    source: &str,
    display: bool,
    font_size: f32,
    color: [u8; 4],
    scale: f32,
) -> Result<RenderedMathSvg, MathError> {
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
    let list = to_display_list(&boxed);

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
    /// Decoded RGBA pixels managed by Rune's `ImageCache`.
    pub pixels: Pixels,
    /// Logical width in points.
    pub width: f32,
    /// Logical height in points.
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

struct RasterizingEntry {
    svg: RenderedMathSvg,
    image: Image,
}

struct LandedSvg {
    key: MathKey,
    generation: u64,
    outcome: Result<RenderedMathSvg, MathError>,
}

struct MathInner {
    cache: RenderCache<MathKey, Arc<MathRaster>>,
    queue: RenderQueue<MathKey>,
    rasterizing: HashMap<MathKey, RasterizingEntry>,
    landed: Vec<LandedSvg>,
    deferred_failed: Vec<(MathKey, Arc<str>)>,
    epoch: u64,
}

struct MathShared {
    inner: Mutex<MathInner>,
    image_cache: ImageCache,
    waker: Arc<Mutex<Option<Waker>>>,
    ready_epoch: AtomicU64,
}

/// Asynchronous, bounded, theme-epoch-aware cache of RaTeX formulas rasterized
/// through [`rune::ImageCache::svg`].
///
/// Cheap to clone; all clones share one queue, one `ImageCache`, and one lazy
/// `Option<Waker>` installed once `AppSpec::setup` runs.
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
    /// Creates an empty math store before any Rune waker is installed.
    #[must_use]
    pub(crate) fn new() -> Self {
        let waker_slot: Arc<Mutex<Option<Waker>>> = Arc::new(Mutex::new(None));
        let proxy: Waker = {
            let slot = Arc::clone(&waker_slot);
            Arc::new(move || {
                let wake = lock(&slot).clone();
                if let Some(wake) = wake {
                    wake();
                }
            })
        };
        Self {
            shared: Arc::new(MathShared {
                inner: Mutex::new(MathInner {
                    cache: RenderCache::with_cost_limit(CACHE_CAPACITY, MAX_CACHE_BYTES),
                    queue: RenderQueue::new(),
                    rasterizing: HashMap::new(),
                    landed: Vec::new(),
                    deferred_failed: Vec::new(),
                    epoch: 0,
                }),
                image_cache: ImageCache::new(proxy),
                waker: waker_slot,
                ready_epoch: AtomicU64::new(0),
            }),
        }
    }

    /// Monotonic counter incremented whenever any formula transitions to Ready/Failed or resets.
    #[must_use]
    pub(crate) fn ready_epoch(&self) -> u64 {
        self.shared.ready_epoch.load(Ordering::Acquire)
    }

    /// Installs or replaces the Rune waker provided by `AppSpec::setup`.
    pub(crate) fn install_waker(&self, waker: Waker) {
        *lock(&self.shared.waker) = Some(waker);
    }

    /// Synchronizes the theme/typography epoch, abandoning stale waiting and in-flight work.
    pub(crate) fn sync_epoch(&self, epoch: u64) {
        let mut inner = lock(&self.shared.inner);
        if inner.epoch == epoch {
            return;
        }
        inner.epoch = epoch;
        inner.queue.sync_epoch(epoch);
        let cancelled = inner.queue.take_cancelled();
        for key in cancelled {
            inner.cache.forget_pending(&key);
        }
        let stale_raster: Vec<MathKey> = inner.rasterizing.drain().map(|(k, _)| k).collect();
        for key in stale_raster {
            inner.cache.forget_pending(&key);
        }
        inner.landed.clear();
        inner.deferred_failed.clear();
        self.shared.ready_epoch.fetch_add(1, Ordering::AcqRel);
    }

    /// Looks up `key`, scheduling off-thread RaTeX SVG generation once on a cache miss.
    #[must_use]
    pub(crate) fn lookup(&self, key: &MathKey) -> Slot<Arc<MathRaster>> {
        let jobs = {
            let mut inner = lock(&self.shared.inner);
            if let Some(slot) = inner.cache.get(key) {
                return slot;
            }
            if inner.cache.begin(key) {
                inner.queue.push(key.clone());
                let cancelled = inner.queue.take_cancelled();
                for stale in cancelled {
                    inner.cache.forget_pending(&stale);
                }
            }
            drain_ready_jobs(&mut inner.queue)
        };
        for job in jobs {
            self.spawn_job(job);
        }
        Slot::Pending
    }

    /// Returns `true` when `source` is already rasterized as a ready inline
    /// math widget for `(theme, scale)`, without enqueueing background work.
    #[must_use]
    pub(crate) fn is_inline_ready(&self, source: &str, theme: WorkbenchTheme, scale: f32) -> bool {
        let trimmed = source.trim();
        if trimmed.is_empty() {
            return false;
        }
        let key = MathKey::new(trimmed, false, theme.body.size, theme.ink, scale);
        let mut inner = lock(&self.shared.inner);
        matches!(inner.cache.get(&key), Some(Slot::Ready(_)))
    }

    /// Advances completed RaTeX SVG jobs into `ImageCache::svg`, promotes decoded
    /// images into [`Slot::Ready`], and starts waiting jobs as permits free up.
    /// Returns `true` when any visible slot changed.
    pub(crate) fn poll(&self) -> bool {
        self.poll_deferred(true)
    }

    /// Like [`Self::poll`], but when `allow_commit` is `false` (for example during an
    /// active scroll), keeps background RaTeX SVG generation and `ImageCache::svg`
    /// rasterization advancing while holding finished promotions until scrolling settles
    /// so `poll` does not force mid-scroll view commits.
    pub(crate) fn poll_deferred(&self, allow_commit: bool) -> bool {
        let mut changed = false;
        let next_jobs = {
            let mut inner = lock(&self.shared.inner);
            let landed = std::mem::take(&mut inner.landed);
            for item in landed {
                let current = inner.queue.finish(item.generation);
                if !current {
                    inner.cache.forget_pending(&item.key);
                    continue;
                }
                match item.outcome {
                    Ok(svg) => {
                        let size_pt = svg.width_pt.max(svg.height_pt);
                        let image =
                            self.shared
                                .image_cache
                                .svg(svg.svg.clone(), size_pt, item.key.scale());
                        inner
                            .rasterizing
                            .insert(item.key, RasterizingEntry { svg, image });
                    }
                    Err(err) => {
                        let msg: Arc<str> = Arc::from(err.to_string());
                        if allow_commit {
                            inner.cache.finish_with_cost(item.key, Slot::Failed(msg), 0);
                            changed = true;
                        } else {
                            inner.deferred_failed.push((item.key, msg));
                        }
                    }
                }
            }

            if allow_commit {
                let deferred_failed = std::mem::take(&mut inner.deferred_failed);
                for (key, msg) in deferred_failed {
                    inner.cache.finish_with_cost(key, Slot::Failed(msg), 0);
                    changed = true;
                }

                let finished_keys: Vec<MathKey> = inner
                    .rasterizing
                    .iter()
                    .filter(|(_, entry)| entry.image.is_ready())
                    .map(|(key, _)| key.clone())
                    .collect();

                for key in finished_keys {
                    let Some(entry) = inner.rasterizing.remove(&key) else {
                        continue;
                    };
                    if let Some(error) = entry.image.error() {
                        inner.cache.finish_with_cost(
                            key,
                            Slot::Failed(Arc::from(
                                MathError::Raster(error.to_string()).to_string(),
                            )),
                            0,
                        );
                        changed = true;
                    } else {
                        let cost = entry.image.decoded_bytes();
                        let raster = Arc::new(MathRaster {
                            pixels: entry.image.pixels().clone(),
                            width: entry.svg.width_pt,
                            height: entry.svg.height_pt,
                            baseline: entry.svg.baseline_pt,
                            cost,
                        });
                        inner.cache.finish_with_cost(key, Slot::Ready(raster), cost);
                        changed = true;
                    }
                }
            }

            drain_ready_jobs(&mut inner.queue)
        };

        for job in next_jobs {
            self.spawn_job(job);
        }
        if changed {
            self.shared.ready_epoch.fetch_add(1, Ordering::AcqRel);
        }
        changed
    }

    /// Returns `true` when finished rasters or failures are waiting to commit once scrolling settles.
    #[must_use]
    pub(crate) fn has_deferred_ready(&self) -> bool {
        let inner = lock(&self.shared.inner);
        !inner.deferred_failed.is_empty()
            || inner
                .rasterizing
                .values()
                .any(|entry| entry.image.is_ready())
    }

    /// Clears all cached formulas, waiting requests, and in-flight rasters.
    pub(crate) fn clear(&self) {
        let mut inner = lock(&self.shared.inner);
        inner.epoch = inner.epoch.wrapping_add(1);
        let epoch = inner.epoch;
        inner.queue.sync_epoch(epoch);
        let _ = inner.queue.drain_waiting();
        let _ = inner.queue.take_cancelled();
        inner.cache.clear();
        inner.rasterizing.clear();
        inner.landed.clear();
        inner.deferred_failed.clear();
        self.shared.ready_epoch.fetch_add(1, Ordering::AcqRel);
    }

    /// Returns `true` when no RaTeX parse or SVG rasterization is pending.
    #[must_use]
    pub(crate) fn is_settled(&self) -> bool {
        let inner = lock(&self.shared.inner);
        inner.queue.waiting_len() == 0
            && inner.queue.running_len() == 0
            && inner.landed.is_empty()
            && inner.deferred_failed.is_empty()
            && inner.rasterizing.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn isolate_gate(&self) {
        lock(&self.shared.inner).queue.isolate_gate();
    }

    fn spawn_job(&self, job: pica_workbench::render_queue::Job<MathKey>) {
        let store = self.clone();
        let key = job.key.clone();
        let generation = job.generation;
        let work = move || {
            let _permit = job.permit;
            let outcome = render_math_svg(
                &job.key.source,
                job.key.display,
                job.key.font_size(),
                job.key.color,
                job.key.scale(),
            );
            store.land(job.key, generation, outcome);
        };
        if task::spawn("pica-math-svg", work).is_err() {
            self.land(key, generation, Err(MathError::Internal));
        }
    }

    fn land(&self, key: MathKey, generation: u64, outcome: Result<RenderedMathSvg, MathError>) {
        {
            let mut inner = lock(&self.shared.inner);
            inner.landed.push(LandedSvg {
                key,
                generation,
                outcome,
            });
        }
        self.wake();
    }

    fn wake(&self) {
        let waker = lock(&self.shared.waker).clone();
        if let Some(wake) = waker {
            wake();
        }
    }
}

fn drain_ready_jobs(
    queue: &mut RenderQueue<MathKey>,
) -> Vec<pica_workbench::render_queue::Job<MathKey>> {
    let mut jobs = Vec::new();
    while let Some(job) = queue.start_next() {
        jobs.push(job);
    }
    jobs
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Renders a display (`$$ ... $$`) math block element from `store`, with a clean
/// loading frame while pending and a readable source + muted error badge fallback on error.
#[must_use]
pub(crate) fn block_math_element(
    store: &MathStore,
    source: &str,
    theme: WorkbenchTheme,
    scale: f32,
) -> El {
    let trimmed = source.trim();
    let font_size = theme.body.size * BLOCK_MATH_SCALE;
    let key = MathKey::new(trimmed, true, font_size, theme.ink, scale);
    match store.lookup(&key) {
        Slot::Ready(raster) => row()
            .role("img")
            .label(format!("Math formula: {trimmed}"))
            .w_full()
            .px(16.0)
            .py(14.0)
            .justify_center()
            .items_center()
            .fill(theme.sunken.alpha(if theme.dark { 0.45 } else { 0.35 }))
            .border(1.0, theme.rule.alpha(0.55))
            .radius(8.0)
            .scroll_x()
            .child(
                el().w(raster.width)
                    .h(raster.height)
                    .pixels(&raster.pixels)
                    .a11y_hidden(),
            ),
        Slot::Pending => row()
            .role("img")
            .label(format!("Typesetting math formula: {trimmed}"))
            .busy(true)
            .w_full()
            .min_h((font_size * 1.8).max(32.0))
            .px(12.0)
            .py(8.0)
            .center()
            .fill(theme.sunken.alpha(0.35))
            .radius(6.0)
            .child(
                text(trimmed)
                    .font(theme.source)
                    .color(theme.muted)
                    .a11y_hidden(),
            ),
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
                .px(12.0)
                .py(8.0)
                .gap(6.0)
                .fill(theme.sunken)
                .border(1.0, theme.warning.alpha(0.45))
                .radius(6.0)
                .child(
                    row().w_full().gap(8.0).items_center().child(badge).child(
                        text(err.as_ref())
                            .font(theme.detail)
                            .color(theme.muted)
                            .wrap()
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
                    .wrap(),
                )
        }
    }
}

/// Renders a ready inline (`$ ... $`) math formula with its exact logical
/// `(width, height, baseline, element)` for native Rune [`rune::InlineBox`]
/// embedding inside a Live paragraph line.
#[must_use]
pub(crate) fn inline_math_box(
    store: &MathStore,
    source: &str,
    theme: WorkbenchTheme,
    scale: f32,
) -> Option<(f32, f32, f32, El)> {
    let trimmed = source.trim();
    if trimmed.is_empty() {
        return None;
    }
    let key = MathKey::new(trimmed, false, theme.body.size, theme.ink, scale);
    match store.lookup(&key) {
        Slot::Ready(raster) => {
            let w = raster.width.max(4.0);
            let h = raster.height.max(10.0);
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
    let key = MathKey::new(trimmed, false, theme.body.size, theme.ink, scale);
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
            thread::sleep(Duration::from_millis(4));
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
    fn invalid_empty_oversized_and_pathological_formulas_fail_without_panicking() {
        assert_eq!(
            render_math_svg("   \n\t", true, 16.0, [0, 0, 0, 255], 1.0),
            Err(MathError::Empty)
        );
        let huge = "x".repeat(MAX_SOURCE_BYTES + 1);
        assert_eq!(
            render_math_svg(&huge, true, 16.0, [0, 0, 0, 255], 1.0),
            Err(MathError::TooLong {
                len: MAX_SOURCE_BYTES + 1,
                max: MAX_SOURCE_BYTES,
            })
        );
        assert!(matches!(
            render_math_svg(r"\frac{", true, 16.0, [0, 0, 0, 255], 1.0),
            Err(MathError::Parse(_))
        ));
        let nested = format!("{}x{}", r"\frac{".repeat(500), "}{1}".repeat(500));
        let _ = render_math_svg(&nested, true, 16.0, [0, 0, 0, 255], 1.0);
    }

    #[test]
    fn math_store_rasterizes_through_rune_svg_cache_and_wakes() {
        let store = MathStore::new();
        store.isolate_gate();
        let wakes = Arc::new(AtomicUsize::new(0));
        store.install_waker({
            let wakes = Arc::clone(&wakes);
            Arc::new(move || {
                wakes.fetch_add(1, Ordering::SeqCst);
            })
        });

        let theme = WorkbenchTheme::new(false);
        let key = MathKey::new(r"\frac{\pi}{2}", true, 18.0, theme.ink, 2.0);
        assert!(matches!(store.lookup(&key), Slot::Pending));

        settle(&store);
        assert!(wakes.load(Ordering::SeqCst) >= 1, "worker must wake host");

        let slot = store.lookup(&key);
        match slot {
            Slot::Ready(raster) => {
                assert!(raster.width > 4.0);
                assert!(raster.height > 4.0);
                assert!(raster.cost > 0);
            }
            other => panic!("expected Ready math raster, got {other:?}"),
        }
    }

    #[test]
    fn sync_epoch_and_clear_drop_stale_entries() {
        let store = MathStore::new();
        store.isolate_gate();
        let theme = WorkbenchTheme::new(true);
        let key = MathKey::new("E = mc^2", true, 18.0, theme.ink, 1.0);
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
        store.isolate_gate();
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
        store.isolate_gate();
        let theme = WorkbenchTheme::new(false);
        let k1 = MathKey::new("a^2 + b^2 = c^2", false, 16.0, theme.ink, 1.0);
        let k2 = MathKey::new(r"\frac{1}{2}", false, 16.0, theme.ink, 1.0);
        assert!(matches!(store.lookup(&k1), Slot::Pending));
        assert!(matches!(store.lookup(&k2), Slot::Pending));

        // While scrolling (`allow_commit = false`), background RaTeX & SVG rasterization
        // advance to completion, yet poll_deferred never commits (`false`).
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            assert!(
                !store.poll_deferred(false),
                "deferred poll must never commit view mid-scroll"
            );
            if store.has_deferred_ready() {
                break;
            }
            thread::sleep(Duration::from_millis(5));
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
}
