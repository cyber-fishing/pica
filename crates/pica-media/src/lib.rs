//! Media for Pica: content probing, the playback backend trait and the pure
//! player logic (ADR 0004). This crate never depends on GPUI, so everything in
//! it is testable headlessly; the host paints frames and routes input.

mod backend;
mod budget;
mod control;
mod copy;
#[cfg(any(test, feature = "test-support"))]
pub mod fake;
mod probe;

pub use backend::{
    FramePixels, MediaBackend, MediaPlayer, MediaSource, NullBackend, OpenError, PlaybackState,
    PlayerSnapshot, VideoFrame,
};
pub use budget::{MAX_AUDIO_BYTES, MAX_IMAGE_BYTES, MAX_VIDEO_BYTES};
pub use control::{
    Command, fit_video, format_clock, fraction_of, key_command, position_at, step_position,
    step_volume,
};
pub use copy::{
    CHUNK_BYTES, Copied, CopyError, copy_hashed, mark_process_start, sweep_stale_staging,
};
pub use probe::{Container, MediaKind, MediaProbe, probe_bytes, probe_reader};
