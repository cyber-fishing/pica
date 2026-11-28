//! The formulas of one editor view: a bounded cache plus the queue of renders
//! that layout asked for and the view has yet to start.
//!
//! Layout runs on the UI thread and only ever *asks*: [`MathStore::lookup`]
//! returns what is known and, for an unknown formula, records a pending slot
//! and queues a request. The view drains the queue and renders on the
//! background executor; the result comes back through
//! [`MathStore::complete`].

use std::cell::RefCell;
use std::sync::Arc;

use gpui::{Hsla, RenderImage, Rgba};
use image::{Frame, RgbaImage};

use super::cache::{MathCache, Slot};
use super::render::{self, MathError, RenderOptions};
use crate::render_queue::{Job, RenderQueue};

/// How many finished formulas a view keeps.
const CAPACITY: usize = 256;
/// Maximum decoded RGBA bytes retained by one view. Formulas are small; this
/// bounds the pathological ones (many wide, tall displays).
const MAX_CACHE_BYTES: usize = 32 * 1024 * 1024;

/// Everything a rendered formula depends on.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct MathKey {
    /// The LaTeX source, trimmed.
    pub source: Arc<str>,
    /// Display or inline style.
    pub display: bool,
    /// The font size, as raw bits.
    pub font_bits: u32,
    /// The text colour as RGBA bytes.
    pub color: [u8; 4],
    /// The device scale factor, as raw bits.
    pub scale_bits: u32,
}

impl MathKey {
    /// A key for `source` at `font_size` logical pixels in `color`, rendered
    /// for a display with `scale` device pixels per logical pixel.
    #[must_use]
    pub fn new(source: &str, display: bool, font_size: f32, color: Hsla, scale: f32) -> Self {
        let Rgba { r, g, b, a } = color.into();
        let byte = |channel: f32| (channel.clamp(0.0, 1.0) * 255.0).round() as u8;
        Self {
            source: Arc::from(source.trim()),
            display,
            font_bits: font_size.to_bits(),
            color: [byte(r), byte(g), byte(b), byte(a)],
            scale_bits: scale.to_bits(),
        }
    }

    fn options(&self) -> RenderOptions {
        RenderOptions {
            display: self.display,
            font_size: f32::from_bits(self.font_bits),
            color: self.color,
            scale: f32::from_bits(self.scale_bits),
        }
    }
}

/// A typeset formula ready to paint.
#[derive(Debug, PartialEq)]
pub struct MathImage {
    /// The pixels, in the format gpui paints.
    pub image: Arc<RenderImage>,
    /// Logical width.
    pub width: f32,
    /// Logical height.
    pub height: f32,
    /// The distance from the top to the baseline, in logical pixels.
    pub baseline: f32,
    /// Decoded RGBA bytes, the weight in the byte budget.
    pub(crate) cost: usize,
}

/// Renders the formula of `key`. This is the work the view runs on the
/// background executor.
///
/// # Errors
///
/// Returns the [`MathError`] of the renderer.
pub fn render_key(key: &MathKey) -> Result<MathImage, MathError> {
    let math = render::render(&key.source, &key.options())?;
    // gpui paints BGRA with premultiplied alpha; the rasteriser produces
    // premultiplied RGBA.
    let mut pixels = math.pixels;
    let cost = pixels.len();
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let buffer = RgbaImage::from_raw(math.width_px, math.height_px, pixels)
        .ok_or_else(|| MathError::Raster("the pixel buffer has the wrong size".into()))?;
    Ok(MathImage {
        image: Arc::new(RenderImage::new(vec![Frame::new(buffer)])),
        width: math.width,
        height: math.height,
        baseline: math.baseline,
        cost,
    })
}

/// The formulas of a view; see the module documentation.
pub struct MathStore {
    cache: RefCell<MathCache<MathKey, Arc<MathImage>>>,
    queue: RefCell<RenderQueue<MathKey>>,
}

impl Default for MathStore {
    fn default() -> Self {
        Self {
            cache: RefCell::new(MathCache::with_cost_limit(CAPACITY, MAX_CACHE_BYTES)),
            queue: RefCell::new(RenderQueue::new()),
        }
    }
}

impl MathStore {
    /// Test seam: see [`RenderQueue::isolate_gate`].
    #[doc(hidden)]
    pub fn isolate_gate_for_test(&self) {
        self.queue.borrow_mut().isolate_gate();
    }

    /// Creates an empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// What is known about `key`. An unknown key becomes pending and is queued
    /// for rendering exactly once.
    pub fn lookup(&self, key: &MathKey) -> Slot<Arc<MathImage>> {
        let mut cache = self.cache.borrow_mut();
        if let Some(slot) = cache.get(key) {
            return slot;
        }
        if cache.begin(key) {
            self.queue.borrow_mut().push(key.clone());
        }
        Slot::Pending
    }

    /// Declares the theme epoch the requests belong to; a change cancels the
    /// waiting renders and makes running ones stale.
    pub(crate) fn sync_epoch(&self, epoch: u64) {
        self.queue.borrow_mut().sync_epoch(epoch);
    }

    /// The next render to run, if a concurrency slot is free.
    pub(crate) fn start_next(&self) -> Option<Job<MathKey>> {
        self.queue.borrow_mut().start_next()
    }

    /// Whether the waiting requests need a retry timer; see
    /// [`RenderQueue::needs_retry`].
    pub(crate) fn needs_retry(&self) -> bool {
        self.queue.borrow_mut().needs_retry()
    }

    /// Reports a finished task; `false` means the result is stale.
    pub(crate) fn finish_job(&self, generation: u64) -> bool {
        self.queue.borrow_mut().finish(generation)
    }

