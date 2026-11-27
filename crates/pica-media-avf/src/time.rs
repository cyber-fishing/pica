//! `CMTime` and `Duration`.

use std::time::Duration;

use objc2_core_media::CMTime;

/// Preferred timescale for times we create: finer than any frame rate.
const TIMESCALE: i32 = 600;

/// The seconds of a valid, finite time; `None` for invalid, indefinite or
/// infinite times (an item whose duration is not known yet).
pub(crate) fn seconds(time: CMTime) -> Option<f64> {
    // SAFETY: `CMTimeGetSeconds` is a pure function of its by-value argument.
    let seconds = unsafe { time.seconds() };
    seconds.is_finite().then_some(seconds.max(0.0))
}

pub(crate) fn duration(time: CMTime) -> Option<Duration> {
    seconds(time).map(Duration::from_secs_f64)
}

pub(crate) fn cm_time(position: Duration) -> CMTime {
    // SAFETY: `CMTimeMakeWithSeconds` is a pure function of its arguments.
    unsafe { CMTime::with_seconds(position.as_secs_f64(), TIMESCALE) }
}

/// The zero time, as the tolerance of an exact seek.
pub(crate) fn zero() -> CMTime {
    // SAFETY: `CMTimeMake` is a pure function of its arguments.
    unsafe { CMTime::new(0, 1) }
}
