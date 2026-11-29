//! Media for Pica: content probing, bounded raster decoding, the playback
//! backend trait and pure player logic. The host paints frames and routes input.

mod backend;
mod budget;
mod control;
mod copy;
#[cfg(any(test, feature = "test-support"))]
pub mod fake;
mod probe;
mod raster;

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
pub use raster::{
    MAX_RASTER_DIMENSION, RasterDecodeError, RasterImage, decode_raster, is_raster_extension,
};
