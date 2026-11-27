//! Media for Pica: content probing, the playback backend trait and the pure
//! player logic (ADR 0004). This crate never depends on GPUI, so everything in
//! it is testable headlessly; the host paints frames and routes input.

mod backend;
mod control;
#[cfg(any(test, feature = "test-support"))]
pub mod fake;
mod probe;

pub use backend::{
    FramePixels, MediaBackend, MediaPlayer, MediaSource, NullBackend, OpenError, PlaybackState,
    PlayerSnapshot, VideoFrame,
};
pub use control::{
    Command, fit_video, format_clock, fraction_of, key_command, position_at, step_position,
    step_volume,
};
pub use probe::{Container, MediaKind, MediaProbe, probe_bytes, probe_reader};