    /// Frees the pending slot of a render that is no longer wanted so a
    /// later layout can ask again.
    pub(crate) fn abandon(&self, key: &MathKey) {
        self.cache.borrow_mut().forget_pending(key);
    }

    /// The waiting renders cancelled since the last call, with their pending
    /// slots released.
    pub(crate) fn take_cancelled(&self) -> Vec<MathKey> {
        let cancelled = self.queue.borrow_mut().take_cancelled();
        let mut cache = self.cache.borrow_mut();
        for key in &cancelled {
            cache.forget_pending(key);
        }
        cancelled
    }

    /// The renders layout asked for and nobody started (test seam).
    pub fn take_requests(&self) -> Vec<MathKey> {
        self.queue.borrow_mut().drain_waiting()
    }

    /// Stores the outcome of the render of `key`.
    pub fn complete(&self, key: MathKey, outcome: Result<MathImage, MathError>) {
        let (slot, cost) = match outcome {
            Ok(image) => {
                let cost = image.cost;
                (Slot::Ready(Arc::new(image)), cost)
            }
            Err(error) => (Slot::Failed(Arc::from(error.to_string())), 0),
        };
        self.cache.borrow_mut().finish_with_cost(key, slot, cost);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(source: &str) -> MathKey {
        MathKey::new(source, true, 16.0, gpui::black(), 2.0)
    }

    #[test]
    fn an_unknown_formula_is_requested_once() {
        let store = MathStore::new();
        assert_eq!(store.lookup(&key("x")), Slot::Pending);
        assert_eq!(store.lookup(&key("x")), Slot::Pending);
        assert_eq!(store.take_requests(), vec![key("x")]);
        assert!(store.take_requests().is_empty());
    }

    #[test]
    fn a_completed_formula_is_ready_and_a_failure_is_remembered() {
        let store = MathStore::new();
        store.lookup(&key("x^2"));
        store.complete(key("x^2"), render_key(&key("x^2")));
        let ready = store.lookup(&key("x^2"));
        assert!(
            matches!(&ready, Slot::Ready(image) if image.width > 0.0 && image.height >= image.baseline),
            "{ready:?}"
        );

        store.lookup(&key(r"\frac{"));
        store.complete(key(r"\frac{"), render_key(&key(r"\frac{")));
        assert!(matches!(store.lookup(&key(r"\frac{")), Slot::Failed(_)));
        assert_eq!(
            store.take_requests().len(),
            2,
            "each key was requested once"
        );
    }

    fn image_of(cost: usize) -> MathImage {
        MathImage {
            image: Arc::new(RenderImage::new(vec![Frame::new(RgbaImage::new(1, 1))])),
            width: 1.0,
            height: 1.0,
            baseline: 1.0,
            cost,
        }
    }

    #[test]
    fn retained_bytes_stay_within_the_budget_however_many_formulas_finish() {
        let store = MathStore::new();
        let heavy = MAX_CACHE_BYTES / 4;
        for n in 0..40 {
            let key = key(&format!("x_{n}"));
            store.lookup(&key);
            store.complete(key, Ok(image_of(heavy)));
        }
        let retained = (0..40)
            .filter(|n| {
                let key = key(&format!("x_{n}"));
                matches!(store.cache.borrow_mut().get(&key), Some(Slot::Ready(_)))
            })
            .count();
        assert!(retained <= 4, "{retained} images of {heavy} bytes retained");
        assert!(retained >= 1);
    }

    #[test]
    fn a_flood_of_distinct_formulas_keeps_the_queue_bounded_and_cancelled_ones_can_return() {
        let store = MathStore::new();
        for n in 0..1_000 {
            store.lookup(&key(&format!("y_{n}")));
        }
        let mut started = 0;
        let mut jobs = Vec::new();
        while let Some(job) = store.start_next() {
            started += 1;
            jobs.push(job);
        }
        assert!(started <= crate::render_queue::MAX_RUNNING_PER_VIEW);
        assert_eq!(
            jobs.first().map(|job| job.key.clone()),
            Some(key("y_999")),
            "the newest formula runs first"
        );
        let cancelled = store.take_cancelled();
        assert!(!cancelled.is_empty());
        assert!(
            cancelled.contains(&key("y_0")),
            "the oldest requests were cancelled"
        );
        assert_eq!(
            store.lookup(&key("y_0")),
            Slot::Pending,
            "a cancelled formula is asked for again"
        );
        assert!(store.take_requests().contains(&key("y_0")));
    }

    #[test]
    fn a_theme_change_abandons_a_stale_render_instead_of_caching_it() {
        let store = MathStore::new();
        store.sync_epoch(1);
        store.lookup(&key("z"));
        let job = store.start_next().expect("job");
        store.sync_epoch(2);
        assert!(!store.finish_job(job.generation), "the result is stale");
        store.abandon(&job.key);
        assert_eq!(store.lookup(&job.key), Slot::Pending);
        assert_eq!(store.take_requests(), vec![job.key.clone()]);
    }

    #[test]
    fn keys_differ_by_every_input() {
        let base = key("x");
        assert_ne!(base, MathKey::new("x", false, 16.0, gpui::black(), 2.0));
        assert_ne!(base, MathKey::new("x", true, 17.0, gpui::black(), 2.0));
        assert_ne!(base, MathKey::new("x", true, 16.0, gpui::white(), 2.0));
        assert_ne!(base, MathKey::new("x", true, 16.0, gpui::black(), 1.0));
        assert_eq!(base, MathKey::new(" x\n", true, 16.0, gpui::black(), 2.0));
    }
}
