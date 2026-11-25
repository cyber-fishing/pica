//! Local Markdown images (docs §7.3 and §8.4): the one Markdown CST identifies
//! standalone image nodes, decoding happens off the paint thread, and the
//! canvas paints the cached result. Remote resources are deliberately not
//! fetched by this first pipeline.

mod source;
mod store;
mod view;

use std::ops::Range;
use std::path::Path;

use pica_buffer::BufferOffset;

/// The file read a background load performs; re-exported so tests can hand a
/// real outcome to the completion seam.
#[doc(hidden)]
pub use store::load as load_for_test;
pub use store::{MediaError, MediaImage, MediaKey, MediaStore};

pub(crate) use source::present;

/// What laying a block out needs to know about local Markdown images.
pub(crate) struct MediaContext<'a> {
    /// Where decoded images are looked up and requested.
    pub store: &'a MediaStore,
    /// The selections: an image they touch shows its Markdown source.
    pub reveal: &'a [Range<BufferOffset>],
    /// Canonical workspace root.
    pub root: &'a Path,
    /// Workspace-relative path of the current document.
    pub document: &'a str,
}

/// A standalone image's presentation in a leaf.
pub(crate) enum MediaBlock {
    /// The decoded image replaces the Markdown source.
    Rendered(std::sync::Arc<MediaImage>),
    /// The image is loading; reserve a stable box.
    Placeholder,
}
