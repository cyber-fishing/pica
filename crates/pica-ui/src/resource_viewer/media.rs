use pica_media::{Command, key_command, step_position, step_volume};
use rune::{
    AudioClipPlayer, AudioOutputState, GesturePhase, Key, KeyEvent, MediaKey, Player, PlayerState,
    Tx, WheelEvent,
};

use crate::i18n::tr;

use super::loading::{classify_player_error, image_natural_size, secs_to_duration};
use super::state::ResourceTabState;
use super::types::{
    ImageSwipe, KeyOutcome, MediaPlaybackState, MediaSnapshot, ResourceAction, ResourceFailure,
    ResourceKind, SvgImageState,
};
use super::{MAX_ZOOM, MEDIA_POLL_INTERVAL, MIN_ZOOM, ZOOM_STEP};

impl ResourceTabState {
    /// Zooms the image in by one step (`1.25×`).
    pub(crate) fn zoom_in(&mut self, tx: &mut Tx) {
        self.stage_zoom.zoom_by(ZOOM_STEP, tx);
        self.image_zoom.zoom_in(tx);
        self.zoom_factor = (self.zoom_factor * ZOOM_STEP).clamp(MIN_ZOOM, MAX_ZOOM);
        self.request_svg_raster(false);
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
        let is_svg = self.is_svg();
        let natural = if is_svg {
            match &self.svg_image {
                SvgImageState::Ready { intrinsic_size, .. } => *intrinsic_size,
                _ => self.viewport_size,
            }
        } else {
            self.decoded_image
                .as_ref()
                .and_then(image_natural_size)
                .unwrap_or(self.viewport_size)
        };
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
    #[cfg(test)]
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
}
