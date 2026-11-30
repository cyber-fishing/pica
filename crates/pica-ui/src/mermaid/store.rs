//! The Mermaid diagrams of one editor view: a byte- and entry-bounded cache
//! plus the queue of background renders requested by layout.

use std::sync::Arc;

use gpui::RenderImage;
use image::{Frame, RgbaImage};

use super::render::{self, MermaidError, RenderOptions};
use crate::render_queue::{RenderStore, Slot};
use crate::theme::Theme;

/// How many finished diagrams one view retains.
const CAPACITY: usize = 64;
/// Maximum decoded RGBA bytes retained by one editor view.
const MAX_CACHE_BYTES: usize = 128 * 1024 * 1024;

/// Everything a rendered diagram depends on. In particular, two identical
/// sources under different theme epochs never share an image.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct MermaidKey {
    /// The literal Mermaid code body, without Markdown fences or prefixes.
    pub source: Arc<str>,
    /// Pica's monotonically increasing theme epoch.
    pub theme_epoch: u64,
    /// Whether the Mermaid dark palette is selected.
    pub dark: bool,
    /// Device scale factor, as raw bits.
    pub scale_bits: u32,
}

impl MermaidKey {
    /// A key for `source` under `theme` and `scale`.
    #[must_use]
    pub fn new(source: &str, theme: &Theme, scale: f32) -> Self {
        Self {
            source: Arc::from(source),
            theme_epoch: theme.epoch,
            dark: theme.is_dark(),
            scale_bits: scale.to_bits(),
        }
    }

    fn options(&self) -> RenderOptions {
        RenderOptions {
            dark: self.dark,
            scale: f32::from_bits(self.scale_bits),
        }
    }
}

/// A static diagram ready for GPUI to paint.
#[derive(Debug, PartialEq)]
pub struct MermaidImage {
    /// Premultiplied BGRA pixels.
    pub image: Arc<RenderImage>,
    /// Natural logical width.
    pub width: f32,
    /// Natural logical height.
    pub height: f32,
    /// Decoded byte cost used by the LRU budget.
    pub(crate) cost: usize,
}

/// Performs the background work for one key.
///
/// # Errors
///
/// Returns the renderer's structured parse, limit, raster or timeout error.
pub fn render_key(key: &MermaidKey) -> Result<MermaidImage, MermaidError> {
    let diagram = render::render(&key.source, &key.options())?;
    let mut pixels = diagram.pixels;
    // resvg produces premultiplied RGBA; GPUI paints premultiplied BGRA.
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let cost = pixels.len();
    let buffer = RgbaImage::from_raw(diagram.width_px, diagram.height_px, pixels)
        .ok_or_else(|| MermaidError::Raster("the pixel buffer has the wrong size".into()))?;
    Ok(MermaidImage {
        image: Arc::new(RenderImage::new(vec![Frame::new(buffer)])),
        width: diagram.width,
        height: diagram.height,
        cost,
    })
}

/// A single-flight, byte-bounded Mermaid cache; see the module documentation.
pub struct MermaidStore {
    pub(crate) renders: RenderStore<MermaidKey, MermaidImage>,
}

impl Default for MermaidStore {
    fn default() -> Self {
        Self {
            renders: RenderStore::new(CAPACITY, MAX_CACHE_BYTES),
        }
    }
}

impl MermaidStore {
    /// Gives this store a private concurrency gate for deterministic tests.
    #[doc(hidden)]
    pub fn isolate_gate_for_test(&self) {
        self.renders.isolate_gate();
    }

    /// Creates an empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the current slot, queueing an unknown key exactly once.
    pub(crate) fn lookup(&self, key: &MermaidKey) -> Slot<Arc<MermaidImage>> {
        self.renders.lookup(key)
    }

    /// Stores the outcome of the render of `key`.
    pub(crate) fn complete(&self, key: MermaidKey, outcome: Result<MermaidImage, MermaidError>) {
        self.renders.complete(key, outcome, |image| image.cost);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(source: &str) -> MermaidKey {
        MermaidKey::new(source, &Theme::light(), 1.0)
    }

    #[test]
    fn an_unknown_diagram_is_requested_once_and_a_hit_is_not_rerendered() {
        let store = MermaidStore::new();
        let key = key("flowchart LR; A-->B");
        assert_eq!(store.lookup(&key), Slot::Pending);
        assert_eq!(store.lookup(&key), Slot::Pending);
        assert_eq!(store.renders.take_requests(), vec![key.clone()]);
        store.complete(key.clone(), render_key(&key));
        assert!(matches!(store.lookup(&key), Slot::Ready(_)));
        assert!(store.renders.take_requests().is_empty());
    }

    #[test]
    fn failures_are_cached_and_keep_a_useful_message() {
        let store = MermaidStore::new();
        let key = key("not a diagram");
        store.lookup(&key);
        assert_eq!(store.renders.take_requests(), vec![key.clone()]);
        store.complete(key.clone(), render_key(&key));
        assert!(matches!(store.lookup(&key), Slot::Failed(message) if !message.is_empty()));
        assert!(store.renders.take_requests().is_empty());
    }

    #[test]
    fn keys_differ_by_source_theme_epoch_palette_and_scale() {
        let base = key("flowchart LR; A-->B");
        assert_ne!(base, key("flowchart LR; A-->C"));
        assert_ne!(base, MermaidKey::new(&base.source, &Theme::dark(), 1.0));
        let mut later = Theme::light();
        later.epoch += 1;
        assert_ne!(base, MermaidKey::new(&base.source, &later, 1.0));
        assert_ne!(base, MermaidKey::new(&base.source, &Theme::light(), 2.0));
    }
}
