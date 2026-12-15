use std::sync::Arc;
use std::time::Duration;

use pica_workspace::{
    MediaProbeError, MediaProber, ResourceClass, ResourceClassifier, WorkspacePath,
};
use rune::{
    AudioClip, AudioClipError, AudioClipPlayer, AudioOutputError, AudioOutputSpec, Image,
    ImageCache, Pixels, Player, SampleFormat, Waker,
};
use rune_kit::StageZoom;

use crate::i18n::tr;
use crate::rich_islands::svg_raster::{MAX_RASTER_SIDE as SVG_MAX_RASTER_SIDE, rasterize_svg_file};

use super::state::ResourceTabState;
use super::types::{
    AudioOpenOutcome, ClassifyOutcome, MediaPlaybackState, ResourceAction, ResourceFailure,
    ResourceKind, SvgImageState, SvgRenderOutcome, UnsupportedReason, is_media_class,
};
use super::{MAX_ZOOM, SVG_RASTER_TARGET_PT};

impl ResourceTabState {
    pub(super) fn schedule_classify(&mut self, retried: bool) {
        self.classified_text = None;
        self.pending_actions
            .retain(|a| !matches!(a, ResourceAction::ReopenAsText(_)));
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

    pub(super) fn apply_classification(&mut self, outcome: ClassifyOutcome) {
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
                    ResourceClass::Text(loaded) => {
                        self.classified_text = Some(loaded);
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

    pub(super) fn load_image(&mut self) {
        if !self.visible || self.kind != ResourceKind::Image {
            return;
        }
        if self.is_svg() {
            self.decoded_image = None;
            self.image_cache = None;
            self.image_ready_reported = false;
            self.request_svg_raster(true);
            return;
        }
        let waker = self
            .waker
            .clone()
            .unwrap_or_else(|| Arc::new(|| {}) as Waker);
        self.image_cache
            .get_or_insert_with(|| ImageCache::new(waker));
        self.image_ready_reported = false;
        self.request_image_resolution();
    }

    /// Use the source dimensions for layout and 1:1 zoom even when the
    /// displayed pixels are a smaller preview. Respect EXIF rotation.
    pub(super) fn raster_natural_size(&self) -> Option<[f32; 2]> {
        let decoded = self.decoded_image.as_ref().and_then(image_natural_size);
        let Some([w, h]) = self.probe.as_ref().and_then(|p| p.raster_size) else {
            return decoded;
        };
        let mut size = [w as f32, h as f32];
        if let Some([dw, dh]) = decoded
            && dw != dh
            && (dw > dh) != (w > h)
        {
            size.swap(0, 1);
        }
        Some(size)
    }

    pub(super) fn request_image_resolution(&mut self) {
        if !self.visible || self.kind != ResourceKind::Image {
            return;
        }
        if self.is_svg() {
            self.request_svg_raster(false);
            return;
        }
        let Some(cache) = &self.image_cache else {
            return;
        };
        if self.pending_raster.is_some()
            || (self.decoded_image.is_some() && !self.image_ready_reported)
        {
            return;
        }
        // Preserve animated formats and fall back to Rune's normal decoder
        // for unfamiliar or truncated headers.
        if self.probe.as_ref().and_then(|p| p.raster_size).is_none() {
            self.decoded_image.get_or_insert_with(|| {
                cache.file(&self.abs_path, SVG_RASTER_TARGET_PT, self.scale_factor)
            });
            return;
        }
        let Some(size) = self.raster_natural_size() else {
            return;
        };
        let source = size[0].max(size[1]);
        let demand = source * self.image_fit(size) * self.stage_zoom.scale() * self.scale_factor;
        // Round up to absorb minor layout changes. Release excess resolution
        // on fit without bouncing between two sizes at a bucket boundary.
        let desired = ((demand / 256.0).ceil() * 256.0)
            .clamp(256.0, 8192.0)
            .min(source) as u32;
        let current = self.raster_requested_px;
        if desired <= current && desired > current / 2 {
            return;
        }
        self.raster_requested_px = desired;
        let next = cache.file_scaled_with_limits(
            &self.abs_path,
            desired as f32,
            1.0,
            rune::ImageLimits::new().with_stream_animations_over(8 * 1024 * 1024),
        );
        if self.decoded_image.as_ref().is_some_and(Image::is_ready) {
            self.pending_raster = Some(next);
        } else {
            self.decoded_image = Some(next);
            self.image_ready_reported = false;
        }
    }

    pub(super) fn request_svg_raster(&mut self, force: bool) {
        if !self.visible || self.kind != ResourceKind::Image || !self.is_svg() {
            return;
        }
        let base_pt = SVG_RASTER_TARGET_PT
            .max(self.viewport_size[0])
            .max(self.viewport_size[1]);
        let zoom = self.stage_zoom.scale().clamp(1.0, MAX_ZOOM);
        let scale = self.scale_factor.clamp(2.0, 4.0);
        let target_pt = (base_pt * zoom).clamp(SVG_RASTER_TARGET_PT, SVG_MAX_RASTER_SIDE as f32);
        let desired_px = (target_pt * scale)
            .ceil()
            .clamp(64.0, SVG_MAX_RASTER_SIDE as f32) as u32;
        if !force {
            let threshold = self
                .svg_requested_px
                .saturating_add(self.svg_requested_px / 4);
            if self.svg_requested_px >= SVG_MAX_RASTER_SIDE || desired_px <= threshold {
                return;
            }
        }
        self.svg_requested_px = desired_px;
        if !matches!(self.svg_image, SvgImageState::Ready { .. }) {
            self.svg_image = SvgImageState::Loading;
        }
        let input = (self.generation, self.abs_path.clone(), target_pt, scale);
        self.svg_worker
            .request(input, |(generation, path, target_pt, scale)| {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    rasterize_svg_file(&path, target_pt, scale)
                }))
                .unwrap_or_else(|_| Err("SVG rasterizer panicked".to_owned()));
                SvgRenderOutcome { generation, result }
            });
    }

