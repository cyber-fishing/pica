//! Native Rune video and audio player wrapper and keyboard controls.

use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

use pica_buffer::Revision;
use pica_media::{
    Command, MediaKind, format_clock, fraction_of, key_command, position_at, step_position,
    step_volume,
};
use rune::{
    AudioClip, AudioClipPlayer, AudioOutputSpec, AudioOutputState, Key, KeyEvent, MediaSource,
    Pixels, Player, PlayerState, SampleFormat, Waker,
};

/// Underlying native Rune media player backend.
#[derive(Clone)]
pub(super) enum PlayerBackend {
    Video(Player),
    AudioStream(Player),
    AudioClip(AudioClipPlayer),
}

/// Cloneable handle to an embedded audio or video player backed by Rune's native media crates.
#[derive(Clone)]
pub(crate) struct EmbeddedPlayer {
    /// Whether this player holds audio or video.
    pub kind: MediaKind,
    pub(super) backend: PlayerBackend,
    pub(super) path: PathBuf,
}

impl fmt::Debug for EmbeddedPlayer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EmbeddedPlayer")
            .field("kind", &self.kind)
            .field("path", &self.path)
            .field("playing", &self.is_playing())
            .field("position", &self.position())
            .field("duration", &self.duration())
            .finish()
    }
}

impl EmbeddedPlayer {
    /// Creates a video player for a sandboxed local file path.
    #[must_use]
    pub(crate) fn video_file(path: PathBuf, waker: Waker) -> Self {
        let player = Player::file(path.clone());
        player.set_waker(waker);
        Self {
            kind: MediaKind::Video,
            backend: PlayerBackend::Video(player),
            path,
        }
    }

    /// Creates a streaming audio player for a sandboxed local file path.
    #[must_use]
    pub(crate) fn audio_stream(path: PathBuf, waker: Waker) -> Self {
        let player = Player::audio(MediaSource::File(path.clone()));
        player.set_waker(waker);
        Self {
            kind: MediaKind::Audio,
            backend: PlayerBackend::AudioStream(player),
            path,
        }
    }

    /// Creates a decoded [`AudioClipPlayer`]-backed audio handle (cross-platform PCM output).
    pub(crate) fn audio_clip(
        clip: AudioClip,
        path: PathBuf,
        waker: Waker,
        silent: bool,
    ) -> Result<Self, String> {
        let spec = AudioOutputSpec::new(SampleFormat::F32, clip.sample_rate(), clip.channels())
            .app_name("Pica")
            .stream_name("Embedded Audio")
            .waker(waker);
        let player = if silent || rune::is_headless() {
            AudioClipPlayer::open_silent_with_spec(clip, spec)
        } else {
            AudioClipPlayer::open_with_spec(clip, spec)
        }
        .map_err(|err| err.to_string())?;
        Ok(Self {
            kind: MediaKind::Audio,
            backend: PlayerBackend::AudioClip(player),
            path,
        })
    }

    /// Starts or resumes playback.
    pub(crate) fn play(&self) {
        match &self.backend {
            PlayerBackend::Video(p) | PlayerBackend::AudioStream(p) => p.play(),
            PlayerBackend::AudioClip(p) => p.play(),
        }
    }

    /// Pauses playback at the current position.
    pub(crate) fn pause(&self) {
        match &self.backend {
            PlayerBackend::Video(p) | PlayerBackend::AudioStream(p) => p.pause(),
            PlayerBackend::AudioClip(p) => p.pause(),
        }
    }

    /// Toggles between playing and paused.
    pub(crate) fn toggle_play(&self) {
        if self.is_playing() {
            self.pause();
        } else {
            self.play();
        }
    }

    /// Stops playback and rewinds to the start.
    pub(crate) fn stop(&self) {
        match &self.backend {
            PlayerBackend::Video(p) | PlayerBackend::AudioStream(p) => {
                p.pause();
                p.seek(0.0);
            }
            PlayerBackend::AudioClip(p) => p.stop(),
        }
    }

    /// Whether playback is currently active.
    #[must_use]
    pub(crate) fn is_playing(&self) -> bool {
        match &self.backend {
            PlayerBackend::Video(p) | PlayerBackend::AudioStream(p) => p.is_playing(),
            PlayerBackend::AudioClip(p) => p.is_playing(),
        }
    }

    /// Whether the media player is still loading its stream header or poster frame.
    #[must_use]
    pub(crate) fn is_loading(&self) -> bool {
        match &self.backend {
            PlayerBackend::Video(p) | PlayerBackend::AudioStream(p) => {
                matches!(p.state(), PlayerState::Loading)
            }
            PlayerBackend::AudioClip(_) => false,
        }
    }

    /// Runtime failure reported by the native playback backend, if any.
    #[must_use]
    pub(crate) fn failure(&self) -> Option<String> {
        match &self.backend {
            PlayerBackend::Video(p) | PlayerBackend::AudioStream(p) => match p.state() {
                PlayerState::Failed(msg) => Some(msg),
                _ => None,
            },
            PlayerBackend::AudioClip(p) => match p.state() {
                AudioOutputState::DeviceLost(msg) => Some(msg),
                _ => None,
            },
        }
    }

