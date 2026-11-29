//! Size budgets for copying media into or out of a workspace. Audio and
//! video use fixed-size chunks, so their budgets bound disk use and time.

use crate::probe::MediaKind;

/// Maximum bytes for one image (64 MiB). Images are decoded in memory to
/// validate them (with a separate 128 MiB decode cap), so this is the one
/// budget that bounds memory; 64 MiB covers large camera and scan exports
/// while a whole-file read stays harmless on a desktop.
pub const MAX_IMAGE_BYTES: u64 = 64 * 1024 * 1024;
/// Maximum bytes for one audio file (512 MiB): hours of lossless audio fit.
pub const MAX_AUDIO_BYTES: u64 = 512 * 1024 * 1024;
/// Maximum bytes for one video file (4 GiB): a long recording or a short
/// feature.
pub const MAX_VIDEO_BYTES: u64 = 4 * 1024 * 1024 * 1024;

impl MediaKind {
    /// The byte limit for importing or portably exporting a file of this kind.
    #[must_use]
    pub const fn max_copy_bytes(self) -> u64 {
        match self {
            Self::Image => MAX_IMAGE_BYTES,
            Self::Audio => MAX_AUDIO_BYTES,
            Self::Video => MAX_VIDEO_BYTES,
        }
    }
}
