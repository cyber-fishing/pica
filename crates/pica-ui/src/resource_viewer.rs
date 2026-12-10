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

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use pica_media::{
    Command, Container, MediaKind, MediaProbe, format_clock, key_command, step_position,
    step_volume,
};
use pica_workspace::{
    BinaryReason, ClassifiedResource, MediaProbeError, MediaProber, ResourceClass,
    ResourceClassifier, WorkspaceConfig, WorkspacePath,
};
use rune::{
    AudioClip, AudioClipError, AudioClipPlayer, AudioOutputError, AudioOutputSpec,
    AudioOutputState, Cursor, El, GesturePhase, Icon, Image, ImageCache, Key, KeyEvent, Latest,
    MediaKey, Player, PlayerState, SampleFormat, SurfaceFit, Tx, Waker, WheelEvent, col, el, icon,
    row, spacer, text,
};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant,
    ImageZoom, Kit, Slider, Spinner, Stage, StageZoom, glyphs,
};

use crate::i18n::{text as i18n_text, tr};
use crate::theme::{WorkbenchTheme, focus_color, frosted_surface};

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
            Self::Changed => i18n_text(
                self.locale_key(),
                &[("path".to_owned(), path.as_str().to_owned())],
                &format!("{} changed while it was opening", path.as_str()),
            ),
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
    /// Content is not a recognized audio or video stream.
    Unrecognised,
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
            Self::Unrecognised => "media.unrecognised",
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
            Self::PlatformNotSupported | Self::Unrecognised => false,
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
    const IGNORED: Self = Self {
        handled: false,
        action: None,
    };
    const CONSUMED: Self = Self {
        handled: true,
        action: None,
    };
    const fn action(action: ResourceAction) -> Self {
        Self {
            handled: true,
            action: Some(action),
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct ImageSwipe {
    dx: f32,
    dy: f32,
    horizontal: bool,
}

impl ImageSwipe {
    fn update(&mut self, dx: f32, dy: f32) -> Option<Result<isize, ()>> {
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

struct ClassifyOutcome {
    generation: u64,
    retried: bool,
    result: Result<ClassifiedResource, MediaProbeError>,
    adjacent_images: [Option<WorkspacePath>; 2],
}

struct AudioOpenOutcome {
    generation: u64,
    result: Result<AudioClip, AudioClipError>,
}

/// Pane-local state for one standalone read-only workspace resource tab.
pub(crate) struct ResourceTabState {
    workspace_root: PathBuf,
    config: WorkspaceConfig,
    /// Workspace-relative sandboxed path of this resource.
    pub(crate) path: WorkspacePath,
    /// Canonical or workspace-joined filesystem path of this resource.
    pub(crate) abs_path: PathBuf,
    kind: ResourceKind,
    probe: Option<MediaProbe>,
    media_preview_enabled: bool,
    /// Monotonic generation token invalidating stale async worker results.
    pub(crate) generation: u64,
    /// Whether this tab is currently visible in its pane.
    pub(crate) visible: bool,
    /// Last observed playback position in seconds, preserved across hide/refresh/rename.
    pub(crate) saved_position_secs: f64,
    pending_seek_secs: Option<f64>,
    pending_play: bool,
    scrubbing_position: Option<f64>,
    volume: f32,
    muted: bool,
    /// Ordered adjacent images in the same folder (including `self.path` when known).
    pub(crate) adjacent_images: Vec<WorkspacePath>,
    /// Embedded pane zoom/pan controller for [`rune_kit::Stage`].
    pub(crate) stage_zoom: StageZoom,
    /// Spring-animated zoom controller stepped via [`rune_kit::ImageZoom::poll`].
    pub(crate) image_zoom: ImageZoom,
    zoom_factor: f32,
    viewport_size: [f32; 2],
    scale_factor: f32,
    image_swipe: Option<ImageSwipe>,
    /// Native Rune video/audio player (video everywhere; streaming audio on macOS/Windows).
    pub(crate) player: Option<Player>,
    audio_clip_player: Option<AudioClipPlayer>,
    audio_clip_error: Option<ResourceFailure>,
    /// Content-addressed Rune image cache, dropped whenever the tab is hidden.
    pub(crate) image_cache: Option<ImageCache>,
    decoded_image: Option<Image>,
    /// Tracks whether `poll()` already signaled a repaint once `decoded_image` settled.
    image_ready_reported: bool,
    /// Runtime waker forwarded to async workers, image decodes, and media players.
    pub(crate) waker: Option<Waker>,
    last_media_clock: f64,
    last_poll_tick: f64,
    classify_worker: Latest<ClassifyOutcome>,
    audio_worker: Latest<AudioOpenOutcome>,
    pending_actions: Vec<ResourceAction>,
    prefer_silent_audio: bool,
}

impl ResourceTabState {
    /// Opens a resource tab with an optional [`Waker`] installed before classification starts.
    #[must_use]
    pub(crate) fn open_with_waker(
        workspace_root: PathBuf,
        config: WorkspaceConfig,
        path: WorkspacePath,
        media_preview_enabled: bool,
        visible: bool,
        waker: Option<Waker>,
    ) -> Self {
        let abs_path = workspace_root.join(path.as_str());
        let mut state = Self::new_skeleton(
            workspace_root,
            config,
            path,
            abs_path,
            ResourceKind::Loading,
            media_preview_enabled,
            visible,
        );
        if let Some(w) = waker {
            state.install_waker(w);
        }
        state.schedule_classify(false);
        state
    }

    /// Opens a resource tab and immediately starts off-thread classification.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn open(
        workspace_root: PathBuf,
        config: WorkspaceConfig,
        path: WorkspacePath,
        media_preview_enabled: bool,
        visible: bool,
    ) -> Self {
        Self::open_with_waker(
            workspace_root,
            config,
            path,
            media_preview_enabled,
            visible,
            None,
        )
    }

    /// Creates a tab from an already-completed [`ClassifiedResource`],
    /// optionally restoring `saved_position_secs` across split/session snapshots.
    #[must_use]
    pub(crate) fn from_classified(
        workspace_root: PathBuf,
        config: WorkspaceConfig,
        classified: ClassifiedResource,
        media_preview_enabled: bool,
        visible: bool,
        saved_position_secs: Option<f64>,
    ) -> Self {
        let mut state = Self::new_skeleton(
            workspace_root,
            config,
            classified.path.clone(),
            classified.real.clone(),
            ResourceKind::Loading,
            media_preview_enabled,
            visible,
        );
        if let Some(secs) = saved_position_secs.filter(|s| s.is_finite() && *s > 0.0) {
            state.saved_position_secs = secs;
            state.pending_seek_secs = Some(secs);
        }
        let adjacent_images = if matches!(classified.class, ResourceClass::Image(_)) {
            MediaProber::new(state.workspace_root.clone(), state.config)
                .adjacent_images(&state.path)
        } else {
            [None, None]
        };
        let generation = state.generation;
        state.apply_classification(ClassifyOutcome {
            generation,
            retried: false,
            result: Ok(classified),
            adjacent_images,
        });
        state
    }

    /// Creates a tab directly in a known [`UnsupportedReason`] state.
    #[must_use]
    pub(crate) fn unsupported(
        workspace_root: PathBuf,
        config: WorkspaceConfig,
        path: WorkspacePath,
        reason: UnsupportedReason,
        media_preview_enabled: bool,
        visible: bool,
    ) -> Self {
        let abs_path = workspace_root.join(path.as_str());
        Self::new_skeleton(
            workspace_root,
            config,
            path,
            abs_path,
            ResourceKind::Unsupported(reason),
            media_preview_enabled,
            visible,
        )
    }

    fn new_skeleton(
        workspace_root: PathBuf,
        config: WorkspaceConfig,
        path: WorkspacePath,
        abs_path: PathBuf,
        kind: ResourceKind,
        media_preview_enabled: bool,
        visible: bool,
    ) -> Self {
        Self {
            workspace_root,
            config,
            path,
            abs_path,
            kind,
            probe: None,
            media_preview_enabled,
            generation: 1,
            visible,
            saved_position_secs: 0.0,
            pending_seek_secs: None,
            pending_play: false,
            scrubbing_position: None,
            volume: 1.0,
            muted: false,
            adjacent_images: Vec::new(),
            stage_zoom: StageZoom::default(),
            image_zoom: ImageZoom::new(),
            zoom_factor: 1.0,
            viewport_size: DEFAULT_VIEWPORT,
            scale_factor: 2.0,
            image_swipe: None,
            player: None,
            audio_clip_player: None,
            audio_clip_error: None,
            image_cache: None,
            decoded_image: None,
            image_ready_reported: false,
            waker: None,
            last_media_clock: -1.0,
            last_poll_tick: 0.0,
            classify_worker: Latest::default(),
            audio_worker: Latest::default(),
            pending_actions: Vec::new(),
            prefer_silent_audio: false,
        }
    }

    /// Attaches the Rune runtime waker to all background workers and active players.
    pub(crate) fn install_waker(&mut self, waker: Waker) {
        self.classify_worker.set_waker(waker.clone());
        self.audio_worker.set_waker(waker.clone());
        if let Some(player) = &self.player {
            player.set_waker(waker.clone());
        }
        if let Some(clip) = &self.audio_clip_player {
            clip.set_waker(waker.clone());
        }
        self.waker = Some(waker);
    }

    #[must_use]
    pub(crate) fn path(&self) -> &WorkspacePath {
        &self.path
    }
    #[must_use]
    pub(crate) fn abs_path(&self) -> &PathBuf {
        &self.abs_path
    }
    #[must_use]
    pub(crate) fn kind(&self) -> &ResourceKind {
        &self.kind
    }
    #[must_use]
    pub(crate) fn probe(&self) -> Option<&MediaProbe> {
        self.probe.as_ref()
    }
    #[must_use]
    pub(crate) fn has_loaded_image(&self) -> bool {
        self.image_cache.is_some() && self.decoded_image.is_some()
    }
    #[must_use]
    pub(crate) fn has_active_player(&self) -> bool {
        self.player.is_some() || self.audio_clip_player.is_some()
    }

    #[must_use]
    pub(crate) fn is_loading(&self) -> bool {
        matches!(self.kind, ResourceKind::Loading)
            || self.classify_worker.is_pending()
            || self.audio_worker.is_pending()
    }

    #[must_use]
    pub(crate) fn media_kind(&self) -> Option<MediaKind> {
        match &self.kind {
            ResourceKind::Audio => Some(MediaKind::Audio),
            ResourceKind::Video => Some(MediaKind::Video),
            ResourceKind::Loading | ResourceKind::Image | ResourceKind::Unsupported(_) => None,
        }
    }

    #[must_use]
    pub(crate) fn resource_media_kind(&self) -> Option<MediaKind> {
        match &self.kind {
            ResourceKind::Image => Some(MediaKind::Image),
            _ => self.media_kind(),
        }
    }

    #[must_use]
    pub(crate) fn position(&self) -> Option<Duration> {
        self.media_kind()
            .map(|_| secs_to_duration(self.current_position_secs()))
    }

    pub(crate) fn set_adjacent_images(&mut self, images: Vec<WorkspacePath>) {
        self.adjacent_images = images;
    }

    pub(crate) fn set_viewport_size(&mut self, size: [f32; 2]) {
        if size[0].is_finite() && size[1].is_finite() && size[0] > 1.0 && size[1] > 1.0 {
            self.viewport_size = size;
        }
    }

    pub(crate) fn set_scale_factor(&mut self, scale: f32) {
        if scale.is_finite() && scale > 0.0 {
            self.scale_factor = scale.clamp(1.0, 4.0);
        }
    }

    /// Pops the next queued shell action (such as [`ResourceAction::ReopenAsText`]).
    #[must_use]
    pub(crate) fn take_action(&mut self) -> Option<ResourceAction> {
        (!self.pending_actions.is_empty()).then(|| self.pending_actions.remove(0))
    }

    /// Drains all queued shell actions emitted during classification or polling.
    #[must_use]
    pub(crate) fn drain_actions(&mut self) -> Vec<ResourceAction> {
        std::mem::take(&mut self.pending_actions)
    }

    /// Stable locale key summarizing loading or failure status (GPUI parity).
    #[must_use]
    pub(crate) fn status_locale_key(&self) -> Option<&'static str> {
        match &self.kind {
            ResourceKind::Loading => Some("media.loading"),
            ResourceKind::Unsupported(reason) => Some(reason.locale_key()),
            ResourceKind::Image => match &self.decoded_image {
                Some(img) if img.error().is_some() => Some("resource.image_failed"),
                Some(img) if img.is_ready() => None,
                _ => Some("resource.image_loading"),
            },
            ResourceKind::Audio | ResourceKind::Video => match self.media_snapshot().state {
                MediaPlaybackState::Loading => Some("media.loading"),
                MediaPlaybackState::Failed(failure) => Some(failure.locale_key()),
                MediaPlaybackState::Ready
                | MediaPlaybackState::Playing
                | MediaPlaybackState::Ended => None,
            },
        }
    }

    /// Hiding evicts `image_cache` and pauses active media while preserving
    /// `saved_position_secs`. Showing reloads images and lazily opens media
    /// players without ever auto-playing.
    pub(crate) fn set_visible(&mut self, visible: bool) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        if visible {
            if self.media_preview_enabled
                && matches!(
                    self.kind,
                    ResourceKind::Unsupported(UnsupportedReason::MediaDisabled)
                )
            {
                self.refresh();
                return;
            }
            match &self.kind {
                ResourceKind::Image => self.load_image(),
                ResourceKind::Audio | ResourceKind::Video => self.open_media_player(),
                ResourceKind::Loading | ResourceKind::Unsupported(_) => {}
            }
        } else {
            self.capture_position();
            if !self.has_active_player()
                && self.saved_position_secs > 0.0
                && self.media_kind().is_some()
            {
                self.pending_seek_secs = Some(self.saved_position_secs);
            }
            self.pause_media();
            self.pending_play = false;
            self.scrubbing_position = None;
            self.release_image();
            if self.audio_worker.is_pending() {
                self.audio_worker.cancel();
            }
        }
    }

    /// Applies changes to the Media Preview official plugin toggle.
    pub(crate) fn set_media_preview_enabled(&mut self, enabled: bool) {
        if self.media_preview_enabled == enabled {
            return;
        }
        self.media_preview_enabled = enabled;
        self.generation = self.generation.wrapping_add(1);
        if enabled {
            if self.visible
                && matches!(
                    self.kind,
                    ResourceKind::Unsupported(UnsupportedReason::MediaDisabled)
                )
            {
                self.refresh();
            }
        } else if matches!(
            self.kind,
            ResourceKind::Image | ResourceKind::Audio | ResourceKind::Video
        ) {
            self.release_media_players();
            self.release_image();
            self.kind = ResourceKind::Unsupported(UnsupportedReason::MediaDisabled);
        }
    }

    /// Updates the workspace-relative and absolute path after a file or folder rename.
    pub(crate) fn rebase_path(&mut self, next: WorkspacePath) {
        self.abs_path = self.workspace_root.join(next.as_str());
        self.path = next;
    }

    /// Reclassifies the resource from disk, dropping stale frames and errors first.
    pub(crate) fn refresh(&mut self) {
        self.capture_position();
        if self.saved_position_secs > 0.0 && self.media_kind().is_some() {
            self.pending_seek_secs = Some(self.saved_position_secs);
        }
        self.pending_play = false;
        self.scrubbing_position = None;
        self.release_media_players();
        self.release_image();
        self.reset_zoom_state();
        self.kind = ResourceKind::Loading;
        self.schedule_classify(false);
    }

    /// Updates the resource path after a workspace rename, keeping playback position.
    pub(crate) fn renamed(&mut self, new_path: WorkspacePath) {
        self.capture_position();
        self.path = new_path;
        self.abs_path = self.workspace_root.join(self.path.as_str());
        self.refresh();
    }

    /// Retries opening a failed media stream, image decode, or classification.
    pub(crate) fn retry(&mut self) {
        match &self.kind {
            ResourceKind::Audio | ResourceKind::Video => {
                self.pending_seek_secs = None;
                self.audio_clip_error = None;
                self.release_media_players();
                if self.visible {
                    self.open_media_player();
                }
            }
            ResourceKind::Image => {
                self.release_image();
                if self.visible {
                    self.load_image();
                }
            }
            ResourceKind::Loading | ResourceKind::Unsupported(_) => self.refresh(),
        }
    }

    /// Navigates to an explicit playback offset without inheriting live playback.
    pub(crate) fn navigate_to(&mut self, position_secs: Option<f64>) {
        self.pending_play = false;
        self.pause_media();
        if let Some(secs) = position_secs.filter(|s| s.is_finite() && *s >= 0.0) {
            self.saved_position_secs = secs;
            self.pending_seek_secs = Some(secs);
            if self.visible && self.media_kind().is_some() && !self.has_active_player() {
                self.open_media_player();
            }
            self.try_apply_pending_seek();
        }
    }

    /// Requests playback to start once the media player becomes ready ("Open and Play").
    pub(crate) fn start_playback(&mut self) {
        if self.visible && self.media_kind().is_some() {
            self.pending_play = true;
            if !self.has_active_player() {
                self.open_media_player();
            }
            self.try_apply_pending_play();
        }
    }

    /// Drains async workers, steps `image_zoom.poll(now, tx)`, updates playback
    /// clock, and arms 33 ms wakes only while actively playing or loading.
    pub(crate) fn poll(&mut self, now: f64, tx: &mut Tx) -> bool {
        let mut changed = false;
        if let Some(outcome) = self.classify_worker.take() {
            self.apply_classification(outcome);
            tx.instant();
            changed = true;
        }
        if let Some(outcome) = self.audio_worker.take() {
            self.apply_audio_decode(outcome);
            tx.instant();
            changed = true;
        }
        if !self.image_ready_reported
            && let Some(img) = &self.decoded_image
            && (img.is_ready() || img.error().is_some())
        {
            self.image_ready_reported = true;
            tx.instant();
            changed = true;
        }
        if self.image_zoom.gliding() && self.image_zoom.poll(now, tx) {
            changed = true;
        }
        if let Some(clip) = &self.audio_clip_player
            && !clip.take_events().is_empty()
        {
            changed = true;
        }
        if self.try_apply_pending_seek() {
            changed = true;
        }
        if self.try_apply_pending_play() {
            changed = true;
        }

        if self.visible && self.media_kind().is_some() {
            let snap = self.media_snapshot();
            if self.scrubbing_position.is_none()
                && matches!(
                    snap.state,
                    MediaPlaybackState::Ready
                        | MediaPlaybackState::Playing
                        | MediaPlaybackState::Ended
                )
            {
                self.saved_position_secs = snap.position_secs;
            }
            match snap.state {
                MediaPlaybackState::Playing => {
                    if (snap.position_secs - self.last_media_clock).abs() >= 0.02
                        || (now - self.last_poll_tick).abs() >= 0.1
                    {
                        self.last_media_clock = snap.position_secs;
                        self.last_poll_tick = now;
                        changed = true;
                    }
                    tx.wake_after(MEDIA_POLL_INTERVAL);
                }
                MediaPlaybackState::Loading
                    if self.has_active_player()
                        || self.pending_seek_secs.is_some()
                        || self.pending_play =>
                {
                    tx.wake_after(MEDIA_POLL_INTERVAL);
                }
                _ => {}
            }
        }
        changed
    }

    /// Returns the sibling image offset by `delta` (`-1` prev, `+1` next),
    /// strictly bounded to the folder without wrapping or overflowing.
    #[must_use]
    pub(crate) fn browse_adjacent(&self, delta: isize) -> Option<WorkspacePath> {
        self.adjacent_path(delta).cloned()
    }

    #[must_use]
    pub(crate) fn previous_image(&self) -> Option<&WorkspacePath> {
        self.adjacent_path(-1)
    }
    #[must_use]
    pub(crate) fn next_image(&self) -> Option<&WorkspacePath> {
        self.adjacent_path(1)
    }

    fn adjacent_path(&self, delta: isize) -> Option<&WorkspacePath> {
        if delta == 0 || self.adjacent_images.len() < 2 {
            return None;
        }
        let current =
            isize::try_from(self.adjacent_images.iter().position(|p| p == &self.path)?).ok()?;
        let target = usize::try_from(current.checked_add(delta)?).ok()?;
        self.adjacent_images.get(target)
    }

    /// Zooms the image in by one step (`1.25×`).
    pub(crate) fn zoom_in(&mut self, tx: &mut Tx) {
        self.stage_zoom.zoom_by(ZOOM_STEP, tx);
        self.image_zoom.zoom_in(tx);
        self.zoom_factor = (self.zoom_factor * ZOOM_STEP).clamp(MIN_ZOOM, MAX_ZOOM);
    }

    /// Zooms the image out by one step (`1 / 1.25×`).
    pub(crate) fn zoom_out(&mut self, tx: &mut Tx) {
        self.stage_zoom.zoom_by(1.0 / ZOOM_STEP, tx);
        self.image_zoom.zoom_out(tx);
        self.zoom_factor = (self.zoom_factor / ZOOM_STEP).clamp(MIN_ZOOM, MAX_ZOOM);
    }

    /// Resets image zoom and pan back to fit-to-pane.
    pub(crate) fn fit_image(&mut self, tx: &mut Tx) {
        self.stage_zoom.reset(tx);
        self.image_zoom.fit(tx);
        self.zoom_factor = 1.0;
    }

    #[must_use]
    pub(crate) fn is_image_zoomed(&self) -> bool {
        self.stage_zoom.zoomed() || self.image_zoom.zoomed()
    }

    #[must_use]
    pub(crate) fn image_zoom_percent(&self) -> u32 {
        let natural = self
            .decoded_image
            .as_ref()
            .and_then(image_natural_size)
            .unwrap_or(self.viewport_size);
        let is_svg = self
            .probe
            .as_ref()
            .is_some_and(|p| p.container == Container::Svg);
        let fit = (if is_svg { f32::INFINITY } else { 1.0 })
            .min((self.viewport_size[0] - 48.0).max(1.0) / natural[0].max(1.0))
            .min((self.viewport_size[1] - 48.0).max(1.0) / natural[1].max(1.0));
        let scale = if !self.stage_zoom.zoomed() && self.zoom_factor > 1.0 {
            1.0
        } else {
            self.zoom_factor
        };
        (fit * scale * 100.0).round().max(1.0) as u32
    }

    #[must_use]
    pub(crate) fn zoom_badge_label(&self) -> String {
        if !self.is_image_zoomed() && (self.zoom_factor - 1.0).abs() < 0.01 {
            tr("pdf.zoom_fit_page")
        } else {
            format!("{}%", self.image_zoom_percent())
        }
    }

    /// Horizontal trackpad swipe browsing when fitted; suppressed while zoomed.
    pub(crate) fn handle_image_wheel(&mut self, event: WheelEvent) -> Option<ResourceAction> {
        if self.kind != ResourceKind::Image || self.is_image_zoomed() {
            self.image_swipe = None;
            return None;
        }
        if !event.precise || event.momentum || event.mods.ctrl || event.mods.cmd {
            return None;
        }
        match event.phase {
            GesturePhase::Began => {
                self.image_swipe = Some(ImageSwipe::default());
                None
            }
            GesturePhase::Ended => {
                self.image_swipe = None;
                None
            }
            GesturePhase::Moved => match self
                .image_swipe
                .get_or_insert_with(ImageSwipe::default)
                .update(event.dx, event.dy)
            {
                Some(Ok(delta)) => {
                    self.image_swipe = None;
                    self.browse_adjacent(delta).map(ResourceAction::BrowseImage)
                }
                Some(Err(())) => {
                    self.image_swipe = None;
                    None
                }
                None => None,
            },
        }
    }

    /// Consistent snapshot of audio/video playback state across backends.
    #[must_use]
    pub(crate) fn media_snapshot(&self) -> MediaSnapshot {
        if let Some(clip) = &self.audio_clip_player {
            let state = match clip.state() {
                AudioOutputState::Playing | AudioOutputState::Draining => {
                    MediaPlaybackState::Playing
                }
                AudioOutputState::Paused => MediaPlaybackState::Ready,
                AudioOutputState::Ended => MediaPlaybackState::Ended,
                AudioOutputState::DeviceLost(err) => {
                    MediaPlaybackState::Failed(ResourceFailure::Corrupt(err))
                }
                _ => MediaPlaybackState::Ready,
            };
            let live_pos = clip.frame_position() as f64 / f64::from(clip.sample_rate().max(1));
            return MediaSnapshot {
                state,
                position_secs: self.scrubbing_position.unwrap_or(live_pos),
                duration_secs: Some(clip.duration().as_secs_f64()),
                natural_size: None,
                volume: clip.volume(),
                muted: clip.muted(),
                has_sound: true,
            };
        }
        if let Some(failure) = &self.audio_clip_error {
            return MediaSnapshot {
                state: MediaPlaybackState::Failed(failure.clone()),
                position_secs: self.saved_position_secs,
                duration_secs: None,
                natural_size: None,
                volume: self.volume,
                muted: self.muted,
                has_sound: true,
            };
        }
        if let Some(player) = &self.player {
            let state = match player.state() {
                PlayerState::Loading => MediaPlaybackState::Loading,
                PlayerState::Ready => MediaPlaybackState::Ready,
                PlayerState::Playing => MediaPlaybackState::Playing,
                PlayerState::Ended => MediaPlaybackState::Ended,
                PlayerState::Failed(msg) => MediaPlaybackState::Failed(classify_player_error(&msg)),
                _ => MediaPlaybackState::Loading,
            };
            return MediaSnapshot {
                state,
                position_secs: self.scrubbing_position.unwrap_or_else(|| player.time()),
                duration_secs: player.duration(),
                natural_size: player.natural_size(),
                volume: player.volume(),
                muted: player.muted(),
                has_sound: player.has_sound().unwrap_or(true),
            };
        }
        MediaSnapshot {
            state: MediaPlaybackState::Loading,
            position_secs: self.scrubbing_position.unwrap_or(self.saved_position_secs),
            duration_secs: None,
            natural_size: None,
            volume: self.volume,
            muted: self.muted,
            has_sound: true,
        }
    }

    pub(crate) fn toggle_play(&mut self, tx: &mut Tx) {
        if self.is_media_playing() {
            self.pause_media();
        } else {
            self.play_media();
            tx.wake_after(MEDIA_POLL_INTERVAL);
        }
    }

    pub(crate) fn play_media(&mut self) {
        if let Some(clip) = &self.audio_clip_player {
            clip.play();
        } else if let Some(player) = &self.player {
            player.play();
        }
    }

    pub(crate) fn pause_media(&mut self) {
        if let Some(clip) = &self.audio_clip_player {
            clip.pause();
        } else if let Some(player) = &self.player {
            player.pause();
        }
    }

    #[must_use]
    pub(crate) fn is_media_playing(&self) -> bool {
        self.audio_clip_player.as_ref().map_or_else(
            || self.player.as_ref().is_some_and(Player::is_playing),
            AudioClipPlayer::is_playing,
        )
    }

    pub(crate) fn seek_to_secs(&mut self, secs: f64, exact: bool) {
        let clamped = if secs.is_finite() {
            secs.clamp(
                0.0,
                self.media_snapshot().duration_secs.unwrap_or(f64::INFINITY),
            )
        } else {
            0.0
        };
        self.saved_position_secs = clamped;
        if let Some(clip) = &self.audio_clip_player {
            clip.seek(secs_to_duration(clamped));
        } else if let Some(player) = &self.player {
            if exact {
                player.seek(clamped);
            } else {
                player.seek_fast(clamped);
            }
        }
    }

    pub(crate) fn scrub_to(&mut self, secs: f64, done: bool, tx: &mut Tx) {
        self.scrubbing_position = (!done).then_some(secs.max(0.0));
        self.seek_to_secs(secs, done);
        tx.wake_after(MEDIA_POLL_INTERVAL);
    }

    pub(crate) fn cancel_scrub(&mut self) {
        self.scrubbing_position = None;
    }

    pub(crate) fn set_volume(&mut self, volume: f32) {
        if !volume.is_finite() {
            return;
        }
        self.volume = volume.clamp(0.0, 1.0);
        if self.volume > 0.0 && self.muted {
            self.muted = false;
        }
        if let Some(clip) = &self.audio_clip_player {
            clip.set_volume(self.volume);
            clip.set_muted(self.muted);
        } else if let Some(player) = &self.player {
            player.set_volume(self.volume);
            player.set_muted(self.muted);
        }
    }

    pub(crate) fn toggle_mute(&mut self) {
        self.muted = !self.muted;
        if let Some(clip) = &self.audio_clip_player {
            clip.set_muted(self.muted);
        } else if let Some(player) = &self.player {
            player.set_muted(self.muted);
        }
    }

    pub(crate) fn apply_media_command(&mut self, command: Command, tx: &mut Tx) {
        match command {
            Command::TogglePlay => self.toggle_play(tx),
            Command::ToggleMute => self.toggle_mute(),
            Command::SeekBy(delta) => {
                let snap = self.media_snapshot();
                let next = step_position(
                    secs_to_duration(snap.position_secs),
                    delta,
                    snap.duration_secs.map(secs_to_duration),
                );
                self.seek_to_secs(next.as_secs_f64(), true);
                tx.wake_after(MEDIA_POLL_INTERVAL);
            }
            Command::VolumeBy(delta) => self.set_volume(step_volume(self.volume, delta)),
        }
    }

    /// Routes keyboard events for image zoom/fit/prev/next and media controls.
    pub(crate) fn handle_key(&mut self, event: &KeyEvent, tx: &mut Tx) -> Option<ResourceAction> {
        self.handle_key_event(event, tx).action
    }

    /// Routes keyboard events and reports both consumption and shell actions.
    pub(crate) fn handle_key_event(&mut self, event: &KeyEvent, tx: &mut Tx) -> KeyOutcome {
        match &self.kind {
            ResourceKind::Image => self.handle_image_key(event, tx),
            ResourceKind::Audio | ResourceKind::Video => self.handle_media_key(event, tx),
            ResourceKind::Unsupported(reason) => {
                let m = event.mods;
                let bare = !m.cmd && !m.ctrl && !m.alt && !m.logo && !m.shift;
                if bare
                    && reason.can_retry()
                    && matches!(&event.key, Key::Text(t) if t.eq_ignore_ascii_case("r"))
                {
                    KeyOutcome::action(ResourceAction::Retry)
                } else {
                    KeyOutcome::IGNORED
                }
            }
            ResourceKind::Loading => KeyOutcome::IGNORED,
        }
    }

    fn handle_image_key(&mut self, event: &KeyEvent, tx: &mut Tx) -> KeyOutcome {
        let m = event.mods;
        let cmd_or_ctrl = m.cmd || m.ctrl;
        let alt_or_logo = m.alt || m.logo;
        let bare = !cmd_or_ctrl && !alt_or_logo && !m.shift;
        match &event.key {
            Key::Left if bare => self.browse_adjacent(-1).map_or(KeyOutcome::CONSUMED, |p| {
                KeyOutcome::action(ResourceAction::BrowseImage(p))
            }),
            Key::Right if bare => self.browse_adjacent(1).map_or(KeyOutcome::CONSUMED, |p| {
                KeyOutcome::action(ResourceAction::BrowseImage(p))
            }),
            Key::Escape if self.is_image_zoomed() => {
                self.fit_image(tx);
                KeyOutcome::CONSUMED
            }
            Key::Command('=' | '+') if !m.alt => {
                self.zoom_in(tx);
                KeyOutcome::CONSUMED
            }
            Key::Command('-' | '_') if !m.alt => {
                self.zoom_out(tx);
                KeyOutcome::CONSUMED
            }
            Key::Command('0') if !m.alt => {
                self.fit_image(tx);
                KeyOutcome::CONSUMED
            }
            Key::Text(t) if !cmd_or_ctrl && !alt_or_logo && (t == "+" || t == "=") => {
                self.zoom_in(tx);
                KeyOutcome::CONSUMED
            }
            Key::Text(t) if !cmd_or_ctrl && !alt_or_logo && (t == "-" || t == "_") => {
                self.zoom_out(tx);
                KeyOutcome::CONSUMED
            }
            Key::Text(t) if bare && t == "0" => {
                self.fit_image(tx);
                KeyOutcome::CONSUMED
            }
            _ => KeyOutcome::IGNORED,
        }
    }

    fn handle_media_key(&mut self, event: &KeyEvent, tx: &mut Tx) -> KeyOutcome {
        let m = event.mods;
        let other = m.cmd || m.ctrl || m.alt || m.logo;
        if event.key == Key::Escape && self.scrubbing_position.take().is_some() {
            return KeyOutcome::CONSUMED;
        }
        if !other
            && !m.shift
            && matches!(&event.key, Key::Text(t) if t.eq_ignore_ascii_case("r"))
            && matches!(self.media_snapshot().state, MediaPlaybackState::Failed(_))
        {
            self.retry();
            return KeyOutcome::action(ResourceAction::Retry);
        }
        if let Key::Media(media_key) = &event.key {
            return match media_key {
                MediaKey::PlayPause => {
                    self.toggle_play(tx);
                    KeyOutcome::CONSUMED
                }
                MediaKey::Play => {
                    self.play_media();
                    tx.wake_after(MEDIA_POLL_INTERVAL);
                    KeyOutcome::CONSUMED
                }
                MediaKey::Pause | MediaKey::Stop => {
                    self.pause_media();
                    KeyOutcome::CONSUMED
                }
                _ => KeyOutcome::IGNORED,
            };
        }
        let key_name = match &event.key {
            Key::Text(t) if t == " " => Some("space"),
            Key::Text(t) if t.eq_ignore_ascii_case("m") => Some("m"),
            Key::Left => Some("left"),
            Key::Right => Some("right"),
            Key::Up => Some("up"),
            Key::Down => Some("down"),
            _ => None,
        };
        if let Some(cmd) = key_name.and_then(|name| key_command(name, m.shift, other)) {
            self.apply_media_command(cmd, tx);
            KeyOutcome::CONSUMED
        } else {
            KeyOutcome::IGNORED
        }
    }

    fn schedule_classify(&mut self, retried: bool) {
        self.generation = self.generation.wrapping_add(1);
        let input = (
            self.generation,
            retried,
            self.workspace_root.clone(),
            self.config,
            self.path.clone(),
        );
        self.classify_worker.request(input, |(generation, retried, root, config, path)| {
            let result = ResourceClassifier::new(root.clone(), config).classify_explicit(&path);
            let adjacent_images = if matches!(&result, Ok(c) if matches!(c.class, ResourceClass::Image(_))) {
                MediaProber::new(root, config).adjacent_images(&path)
            } else {
                [None, None]
            };
            ClassifyOutcome { generation, retried, result, adjacent_images }
        });
    }

    fn apply_classification(&mut self, outcome: ClassifyOutcome) {
        if outcome.generation != self.generation {
            return;
        }
        if let Ok(classified) = &outcome.result
            && (classified.path != self.path || !classified.is_current())
        {
            if outcome.retried {
                self.kind = ResourceKind::Unsupported(UnsupportedReason::Changed);
                self.pending_seek_secs = None;
                self.saved_position_secs = 0.0;
            } else {
                self.schedule_classify(true);
            }
            return;
        }
        if !self.media_preview_enabled
            && outcome
                .result
                .as_ref()
                .is_ok_and(|c| is_media_class(&c.class))
        {
            self.kind = ResourceKind::Unsupported(UnsupportedReason::MediaDisabled);
            self.probe = None;
            self.pending_seek_secs = None;
            self.saved_position_secs = 0.0;
            return;
        }
        if !matches!(&outcome.result, Ok(c) if matches!(c.class, ResourceClass::Audio(_) | ResourceClass::Video(_)))
        {
            self.pending_seek_secs = None;
            self.saved_position_secs = 0.0;
        }
        match outcome.result {
            Ok(classified) => {
                self.abs_path = classified.real;
                match classified.class {
                    ResourceClass::Text(_) => {
                        self.probe = None;
                        self.kind = ResourceKind::Unsupported(UnsupportedReason::Changed);
                        self.pending_actions
                            .push(ResourceAction::ReopenAsText(classified.path));
                    }
                    ResourceClass::Image(probe) => {
                        self.probe = Some(probe);
                        self.kind = ResourceKind::Image;
                        self.adjacent_images = adjacent_list(&self.path, outcome.adjacent_images);
                        if self.visible {
                            self.load_image();
                        }
                    }
                    ResourceClass::Audio(probe) => {
                        self.probe = Some(probe);
                        self.kind = ResourceKind::Audio;
                        if self.visible {
                            self.open_media_player();
                        }
                    }
                    ResourceClass::Video(probe) => {
                        self.probe = Some(probe);
                        self.kind = ResourceKind::Video;
                        if self.visible {
                            self.open_media_player();
                        }
                    }
                    ResourceClass::Binary(reason) => {
                        self.probe = None;
                        self.kind = ResourceKind::Unsupported(UnsupportedReason::Binary(reason));
                    }
                }
            }
            Err(err) => {
                self.probe = None;
                self.kind = ResourceKind::Unsupported(match err {
                    MediaProbeError::Missing => UnsupportedReason::Missing,
                    MediaProbeError::Unsafe => UnsupportedReason::Unsafe,
                    MediaProbeError::NotAFile => UnsupportedReason::NotAFile,
                    MediaProbeError::Io(detail) => UnsupportedReason::Io(detail),
                    MediaProbeError::Unrecognised => {
                        UnsupportedReason::Io(tr("media.unrecognised"))
                    }
                });
            }
        }
    }

    fn load_image(&mut self) {
        if !self.visible || self.kind != ResourceKind::Image {
            return;
        }
        let waker = self
            .waker
            .clone()
            .unwrap_or_else(|| Arc::new(|| {}) as Waker);
        let cache = self
            .image_cache
            .get_or_insert_with(|| ImageCache::new(waker));
        self.decoded_image =
            Some(cache.file(&self.abs_path, SVG_RASTER_TARGET_PT, self.scale_factor));
        self.image_ready_reported = false;
    }

    fn release_image(&mut self) {
        self.decoded_image = None;
        self.image_ready_reported = false;
        self.image_cache = None;
        self.image_swipe = None;
    }

    fn reset_zoom_state(&mut self) {
        self.stage_zoom = StageZoom::default();
        self.image_zoom.reset();
        self.zoom_factor = 1.0;
        self.image_swipe = None;
    }

    fn open_media_player(&mut self) {
        if !self.visible {
            return;
        }
        match &self.kind {
            ResourceKind::Video if self.player.is_none() => {
                let player = Player::file(self.abs_path.clone());
                self.configure_player(&player);
                player.preload();
                self.player = Some(player);
            }
            ResourceKind::Audio if self.player.is_none() && self.audio_clip_player.is_none() => {
                if self.prefer_silent_audio
                    || cfg!(not(any(target_os = "macos", target_os = "windows")))
                {
                    self.start_audio_clip_decode();
                } else {
                    let player = Player::audio(self.abs_path.clone());
                    self.configure_player(&player);
                    self.player = Some(player);
                }
            }
            _ => {}
        }
    }

    fn configure_player(&self, player: &Player) {
        player.set_muted(self.muted);
        player.set_volume(self.volume);
        if let Some(waker) = &self.waker {
            player.set_waker(waker.clone());
        }
    }

    fn start_audio_clip_decode(&mut self) {
        if self.audio_worker.is_pending() || self.audio_clip_error.is_some() {
            return;
        }
        let input = (self.generation, self.abs_path.clone());
        self.audio_worker
            .request(input, |(generation, path)| AudioOpenOutcome {
                generation,
                result: AudioClip::from_file(&path),
            });
    }

    fn apply_audio_decode(&mut self, outcome: AudioOpenOutcome) {
        if outcome.generation != self.generation
            || !self.visible
            || self.kind != ResourceKind::Audio
        {
            return;
        }
        match outcome.result {
            Ok(clip) => {
                let mut spec =
                    AudioOutputSpec::new(SampleFormat::F32, clip.sample_rate(), clip.channels())
                        .volume(self.volume)
                        .muted(self.muted)
                        .app_name("Pica")
                        .stream_name(self.path.file_name());
                if let Some(waker) = &self.waker {
                    spec = spec.waker(waker.clone());
                }
                let opened = if self.prefer_silent_audio {
                    AudioClipPlayer::open_silent_with_spec(clip, spec)
                } else {
                    AudioClipPlayer::open_with_spec(clip, spec)
                };
                match opened {
                    Ok(clip_player) => {
                        self.audio_clip_error = None;
                        self.audio_clip_player = Some(clip_player);
                        let _ = self.try_apply_pending_seek();
                        let _ = self.try_apply_pending_play();
                    }
                    Err(err) => self.audio_clip_error = Some(audio_output_error_to_failure(err)),
                }
            }
            Err(err) => self.audio_clip_error = Some(audio_clip_error_to_failure(err)),
        }
    }

    fn release_media_players(&mut self) {
        self.audio_worker.cancel();
        if let Some(player) = self.player.take() {
            player.pause();
        }
        if let Some(clip) = self.audio_clip_player.take() {
            clip.pause();
        }
        self.audio_clip_error = None;
    }

    fn capture_position(&mut self) {
        if self.media_kind().is_some() && self.has_active_player() {
            let pos = self.current_position_secs();
            if pos.is_finite() && pos >= 0.0 {
                self.saved_position_secs = pos;
            }
        }
    }

    fn current_position_secs(&self) -> f64 {
        if let Some(clip) = &self.audio_clip_player {
            clip.frame_position() as f64 / f64::from(clip.sample_rate().max(1))
        } else if let Some(player) = &self.player {
            player.time()
        } else {
            self.saved_position_secs
        }
    }

    fn try_apply_pending_seek(&mut self) -> bool {
        let Some(target) = self.pending_seek_secs else {
            return false;
        };
        let snap = self.media_snapshot();
        match snap.state {
            MediaPlaybackState::Ready | MediaPlaybackState::Playing | MediaPlaybackState::Ended => {
                if let Some(dur) = snap.duration_secs.filter(|d| d.is_finite() && *d > 0.0) {
                    self.pending_seek_secs = None;
                    self.seek_to_secs(target.clamp(0.0, dur), true);
                    true
                } else {
                    false
                }
            }
            MediaPlaybackState::Failed(_) => {
                self.pending_seek_secs = None;
                false
            }
            MediaPlaybackState::Loading => false,
        }
    }

    fn try_apply_pending_play(&mut self) -> bool {
        if !self.pending_play {
            return false;
        }
        match self.media_snapshot().state {
            MediaPlaybackState::Ready | MediaPlaybackState::Ended => {
                self.pending_play = false;
                self.play_media();
                true
            }
            MediaPlaybackState::Playing | MediaPlaybackState::Failed(_) => {
                self.pending_play = false;
                false
            }
            MediaPlaybackState::Loading => false,
        }
    }
}

type StateLens<S> = Rc<dyn for<'a> Fn(&'a mut S) -> &'a mut ResourceTabState>;
type ActionCallback<S> = Rc<dyn Fn(&mut S, ResourceAction, &mut Tx)>;

