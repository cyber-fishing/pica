//! The platform seam: a backend opens a file into a player; the host polls it.
//!
//! Nothing here blocks on decoding. A backend's `open` only starts loading;
//! readiness, duration and failure arrive through [`MediaPlayer::snapshot`].
//! Dropping a player releases every system resource it holds.

use std::path::PathBuf;
use std::time::Duration;

use crate::probe::MediaProbe;

/// A canonical, sandbox-checked workspace file and what probing found in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaSource {
    /// The canonical path of the file.
    pub path: PathBuf,
    /// The probed content; its kind is audio or video.
    pub probe: MediaProbe,
}

/// Why a file cannot be played.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum OpenError {
    /// This platform has no backend yet.
    #[error("playback is not supported on this platform yet")]
    PlatformNotSupported,
    /// The container was recognised but the system cannot decode it.
    #[error("the system cannot decode this file: {0}")]
    Unsupported(String),
    /// The file could not be opened or is damaged.
    #[error("the file cannot be played: {0}")]
    Corrupt(String),
}

/// Where playback is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlaybackState {
    /// The system is still loading the file's headers.
    Loading,
    /// Ready and not playing.
    Paused,
    /// Playing.
    Playing,
    /// Reached the end.
    Ended,
    /// Cannot be played; the player will not recover.
    Failed(OpenError),
}

/// A consistent reading of a player.
#[derive(Clone, Debug, PartialEq)]
pub struct PlayerSnapshot {
    /// Where playback is.
    pub state: PlaybackState,
    /// The playback position.
    pub position: Duration,
    /// The total length, once known.
    pub duration: Option<Duration>,
    /// The natural size of the video in pixels, once known.
    pub video_size: Option<(u32, u32)>,
    /// Volume in `0.0..=1.0`.
    pub volume: f32,
    /// Whether output is muted.
    pub muted: bool,
}

/// The pixels of one video frame. Only platforms whose renderer can paint the
/// backend's native buffer without a copy have a variant; a platform without
/// one never produces frames (its backend reports `Unsupported`).
#[derive(Clone, Debug)]
pub enum FramePixels {
    /// A CoreVideo pixel buffer that GPUI paints without a copy.
    #[cfg(target_os = "macos")]
    CoreVideo(objc2_core_foundation::CFRetained<objc2_core_video::CVPixelBuffer>),
}

/// One decoded video frame.
#[derive(Clone, Debug)]
pub struct VideoFrame {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// The pixels.
    pub pixels: FramePixels,
}

/// One open media file. All methods return immediately.
pub trait MediaPlayer {
    /// Starts or resumes playback; restarts from the beginning after the end.
    fn play(&mut self);
    /// Pauses playback.
    fn pause(&mut self);
    /// Moves near `position` (clamped to the duration), favouring speed: the
    /// result may land on a nearby keyframe. Used for scrubbing previews.
    fn seek(&mut self, position: Duration);
    /// Moves exactly to `position` (clamped to the duration), however long it
    /// takes. Playing keeps playing and paused stays paused.
    fn seek_exact(&mut self, position: Duration);
    /// Sets the volume, clamped to `0.0..=1.0`.
    fn set_volume(&mut self, volume: f32);
    /// Mutes or unmutes without losing the volume.
    fn set_muted(&mut self, muted: bool);
    /// Reads the current state.
    fn snapshot(&mut self) -> PlayerSnapshot;
    /// The newest video frame, once per frame; `None` when nothing new is
    /// ready or the file has no video.
    fn take_frame(&mut self) -> Option<VideoFrame>;
}

/// A platform's way of playing files.
pub trait MediaBackend {
    /// Starts opening `source`. Dropping the returned player releases it.
    ///
    /// # Errors
    ///
    /// Returns the reason when the file cannot be played at all.
    fn open(&self, source: &MediaSource) -> Result<Box<dyn MediaPlayer>, OpenError>;
}

/// The backend of platforms without one: every file is unsupported.
#[derive(Clone, Copy, Debug, Default)]
pub struct NullBackend;

impl MediaBackend for NullBackend {
    fn open(&self, _source: &MediaSource) -> Result<Box<dyn MediaPlayer>, OpenError> {
        Err(OpenError::PlatformNotSupported)
    }
}
