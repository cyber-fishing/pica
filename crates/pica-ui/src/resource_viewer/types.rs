use std::path::PathBuf;

use pica_workspace::{
    BinaryReason, ClassifiedResource, MediaProbeError, ResourceClass, WorkspacePath,
};
use rune::{AudioClip, AudioClipError, Pixels};

use crate::i18n::{tr, tr_fmt};
use crate::rich_islands::svg_raster::RasterizedSvg;

use super::{SWIPE_AXIS_LOCK, SWIPE_AXIS_RATIO, SWIPE_DISTANCE};

/// Whether `class` is a previewable media resource gated by the Media Preview plugin.
#[must_use]
pub(crate) fn is_media_class(class: &ResourceClass) -> bool {
    matches!(
        class,
        ResourceClass::Image(_) | ResourceClass::Audio(_) | ResourceClass::Video(_)
    )
}

/// Why a workspace path cannot be rendered as source text or previewed media.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum UnsupportedReason {
    /// Content is not safely editable as UTF-8 text.
    Binary(BinaryReason),
    /// The file no longer exists on disk.
    Missing,
    /// The path escapes the workspace sandbox or is hidden/ignored.
    Unsafe,
    /// The path is a directory or special file rather than a regular file.
    NotAFile,
    /// Reading the file failed with an I/O error.
    Io(String),
    /// The file changed mid-classification and failed freshness revalidation.
    Changed,
    /// The Media Preview official plugin is disabled in Settings.
    MediaDisabled,
}

impl UnsupportedReason {
    /// Stable localization key matching `crates/pica-ui/locales/ui.yml`.
    #[must_use]
    pub(crate) const fn locale_key(&self) -> &'static str {
        match self {
            Self::Binary(BinaryReason::InvalidUtf8) => "resource.binary_utf8",
            Self::Binary(BinaryReason::Nul) => "resource.binary_nul",
            Self::Binary(BinaryReason::TooLarge) => "resource.binary_large",
            Self::Missing => "media.missing",
            Self::Unsafe => "media.unsafe",
            Self::NotAFile => "resource.not_file",
            Self::Io(_) => "resource.io_error",
            Self::Changed => "resource.changed_while_opening",
            Self::MediaDisabled => "settings.plugin_enable_media_preview",
        }
    }

    /// Localized human-readable message for `path`.
    #[must_use]
    pub(crate) fn message(&self, path: &WorkspacePath) -> String {
        match self {
            Self::Changed => tr_fmt!(self.locale_key(), path => path.as_str()),
            _ => tr(self.locale_key()),
        }
    }

    /// Optional low-level diagnostic detail shown beneath the localized summary.
    #[must_use]
    pub(crate) fn detail(&self) -> Option<&str> {
        match self {
            Self::Io(detail) if !detail.trim().is_empty() => Some(detail.as_str()),
            _ => None,
        }
    }

    /// Whether offering a Retry button makes sense for this reason.
    #[must_use]
    pub(crate) const fn can_retry(&self) -> bool {
        matches!(self, Self::Io(_) | Self::Changed)
    }
}

/// Failure state from image decoding, media playback, or classification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ResourceFailure {
    /// Decoding a raster or SVG image failed.
    ImageDecode(String),
    /// This OS target has no playback backend for the media kind.
    PlatformNotSupported,
    /// The container was recognized, but the system cannot decode its codec.
    UnsupportedCodec(String),
    /// Opening the media stream failed or the file is damaged.
    Corrupt(String),
    /// Resource-level classification error or policy gate.
    Unsupported(UnsupportedReason),
}

impl ResourceFailure {
    /// Stable localization key matching `crates/pica-ui/locales/ui.yml`.
    #[must_use]
    pub(crate) const fn locale_key(&self) -> &'static str {
        match self {
            Self::ImageDecode(_) => "resource.image_failed",
            Self::PlatformNotSupported => "media.platform",
            Self::UnsupportedCodec(_) => "media.unsupported",
            Self::Corrupt(_) => "media.corrupt",
            Self::Unsupported(reason) => reason.locale_key(),
        }
    }

    /// Localized human-readable failure message.
    #[must_use]
    pub(crate) fn message(&self, path: &WorkspacePath) -> String {
        match self {
            Self::Unsupported(reason) => reason.message(path),
            _ => tr(self.locale_key()),
        }
    }

    /// Optional technical detail supplementing the localized message.
    #[must_use]
    pub(crate) fn detail(&self) -> Option<&str> {
        match self {
            Self::ImageDecode(m) | Self::UnsupportedCodec(m) | Self::Corrupt(m)
                if !m.trim().is_empty() =>
            {
                Some(m.as_str())
            }
            Self::Unsupported(reason) => reason.detail(),
            _ => None,
        }
    }

    /// Whether retrying can recover from this failure.
    #[must_use]
    pub(crate) const fn can_retry(&self) -> bool {
        match self {
            Self::ImageDecode(_) | Self::UnsupportedCodec(_) | Self::Corrupt(_) => true,
            Self::PlatformNotSupported => false,
            Self::Unsupported(reason) => reason.can_retry(),
        }
    }
}