/// Renders the standalone resource viewer for `state` (image stage, audio/video
/// player, loading spinner, or localized unsupported/failure card).
#[must_use]
pub(crate) fn view<S: 'static>(
    state: &ResourceTabState,
    theme: WorkbenchTheme,
    lens: impl for<'a> Fn(&'a mut S) -> &'a mut ResourceTabState + 'static,
    on_action: impl Fn(&mut S, ResourceAction, &mut Tx) + 'static,
) -> El {
    let kit = theme.kit();
    let lens: StateLens<S> = Rc::new(lens);
    let on_action: ActionCallback<S> = Rc::new(on_action);
    let (key_lens, key_action) = (Rc::clone(&lens), Rc::clone(&on_action));

    let header = header_bar(state, theme, &kit, &lens, &on_action);
    let body = match &state.kind {
        ResourceKind::Loading => loading_body(theme, &kit, tr("media.loading")),
        ResourceKind::Image => image_body(state, theme, &kit, &lens, &on_action),
        ResourceKind::Audio | ResourceKind::Video => {
            media_body(state, theme, &kit, &lens, &on_action)
        }
        ResourceKind::Unsupported(reason) => failure_card(
            state,
            &ResourceFailure::Unsupported(reason.clone()),
            theme,
            &kit,
            &lens,
            &on_action,
        ),
    };

    col()
        .key(RESOURCE_VIEWER_KEY)
        .role("region")
        .label(viewer_a11y_label(state))
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .fill(theme.canvas)
        .focusable(true)
        .focus_on_press()
        .focus_ring(1.5, 1.0, focus_color(theme))
        .on_key(move |s: &mut S, event: &KeyEvent, tx: &mut Tx| {
            let outcome = key_lens(s).handle_key_event(event, tx);
            if let Some(action) = outcome.action {
                key_action(s, action, tx);
            }
            outcome.handled
        })
        .child(header)
        .child(el().w_full().h(1.0).fill(theme.rule).a11y_hidden())
        .child(body)
}