    /// Current playback position.
    #[must_use]
    pub(crate) fn position(&self) -> Duration {
        match &self.backend {
            PlayerBackend::Video(p) | PlayerBackend::AudioStream(p) => {
                let secs = p.time();
                if secs.is_finite() && secs > 0.0 {
                    Duration::from_secs_f64(secs)
                } else {
                    Duration::ZERO
                }
            }
            PlayerBackend::AudioClip(p) => {
                let rate = p.sample_rate().max(1);
                let secs = p.frame_position() as f64 / f64::from(rate);
                Duration::from_secs_f64(secs.max(0.0))
            }
        }
    }

    /// Total duration when known.
    #[must_use]
    pub(crate) fn duration(&self) -> Option<Duration> {
        match &self.backend {
            PlayerBackend::Video(p) | PlayerBackend::AudioStream(p) => p
                .duration()
                .filter(|d| d.is_finite() && *d > 0.0)
                .map(Duration::from_secs_f64),
            PlayerBackend::AudioClip(p) => Some(p.duration()),
        }
    }

    /// Normalized playback progress in `0.0..=1.0`.
    #[must_use]
    pub(crate) fn progress_fraction(&self) -> f32 {
        fraction_of(self.position(), self.duration())
    }

    /// Seeks to `target` (`fast == true` uses keyframe-snapped scrub seeking on video).
    pub(crate) fn seek(&self, target: Duration, fast: bool) {
        let clamped = self.duration().map_or(target, |total| target.min(total));
        match &self.backend {
            PlayerBackend::Video(p) => {
                if fast {
                    p.seek_fast(clamped.as_secs_f64());
                } else {
                    p.seek(clamped.as_secs_f64());
                }
            }
            PlayerBackend::AudioStream(p) => p.seek(clamped.as_secs_f64()),
            PlayerBackend::AudioClip(p) => p.seek(clamped),
        }
    }

    /// Seeks to normalized fraction `0.0..=1.0` of total duration.
    pub(crate) fn seek_fraction(&self, fraction: f32, fast: bool) {
        let target = position_at(fraction, self.duration());
        self.seek(target, fast);
    }

    /// Seeks relatively by `seconds` clamped to the playable range.
    pub(crate) fn seek_by(&self, seconds: i32) {
        let next = step_position(self.position(), seconds, self.duration());
        self.seek(next, false);
    }

    /// Current linear volume gain in `0.0..=1.0`.
    #[must_use]
    pub(crate) fn volume(&self) -> f32 {
        match &self.backend {
            PlayerBackend::Video(p) | PlayerBackend::AudioStream(p) => p.volume(),
            PlayerBackend::AudioClip(p) => p.volume(),
        }
    }

    /// Sets linear volume gain in `0.0..=1.0`.
    pub(crate) fn set_volume(&self, volume: f32) {
        if !volume.is_finite() {
            return;
        }
        let clamped = volume.clamp(0.0, 1.0);
        match &self.backend {
            PlayerBackend::Video(p) | PlayerBackend::AudioStream(p) => p.set_volume(clamped),
            PlayerBackend::AudioClip(p) => p.set_volume(clamped),
        }
    }

    /// Steps volume by `delta` without floating-point drift.
    pub(crate) fn volume_by(&self, delta: f32) {
        self.set_volume(step_volume(self.volume(), delta));
    }

    /// Whether audio output is currently muted.
    #[must_use]
    pub(crate) fn muted(&self) -> bool {
        match &self.backend {
            PlayerBackend::Video(p) | PlayerBackend::AudioStream(p) => p.muted(),
            PlayerBackend::AudioClip(p) => p.muted(),
        }
    }

    /// Mutes or unmutes output.
    pub(crate) fn set_muted(&self, muted: bool) {
        match &self.backend {
            PlayerBackend::Video(p) | PlayerBackend::AudioStream(p) => p.set_muted(muted),
            PlayerBackend::AudioClip(p) => p.set_muted(muted),
        }
    }

    /// Toggles mute state.
    pub(crate) fn toggle_mute(&self) {
        self.set_muted(!self.muted());
    }

    /// Natural display size `(width, height)` for video streams once known.
    #[must_use]
    pub(crate) fn natural_size(&self) -> Option<(u32, u32)> {
        match &self.backend {
            PlayerBackend::Video(p) => p.natural_size(),
            PlayerBackend::AudioStream(_) | PlayerBackend::AudioClip(_) => None,
        }
    }

    /// Borrows the underlying [`rune::Player`] for [`El::video`] rendering.
    #[must_use]
    pub(crate) fn video_player(&self) -> Option<&Player> {
        match &self.backend {
            PlayerBackend::Video(p) => Some(p),
            PlayerBackend::AudioStream(_) | PlayerBackend::AudioClip(_) => None,
        }
    }

