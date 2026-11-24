//! The single place that reads the system clock.

use std::time::{SystemTime, UNIX_EPOCH};

use pica_buffer::Timestamp;

/// The current time as a commit timestamp. A clock set before the Unix epoch
/// reads as zero.
pub(crate) fn now() -> Timestamp {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        });
    Timestamp::from_millis(millis)
}