fn header_bar<S: 'static>(
    state: &ResourceTabState,
    theme: WorkbenchTheme,
    kit: &Kit,
    lens: &StateLens<S>,
    on_action: &ActionCallback<S>,
) -> El {
    let kind_icon = match &state.kind {
        ResourceKind::Image => &glyphs::FILE_IMAGE,
        ResourceKind::Audio => &ICON_AUDIO_WAVE,
        ResourceKind::Video => &ICON_VIDEO_FRAME,
        ResourceKind::Loading => &glyphs::FILE,
        ResourceKind::Unsupported(_) => &glyphs::WARNING,
    };

    let mut left = row()
        .key("resource-header-left")
        .items_center()
        .gap(8.0)
        .grow(1.0)
        .min_w(0.0)
        .child(icon(kind_icon, 16.0).color(theme.muted).a11y_hidden())
        .child(
            text(state.path.file_name())
                .key("resource-header-title")
                .font(theme.ui)
                .color(theme.ink)
                .truncate(),
        );

    if let Some(probe) = &state.probe {
        left = left.child(
            Badge::new(container_badge_label(probe.container))
                .variant(BadgeVariant::Neutral)
                .mono()
                .build(kit)
                .key("resource-format-badge"),
        );
    }
    let dims = match &state.kind {
        ResourceKind::Image => state
            .decoded_image
            .as_ref()
            .and_then(Image::size)
            .map(|[w, h]| (w, h)),
        ResourceKind::Video => state.media_snapshot().natural_size,
        _ => None,
    };
    if let Some((w, h)) = dims {
        left = left.child(
            Badge::new(format!("{w} × {h}"))
                .variant(BadgeVariant::Subtle)
                .mono()
                .build(kit)
                .key("resource-dimensions-badge"),
        );
    }

    let mut right = row().key("resource-header-actions").items_center().gap(4.0);
    if state.kind == ResourceKind::Image {
        let (prev, next) = (state.previous_image().cloned(), state.next_image().cloned());
        if prev.is_some() || next.is_some() {
            let (prev_act, next_act) = (Rc::clone(on_action), Rc::clone(on_action));
            let (prev_off, next_off) = (prev.is_none(), next.is_none());
            right = right
                .child(
                    IconButton::new(&glyphs::CHEVRON_LEFT)
                        .variant(IconButtonVariant::GhostMuted)
                        .label(tr("resource.previous_image"))
                        .disabled(prev_off)
                        .on_press_tx(move |s: &mut S, tx| {
                            if let Some(p) = prev.clone() {
                                prev_act(s, ResourceAction::BrowseImage(p), tx);
                            }
                        })
                        .build(kit)
                        .key(PREV_IMAGE_KEY),
                )
                .child(
                    IconButton::new(&glyphs::CHEVRON_RIGHT)
                        .variant(IconButtonVariant::GhostMuted)
                        .label(tr("resource.next_image"))
                        .disabled(next_off)
                        .on_press_tx(move |s: &mut S, tx| {
                            if let Some(p) = next.clone() {
                                next_act(s, ResourceAction::BrowseImage(p), tx);
                            }
                        })
                        .build(kit)
                        .key(NEXT_IMAGE_KEY),
                )
                .child(header_divider(theme));
        }

        let (out_lens, fit_lens, in_lens) = (Rc::clone(lens), Rc::clone(lens), Rc::clone(lens));
        right = right
            .child(
                IconButton::new(&glyphs::MINUS)
                    .variant(IconButtonVariant::GhostMuted)
                    .label(tr("menu.zoom_out"))
                    .on_press_tx(move |s: &mut S, tx| out_lens(s).zoom_out(tx))
                    .build(kit)
                    .key(ZOOM_OUT_KEY),
            )
            .child(
                Button::new(state.zoom_badge_label())
                    .variant(ButtonVariant::GhostMuted)
                    .control_size(ControlSize::Small)
                    .help(tr("pdf.zoom_fit_page"))
                    .on_press_tx(move |s: &mut S, tx| fit_lens(s).fit_image(tx))
                    .build(kit)
                    .key(ZOOM_FIT_KEY),
            )
            .child(
                IconButton::new(&glyphs::PLUS)
                    .variant(IconButtonVariant::GhostMuted)
                    .label(tr("menu.zoom_in"))
                    .on_press_tx(move |s: &mut S, tx| in_lens(s).zoom_in(tx))
                    .build(kit)
                    .key(ZOOM_IN_KEY),
            )
            .child(header_divider(theme));
    }

    let (reveal_path, open_path) = (state.abs_path.clone(), state.abs_path.clone());
    let (reveal_act, open_act) = (Rc::clone(on_action), Rc::clone(on_action));
    right = right
        .child(
            IconButton::new(&glyphs::FOLDER)
                .variant(IconButtonVariant::GhostMuted)
                .label(tr("files.show_in_file_manager"))
                .on_press_tx(move |s: &mut S, tx| {
                    reveal_act(
                        s,
                        ResourceAction::RevealInFileManager(reveal_path.clone()),
                        tx,
                    );
                })
                .build(kit)
                .key(REVEAL_KEY),
        )
        .child(
            IconButton::new(&ICON_EXTERNAL)
                .variant(IconButtonVariant::GhostMuted)
                .label(tr("files.open_entry"))
                .on_press_tx(move |s: &mut S, tx| {
                    open_act(s, ResourceAction::OpenExternally(open_path.clone()), tx);
                })
                .build(kit)
                .key(OPEN_EXTERNAL_KEY),
        );

    row()
        .key("resource-header")
        .w_full()
        .h(44.0)
        .px(16.0)
        .gap(12.0)
        .items_center()
        .justify_between()
        .fill(theme.paper)
        .child(left)
        .child(right)
}

