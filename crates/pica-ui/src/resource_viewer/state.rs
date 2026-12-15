use std::path::PathBuf;
use std::time::Duration;

use pica_media::{Container, MediaKind, MediaProbe};
use pica_workspace::{WorkspaceConfig, WorkspacePath};
use rune::{AudioClipPlayer, Image, ImageCache, Latest, Player, Tx, Waker};
use rune_kit::StageZoom;

use super::loading::secs_to_duration;
use super::types::{
    AudioOpenOutcome, ClassifyOutcome, ImageSwipe, MediaPlaybackState, ResourceAction,
    ResourceFailure, ResourceKind, SvgImageState, SvgRenderOutcome, UnsupportedReason,
};
use super::{DEFAULT_VIEWPORT, MEDIA_POLL_INTERVAL};

/// Pane-local state for one standalone read-only workspace resource tab.
pub(crate) struct ResourceTabState {
    pub(super) workspace_root: PathBuf,
    pub(super) config: WorkspaceConfig,
    /// Workspace-relative sandboxed path of this resource.
    pub(crate) path: WorkspacePath,
    /// Canonical or workspace-joined filesystem path of this resource.
    pub(crate) abs_path: PathBuf,
    /// Optional split-pane prefix (`Some("pane-0")`) when mounted inside a split dock (#549).
    pub(super) pane_key: Option<String>,
    pub(super) kind: ResourceKind,
    pub(super) probe: Option<MediaProbe>,
    pub(super) media_preview_enabled: bool,
    /// Monotonic generation token invalidating stale async worker results.
    pub(crate) generation: u64,
    /// Whether this tab is currently visible in its pane.
    pub(crate) visible: bool,
    /// Last observed playback position in seconds, preserved across hide/refresh/rename.
    pub(crate) saved_position_secs: f64,
    pub(super) pending_seek_secs: Option<f64>,
    pub(super) pending_play: bool,
    pub(super) scrubbing_position: Option<f64>,
    pub(super) volume: f32,
    pub(super) muted: bool,
    /// Ordered adjacent images in the same folder (including `self.path` when known).
    pub(crate) adjacent_images: Vec<WorkspacePath>,
    /// Embedded pane zoom/pan controller for [`rune_kit::Stage`].
    pub(crate) stage_zoom: StageZoom,
    pub(super) viewport_size: [f32; 2],
    pub(super) scale_factor: f32,
    pub(super) image_swipe: Option<ImageSwipe>,
    /// Native Rune video/audio player (video everywhere; streaming audio on macOS/Windows).
    pub(crate) player: Option<Player>,
    pub(super) audio_clip_player: Option<AudioClipPlayer>,
    pub(super) audio_clip_error: Option<ResourceFailure>,
    /// Content-addressed Rune image cache, dropped whenever the tab is hidden.
    pub(crate) image_cache: Option<ImageCache>,
    pub(super) decoded_image: Option<Image>,
    /// Keep the current pixels visible during a resolution change.
    pub(super) pending_raster: Option<Image>,
    pub(super) raster_requested_px: u32,
    /// System-font-backed off-thread SVG rasterization state, evicted when hidden.
    pub(super) svg_image: SvgImageState,
    pub(super) svg_requested_px: u32,
    /// Tracks whether `poll()` already signaled a repaint once `decoded_image` settled.
    pub(super) image_ready_reported: bool,
    /// Runtime waker forwarded to async workers, image decodes, and media players.
    pub(crate) waker: Option<Waker>,
    pub(super) last_media_clock: f64,
    pub(super) last_poll_tick: f64,
    pub(super) classify_worker: Latest<ClassifyOutcome>,
    pub(super) audio_worker: Latest<AudioOpenOutcome>,
    pub(super) svg_worker: Latest<SvgRenderOutcome>,
    pub(super) pending_actions: Vec<ResourceAction>,
    // Owned exactly until the shell accepts this classification or a new
    // generation supersedes it. Avoid a second synchronous read and parse.
    pub(super) classified_text: Option<Box<pica_workspace::LoadedDocument>>,
    pub(super) prefer_silent_audio: bool,
}

impl ResourceTabState {
    /// Assigns an optional split-pane key prefix (`"pane-N"`) for unique element keys (#549).
    pub(crate) fn set_pane_key(&mut self, key: Option<String>) {
        self.pane_key = key;
    }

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

