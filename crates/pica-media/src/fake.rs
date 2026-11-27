//! A scripted backend for tests: no decoding, a clock the test advances, and
//! a record of what was opened and released.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use crate::backend::{
    MediaBackend, MediaPlayer, MediaSource, OpenError, PlaybackState, PlayerSnapshot, VideoFrame,
};
use crate::control::step_volume;

/// What the fake has seen, shared between the backend and its players.
#[derive(Default)]
struct World {
    opened: Vec<PathBuf>,
    live: usize,
    next_failure: Option<OpenError>,
    duration: Option<Duration>,
    video_size: Option<(u32, u32)>,
    delay_seeks: bool,
    players: Vec<PlayerCell>,
}

#[derive(Default)]
struct PlayerCell {
    state: Option<PlaybackState>,
    position: Duration,
    volume: f32,
    muted: bool,
    released: bool,
    /// Every command the host sent, in order.
    commands: Vec<&'static str>,
    /// A seek the backend has accepted but not yet completed.
    pending_seek: Option<Duration>,
}

/// A backend whose players are driven by the test.
#[derive(Clone, Default)]
pub struct FakeBackend {
    world: Arc<Mutex<World>>,
}

fn lock(world: &Mutex<World>) -> MutexGuard<'_, World> {
    world.lock().unwrap_or_else(PoisonError::into_inner)
}

impl FakeBackend {
    /// A backend with one-minute players and no video size.
    #[must_use]
    pub fn new() -> Self {
        let backend = Self::default();
        lock(&backend.world).duration = Some(Duration::from_secs(60));
        backend
    }

    /// Players opened after this report `size` as the video size.
    pub fn set_video_size(&self, size: (u32, u32)) {
        lock(&self.world).video_size = Some(size);
    }

    /// While on, seeks are accepted but only take effect on
    /// [`FakeBackend::finish_seeks`], like a real backend that is still
    /// decoding to the new position.
    pub fn delay_seeks(&self, delay: bool) {
        lock(&self.world).delay_seeks = delay;
    }

    /// Completes every delayed seek.
    pub fn finish_seeks(&self) {
        for cell in &mut lock(&self.world).players {
            if let Some(position) = cell.pending_seek.take() {
                cell.position = position;
            }
        }
    }

    /// The next `open` fails with `error`.
    pub fn fail_next_open(&self, error: OpenError) {
        lock(&self.world).next_failure = Some(error);
    }

    /// Every path opened so far, in order.
    #[must_use]
    pub fn opened(&self) -> Vec<PathBuf> {
        lock(&self.world).opened.clone()
    }

    /// How many opened players have not been dropped.
    #[must_use]
    pub fn live_players(&self) -> usize {
        lock(&self.world).live
    }

    /// Moves every playing player forward by `elapsed`.
    pub fn advance(&self, elapsed: Duration) {
        let mut world = lock(&self.world);
        let duration = world.duration;
        for cell in &mut world.players {
            if cell.released || cell.state != Some(PlaybackState::Playing) {
                continue;
            }
            cell.position += elapsed;
            if let Some(total) = duration
                && cell.position >= total
            {
                cell.position = total;
                cell.state = Some(PlaybackState::Ended);
            }
        }
    }

    /// The position of the `index`-th opened player.
    #[must_use]
    pub fn position(&self, index: usize) -> Option<Duration> {
        lock(&self.world)
            .players
            .get(index)
            .map(|cell| cell.position)
    }

    /// Whether the `index`-th opened player is playing.
    #[must_use]
    pub fn is_playing(&self, index: usize) -> bool {
        lock(&self.world)
            .players
            .get(index)
            .is_some_and(|cell| cell.state == Some(PlaybackState::Playing))
    }

    /// The commands (`play`, `pause`, `seek`, `volume`, `mute`) the host sent
    /// to the `index`-th opened player, in order.
    #[must_use]
    pub fn commands(&self, index: usize) -> Vec<&'static str> {
        lock(&self.world)
            .players
            .get(index)
            .map(|cell| cell.commands.clone())
            .unwrap_or_default()
    }

    /// Whether the `index`-th opened player was dropped.
    #[must_use]
    pub fn is_released(&self, index: usize) -> bool {
        lock(&self.world)
            .players
            .get(index)
            .is_some_and(|cell| cell.released)
    }
}