fn header_divider(theme: WorkbenchTheme) -> El {
    el().w(1.0).h(16.0).mx(2.0).fill(theme.rule).a11y_hidden()
}

fn loading_body(theme: WorkbenchTheme, kit: &Kit, label: String) -> El {
    col()
        .key("resource-loading")
        .grow(1.0)
        .w_full()
        .min_h(0.0)
        .center()
        .gap(12.0)
        .fill(theme.canvas)
        .child(Spinner::new().size(24.0).color(theme.accent).build(kit))
        .child(text(label).font(theme.ui).color(theme.muted))
}

fn image_body<S: 'static>(
    state: &ResourceTabState,
    theme: WorkbenchTheme,
    kit: &Kit,
    lens: &StateLens<S>,
    on_action: &ActionCallback<S>,
) -> El {
    let Some(img) = &state.decoded_image else {
        return loading_body(theme, kit, tr("resource.image_loading"));
    };
    if let Some(error) = img.error() {
        return failure_card(
            state,
            &ResourceFailure::ImageDecode(error.to_string()),
            theme,
            kit,
            lens,
            on_action,
        );
    }
    let Some(natural) = image_natural_size(img) else {
        return loading_body(theme, kit, tr("resource.image_loading"));
    };

    let pixels_el = el()
        .key("resource-image-pixels")
        .role("img")
        .label(state.path.file_name().to_owned())
        .pixels(img.pixels());
    let is_svg = state
        .probe
        .as_ref()
        .is_some_and(|p| p.container == Container::Svg);
    let stage_lens = Rc::clone(lens);
    let stage = Stage::new(
        move |s: &mut S| &mut stage_lens(s).stage_zoom,
        natural,
        pixels_el,
    )
    .grows(is_svg)
    .labels(
        tr("menu.zoom_in"),
        tr("menu.zoom_out"),
        tr("pdf.zoom_fit_page"),
        tr("resource.image"),
    )
    .build(&state.stage_zoom, kit, state.viewport_size);

    let (layout_lens, wheel_lens, wheel_action) =
        (Rc::clone(lens), Rc::clone(lens), Rc::clone(on_action));
    col()
        .key(IMAGE_STAGE_KEY)
        .grow(1.0)
        .w_full()
        .min_h(0.0)
        .on_layout_tx(move |s: &mut S, rect, tx| {
            let tab = layout_lens(s);
            let prev = tab.viewport_size;
            if (prev[0] - rect[2]).abs() < 0.5 && (prev[1] - rect[3]).abs() < 0.5 {
                tx.live_only();
            } else {
                tab.set_viewport_size([rect[2], rect[3]]);
            }
        })
        .on_wheel(move |s: &mut S, ev, tx| {
            if let Some(action) = wheel_lens(s).handle_image_wheel(ev) {
                wheel_action(s, action, tx);
                true
            } else {
                false
            }
        })
        .child(stage)
}

