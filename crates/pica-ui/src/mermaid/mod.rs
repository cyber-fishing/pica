//! Native Mermaid diagrams (docs §7.3): the existing pure-Rust Mermaid
//! renderer typesets a fenced code body off the paint thread, and the canvas
//! paints a static raster image. No WebView, JavaScript or external command is
//! involved, so diagram links and scripts have no executable representation.

pub(crate) mod leaf;
pub mod render;
pub mod store;
mod view;

use std::ops::Range;

use pica_buffer::BufferOffset;

pub use store::{MermaidImage, MermaidKey, MermaidStore, render_key};

/// What laying a block out needs to know about Mermaid diagrams.
pub struct MermaidContext<'a> {
    /// Where rendered diagrams are looked up (and requested).
    pub store: &'a MermaidStore,
    /// The selections: a diagram they touch shows its source.
    pub reveal: &'a [Range<BufferOffset>],
    /// Device pixels per logical pixel.
    pub scale: f32,
}