    /// Formatted elapsed / duration clock text (e.g. `"0:05 / 2:30"`).
    #[must_use]
    pub(crate) fn clock_label(&self) -> String {
        let elapsed = format_clock(self.position());
        match self.duration() {
            Some(total) => format!("{elapsed} / {}", format_clock(total)),
            None => elapsed,
        }
    }

    /// Executes one pure [`pica_media::Command`].
    pub(crate) fn apply_command(&self, command: Command) {
        match command {
            Command::TogglePlay => self.toggle_play(),
            Command::SeekBy(secs) => self.seek_by(secs),
            Command::VolumeBy(delta) => self.volume_by(delta),
            Command::ToggleMute => self.toggle_mute(),
        }
    }
}

/// Decoded keyboard action for an embedded media player.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum MediaKeyAction {
    /// Play/pause, seek, volume, or mute command from [`pica_media::key_command`].
    Command(Command),
    /// `Escape`: pause active playback and release player focus back to the document.
    Dismiss,
}

/// Outcome of handling a key event on a focused embedded player.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MediaKeyOutcome {
    /// Player executed a playback/seek/volume/mute command.
    Handled,
    /// `Escape` paused playback and requested focus release.
    Dismissed,
    /// Key was not a media control shortcut; let parent handlers process it.
    Ignored,
}

/// Maps a Rune [`KeyEvent`] (`Space`, `M`, `Left`/`Right`, `Up`/`Down`, `Esc`)
/// to a [`MediaKeyAction`], delegating playback shortcuts to [`pica_media::key_command`].
#[must_use]
pub(crate) fn map_media_key(event: &KeyEvent) -> Option<MediaKeyAction> {
    let other_mods = event.mods.cmd || event.mods.ctrl || event.mods.alt || event.mods.logo;
    if other_mods {
        return None;
    }
    if matches!(event.key, Key::Escape) {
        return Some(MediaKeyAction::Dismiss);
    }
    let key_name = match &event.key {
        Key::Text(s) if s == " " => "space",
        Key::Text(s) if s.eq_ignore_ascii_case("m") => "m",
        Key::Left => "left",
        Key::Right => "right",
        Key::Up => "up",
        Key::Down => "down",
        _ => return None,
    };
    key_command(key_name, event.mods.shift, false).map(MediaKeyAction::Command)
}

/// Applies a Rune [`KeyEvent`] directly to `player`.
#[must_use]
pub(crate) fn handle_media_key(player: &EmbeddedPlayer, event: &KeyEvent) -> MediaKeyOutcome {
    match map_media_key(event) {
        Some(MediaKeyAction::Command(cmd)) => {
            player.apply_command(cmd);
            MediaKeyOutcome::Handled
        }
        Some(MediaKeyAction::Dismiss) => {
            if player.is_playing() {
                player.pause();
            }
            MediaKeyOutcome::Dismissed
        }
        None => MediaKeyOutcome::Ignored,
    }
}

/// Snapshot of one media island slot read while building views.
#[derive(Clone)]
pub(crate) enum MediaSlot {
    /// Resolution, probing, or decoding is in flight.
    Pending {
        /// Revision that requested this slot.
        revision: Revision,
        /// Natural `[width, height]` pixels discovered from the lightweight file
        /// header (or prior decode), allowing a zero-CLS skeleton frame.
        known_size: Option<[u32; 2]>,
    },
    /// Bounded local image decoded and ready to paint.
    ImageReady {
        /// Decoded RGBA pixels.
        pixels: Pixels,
        /// Decoded pixel dimensions `[width, height]`.
        size: [u32; 2],
        /// Revision that requested this slot.
        revision: Revision,
        /// `true` when an animated image exceeded the inline animation budget and
        /// degraded to a static first-frame preview (#545).
        static_fallback: bool,
        /// Number of decoded animation frames (`> 1` for animated GIF/WebP/APNG).
        #[cfg(test)]
        frame_count: usize,
    },
    /// Embedded audio or video player ready to mount.
    PlayerReady {
        /// Active Rune player handle.
        player: EmbeddedPlayer,
        /// Revision that requested this slot.
        revision: Revision,
    },
    /// Resolution, sandboxing, probing, or decoding failed cleanly.
    Failed {
        /// Safe user-facing message.
        message: String,
        /// Detected media kind if probing succeeded before failing.
        kind: Option<MediaKind>,
        /// Revision that requested this slot.
        revision: Revision,
    },
}

impl fmt::Debug for MediaSlot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pending {
                revision,
                known_size,
            } => f
                .debug_struct("Pending")
                .field("revision", revision)
                .field("known_size", known_size)
                .finish(),
            Self::ImageReady { size, revision, .. } => f
                .debug_struct("ImageReady")
                .field("size", size)
                .field("revision", revision)
                .finish(),
            Self::PlayerReady { player, revision } => f
                .debug_struct("PlayerReady")
                .field("player", player)
                .field("revision", revision)
                .finish(),
            Self::Failed {
                message,
                kind,
                revision,
            } => f
                .debug_struct("Failed")
                .field("message", message)
                .field("kind", kind)
                .field("revision", revision)
                .finish(),
        }
    }
}
