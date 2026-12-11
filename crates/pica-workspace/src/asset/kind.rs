//! What a workspace asset is, how large it may be and what it is called.

use std::path::Path;

use pica_media::{Container, MediaKind, MediaProbe};
use serde::{Deserialize, Serialize};

pub use pica_media::{MAX_AUDIO_BYTES, MAX_IMAGE_BYTES, MAX_VIDEO_BYTES};

/// Maximum byte budget for generic managed file attachments (512 MiB).
pub const MAX_FILE_BYTES: u64 = 512 * 1024 * 1024;

/// What an imported file is, decided by its content, never by its
/// extension.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetKind {
    /// A raster or vector image.
    Image,
    /// Audio only.
    Audio,
    /// Video, possibly with audio.
    Video,
    /// A generic local file attachment (such as PDF, archive, or dataset).
    File,
}

impl AssetKind {
    /// The import size budget for this kind, in bytes.
    #[must_use]
    pub const fn max_bytes(self) -> u64 {
        match self {
            Self::Image => MediaKind::Image.max_copy_bytes(),
            Self::Audio => MediaKind::Audio.max_copy_bytes(),
            Self::Video => MediaKind::Video.max_copy_bytes(),
            Self::File => MAX_FILE_BYTES,
        }
    }

    /// Categorized subdirectory inside the unified managed media vault (`.pica-assets`).
    #[must_use]
    pub const fn vault_subdir(self) -> &'static str {
        match self {
            Self::Image => "images",
            Self::Audio => "audio",
            Self::Video => "video",
            Self::File => "files",
        }
    }
}

impl From<MediaKind> for AssetKind {
    fn from(kind: MediaKind) -> Self {
        match kind {
            MediaKind::Image => Self::Image,
            MediaKind::Audio => Self::Audio,
            MediaKind::Video => Self::Video,
        }
    }
}

const AUDIO_EXTENSIONS: [&str; 10] = [
    "wav", "mp3", "m4a", "aac", "flac", "aiff", "aif", "caf", "ogg", "oga",
];
const VIDEO_EXTENSIONS: [&str; 6] = ["mp4", "m4v", "mov", "webm", "mkv", "ogv"];

/// Whether `path` has an extension of a format [`super::AssetStore`] imports
/// (ASCII case-insensitive). The content is still probed on import.
#[must_use]
pub fn is_importable_media_path(path: &Path) -> bool {
    let Some(extension) = path.extension().and_then(|extension| extension.to_str()) else {
        return false;
    };
    let named = |candidate: &&str| extension.eq_ignore_ascii_case(candidate);
    pica_media::is_raster_extension(extension)
        || AUDIO_EXTENSIONS.iter().any(named)
        || VIDEO_EXTENSIONS.iter().any(named)
}

/// The extension stored files of this content get. Containers that serve
/// several sub-formats keep the source's own extension when it is one of them.
pub(crate) fn stored_extension(probe: &MediaProbe, source: &Path) -> &'static str {
    let video = probe.kind == MediaKind::Video;
    let own = source
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase);
    let pick = |choices: &[&'static str]| {
        own.as_deref()
            .and_then(|own| choices.iter().find(|choice| **choice == own).copied())
            .unwrap_or(choices[0])
    };
    match probe.container {
        Container::Wav => "wav",
        Container::MpegAudio => "mp3",
        Container::Aac => "aac",
        Container::Flac => "flac",
        Container::Aiff => pick(&["aiff", "aif"]),
        Container::Caf => "caf",
        Container::Ogg if video => "ogv",
        Container::Ogg => pick(&["ogg", "oga"]),
        Container::IsoBmff if video => pick(&["mp4", "m4v", "mov"]),
        Container::IsoBmff => "m4a",
        Container::Matroska => pick(&["webm", "mkv"]),
        Container::Png => "png",
        Container::Jpeg => pick(&["jpg", "jpeg"]),
        Container::Gif => "gif",
        Container::WebP => "webp",
        Container::Bmp => "bmp",
        Container::Svg => "svg",
    }
}

/// Sanitizes a generic attachment's extension to lowercase ASCII alphanumerics
/// (at most 16 bytes), returning an empty string when absent or unsafe.
pub(crate) fn sanitize_generic_extension(source: &Path) -> String {
    let Some(raw) = source.extension().and_then(|ext| ext.to_str()) else {
        return String::new();
    };
    if raw.is_empty() || raw.len() > 16 || !raw.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
        return String::new();
    }
    raw.to_ascii_lowercase()
}
