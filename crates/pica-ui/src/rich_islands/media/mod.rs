//! Multi-window-safe local image previews and cross-platform embedded audio/video players.
//!
//! # Multi-window isolation
//!
//! Wanted media sets are tracked per `(window_key, document_path)` pair. When one window
//! views a note in Raw Source (requesting no islands) while another window views the same
//! note in Live preview, the shared cache retains the union of both windows' wanted keys
//! so neither window evicts the other's decoded images or active players.
//!
//! # Sandbox and content probing
//!
//! Every `![alt](destination)` embed is resolved through [`pica_workspace::MediaFiles::resolve`].
//! Remote URLs, schemes, and absolute paths are rejected without network access. File kind
//! (`Image`, `Audio`, `Video`) is detected by sniffing magic bytes with
//! [`pica_media::probe_reader`] rather than trusting file extensions.
//!
//! # Native Rune playback
//!
//! - Still images decode off-thread through [`rune::ImageCache::load_scaled_with_limits`]
//!   under a 16 MiB file ceiling, bounded fetch/decode concurrency, and a 64 MiB
//!   decoded-byte LRU budget.
//! - Embedded video uses [`rune::Player`] rendered via [`rune::El::video`] with
//!   [`rune::SurfaceFit::Fit`].
//! - Embedded audio decodes into [`rune::AudioClipPlayer`] (cross-platform Linux/macOS/Windows
//!   plus silent headless sink), falling back to [`rune::Player::audio`] for oversized files.

mod detect;
mod fetch;
mod player;
mod size_attr;
mod store;
mod store_poll;
mod view;
mod viewport;
pub(crate) use viewport::{MediaRequest, MediaViewports};

use pica_media::MAX_RASTER_DIMENSION;

/// Largest encoded local image file read from disk (16 MiB).
pub(crate) const MAX_ENCODED_IMAGE_BYTES: u64 = 16 * 1024 * 1024;

/// Largest decoded RGBA memory budget retained across all image slots (64 MiB).
pub(crate) const MAX_DECODED_BYTES: usize = 64 * 1024 * 1024;

/// Maximum concurrent background file-fetch/probe tasks for inline media embeds.
pub(super) const MAX_IN_FLIGHT_FETCHES: usize = 6;

/// Maximum concurrent off-thread image decode jobs submitted to `rune::ImageCache`.
pub(super) const MAX_IN_FLIGHT_DECODES: usize = 6;

/// Largest audio file decoded in memory into [`AudioClipPlayer`] (64 MiB);
/// larger audio files fall back to streaming [`rune::Player::audio`].
pub(super) const MAX_AUDIO_CLIP_BYTES: u64 = 64 * 1024 * 1024;

/// Default maximum decoded image preview width in logical points (supports wide
/// reading columns without blurring or upscaling small rasters).
pub(crate) const IMAGE_BOX_POINTS: f32 = 1600.0;

/// Maximum vertical height for an inline document image in logical points so tall
/// screenshots remain comfortably readable without swallowing multiple screens.
pub(super) const IMAGE_MAX_HEIGHT_POINTS: f32 = 640.0;

/// Computes the logical decode target box (in points) for inline document images
/// from the active typography reading column width, keeping native Retina sharpness
/// without decoding oversized 3K–4K textures for a standard reading column.
#[must_use]
pub(crate) fn decode_box_for_column(max_line_width: f32) -> f32 {
    max_line_width.clamp(IMAGE_MAX_HEIGHT_POINTS, pica_settings::MAX_LINE_WIDTH_MAX)
}

pub(super) fn embed_decode_size(embed: &MediaEmbed, column_size_pt: f32) -> f32 {
    let col = column_size_pt.clamp(64.0, IMAGE_BOX_POINTS);
    match embed.size_spec {
        Some(ImageSizeSpec::Pixels(px)) => px.clamp(64.0, col),
        Some(ImageSizeSpec::Percent(pct)) => (col * (pct / 100.0)).clamp(64.0, col),
        None => col,
    }
}

/// Maximum height for an inline embedded video surface in logical points.
pub(super) const MAX_VIDEO_HEIGHT: f32 = 420.0;

