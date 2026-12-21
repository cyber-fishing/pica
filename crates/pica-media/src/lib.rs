//! Media for Pica: content probing, bounded raster decoding, and pure player
//! control logic. The host paints frames and routes input.

mod budget;
mod control;
mod copy;
mod probe;
mod raster;

pub use budget::{MAX_AUDIO_BYTES, MAX_IMAGE_BYTES, MAX_VIDEO_BYTES};
pub use control::{
    Command, fit_video, format_clock, fraction_of, key_command, position_at, step_position,
    step_volume,
};
pub use copy::{
    CHUNK_BYTES, Copied, CopyError, copy_hashed, mark_process_start, sweep_stale_staging,
};
pub use probe::{
    Container, MediaKind, MediaProbe, probe_bytes, probe_image_dimensions_file, probe_reader,
};
pub use raster::{
    MAX_RASTER_DIMENSION, RasterDecodeError, RasterImage, decode_raster, is_raster_extension,
};
