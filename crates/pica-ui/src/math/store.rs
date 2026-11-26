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

/// How many finished formulas a view keeps.
const CAPACITY: usize = 256;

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
    })
}

/// The formulas of a view; see the module documentation.
pub struct MathStore {
    cache: RefCell<MathCache<MathKey, Arc<MathImage>>>,
    requests: RefCell<Vec<MathKey>>,
}

impl Default for MathStore {
    fn default() -> Self {
        Self {
            cache: RefCell::new(MathCache::new(CAPACITY)),
            requests: RefCell::new(Vec::new()),
        }
    }
}

impl MathStore {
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
            self.requests.borrow_mut().push(key.clone());
        }
        Slot::Pending
    }

    /// The renders layout asked for since the last call.
    pub fn take_requests(&self) -> Vec<MathKey> {
        std::mem::take(&mut *self.requests.borrow_mut())
    }

    /// Stores the outcome of the render of `key`.
    pub fn complete(&self, key: MathKey, outcome: Result<MathImage, MathError>) {
        let slot = match outcome {
            Ok(image) => Slot::Ready(Arc::new(image)),
            Err(error) => Slot::Failed(Arc::from(error.to_string())),
        };
        self.cache.borrow_mut().finish(key, slot);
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