fn media_body<S: 'static>(
    state: &ResourceTabState,
    theme: WorkbenchTheme,
    kit: &Kit,
    lens: &StateLens<S>,
    on_action: &ActionCallback<S>,
) -> El {
    let snap = state.media_snapshot();
    if let MediaPlaybackState::Failed(failure) = &snap.state {
        return failure_card(state, failure, theme, kit, lens, on_action);
    }

    let is_video = state.kind == ResourceKind::Video;
    let max_w = if is_video { 960.0 } else { 560.0 };
    let surface_section = if is_video {
        let toggle_lens = Rc::clone(lens);
        let mut frame = col()
            .key("resource-video-stage")
            .w_full()
            .max_w(max_w)
            .grow(1.0)
            .min_h(220.0)
            .radius(10.0)
            .fill(theme.sunken)
            .border(1.0, theme.rule)
            .clip_rounded(10.0);
        if let Some(player) = &state.player {
            frame = frame.child(
                el().key("resource-video-surface")
                    .w_full()
                    .h_full()
                    .video(player, SurfaceFit::Fit)
                    .cursor(Cursor::Pointer)
                    .role("button")
                    .label(tr(if snap.state == MediaPlaybackState::Playing {
                        "media.pause"
                    } else {
                        "media.play"
                    }))
                    .on_press_tx(move |s: &mut S, tx| toggle_lens(s).toggle_play(tx)),
            );
        } else {
            frame = frame.child(loading_body(theme, kit, tr("media.loading")));
        }
        frame
    } else {
        audio_header_card(state, &snap, theme, kit)
    };

    col()
        .key("resource-media-body")
        .grow(1.0)
        .w_full()
        .min_h(0.0)
        .px(24.0)
        .py(24.0)
        .gap(16.0)
        .items_center()
        .justify_center()
        .fill(theme.canvas)
        .child(surface_section)
        .child(media_controls_bar(
            &snap,
            &player_a11y_label(state),
            max_w,
            theme,
            kit,
            lens,
        ))
}

fn audio_header_card(
    state: &ResourceTabState,
    snap: &MediaSnapshot,
    theme: WorkbenchTheme,
    kit: &Kit,
) -> El {
    let status_badge = match &snap.state {
        MediaPlaybackState::Loading => {
            Badge::new(tr("media.loading")).variant(BadgeVariant::Subtle)
        }
        MediaPlaybackState::Playing => Badge::new(tr("media.play")).variant(BadgeVariant::Accent),
        MediaPlaybackState::Ready => Badge::new(tr("media.pause")).variant(BadgeVariant::Neutral),
        MediaPlaybackState::Ended => Badge::new(tr("resource.audio")).variant(BadgeVariant::Subtle),
        MediaPlaybackState::Failed(_) => {
            Badge::new(tr("media.corrupt")).variant(BadgeVariant::Danger)
        }
    };
    let progress = snap
        .duration_secs
        .filter(|d| d.is_finite() && *d > 0.0)
        .map_or(0.0, |d| (snap.position_secs / d).clamp(0.0, 1.0) as f32);

    let mut waveform = row()
        .key("resource-audio-waveform")
        .w_full()
        .h(44.0)
        .gap(4.0)
        .items_center()
        .justify_center()
        .a11y_hidden();
    let total_bars = AUDIO_WAVEFORM_BARS.len() as f32;
    for (idx, amp) in AUDIO_WAVEFORM_BARS.iter().enumerate() {
        let lit = (idx as f32 / total_bars) <= progress && progress > 0.0;
        let color = if lit {
            theme.accent
        } else {
            theme.muted.alpha(if theme.dark { 0.30 } else { 0.24 })
        };
        waveform = waveform.child(
            el().key(format!("wave-bar-{idx}"))
                .w(4.0)
                .h((amp * 36.0).max(6.0))
                .radius(2.0)
                .fill(color),
        );
    }

    col()
        .key("resource-audio-card")
        .w_full()
        .max_w(560.0)
        .px(24.0)
        .py(20.0)
        .gap(16.0)
        .radius(12.0)
        .fill(theme.paper)
        .border(1.0, theme.rule)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(14.0)
                .child(
                    row()
                        .size(48.0, 48.0)
                        .radius(10.0)
                        .center()
                        .fill(theme.accent.alpha(if theme.dark { 0.18 } else { 0.11 }))
                        .a11y_hidden()
                        .child(icon(&ICON_AUDIO_WAVE, 24.0).color(theme.accent)),
                )
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(4.0)
                        .child(
                            text(state.path.file_name())
                                .font(theme.ui)
                                .color(theme.ink)
                                .truncate(),
                        )
                        .child(
                            text(audio_subtitle(state))
                                .font(theme.detail)
                                .color(theme.muted)
                                .truncate(),
                        ),
                )
                .child(status_badge.build(kit).key("resource-audio-status")),
        )
        .child(waveform)
}