impl MediaBackend for FakeBackend {
    fn open(&self, source: &MediaSource) -> Result<Box<dyn MediaPlayer>, OpenError> {
        let mut world = lock(&self.world);
        if let Some(error) = world.next_failure.take() {
            return Err(error);
        }
        world.opened.push(source.path.clone());
        world.live += 1;
        world.players.push(PlayerCell {
            state: Some(PlaybackState::Paused),
            volume: 1.0,
            ..PlayerCell::default()
        });
        let index = world.players.len() - 1;
        Ok(Box::new(FakePlayer {
            world: Arc::clone(&self.world),
            index,
        }))
    }
}

struct FakePlayer {
    world: Arc<Mutex<World>>,
    index: usize,
}

impl FakePlayer {
    fn with<R>(&self, edit: impl FnOnce(&mut PlayerCell, Option<Duration>) -> R) -> R {
        let mut world = lock(&self.world);
        let duration = world.duration;
        edit(&mut world.players[self.index], duration)
    }
}

impl FakePlayer {
    fn move_to(&self, command: &'static str, position: Duration) {
        let mut world = lock(&self.world);
        let (duration, delay) = (world.duration, world.delay_seeks);
        let cell = &mut world.players[self.index];
        cell.commands.push(command);
        let target = duration.map_or(position, |total| position.min(total));
        if delay {
            cell.pending_seek = Some(target);
        } else {
            cell.position = target;
        }
        if cell.state == Some(PlaybackState::Ended) {
            cell.state = Some(PlaybackState::Paused);
        }
    }
}

impl MediaPlayer for FakePlayer {
    fn play(&mut self) {
        self.with(|cell, _| {
            cell.commands.push("play");
            if cell.state == Some(PlaybackState::Ended) {
                cell.position = Duration::ZERO;
            }
            cell.state = Some(PlaybackState::Playing);
        });
    }

    fn pause(&mut self) {
        self.with(|cell, _| {
            cell.commands.push("pause");
            cell.state = Some(PlaybackState::Paused);
        });
    }

    fn seek(&mut self, position: Duration) {
        self.move_to("seek", position);
    }

    fn seek_exact(&mut self, position: Duration) {
        self.move_to("seek_exact", position);
    }

    fn set_volume(&mut self, volume: f32) {
        self.with(|cell, _| {
            cell.commands.push("volume");
            cell.volume = step_volume(volume, 0.0);
        });
    }

    fn set_muted(&mut self, muted: bool) {
        self.with(|cell, _| {
            cell.commands.push("mute");
            cell.muted = muted;
        });
    }

    fn snapshot(&mut self) -> PlayerSnapshot {
        let size = lock(&self.world).video_size;
        self.with(|cell, duration| PlayerSnapshot {
            state: cell.state.clone().unwrap_or(PlaybackState::Loading),
            position: cell.position,
            duration,
            video_size: size,
            volume: cell.volume,
            muted: cell.muted,
        })
    }

    fn take_frame(&mut self) -> Option<VideoFrame> {
        None
    }
}

impl Drop for FakePlayer {
    fn drop(&mut self) {
        let mut world = lock(&self.world);
        world.live -= 1;
        world.players[self.index].released = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::probe::{Container, MediaKind, MediaProbe};

    fn source() -> MediaSource {
        MediaSource {
            path: PathBuf::from("/ws/a.wav"),
            probe: MediaProbe {
                kind: MediaKind::Audio,
                container: Container::Wav,
                codecs: Vec::new(),
            },
        }
    }

    #[test]
    fn playing_advances_pauses_ends_and_releases_on_drop() {
        let backend = FakeBackend::new();
        let mut player = backend.open(&source()).expect("opens");
        player.play();
        backend.advance(Duration::from_secs(10));
        assert_eq!(player.snapshot().position, Duration::from_secs(10));
        player.pause();
        backend.advance(Duration::from_secs(10));
        assert_eq!(player.snapshot().position, Duration::from_secs(10));
        player.play();
        backend.advance(Duration::from_secs(100));
        assert_eq!(player.snapshot().state, PlaybackState::Ended);
        assert_eq!(backend.live_players(), 1);
        drop(player);
        assert_eq!(backend.live_players(), 0);
        assert!(backend.is_released(0));
    }

    #[test]
    fn open_can_be_scripted_to_fail() {
        let backend = FakeBackend::new();
        backend.fail_next_open(OpenError::Corrupt("bad".into()));
        assert!(backend.open(&source()).is_err());
        assert!(backend.open(&source()).is_ok());
    }
}