    /// Creates a tab directly in a known [`UnsupportedReason`] state.
    #[cfg(test)]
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
            pane_key: None,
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
            viewport_size: DEFAULT_VIEWPORT,
            scale_factor: 2.0,
            image_swipe: None,
            player: None,
            audio_clip_player: None,
            audio_clip_error: None,
            image_cache: None,
            decoded_image: None,
            pending_raster: None,
            raster_requested_px: 0,
            svg_image: SvgImageState::Idle,
            svg_requested_px: 0,
            image_ready_reported: false,
            waker: None,
            last_media_clock: -1.0,
            last_poll_tick: 0.0,
            classify_worker: Latest::default(),
            audio_worker: Latest::default(),
            svg_worker: Latest::default(),
            pending_actions: Vec::new(),
            classified_text: None,
            prefer_silent_audio: false,
        }
    }

    /// Attaches the Rune runtime waker to all background workers and active players.
    pub(crate) fn install_waker(&mut self, waker: Waker) {
        self.classify_worker.set_waker(waker.clone());
        self.audio_worker.set_waker(waker.clone());
        self.svg_worker.set_waker(waker.clone());
        if let Some(player) = &self.player {
            player.set_waker(waker.clone());
        }
        if let Some(clip) = &self.audio_clip_player {
            clip.set_waker(waker.clone());
        }
        self.waker = Some(waker);
    }

    pub(super) fn is_svg(&self) -> bool {
        self.probe
            .as_ref()
            .is_some_and(|p| p.container == Container::Svg)
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn kind(&self) -> &ResourceKind {
        &self.kind
    }
    #[cfg(test)]
    #[must_use]
    pub(crate) fn has_loaded_image(&self) -> bool {
        if self.is_svg() {
            !matches!(self.svg_image, SvgImageState::Idle)
        } else {
            self.image_cache.is_some() && self.decoded_image.is_some()
        }
    }
    #[cfg(test)]
    #[must_use]
    pub(crate) fn svg_pixel_size(&self) -> Option<[u32; 2]> {
        match &self.svg_image {
            SvgImageState::Ready { pixel_size, .. } => Some(*pixel_size),
            _ => None,
        }
    }
    #[cfg(test)]
    #[must_use]
    pub(crate) fn svg_raster_px(&self) -> Option<u32> {
        matches!(self.svg_image, SvgImageState::Ready { .. }).then_some(self.svg_requested_px)
    }
    #[must_use]
    pub(crate) fn has_active_player(&self) -> bool {
        self.player.is_some() || self.audio_clip_player.is_some()
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn is_loading(&self) -> bool {
        matches!(self.kind, ResourceKind::Loading)
            || self.classify_worker.is_pending()
            || self.audio_worker.is_pending()
            || self.svg_worker.is_pending()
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
    pub(crate) fn position(&self) -> Option<Duration> {
        self.media_kind()
            .map(|_| secs_to_duration(self.current_position_secs()))
    }

    #[cfg(test)]
    pub(crate) fn set_adjacent_images(&mut self, images: Vec<WorkspacePath>) {
        self.adjacent_images = images;
    }

    pub(crate) fn set_viewport_size(&mut self, size: [f32; 2]) {
        if size[0].is_finite() && size[1].is_finite() && size[0] > 1.0 && size[1] > 1.0 {
            self.viewport_size = size;
            self.request_image_resolution();
        }
    }

    /// Pops the next queued shell action (such as [`ResourceAction::ReopenAsText`]).
    #[cfg(test)]
    #[must_use]
    pub(crate) fn take_action(&mut self) -> Option<ResourceAction> {
        (!self.pending_actions.is_empty()).then(|| self.pending_actions.remove(0))
    }

    pub(crate) fn take_classified_text(&mut self) -> Option<pica_workspace::LoadedDocument> {
        self.classified_text.take().map(|doc| *doc)
    }

    /// Drains all queued shell actions emitted during classification or polling.
    #[must_use]
    pub(crate) fn drain_actions(&mut self) -> Vec<ResourceAction> {
        std::mem::take(&mut self.pending_actions)
    }

    /// Stable locale key summarizing loading or failure status (GPUI parity).
    #[cfg(test)]
    #[must_use]
    pub(crate) fn status_locale_key(&self) -> Option<&'static str> {
        match &self.kind {
            ResourceKind::Loading => Some("media.loading"),
            ResourceKind::Unsupported(reason) => Some(reason.locale_key()),
            ResourceKind::Image => {
                if self.is_svg() {
                    match &self.svg_image {
                        SvgImageState::Failed(_) => Some("resource.image_failed"),
                        SvgImageState::Ready { .. } => None,
                        SvgImageState::Idle | SvgImageState::Loading => {
                            Some("resource.image_loading")
                        }
                    }
                } else {
                    match &self.decoded_image {
                        Some(img) if img.error().is_some() => Some("resource.image_failed"),
                        Some(img) if img.is_ready() => None,
                        _ => Some("resource.image_loading"),
                    }
                }
            }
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
    #[cfg(test)]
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
    #[cfg(test)]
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

    /// Drains async workers, updates image resolution and playback
    /// clock, and arms 33 ms wakes only while actively playing or loading.
    pub(crate) fn poll(&mut self, now: f64, tx: &mut Tx) -> bool {
        let mut changed = false;
        self.scale_factor = tx.scale().clamp(1.0, 4.0);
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
        if let Some(outcome) = self.svg_worker.take() {
            self.apply_svg_render(outcome);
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
        if self.visible && self.kind == ResourceKind::Image {
            if let Some(next) = &self.pending_raster {
                // Rune reports failed images as ready too. Preserve the
                // working preview if a higher-resolution decode failed.
                if next.error().is_some() {
                    self.pending_raster = None;
                } else if next.is_ready() {
                    self.decoded_image = self.pending_raster.take();
                    tx.instant();
                    changed = true;
                }
            }
            // Rune's stage also handles gestures and its own zoom controls.
            self.request_image_resolution();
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
                    if tx.window_visible() {
                        tx.wake_after(MEDIA_POLL_INTERVAL);
                    }
                }
                MediaPlaybackState::Loading
                    if (self.has_active_player()
                        || self.pending_seek_secs.is_some()
                        || self.pending_play)
                        && tx.window_visible() =>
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

    pub(super) fn adjacent_path(&self, delta: isize) -> Option<&WorkspacePath> {
        if delta == 0 || self.adjacent_images.len() < 2 {
            return None;
        }
        let current =
            isize::try_from(self.adjacent_images.iter().position(|p| p == &self.path)?).ok()?;
        let target = usize::try_from(current.checked_add(delta)?).ok()?;
        self.adjacent_images.get(target)
    }
}