    pub(super) fn apply_svg_render(&mut self, outcome: SvgRenderOutcome) {
        if outcome.generation != self.generation
            || !self.visible
            || self.kind != ResourceKind::Image
            || !self.is_svg()
        {
            return;
        }
        match outcome.result {
            Ok(raster) => {
                let pixel_size = raster.pixel_size;
                let intrinsic_size = raster.intrinsic_size;
                let pixels = Pixels::from_rgba(pixel_size[0], pixel_size[1], raster.rgba);
                self.svg_image = SvgImageState::Ready {
                    pixels,
                    #[cfg(test)]
                    pixel_size,
                    intrinsic_size,
                };
            }
            Err(err) => {
                if !matches!(self.svg_image, SvgImageState::Ready { .. }) {
                    self.svg_image = SvgImageState::Failed(err);
                }
            }
        }
    }

    pub(super) fn release_image(&mut self) {
        self.decoded_image = None;
        self.pending_raster = None;
        self.raster_requested_px = 0;
        self.image_ready_reported = false;
        self.image_cache = None;
        self.svg_worker.cancel();
        self.svg_image = SvgImageState::Idle;
        self.svg_requested_px = 0;
        self.image_swipe = None;
    }

    pub(super) fn reset_zoom_state(&mut self) {
        self.stage_zoom = StageZoom::default();
        self.image_swipe = None;
    }

    pub(super) fn open_media_player(&mut self) {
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

    pub(super) fn configure_player(&self, player: &Player) {
        player.set_muted(self.muted);
        player.set_volume(self.volume);
        if let Some(waker) = &self.waker {
            player.set_waker(waker.clone());
        }
    }

    pub(super) fn start_audio_clip_decode(&mut self) {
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

    pub(super) fn apply_audio_decode(&mut self, outcome: AudioOpenOutcome) {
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

    pub(super) fn release_media_players(&mut self) {
        self.audio_worker.cancel();
        if let Some(player) = self.player.take() {
            player.pause();
        }
        if let Some(clip) = self.audio_clip_player.take() {
            clip.pause();
        }
        self.audio_clip_error = None;
    }

    pub(super) fn capture_position(&mut self) {
        if self.media_kind().is_some() && self.has_active_player() {
            let pos = self.current_position_secs();
            if pos.is_finite() && pos >= 0.0 {
                self.saved_position_secs = pos;
            }
        }
    }

    pub(super) fn current_position_secs(&self) -> f64 {
        if let Some(clip) = &self.audio_clip_player {
            clip.frame_position() as f64 / f64::from(clip.sample_rate().max(1))
        } else if let Some(player) = &self.player {
            player.time()
        } else {
            self.saved_position_secs
        }
    }

    pub(super) fn try_apply_pending_seek(&mut self) -> bool {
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

    pub(super) fn try_apply_pending_play(&mut self) -> bool {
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

pub(super) fn image_natural_size(img: &Image) -> Option<[f32; 2]> {
    img.intrinsic_size()
        .or_else(|| img.size().map(|[w, h]| [w as f32, h as f32]))
}

pub(super) fn adjacent_list(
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

pub(super) fn secs_to_duration(secs: f64) -> Duration {
    if secs.is_finite() && secs > 0.0 {
        Duration::try_from_secs_f64(secs).unwrap_or(Duration::ZERO)
    } else {
        Duration::ZERO
    }
}

pub(super) fn classify_player_error(msg: &str) -> ResourceFailure {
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

pub(super) fn audio_clip_error_to_failure(err: AudioClipError) -> ResourceFailure {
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

pub(super) fn audio_output_error_to_failure(err: AudioOutputError) -> ResourceFailure {
    match err {
        AudioOutputError::Unsupported => ResourceFailure::PlatformNotSupported,
        AudioOutputError::OpenFailed(msg) | AudioOutputError::InvalidSpec(msg) => {
            ResourceFailure::Corrupt(msg)
        }
        other => ResourceFailure::Corrupt(other.to_string()),
    }
}
