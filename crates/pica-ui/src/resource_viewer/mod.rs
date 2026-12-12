//! Standalone read-only workspace resource viewer and async resource router.
//!
//! Images, audio, video, and unsupported/binary files stay strictly outside
//! `DocumentSession` and `pica-buffer::Rope`. Large or unknown files are
//! classified off the UI thread via [`rune::Latest`] and
//! [`pica_workspace::ResourceClassifier`]; if an externally edited file becomes
//! valid UTF-8 source text, this viewer emits [`ResourceAction::ReopenAsText`].
//!
//! - **Images**: [`rune::ImageCache`] + [`rune_kit::Stage`] (`StageZoom`) and
//!   [`rune_kit::ImageZoom`] for 120 Hz zoom/pan/pinch, fit-to-pane controls,
//!   adjacent-image keyboard/swipe browsing via `MediaProber::adjacent_images`,
//!   and immediate pixel eviction when hidden.
//! - **Audio & Video**: cross-platform [`rune::Player`] (`El::video` for video,
//!   streaming audio on macOS/Windows) and [`rune::AudioClipPlayer`] (off-thread
//!   decoded PCM audio on Linux and headless silent sinks), with lazy open on
//!   show, auto-pause on hide, position preservation, keyboard shortcuts, and
//!   AccessKit labels.

mod loading;
mod media;
mod state;
mod types;
mod view;
mod view_media;

use std::time::Duration;

use rune::Icon;

/// Root element key for the standalone resource viewer pane.
pub(crate) const RESOURCE_VIEWER_KEY: &str = "resource-viewer";
/// Element key for the interactive image stage container.
pub(crate) const IMAGE_STAGE_KEY: &str = "resource-image-stage";
/// Element key for the previous adjacent image toolbar button.
pub(crate) const PREV_IMAGE_KEY: &str = "resource-image-prev";
/// Element key for the next adjacent image toolbar button.
pub(crate) const NEXT_IMAGE_KEY: &str = "resource-image-next";
/// Element key for the image zoom-out toolbar button.
pub(crate) const ZOOM_OUT_KEY: &str = "resource-image-zoom-out";
/// Element key for the image fit-to-pane / zoom-badge toolbar button.
pub(crate) const ZOOM_FIT_KEY: &str = "resource-image-zoom-fit";
/// Element key for the image zoom-in toolbar button.
pub(crate) const ZOOM_IN_KEY: &str = "resource-image-zoom-in";
/// Element key for the Reveal in File Manager button.
pub(crate) const REVEAL_KEY: &str = "resource-reveal";
/// Element key for the Open Externally button.
pub(crate) const OPEN_EXTERNAL_KEY: &str = "resource-open-external";
/// Element key for the Retry action button on failure cards.
pub(crate) const RETRY_KEY: &str = "resource-retry";
/// Element key for the media Play/Pause toggle button.
pub(crate) const MEDIA_PLAY_KEY: &str = "resource-media-play";
/// Element key for the media Mute/Unmute toggle button.
pub(crate) const MEDIA_MUTE_KEY: &str = "resource-media-mute";
/// Element key for the media playback progress scrub slider.
pub(crate) const MEDIA_PROGRESS_KEY: &str = "resource-media-progress";
/// Element key for the media output volume slider.
pub(crate) const MEDIA_VOLUME_KEY: &str = "resource-media-volume";

const MEDIA_POLL_INTERVAL: Duration = Duration::from_millis(33);
const ZOOM_STEP: f32 = 1.25;
const MIN_ZOOM: f32 = 0.25;
const MAX_ZOOM: f32 = 8.0;
const DEFAULT_VIEWPORT: [f32; 2] = [800.0, 520.0];
const SVG_RASTER_TARGET_PT: f32 = 1024.0;
const SWIPE_AXIS_LOCK: f32 = 12.0;
const SWIPE_DISTANCE: f32 = 64.0;
const SWIPE_AXIS_RATIO: f32 = 1.4;
const AUDIO_WAVEFORM_BARS: [f32; 24] = [
    0.26, 0.45, 0.72, 0.56, 0.88, 0.64, 0.38, 0.92, 0.76, 0.48, 0.62, 0.96, 0.80, 0.52, 0.68, 0.86,
    0.42, 0.74, 0.90, 0.58, 0.44, 0.66, 0.36, 0.28,
];

