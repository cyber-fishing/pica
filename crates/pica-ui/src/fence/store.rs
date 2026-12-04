//! The fence previews of one editor view: a byte- and entry-bounded cache
//! plus the queue of background renders requested by layout.

use std::sync::Arc;

use gpui::RenderImage;
use image::{Frame, RgbaImage};

use super::{FenceRenderOptions, FenceRenderer};
use crate::render_queue::{RenderStore, Slot};
use crate::theme::Theme;

/// How many finished diagrams one view retains.
const CAPACITY: usize = 64;
/// Maximum decoded RGBA bytes retained by one editor view.
const MAX_CACHE_BYTES: usize = 128 * 1024 * 1024;
pub(super) const MAX_SOURCE_BYTES: usize = 64 * 1024;
const MAX_RASTER_PIXELS: u64 = 16 * 1024 * 1024;
const MAX_SIDE: u32 = 8192;

/// Everything a rendered diagram depends on. In particular, two identical
/// sources under different theme epochs never share an image.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FenceKey {
    renderer: &'static FenceRenderer,
    /// The literal code body, without Markdown fences or prefixes.
    pub source: Arc<str>,
    /// Pica's monotonically increasing theme epoch.
    pub theme_epoch: u64,
    /// Whether the editor uses a dark palette.
    pub dark: bool,
    /// Device scale factor, as raw bits.
    pub scale_bits: u32,
}

impl FenceKey {
    /// A key for `source` under `theme` and `scale`.
    #[must_use]
    pub(super) fn new(
        renderer: &'static FenceRenderer,
        source: &str,
        theme: &Theme,
        scale: f32,
    ) -> Self {
        Self {
            renderer,
            source: Arc::from(source),
            theme_epoch: theme.epoch,
            dark: theme.is_dark(),
            scale_bits: scale.to_bits(),
        }
    }

    fn options(&self) -> FenceRenderOptions {
        FenceRenderOptions {
            dark: self.dark,
            scale: f32::from_bits(self.scale_bits),
        }
    }
}

/// A static diagram ready for GPUI to paint.
#[derive(Debug, PartialEq)]
pub struct FenceImage {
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
pub fn render_key(key: &FenceKey) -> Result<FenceImage, String> {
    let limit = key.renderer.max_source_bytes.min(MAX_SOURCE_BYTES);
    if key.source.len() > limit {
        return Err(format!("source exceeds the {limit}-byte preview limit"));
    }
    let diagram = std::panic::catch_unwind(|| (key.renderer.render)(&key.source, &key.options()))
        .map_err(|_| "the fence renderer failed".to_owned())??;
    let pixels = u64::from(diagram.width_px) * u64::from(diagram.height_px);
    if diagram.width_px > MAX_SIDE
        || diagram.height_px > MAX_SIDE
        || !(1..=MAX_RASTER_PIXELS).contains(&pixels)
        || !diagram.width.is_finite()
        || diagram.width <= 0.0
        || diagram.width > MAX_SIDE as f32
        || !diagram.height.is_finite()
        || diagram.height <= 0.0
        || diagram.height > MAX_SIDE as f32
        || diagram.pixels.len() as u64 != pixels * 4
    {
        return Err("invalid fence preview dimensions or pixel buffer".to_owned());
    }
    let mut pixels = diagram.pixels;
    // resvg produces premultiplied RGBA; GPUI paints premultiplied BGRA.
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let cost = pixels.len();
    let buffer = RgbaImage::from_raw(diagram.width_px, diagram.height_px, pixels)
        .ok_or_else(|| "invalid fence preview pixel buffer".to_owned())?;
    Ok(FenceImage {
        image: Arc::new(RenderImage::new(vec![Frame::new(buffer)])),
        width: diagram.width,
        height: diagram.height,
        cost,
    })
}

/// Active fence renderers, a single-flight queue, and a byte-bounded cache.
pub struct FenceStore {
    pub(crate) renderers: Vec<&'static FenceRenderer>,
    pub(crate) renders: RenderStore<FenceKey, FenceImage>,
}

impl FenceStore {
    pub(crate) fn new(renderers: Vec<&'static FenceRenderer>) -> Self {
        Self {
            renderers,
            renders: RenderStore::new(CAPACITY, MAX_CACHE_BYTES),
        }
    }
    /// Gives this store a private concurrency gate for deterministic tests.
    #[doc(hidden)]
    pub fn isolate_gate_for_test(&self) {
        self.renders.isolate_gate();
    }

    pub(super) fn renderer(&self, language: &str) -> Option<&'static FenceRenderer> {
        self.renderers
            .iter()
            .copied()
            .find(|renderer| renderer.language.eq_ignore_ascii_case(language))
    }

    /// Returns the current slot, queueing an unknown key exactly once.
    pub(crate) fn lookup(&self, key: &FenceKey) -> Slot<Arc<FenceImage>> {
        self.renders.lookup(key)
    }

    /// Stores the outcome of the render of `key`.
    pub(crate) fn complete(&self, key: FenceKey, outcome: Result<FenceImage, String>) {
        self.renders.complete(key, outcome, |image| image.cost);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fence::FenceRaster;
    use crate::mermaid::RENDERER;

    static TEST_RENDERER: FenceRenderer = FenceRenderer {
        language: "test-preview",
        error_key: "mermaid.render_failed",
        max_source_bytes: 128,
        render: |text, _| {
            assert!(text.starts_with("flowchart"));
            Ok(FenceRaster {
                pixels: vec![0, 0, 0, 255],
                width_px: 1,
                height_px: 1,
                width: 1.0,
                height: 1.0,
            })
        },
    };

    fn key(source: &str) -> FenceKey {
        FenceKey::new(&RENDERER, source, &Theme::light(), 1.0)
    }

    #[test]
    fn an_unknown_diagram_is_requested_once_and_a_hit_is_not_rerendered() {
        let store = FenceStore::new(vec![&RENDERER]);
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
        let store = FenceStore::new(vec![&RENDERER]);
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
        assert_ne!(
            base,
            FenceKey::new(&RENDERER, &base.source, &Theme::dark(), 1.0)
        );
        let mut later = Theme::light();
        later.epoch += 1;
        assert_ne!(base, FenceKey::new(&RENDERER, &base.source, &later, 1.0));
        assert_ne!(
            base,
            FenceKey::new(&RENDERER, &base.source, &Theme::light(), 2.0)
        );
    }

    #[test]
    fn another_renderer_registers_by_language_and_owns_its_cache_entries() {
        let store = FenceStore::new(vec![&RENDERER, &TEST_RENDERER]);
        let diagram = key("flowchart LR; A-->B");
        let renderer = store.renderer("TEST-PREVIEW").expect("registered language");
        let preview = FenceKey::new(renderer, &diagram.source, &Theme::light(), 1.0);
        assert_ne!(diagram, preview);
        assert_eq!(store.lookup(&diagram), Slot::Pending);
        assert_eq!(store.lookup(&preview), Slot::Pending);
        let image = render_key(&preview).expect("test renderer called");
        assert_eq!(image.cost, 4);
        store.complete(preview.clone(), Ok(image));
        assert!(matches!(store.lookup(&preview), Slot::Ready(_)));
        assert_eq!(store.lookup(&diagram), Slot::Pending);

        let disabled = FenceStore::new(vec![&RENDERER]);
        assert!(disabled.renderer("test-preview").is_none());
    }
}