/// Preview image decoder side/pixel/allocation ceilings (aligned with `pica-media`
/// so Retina screenshots like 3024×1964 and 4K diagrams decode and downsample cleanly
/// while still blocking decompression bombs).
pub(super) const PREVIEW_MAX_SIDE: u32 = MAX_RASTER_DIMENSION;
pub(super) const PREVIEW_MAX_PIXELS: u64 = 32 * 1024 * 1024;
pub(super) const PREVIEW_MAX_ALLOC: u64 = 128 * 1024 * 1024;
/// Animations whose full RGBA frame set fits within 8 MiB decode eagerly in memory;
/// larger animations stream on Rune's shared animation thread (#545).
pub(super) const STREAM_ANIMATIONS_OVER_BYTES: u64 = 8 * 1024 * 1024;
/// Maximum decoded memory allowed for a single inline animated image before falling
/// back to a static first-frame preview with an "Open original" entry (#545).
pub(super) const MAX_ANIMATED_IMAGE_DECODED_BYTES: usize = 24 * 1024 * 1024;

pub(super) const REMOTE_MESSAGE: &str =
    "remote, scheme or absolute media destinations are not fetched";

pub(crate) use self::detect::bytes_may_contain_media;
#[allow(unused_imports)]
pub(crate) use self::detect::{
    ExtractedCstEmbed, MediaEmbed, detect_for_projection, detect_in_range, detect_media_embeds,
    extract_all_html_imgs, extract_cst_image_node, extract_table_cell_embeds, leaf_media_embeds,
    local_destination, slice_may_contain_media, standalone_media_from_leaf,
};
#[allow(unused_imports)]
pub(crate) use self::player::{
    EmbeddedPlayer, MediaKeyAction, MediaKeyOutcome, MediaSlot, handle_media_key, map_media_key,
};
#[allow(unused_imports)]
pub(crate) use self::size_attr::{
    ImageSizeSpec, parse_alt_with_size_spec, resolve_image_layout_box, rewrite_image_source_width,
};
#[allow(unused_imports)]
pub(crate) use self::store::MediaIslandStore;
/// Stable Rune element key for one media embed destination of `document`.
#[must_use]
pub(crate) fn media_element_key(document: &str, destination: &str) -> String {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash as _, Hasher as _};
    let mut hasher = DefaultHasher::new();
    document.hash(&mut hasher);
    destination.hash(&mut hasher);
    format!("rich-media-{:016x}", hasher.finish())
}

fn embed_rel_offset(embed: &MediaEmbed) -> usize {
    embed
        .node_range
        .start
        .get()
        .saturating_sub(embed.range.start.get())
}

/// Stable Rune element key for one mounted media embed instance in `document`,
/// keyed by monotonic `stable_id` + intra-leaf offset (#599 G1).
#[must_use]
pub(crate) fn media_instance_element_key_stable(
    document: &str,
    embed: &MediaEmbed,
    stable_id: u64,
) -> String {
    format!(
        "{}-s{stable_id}-o{}",
        media_element_key(document, &embed.destination),
        embed_rel_offset(embed)
    )
}

/// Legacy indexed media embed key (`-b{block_index}-o{rel}`), kept for standalone unit tests.
#[must_use]
pub(crate) fn media_instance_element_key(document: &str, embed: &MediaEmbed) -> String {
    format!(
        "{}-b{}-o{}",
        media_element_key(document, &embed.destination),
        embed.block_index,
        embed_rel_offset(embed)
    )
}

#[allow(unused_imports)]
pub(crate) use self::view::{
    MediaCallbacks, MediaResizeCb, MediaSelectImageCb, media_island_view_scoped,
};
#[cfg(test)]
#[allow(unused_imports)]
pub(crate) use self::view::{media_island_view, media_island_view_interactive};

#[cfg(test)]
#[allow(unused_imports)]
use {
    self::detect::*,
    self::fetch::*,
    self::player::*,
    self::size_attr::*,
    self::store::*,
    self::view::*,
    crate::rich_islands::budget::{BudgetAccount, CacheKind, RichIslandMemoryBudget},
    crate::theme::WorkbenchTheme,
    pica_buffer::{BufferOffset, Revision, Rope, TextSource},
    pica_editor::{DocumentSession, Leaf, LeafKind, PaneState, RunStyle, ViewportProjection},
    pica_media::{Command, Container, MediaKind},
    pica_workspace::MediaFiles,
    rune::{AudioClip, El, Key, KeyEvent, Pixels, Tx, Waker},
    std::collections::BTreeSet,
    std::ops::Range,
    std::path::{Path, PathBuf},
    std::rc::Rc,
    std::sync::Arc,
    std::time::Duration,
};

#[cfg(test)]
#[path = "../media_tests.rs"]
mod tests;

#[cfg(test)]
mod viewport_tests;