static ICON_PLAY: Icon = Icon {
    name: "pica-media-play",
    view: 16.0,
    body: r#"<path d="M5 3.5L13 8L5 12.5V3.5Z" fill="currentColor"/>"#,
};
static ICON_PAUSE: Icon = Icon {
    name: "pica-media-pause",
    view: 16.0,
    body: r#"<rect x="4.5" y="3.5" width="2.5" height="9" rx="0.75" fill="currentColor"/><rect x="9" y="3.5" width="2.5" height="9" rx="0.75" fill="currentColor"/>"#,
};
static ICON_VOLUME_ON: Icon = Icon {
    name: "pica-media-volume-on",
    view: 16.0,
    body: r#"<path d="M2.5 6H5.2L8.5 3.2V12.8L5.2 10H2.5V6Z" fill="currentColor"/><path d="M10.7 5.5A3.6 3.6 0 0 1 10.7 10.5M12.4 3.8A6 6 0 0 1 12.4 12.2" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" fill="none"/>"#,
};
static ICON_VOLUME_MUTE: Icon = Icon {
    name: "pica-media-volume-mute",
    view: 16.0,
    body: r#"<path d="M2.5 6H5.2L8.5 3.2V12.8L5.2 10H2.5V6Z" fill="currentColor"/><path d="M10.5 5.8L14 10.2M14 5.8L10.5 10.2" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/>"#,
};
static ICON_AUDIO_WAVE: Icon = Icon {
    name: "pica-resource-audio",
    view: 16.0,
    body: r#"<path d="M2.5 6.5V9.5M5.25 4.2V11.8M8 2.5V13.5M10.75 4.8V11.2M13.5 6.5V9.5" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/>"#,
};
static ICON_VIDEO_FRAME: Icon = Icon {
    name: "pica-resource-video",
    view: 16.0,
    body: r#"<rect x="2" y="3.5" width="12" height="9" rx="1.5" stroke="currentColor" stroke-width="1.25" fill="none"/><path d="M6.75 6L10.5 8L6.75 10V6Z" fill="currentColor"/>"#,
};
static ICON_EXTERNAL: Icon = Icon {
    name: "pica-resource-external",
    view: 16.0,
    body: r#"<path d="M9.5 2.5H13.5V6.5M13.5 2.5L7.5 8.5M12 9V12.5A1 1 0 0 1 11 13.5H3.5A1 1 0 0 1 2.5 12.5V5A1 1 0 0 1 3.5 4H7" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
static ICON_RETRY: Icon = Icon {
    name: "pica-resource-retry",
    view: 16.0,
    body: r#"<path d="M13 8A5 5 0 1 1 11.4 4.35M13 2.5V5.2H10.3" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

#[allow(unused_imports)]
pub(crate) use self::state::ResourceTabState;
#[allow(unused_imports)]
pub(crate) use self::types::{
    KeyOutcome, MediaPlaybackState, MediaSnapshot, ResourceAction, ResourceFailure, ResourceKind,
    UnsupportedReason, is_media_class,
};
#[allow(unused_imports)]
pub(crate) use self::view::view;

#[cfg(test)]
#[allow(unused_imports)]
use {
    crate::i18n::{tr, tr_fmt},
    crate::theme::{WorkbenchTheme, focus_color, frosted_surface},
    pica_media::{
        Command, Container, MediaKind, MediaProbe, format_clock, key_command, step_position,
        step_volume,
    },
    pica_workspace::{
        BinaryReason, ClassifiedResource, MediaProbeError, MediaProber, ResourceClass,
        ResourceClassifier, WorkspaceConfig, WorkspacePath,
    },
    rune::{
        AudioClip, AudioClipError, AudioClipPlayer, AudioOutputError, AudioOutputSpec,
        AudioOutputState, Cursor, El, GesturePhase, Image, ImageCache, Key, KeyEvent, Latest,
        MediaKey, Pixels, Player, PlayerState, SampleFormat, SurfaceFit, Tx, Waker, WheelEvent,
        col, el, icon, row, spacer, text,
    },
    rune_kit::{
        Badge, BadgeVariant, Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant,
        ImageZoom, Kit, Slider, Spinner, Stage, StageZoom, glyphs,
    },
    std::path::PathBuf,
    std::rc::Rc,
    std::sync::Arc,
};

#[cfg(test)]
#[path = "../resource_viewer_tests.rs"]
mod tests;