/// Active mode of a standalone resource tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ResourceKind {
    /// Async content classification is running off the UI thread.
    Loading,
    /// Standalone raster or SVG image viewer.
    Image,
    /// Standalone audio player.
    Audio,
    /// Standalone video player.
    Video,
    /// Read-only binary, missing, unsafe, disabled, or unreadable file card.
    Unsupported(UnsupportedReason),
}

/// Actions emitted by the standalone resource viewer for the workbench shell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ResourceAction {
    /// Replace the active image tab with an adjacent image in the same folder.
    BrowseImage(WorkspacePath),
    /// The file now contains valid UTF-8 source text; reopen via text router.
    ReopenAsText(WorkspacePath),
    /// Open the canonical local file in the OS default application.
    OpenExternally(PathBuf),
    /// Reveal the canonical local file in the OS file manager.
    RevealInFileManager(PathBuf),
    /// Retry classification or media playback for the current resource.
    Retry,
}

/// Unified playback lifecycle state across `rune::Player` and `AudioClipPlayer`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum MediaPlaybackState {
    /// Headers or decoded PCM clip are still loading.
    Loading,
    /// Loaded and paused.
    Ready,
    /// Actively playing.
    Playing,
    /// Reached end of media.
    Ended,
    /// Playback failed with a classified [`ResourceFailure`].
    Failed(ResourceFailure),
}

/// Consistent UI snapshot of standalone audio/video playback state.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct MediaSnapshot {
    pub state: MediaPlaybackState,
    pub position_secs: f64,
    pub duration_secs: Option<f64>,
    pub natural_size: Option<(u32, u32)>,
    pub volume: f32,
    pub muted: bool,
    pub has_sound: bool,
}

/// Result of routing a keyboard event through [`ResourceTabState::handle_key_event`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct KeyOutcome {
    pub handled: bool,
    pub action: Option<ResourceAction>,
}

impl KeyOutcome {
    pub(super) const IGNORED: Self = Self {
        handled: false,
        action: None,
    };
    pub(super) const CONSUMED: Self = Self {
        handled: true,
        action: None,
    };
    pub(super) const fn action(action: ResourceAction) -> Self {
        Self {
            handled: true,
            action: Some(action),
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct ImageSwipe {
    pub(super) dx: f32,
    pub(super) dy: f32,
    pub(super) horizontal: bool,
}

impl ImageSwipe {
    pub(super) fn update(&mut self, dx: f32, dy: f32) -> Option<Result<isize, ()>> {
        self.dx += dx;
        self.dy += dy;
        let (abs_x, abs_y) = (self.dx.abs(), self.dy.abs());
        if !self.horizontal && abs_x.max(abs_y) >= SWIPE_AXIS_LOCK {
            if abs_y > abs_x * SWIPE_AXIS_RATIO {
                return Some(Err(()));
            }
            self.horizontal = abs_x > abs_y * SWIPE_AXIS_RATIO;
        }
        (self.horizontal && abs_x >= SWIPE_DISTANCE).then_some(Ok(if self.dx < 0.0 {
            1
        } else {
            -1
        }))
    }
}

pub(super) struct ClassifyOutcome {
    pub(super) generation: u64,
    pub(super) retried: bool,
    pub(super) result: Result<ClassifiedResource, MediaProbeError>,
    pub(super) adjacent_images: [Option<WorkspacePath>; 2],
}

pub(super) struct AudioOpenOutcome {
    pub(super) generation: u64,
    pub(super) result: Result<AudioClip, AudioClipError>,
}

pub(super) struct SvgRenderOutcome {
    pub(super) generation: u64,
    pub(super) result: Result<RasterizedSvg, String>,
}

pub(super) enum SvgImageState {
    Idle,
    Loading,
    Ready {
        pixels: Pixels,
        #[cfg(test)]
        pixel_size: [u32; 2],
        intrinsic_size: [f32; 2],
    },
    Failed(String),
}
