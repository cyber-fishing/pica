//! Size budgets for copying audio and video into or out of a workspace. Both
//! kinds are streamed in fixed-size chunks, so the budget bounds disk use and
//! time, never memory.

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
