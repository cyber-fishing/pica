//! Waiting between device-flow polls. The wait is a trait so that tests can
//! record the intervals instead of sleeping.

use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

/// The longest single sleep, so that a cancel is seen at least every 100 ms.
const SLICE: Duration = Duration::from_millis(100);

/// Waits between two polls.
pub(crate) trait Pause {
    /// Waits for `duration`. Returns `false` as soon as `cancel` is set.
    fn wait(&mut self, duration: Duration, cancel: &AtomicBool) -> bool;
}

/// The real wait: sleeps in slices and checks `cancel` before each one.
pub(crate) struct Sleep;

impl Pause for Sleep {
    fn wait(&mut self, duration: Duration, cancel: &AtomicBool) -> bool {
        if cancel.load(Ordering::Relaxed) {
            return false;
        }
        let Some(deadline) = Instant::now().checked_add(duration) else {
            let mut remaining = duration;
            while !remaining.is_zero() {
                if cancel.load(Ordering::Relaxed) {
                    return false;
                }
                let step = remaining.min(SLICE);
                thread::sleep(step);
                remaining = remaining.saturating_sub(step);
            }
            return true;
        };
        loop {
            if cancel.load(Ordering::Relaxed) {
                return false;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return true;
            }
            thread::sleep(left.min(SLICE));
        }
    }
}

/// A wait that records the durations it is asked for and never sleeps.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct Recorder {
    pub(crate) waits: Vec<Duration>,
}

#[cfg(test)]
impl Pause for Recorder {
    fn wait(&mut self, duration: Duration, cancel: &AtomicBool) -> bool {
        self.waits.push(duration);
        !cancel.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_zero_wait_returns_at_once() {
        assert!(Sleep.wait(Duration::ZERO, &AtomicBool::new(false)));
    }

    #[test]
    fn a_set_flag_ends_the_wait_before_any_sleep() {
        let started = Instant::now();
        assert!(!Sleep.wait(Duration::from_secs(60), &AtomicBool::new(true)));
        assert!(started.elapsed() < Duration::from_millis(50));
    }

    #[test]
    fn a_short_wait_lasts_its_duration() {
        let started = Instant::now();
        assert!(Sleep.wait(Duration::from_millis(30), &AtomicBool::new(false)));
        assert!(started.elapsed() >= Duration::from_millis(30));
    }

    #[test]
    fn the_recorder_keeps_every_requested_wait() {
        let mut recorder = Recorder::default();
        assert!(recorder.wait(Duration::from_secs(5), &AtomicBool::new(false)));
        assert!(!recorder.wait(Duration::from_secs(10), &AtomicBool::new(true)));
        assert_eq!(
            recorder.waits,
            [Duration::from_secs(5), Duration::from_secs(10)]
        );
    }
}