fn media_controls_bar<S: 'static>(
    snap: &MediaSnapshot,
    player_label: &str,
    max_width: f32,
    theme: WorkbenchTheme,
    kit: &Kit,
    lens: &StateLens<S>,
) -> El {
    let clock_font = theme.detail.mono().features("'tnum' 1");
    let cur_clock = format_clock(secs_to_duration(snap.position_secs));
    let total_clock = snap
        .duration_secs
        .map(secs_to_duration)
        .map_or_else(|| "--:--".to_owned(), format_clock);
    let has_duration = snap.duration_secs.is_some_and(|d| d.is_finite() && d > 0.0);
    let duration_max = snap
        .duration_secs
        .filter(|d| d.is_finite() && *d > 0.0)
        .map_or(1.0_f32, |d| d as f32);
    let slider_pos = if has_duration {
        (snap.position_secs as f32).clamp(0.0, duration_max)
    } else {
        0.0
    };

    let (scrub_lens, cancel_lens) = (Rc::clone(lens), Rc::clone(lens));
    let progress_slider = Slider::new(MEDIA_PROGRESS_KEY, slider_pos)
        .range(0.0..=duration_max)
        .knobless()
        .keyboard_step(5.0)
        .label(tr("media.progress"))
        .hide_label()
        .value_text(format!("{cur_clock} / {total_clock}"))
        .fill()
        .disabled(!has_duration)
        .on_change_tx(move |s: &mut S, secs, done, tx| {
            scrub_lens(s).scrub_to(f64::from(secs), done, tx)
        })
        .on_cancel_tx(move |s: &mut S, _| cancel_lens(s).cancel_scrub())
        .build(kit);

    let playing = snap.state == MediaPlaybackState::Playing;
    let play_lens = Rc::clone(lens);
    let play_btn = IconButton::new(if playing { &ICON_PAUSE } else { &ICON_PLAY })
        .variant(IconButtonVariant::Contrast)
        .control_size(ControlSize::Large)
        .label(tr(if playing { "media.pause" } else { "media.play" }))
        .shortcut("Space")
        .disabled(snap.state == MediaPlaybackState::Loading)
        .on_press_tx(move |s: &mut S, tx| play_lens(s).toggle_play(tx))
        .build(kit)
        .key(MEDIA_PLAY_KEY);

    let effective_vol = if snap.muted { 0.0 } else { snap.volume };
    let (mute_lens, vol_lens) = (Rc::clone(lens), Rc::clone(lens));
    let mute_btn = IconButton::new(if snap.muted || effective_vol <= 0.0 {
        &ICON_VOLUME_MUTE
    } else {
        &ICON_VOLUME_ON
    })
    .variant(IconButtonVariant::GhostMuted)
    .label(tr(if snap.muted {
        "media.unmute"
    } else {
        "media.mute"
    }))
    .shortcut("M")
    .disabled(!snap.has_sound)
    .on_press_tx(move |s: &mut S, _| mute_lens(s).toggle_mute())
    .build(kit)
    .key(MEDIA_MUTE_KEY);
    let volume_slider = Slider::new(MEDIA_VOLUME_KEY, effective_vol)
        .range(0.0..=1.0)
        .keyboard_step(0.1)
        .control_size(ControlSize::Small)
        .width(96.0)
        .label(tr("media.volume"))
        .hide_label()
        .value_text(format!("{:.0}%", effective_vol * 100.0))
        .disabled(!snap.has_sound)
        .on_change(move |s: &mut S, value, _| vol_lens(s).set_volume(value))
        .build(kit);

    col()
        .key("resource-media-controls")
        .role("region")
        .label(player_label.to_owned())
        .w_full()
        .max_w(max_width)
        .px(16.0)
        .py(12.0)
        .gap(10.0)
        .radius(10.0)
        .fill(theme.paper)
        .border(1.0, theme.rule)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(10.0)
                .child(
                    text(cur_clock)
                        .key("resource-media-clock-current")
                        .font(clock_font)
                        .color(theme.ink),
                )
                .child(progress_slider)
                .child(
                    text(total_clock)
                        .key("resource-media-clock-total")
                        .font(clock_font)
                        .color(theme.muted),
                ),
        )
        .child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(play_btn)
                .child(spacer())
                .child(mute_btn)
                .child(volume_slider),
        )
}

fn failure_card<S: 'static>(
    state: &ResourceTabState,
    failure: &ResourceFailure,
    theme: WorkbenchTheme,
    kit: &Kit,
    lens: &StateLens<S>,
    on_action: &ActionCallback<S>,
) -> El {
    let mut actions = row().items_center().gap(8.0);
    if failure.can_retry() {
        let (retry_lens, retry_act) = (Rc::clone(lens), Rc::clone(on_action));
        actions = actions.child(
            Button::new(tr("media.retry"))
                .variant(ButtonVariant::Neutral)
                .icon(&ICON_RETRY)
                .on_press_tx(move |s: &mut S, tx| {
                    retry_lens(s).retry();
                    retry_act(s, ResourceAction::Retry, tx);
                })
                .build(kit)
                .key(RETRY_KEY),
        );
    }
    let (reveal_path, open_path) = (state.abs_path.clone(), state.abs_path.clone());
    let (reveal_act, open_act) = (Rc::clone(on_action), Rc::clone(on_action));
    actions = actions
        .child(
            Button::new(tr("files.show_in_file_manager"))
                .variant(ButtonVariant::Outline)
                .icon(&glyphs::FOLDER)
                .on_press_tx(move |s: &mut S, tx| {
                    reveal_act(
                        s,
                        ResourceAction::RevealInFileManager(reveal_path.clone()),
                        tx,
                    );
                })
                .build(kit)
                .key("resource-card-reveal"),
        )
        .child(
            Button::new(tr("files.open_entry"))
                .variant(ButtonVariant::Ghost)
                .icon(&ICON_EXTERNAL)
                .on_press_tx(move |s: &mut S, tx| {
                    open_act(s, ResourceAction::OpenExternally(open_path.clone()), tx);
                })
                .build(kit)
                .key("resource-card-open"),
        );

    let mut card = col()
        .key("resource-status-card")
        .w_full()
        .max_w(480.0)
        .px(28.0)
        .py(24.0)
        .gap(12.0)
        .items_center()
        .child(
            row()
                .size(44.0, 44.0)
                .radius(10.0)
                .center()
                .fill(theme.warning.alpha(if theme.dark { 0.16 } else { 0.12 }))
                .a11y_hidden()
                .child(icon(&glyphs::WARNING, 22.0).color(theme.warning)),
        )
        .child(
            text(state.path.file_name())
                .key("resource-status-filename")
                .font(theme.ui)
                .color(theme.ink),
        )
        .child(
            text(failure.message(&state.path))
                .key("resource-status-message")
                .font(theme.ui)
                .color(theme.muted)
                .wrap_anywhere(),
        );

    if let Some(detail) = failure.detail() {
        card = card.child(
            text(detail)
                .key("resource-status-detail")
                .font(theme.detail)
                .color(theme.muted)
                .wrap_anywhere(),
        );
    }
    card = card.child(actions);

    col()
        .key("resource-status-body")
        .grow(1.0)
        .w_full()
        .min_h(0.0)
        .px(24.0)
        .py(24.0)
        .center()
        .fill(theme.canvas)
        .child(frosted_surface(card, theme, 12.0))
}

fn viewer_a11y_label(state: &ResourceTabState) -> String {
    match &state.kind {
        ResourceKind::Audio | ResourceKind::Video => player_a11y_label(state),
        ResourceKind::Image => format!("{}: {}", tr("resource.image"), state.path.file_name()),
        ResourceKind::Loading | ResourceKind::Unsupported(_) => state.path.file_name().to_owned(),
    }
}

fn player_a11y_label(state: &ResourceTabState) -> String {
    let key = match &state.kind {
        ResourceKind::Video => "media.player_video",
        _ => "media.player_audio",
    };
    i18n_text(
        key,
        &[("name".to_owned(), state.path.file_name().to_owned())],
        &format!("Media player: {}", state.path.file_name()),
    )
}

fn audio_subtitle(state: &ResourceTabState) -> String {
    let mut parts = Vec::new();
    if let Some(probe) = &state.probe {
        parts.push(container_badge_label(probe.container).to_owned());
        if let Some(codec) = probe.codecs.first() {
            parts.push(codec.clone());
        }
    }
    if let Some(clip) = &state.audio_clip_player {
        let khz = f64::from(clip.sample_rate()) / 1000.0;
        let ch = match clip.channels() {
            1 => "Mono".to_owned(),
            2 => "Stereo".to_owned(),
            n => format!("{n} ch"),
        };
        parts.push(format!("{khz:.1} kHz · {ch}"));
    }
    if parts.is_empty() {
        tr("resource.audio")
    } else {
        parts.join(" · ")
    }
}

fn container_badge_label(container: Container) -> &'static str {
    match container {
        Container::Png => "PNG",
        Container::Jpeg => "JPEG",
        Container::Gif => "GIF",
        Container::WebP => "WebP",
        Container::Bmp => "BMP",
        Container::Svg => "SVG",
        Container::Wav => "WAV",
        Container::MpegAudio => "MP3",
        Container::Aac => "AAC",
        Container::Flac => "FLAC",
        Container::Aiff => "AIFF",
        Container::Caf => "CAF",
        Container::Ogg => "Ogg",
        Container::IsoBmff => "MP4",
        Container::Matroska => "WebM/MKV",
    }
}

fn image_natural_size(img: &Image) -> Option<[f32; 2]> {
    img.intrinsic_size()
        .or_else(|| img.size().map(|[w, h]| [w as f32, h as f32]))
}

fn adjacent_list(
    current: &WorkspacePath,
    [prev, next]: [Option<WorkspacePath>; 2],
) -> Vec<WorkspacePath> {
    let mut list = Vec::with_capacity(3);
    if let Some(p) = prev {
        list.push(p);
    }
    list.push(current.clone());
    if let Some(n) = next {
        list.push(n);
    }
    list
}

fn secs_to_duration(secs: f64) -> Duration {
    if secs.is_finite() && secs > 0.0 {
        Duration::try_from_secs_f64(secs).unwrap_or(Duration::ZERO)
    } else {
        Duration::ZERO
    }
}

fn classify_player_error(msg: &str) -> ResourceFailure {
    let lower = msg.to_ascii_lowercase();
    if lower.contains("not supported on this platform")
        || lower.contains("isn't supported on this platform")
    {
        ResourceFailure::PlatformNotSupported
    } else if lower.contains("unsupported") || lower.contains("codec") {
        ResourceFailure::UnsupportedCodec(msg.to_owned())
    } else {
        ResourceFailure::Corrupt(msg.to_owned())
    }
}

fn audio_clip_error_to_failure(err: AudioClipError) -> ResourceFailure {
    match err {
        AudioClipError::Unsupported(msg) => ResourceFailure::UnsupportedCodec(msg),
        AudioClipError::Io(msg) => ResourceFailure::Unsupported(UnsupportedReason::Io(msg)),
        AudioClipError::Decode(msg)
        | AudioClipError::InvalidFormat(msg)
        | AudioClipError::InvalidRange(msg)
        | AudioClipError::TooLarge(msg) => ResourceFailure::Corrupt(msg),
        other => ResourceFailure::Corrupt(other.to_string()),
    }
}

