//! The single place that reads the system clock.

use std::time::{SystemTime, UNIX_EPOCH};

use pica_buffer::Timestamp;

/// The current time in milliseconds since the Unix epoch. A clock set before
/// the Unix epoch reads as zero.
pub(crate) fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

/// The current time as a commit timestamp. A clock set before the Unix epoch
/// reads as zero.
pub(crate) fn now() -> Timestamp {
    Timestamp::from_millis(now_millis())
}
