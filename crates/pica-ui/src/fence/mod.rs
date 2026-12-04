//! Host presentation and lifecycle for previews of Markdown fenced code.

pub(crate) mod leaf;
mod store;
mod view;

use std::hash::{Hash, Hasher};
use std::ops::Range;

use pica_buffer::BufferOffset;

pub use store::{FenceImage, FenceKey, FenceStore, render_key};

/// A native renderer registered for one fence language. The callback runs on
/// a bounded worker with source and pixels as its only data.
pub(crate) struct FenceRenderer {
    pub language: &'static str,
    pub error_key: &'static str,
    pub max_source_bytes: usize,
    pub render: fn(&str, &FenceRenderOptions) -> Result<FenceRaster, String>,
}

impl PartialEq for FenceRenderer {
    fn eq(&self, other: &Self) -> bool {
        self.language == other.language
    }
}

impl Eq for FenceRenderer {}

impl Hash for FenceRenderer {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.language.hash(state);
    }
}

impl std::fmt::Debug for FenceRenderer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.language)
    }
}

pub(crate) struct FenceRenderOptions {
    pub dark: bool,
    pub scale: f32,
}

pub(crate) struct FenceRaster {
    /// Premultiplied RGBA pixels in device resolution.
    pub pixels: Vec<u8>,
    pub width_px: u32,
    pub height_px: u32,
    pub width: f32,
    pub height: f32,
}

/// Per-view context used to present enabled fence previews.
pub struct FenceContext<'a> {
    /// Where preview results are looked up and requested.
    pub store: &'a FenceStore,
    /// Cursor and selections that reveal the source of a preview.
    pub reveal: &'a [Range<BufferOffset>],
    /// Device pixels per logical pixel.
    pub scale: f32,
}