fn audio_output_error_to_failure(err: AudioOutputError) -> ResourceFailure {
    match err {
        AudioOutputError::Unsupported => ResourceFailure::PlatformNotSupported,
        AudioOutputError::OpenFailed(msg) | AudioOutputError::InvalidSpec(msg) => {
            ResourceFailure::Corrupt(msg)
        }
        other => ResourceFailure::Corrupt(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use std::fs;
    use std::thread;
    use std::time::{Duration, Instant};

    use pica_settings::Language;
    use pica_workspace::WorkspaceSession;
    use rune::{App, AppSpec, Cx, Env, Mods};
    use tempfile::TempDir;

    use super::*;
    use crate::i18n::LocaleHost;

    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFF_u32;
        for &byte in data {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            }
        }
        !crc
    }

    fn png_chunk(kind: &[u8; 4], data: &[u8], out: &mut Vec<u8>) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        let mut crc_input = Vec::with_capacity(4 + data.len());
        crc_input.extend_from_slice(kind);
        crc_input.extend_from_slice(data);
        out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
    }

    /// Generates a valid RGBA PNG without external crate dependencies.
    #[allow(clippy::same_item_push)]
    fn tiny_png(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
        let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        png_chunk(b"IHDR", &ihdr, &mut out);

        let mut raw = Vec::with_capacity((height as usize) * (1 + (width as usize) * 4));
        for _ in 0..height {
            raw.push(0);
            for _ in 0..width {
                raw.extend_from_slice(&rgba);
            }
        }
        let len = raw.len() as u16;
        let mut zlib = Vec::with_capacity(2 + 5 + raw.len() + 4);
        zlib.extend_from_slice(&[0x78, 0x01, 0x01]);
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&(!len).to_le_bytes());
        zlib.extend_from_slice(&raw);
        let (mut s1, mut s2) = (1_u32, 0_u32);
        for &b in &raw {
            s1 = (s1 + u32::from(b)) % 65_521;
            s2 = (s2 + s1) % 65_521;
        }
        zlib.extend_from_slice(&((s2 << 16) | s1).to_be_bytes());
        png_chunk(b"IDAT", &zlib, &mut out);
        png_chunk(b"IEND", &[], &mut out);
        out
    }

    /// Generates a valid 16-bit PCM mono 8 kHz WAV of `seconds` duration.
    fn silent_wav(seconds: u32) -> Vec<u8> {
        let sample_rate = 8_000_u32;
        let data_bytes = sample_rate * seconds * 2;
        let mut out = Vec::with_capacity(44 + data_bytes as usize);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16_u32.to_le_bytes());
        out.extend_from_slice(&1_u16.to_le_bytes());
        out.extend_from_slice(&1_u16.to_le_bytes());
        out.extend_from_slice(&sample_rate.to_le_bytes());
        out.extend_from_slice(&(sample_rate * 2).to_le_bytes());
        out.extend_from_slice(&2_u16.to_le_bytes());
        out.extend_from_slice(&16_u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_bytes.to_le_bytes());
        out.resize(44 + data_bytes as usize, 0);
        out
    }

    fn open_workspace() -> (TempDir, WorkspaceSession) {
        let dir = tempfile::tempdir().unwrap();
        let session = WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).unwrap();
        (dir, session)
    }

    fn wait_for_idle(tab: &mut ResourceTabState) {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut tx = Tx::default();
        let mut clock = 0.0;
        while tab.is_loading() && Instant::now() < deadline {
            tab.poll(clock, &mut tx);
            clock += 0.016;
            thread::sleep(Duration::from_millis(5));
        }
        tab.poll(clock, &mut tx);
        assert!(
            !tab.is_loading(),
            "resource worker did not settle within timeout"
        );
    }

    #[test]
    fn adjacent_image_browsing_enforces_bounds_and_handles_cjk_emoji_names() {
        let (dir, session) = open_workspace();
        let png = tiny_png(4, 4, [20, 120, 220, 255]);
        fs::create_dir_all(dir.path().join("相册")).unwrap();
        fs::write(dir.path().join("相册/01_封面.png"), &png).unwrap();
        fs::write(dir.path().join("相册/02_note.md"), "# text\n").unwrap();
        fs::write(dir.path().join("相册/03_截图🙂.png"), &png).unwrap();
        fs::write(dir.path().join("相册/04_末尾.png"), &png).unwrap();

        let first = session.resolve("相册/01_封面.png").unwrap();
        let middle = session.resolve("相册/03_截图🙂.png").unwrap();
        let last = session.resolve("相册/04_末尾.png").unwrap();

        let mut tab = ResourceTabState::open(
            session.root().to_path_buf(),
            *session.config(),
            middle.clone(),
            true,
            true,
        );
        wait_for_idle(&mut tab);
        assert_eq!(tab.kind(), &ResourceKind::Image);
        assert_eq!(tab.browse_adjacent(-1), Some(first.clone()));
        assert_eq!(tab.browse_adjacent(1), Some(last.clone()));
        assert_eq!(tab.browse_adjacent(0), None);
        assert_eq!(tab.browse_adjacent(-2), None);
        assert_eq!(tab.browse_adjacent(2), None);
        assert_eq!(tab.browse_adjacent(isize::MIN), None);
        assert_eq!(tab.browse_adjacent(isize::MAX), None);

        tab.renamed(first.clone());
        wait_for_idle(&mut tab);
        assert_eq!(tab.browse_adjacent(-1), None);
        assert_eq!(tab.browse_adjacent(1), Some(middle.clone()));

        tab.renamed(last.clone());
        wait_for_idle(&mut tab);
        assert_eq!(tab.browse_adjacent(-1), Some(middle));
        assert_eq!(tab.browse_adjacent(1), None);

        tab.set_adjacent_images(vec![last]);
        assert_eq!(tab.browse_adjacent(-1), None);
        assert_eq!(tab.browse_adjacent(1), None);
        tab.set_adjacent_images(Vec::new());
        assert_eq!(tab.browse_adjacent(-1), None);
        assert_eq!(tab.browse_adjacent(1), None);
    }

    #[test]
    fn visibility_evicts_image_cache_and_pauses_audio_preserving_position() {
        let (dir, session) = open_workspace();
        fs::write(
            dir.path().join("photo.png"),
            tiny_png(8, 6, [10, 200, 120, 255]),
        )
        .unwrap();
        fs::write(dir.path().join("tone.wav"), silent_wav(4)).unwrap();

        let img_path = session.resolve("photo.png").unwrap();
        let mut img_tab = ResourceTabState::open(
            session.root().to_path_buf(),
            *session.config(),
            img_path,
            true,
            true,
        );
        wait_for_idle(&mut img_tab);
        assert_eq!(img_tab.kind(), &ResourceKind::Image);
        assert!(img_tab.has_loaded_image());

        img_tab.set_visible(false);
        assert!(!img_tab.has_loaded_image());
        assert!(img_tab.image_cache.is_none());

        img_tab.set_visible(true);
        assert!(img_tab.has_loaded_image());
        assert!(img_tab.image_cache.is_some());

        let audio_path = session.resolve("tone.wav").unwrap();
        let mut audio_tab = ResourceTabState::open(
            session.root().to_path_buf(),
            *session.config(),
            audio_path,
            true,
            false,
        );
        audio_tab.prefer_silent_audio = true;
        wait_for_idle(&mut audio_tab);
        assert_eq!(audio_tab.kind(), &ResourceKind::Audio);
        assert!(
            !audio_tab.has_active_player(),
            "hidden audio must open lazily"
        );

        audio_tab.set_visible(true);
        wait_for_idle(&mut audio_tab);
        assert!(audio_tab.has_active_player());
        assert!(
            !audio_tab.is_media_playing(),
            "showing tab must not auto-play"
        );

        audio_tab.seek_to_secs(2.0, true);
        audio_tab.play_media();
        assert!(audio_tab.is_media_playing());

        audio_tab.set_visible(false);
        assert!(
            !audio_tab.is_media_playing(),
            "hiding tab must pause playback"
        );
        assert!((audio_tab.saved_position_secs - 2.0).abs() < 0.25);

        audio_tab.set_visible(true);
        assert!(
            !audio_tab.is_media_playing(),
            "returning to tab never auto-plays"
        );
        assert!((audio_tab.saved_position_secs - 2.0).abs() < 0.25);

        // navigate_to pauses live playback and jumps to explicit offset
        audio_tab.play_media();
        assert!(audio_tab.is_media_playing());
        audio_tab.navigate_to(Some(1.0));
        assert!(!audio_tab.is_media_playing());
        assert!((audio_tab.media_snapshot().position_secs - 1.0).abs() < 0.25);

        // Refresh preserves playback position across reload
        audio_tab.refresh();
        wait_for_idle(&mut audio_tab);
        let mut tx = Tx::default();
        audio_tab.poll(1.0, &mut tx);
        assert!((audio_tab.media_snapshot().position_secs - 1.0).abs() < 0.25);
    }

    #[test]
    fn binary_missing_unsafe_not_a_file_changed_and_media_disabled_states_are_localized() {
        let _locale_guard = crate::i18n::lock_global_locale_for_test();
        let mut locale = LocaleHost::with_system_languages(Language::English, vec!["en-US".into()]);
        let (dir, session) = open_workspace();
        fs::write(dir.path().join("invalid_utf8.bin"), [0xFF, 0xFE, 0xFD]).unwrap();
        fs::write(dir.path().join("nul.bin"), b"hello\0world").unwrap();
        fs::write(dir.path().join(".hidden.bin"), b"\0secret").unwrap();
        fs::write(dir.path().join("pic.png"), tiny_png(4, 4, [255, 0, 0, 255])).unwrap();
        fs::create_dir(dir.path().join("subdir")).unwrap();

        let p_utf8 = session.resolve("invalid_utf8.bin").unwrap();
        let mut tab = ResourceTabState::open(
            session.root().to_path_buf(),
            *session.config(),
            p_utf8.clone(),
            true,
            true,
        );
        wait_for_idle(&mut tab);
        assert_eq!(
            tab.kind(),
            &ResourceKind::Unsupported(UnsupportedReason::Binary(BinaryReason::InvalidUtf8))
        );
        assert_eq!(tab.status_locale_key(), Some("resource.binary_utf8"));
        assert_eq!(
            UnsupportedReason::Binary(BinaryReason::InvalidUtf8).message(&p_utf8),
            tr("resource.binary_utf8")
        );

        let p_nul = session.resolve("nul.bin").unwrap();
        let mut nul_tab = ResourceTabState::open(
            session.root().to_path_buf(),
            *session.config(),
            p_nul,
            true,
            true,
        );
        wait_for_idle(&mut nul_tab);
        assert_eq!(
            nul_tab.kind(),
            &ResourceKind::Unsupported(UnsupportedReason::Binary(BinaryReason::Nul))
        );
        assert_eq!(nul_tab.status_locale_key(), Some("resource.binary_nul"));

        assert_eq!(
            UnsupportedReason::Binary(BinaryReason::TooLarge).locale_key(),
            "resource.binary_large"
        );

        // Hidden file when show_hidden == false -> Unsafe
        let p_hidden = session.resolve(".hidden.bin").unwrap();
        let mut unsafe_tab = ResourceTabState::open(
            session.root().to_path_buf(),
            *session.config(),
            p_hidden,
            true,
            true,
        );
        wait_for_idle(&mut unsafe_tab);
        assert_eq!(
            unsafe_tab.kind(),
            &ResourceKind::Unsupported(UnsupportedReason::Unsafe)
        );
        assert_eq!(unsafe_tab.status_locale_key(), Some("media.unsafe"));

        // Missing file
        fs::write(dir.path().join("vanish.bin"), b"\0").unwrap();
        let p_missing = session.resolve("vanish.bin").unwrap();
        fs::remove_file(dir.path().join("vanish.bin")).unwrap();
        let mut missing_tab = ResourceTabState::open(
            session.root().to_path_buf(),
            *session.config(),
            p_missing,
            true,
            true,
        );
        wait_for_idle(&mut missing_tab);
        assert_eq!(
            missing_tab.kind(),
            &ResourceKind::Unsupported(UnsupportedReason::Missing)
        );
        assert_eq!(missing_tab.status_locale_key(), Some("media.missing"));

        // Directory -> NotAFile
        let p_dir = session.resolve("subdir").unwrap();
        let mut dir_tab = ResourceTabState::open(
            session.root().to_path_buf(),
            *session.config(),
            p_dir,
            true,
            true,
        );
        wait_for_idle(&mut dir_tab);
        assert_eq!(
            dir_tab.kind(),
            &ResourceKind::Unsupported(UnsupportedReason::NotAFile)
        );
        assert_eq!(dir_tab.status_locale_key(), Some("resource.not_file"));

        // Media Preview disabled -> MediaDisabled, then re-enabling loads the image
        let p_img = session.resolve("pic.png").unwrap();
        let mut disabled_tab = ResourceTabState::open(
            session.root().to_path_buf(),
            *session.config(),
            p_img.clone(),
            false,
            true,
        );
        wait_for_idle(&mut disabled_tab);
        assert_eq!(
            disabled_tab.kind(),
            &ResourceKind::Unsupported(UnsupportedReason::MediaDisabled)
        );
        assert_eq!(
            disabled_tab.status_locale_key(),
            Some("settings.plugin_enable_media_preview")
        );
        disabled_tab.set_media_preview_enabled(true);
        wait_for_idle(&mut disabled_tab);
        assert_eq!(disabled_tab.kind(), &ResourceKind::Image);

        // ResourceFailure keys & Changed path interpolation in EN and zh-CN
        assert_eq!(
            ResourceFailure::PlatformNotSupported.locale_key(),
            "media.platform"
        );
        assert_eq!(
            ResourceFailure::UnsupportedCodec("hevc".into()).locale_key(),
            "media.unsupported"
        );
        assert_eq!(
            ResourceFailure::Corrupt("eof".into()).locale_key(),
            "media.corrupt"
        );
        assert_eq!(
            ResourceFailure::ImageDecode("bad".into()).locale_key(),
            "resource.image_failed"
        );
        assert!(
            UnsupportedReason::Changed
                .message(&p_img)
                .contains("pic.png")
        );
        locale.apply(Language::SimplifiedChinese);
        assert!(
            UnsupportedReason::Changed
                .message(&p_img)
                .contains("pic.png")
        );
        locale.apply(Language::English);
    }

    #[test]
    fn image_zoom_fit_keyboard_and_swipe_handling() {
        let (dir, session) = open_workspace();
        let png = tiny_png(200, 100, [80, 160, 240, 255]);
        fs::write(dir.path().join("a.png"), &png).unwrap();
        fs::write(dir.path().join("b.png"), &png).unwrap();
        fs::write(dir.path().join("c.png"), &png).unwrap();
        let (p_a, p_b, p_c) = (
            session.resolve("a.png").unwrap(),
            session.resolve("b.png").unwrap(),
            session.resolve("c.png").unwrap(),
        );

        let mut tab = ResourceTabState::open(
            session.root().to_path_buf(),
            *session.config(),
            p_b,
            true,
            true,
        );
        wait_for_idle(&mut tab);
        assert_eq!(tab.kind(), &ResourceKind::Image);
        assert!(!tab.is_image_zoomed());

        let mut tx = Tx::default();
        assert_eq!(
            tab.handle_key(&Key::Left.into(), &mut tx),
            Some(ResourceAction::BrowseImage(p_a))
        );
        assert_eq!(
            tab.handle_key(&Key::Right.into(), &mut tx),
            Some(ResourceAction::BrowseImage(p_c.clone()))
        );

        let ctrl_right = KeyEvent {
            key: Key::Right,
            mods: Mods {
                ctrl: true,
                ..Mods::default()
            },
        };
        assert_eq!(
            tab.handle_key_event(&ctrl_right, &mut tx),
            KeyOutcome::IGNORED
        );

        assert_eq!(
            tab.handle_key_event(&Key::Text("+".into()).into(), &mut tx),
            KeyOutcome::CONSUMED
        );
        assert!(tab.is_image_zoomed());
        let zoomed_pct = tab.image_zoom_percent();

        assert_eq!(
            tab.handle_key_event(&Key::Command('=').into(), &mut tx),
            KeyOutcome::CONSUMED
        );
        assert!(tab.image_zoom_percent() > zoomed_pct);

        assert_eq!(
            tab.handle_key_event(&Key::Escape.into(), &mut tx),
            KeyOutcome::CONSUMED
        );
        assert!(!tab.is_image_zoomed());

        tab.handle_key_event(&Key::Command('+').into(), &mut tx);
        assert!(tab.is_image_zoomed());
        tab.handle_key_event(&Key::Text("0".into()).into(), &mut tx);
        assert!(!tab.is_image_zoomed());

        let began = WheelEvent::new(0.0, 0.0)
            .phase(GesturePhase::Began)
            .precise(true);
        let moved_v = WheelEvent::new(2.0, 40.0)
            .phase(GesturePhase::Moved)
            .precise(true);
        let moved_h = WheelEvent::new(-36.0, 2.0)
            .phase(GesturePhase::Moved)
            .precise(true);
        assert_eq!(tab.handle_image_wheel(began), None);
        assert_eq!(tab.handle_image_wheel(moved_v), None);
        assert_eq!(tab.handle_image_wheel(began), None);
        assert_eq!(tab.handle_image_wheel(moved_h), None);
        assert_eq!(
            tab.handle_image_wheel(moved_h),
            Some(ResourceAction::BrowseImage(p_c))
        );

        tab.zoom_in(&mut tx);
        assert_eq!(tab.handle_image_wheel(began), None);
        assert_eq!(tab.handle_image_wheel(moved_h), None);
        assert_eq!(tab.handle_image_wheel(moved_h), None);
    }

    #[test]
    fn media_keyboard_controls_drive_play_seek_volume_and_mute() {
        let (dir, session) = open_workspace();
        fs::write(dir.path().join("clip.wav"), silent_wav(30)).unwrap();
        let path = session.resolve("clip.wav").unwrap();

        let mut tab = ResourceTabState::open(
            session.root().to_path_buf(),
            *session.config(),
            path,
            true,
            true,
        );
        tab.prefer_silent_audio = true;
        wait_for_idle(&mut tab);
        assert_eq!(tab.kind(), &ResourceKind::Audio);
        assert!(tab.has_active_player());

        let mut tx = Tx::default();
        assert_eq!(
            tab.handle_key_event(&Key::Text(" ".into()).into(), &mut tx),
            KeyOutcome::CONSUMED
        );
        assert!(tab.is_media_playing());
        assert_eq!(
            tab.handle_key_event(&Key::Text(" ".into()).into(), &mut tx),
            KeyOutcome::CONSUMED
        );
        assert!(!tab.is_media_playing());

        tab.handle_key_event(&Key::Right.into(), &mut tx);
        assert!((tab.media_snapshot().position_secs - 5.0).abs() < 0.1);
        let shift_right = KeyEvent {
            key: Key::Right,
            mods: Mods {
                shift: true,
                ..Mods::default()
            },
        };
        tab.handle_key_event(&shift_right, &mut tx);
        assert!((tab.media_snapshot().position_secs - 20.0).abs() < 0.1);
        tab.handle_key_event(&Key::Left.into(), &mut tx);
        assert!((tab.media_snapshot().position_secs - 15.0).abs() < 0.1);

        tab.handle_key_event(&Key::Down.into(), &mut tx);
        tab.handle_key_event(&Key::Down.into(), &mut tx);
        assert!((tab.media_snapshot().volume - 0.8).abs() < 1e-4);
        tab.handle_key_event(&Key::Up.into(), &mut tx);
        assert!((tab.media_snapshot().volume - 0.9).abs() < 1e-4);
        tab.handle_key_event(&Key::Text("m".into()).into(), &mut tx);
        assert!(tab.media_snapshot().muted);
        tab.handle_key_event(&Key::Text("m".into()).into(), &mut tx);
        assert!(!tab.media_snapshot().muted);

        let cmd_m = KeyEvent {
            key: Key::Text("m".into()),
            mods: Mods {
                cmd: true,
                ..Mods::default()
            },
        };
        assert_eq!(tab.handle_key_event(&cmd_m, &mut tx), KeyOutcome::IGNORED);
    }

    #[test]
    fn external_utf8_rewrite_triggers_reopen_as_text_action() {
        let (dir, session) = open_workspace();
        let file = dir.path().join("dynamic.dat");
        fs::write(&file, b"binary\0payload").unwrap();
        let path = session.resolve("dynamic.dat").unwrap();

        let mut tab = ResourceTabState::open(
            session.root().to_path_buf(),
            *session.config(),
            path.clone(),
            true,
            true,
        );
        wait_for_idle(&mut tab);
        assert_eq!(
            tab.kind(),
            &ResourceKind::Unsupported(UnsupportedReason::Binary(BinaryReason::Nul))
        );
        assert_eq!(tab.take_action(), None);

        fs::write(&file, "# 标题 🙂\n正文内容\n").unwrap();
        tab.refresh();
        wait_for_idle(&mut tab);
        assert_eq!(tab.take_action(), Some(ResourceAction::ReopenAsText(path)));
    }

    #[test]
    fn headless_runtime_renders_and_dispatches_image_audio_and_unsupported_views() {
        struct Host {
            tab: ResourceTabState,
            actions: Vec<ResourceAction>,
        }

        let (dir, session) = open_workspace();
        let png = tiny_png(64, 32, [40, 180, 120, 255]);
        fs::write(dir.path().join("01.png"), &png).unwrap();
        fs::write(dir.path().join("02.png"), &png).unwrap();
        let p1 = session.resolve("01.png").unwrap();
        let p2 = session.resolve("02.png").unwrap();

        let mut tab = ResourceTabState::open(
            session.root().to_path_buf(),
            *session.config(),
            p1,
            true,
            true,
        );
        wait_for_idle(&mut tab);
        if let Some(img) = &tab.decoded_image {
            let _ = img.wait();
        }

        let mut spec = AppSpec::new(
            "ResourceViewerTest",
            (900.0, 620.0),
            || unreachable!("App::init installs host state"),
            |host: &Host, cx: &mut Cx<Host>| {
                view(
                    &host.tab,
                    WorkbenchTheme::new(cx.system_dark()),
                    |s: &mut Host| &mut s.tab,
                    |s: &mut Host, action, _| s.actions.push(action),
                )
            },
        );
        spec.setup = Some(|host: &mut Host, waker| host.tab.install_waker(waker));
        spec.poll = Some(|host: &mut Host, now, tx| host.tab.poll(now, tx));

        let mut rt = App::new(spec)
            .init(move || Host {
                tab,
                actions: Vec::new(),
            })
            .headless_runtime((900.0, 620.0), Env::new(false, 1.0));
        rt.frame(0.0);

        let elements = rt.elements();
        assert!(
            elements
                .iter()
                .any(|e| e.key.as_deref() == Some(IMAGE_STAGE_KEY))
        );
        assert!(
            elements
                .iter()
                .any(|e| e.key.as_deref() == Some(NEXT_IMAGE_KEY))
        );
        assert!(
            elements
                .iter()
                .any(|e| e.key.as_deref() == Some(ZOOM_IN_KEY))
        );
        assert!(
            elements
                .iter()
                .any(|e| e.key.as_deref() == Some(REVEAL_KEY))
        );

        rt.click(ZOOM_IN_KEY);
        rt.frame(0.016);
        assert!(rt.state.tab.is_image_zoomed());

        rt.click(NEXT_IMAGE_KEY);
        rt.frame(0.032);
        assert!(rt.state.actions.contains(&ResourceAction::BrowseImage(p2)));

        rt.click(REVEAL_KEY);
        rt.frame(0.048);
        assert!(
            rt.state
                .actions
                .iter()
                .any(|a| matches!(a, ResourceAction::RevealInFileManager(_)))
        );

        // Audio player view + AccessKit labels + Play toggle
        fs::write(dir.path().join("voice.wav"), silent_wav(5)).unwrap();
        let wav_path = session.resolve("voice.wav").unwrap();
        rt.state.tab = ResourceTabState::open(
            session.root().to_path_buf(),
            *session.config(),
            wav_path,
            true,
            true,
        );
        rt.state.tab.prefer_silent_audio = true;
        wait_for_idle(&mut rt.state.tab);
        rt.invalidate();
        rt.frame(0.064);

        let audio_els = rt.elements();
        assert!(
            audio_els
                .iter()
                .any(|e| e.key.as_deref() == Some(MEDIA_PLAY_KEY))
        );
        assert!(
            audio_els
                .iter()
                .any(|e| e.key.as_deref() == Some(MEDIA_MUTE_KEY))
        );
        assert!(
            audio_els
                .iter()
                .any(|e| e.key.as_deref() == Some(MEDIA_PROGRESS_KEY))
        );
        assert!(
            audio_els
                .iter()
                .any(|e| e.key.as_deref() == Some(MEDIA_VOLUME_KEY))
        );
        assert!(
            audio_els
                .iter()
                .any(|e| e.label.as_deref().is_some_and(|l| l.contains("voice.wav")))
        );

        rt.click(MEDIA_PLAY_KEY);
        rt.frame(0.100);
        assert!(rt.state.tab.is_media_playing());
        rt.state.tab.pause_media();

        // Unsupported binary view renders localized status card
        fs::write(dir.path().join("blob.bin"), b"\0\xFF").unwrap();
        let bin_path = session.resolve("blob.bin").unwrap();
        rt.state.tab = ResourceTabState::unsupported(
            session.root().to_path_buf(),
            *session.config(),
            bin_path,
            UnsupportedReason::Binary(BinaryReason::Nul),
            true,
            true,
        );
        rt.invalidate();
        rt.frame(0.116);
        let bin_els = rt.elements();
        assert!(
            bin_els
                .iter()
                .any(|e| e.key.as_deref() == Some("resource-status-card"))
        );
    }

    #[test]
    fn poll_reports_change_when_decoded_image_becomes_ready() {
        let dir = TempDir::new().unwrap();
        fs::write(
            dir.path().join("shot.png"),
            tiny_png(8, 6, [12, 180, 96, 255]),
        )
        .unwrap();
        let session = WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).unwrap();
        let path = session.resolve("shot.png").unwrap();
        let mut tab = ResourceTabState::open(
            session.root().to_path_buf(),
            *session.config(),
            path,
            true,
            true,
        );
        let mut tx = Tx::default();
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut reported_ready = false;
        let mut t = 0.0;
        while Instant::now() < deadline {
            t += 0.016;
            let changed = tab.poll(t, &mut tx);
            if tab.kind() == &ResourceKind::Image
                && tab.decoded_image.as_ref().is_some_and(Image::is_ready)
                && (changed || tab.image_ready_reported)
            {
                reported_ready = true;
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(
            reported_ready,
            "poll() must signal a repaint once ImageCache finishes decoding"
        );
        assert!(tab.image_ready_reported);
        assert!(
            !tab.poll(t + 0.016, &mut tx),
            "subsequent idle polls must not request redundant repaints"
        );
    }
}
