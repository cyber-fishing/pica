//! The state of one slider drag: what the bar shows while the pointer is
//! down, when preview seeks are due, and how long the target is held after
//! release so the bar never snaps back to a stale position. Pure: the caller
//! passes the time.

use std::time::{Duration, Instant};

/// Minimum time between preview seeks while dragging (about 10 Hz).
pub(crate) const PREVIEW_INTERVAL: Duration = Duration::from_millis(100);
/// How long the target is shown after release when the player does not catch up.
pub(crate) const HOLD: Duration = Duration::from_millis(600);
/// How close the player's reported fraction must be for the hold to end.
const SETTLED: f32 = 0.01;

/// Which slider is being dragged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Slider {
    /// The progress track.
    Progress,
    /// The volume track.
    Volume,
}

/// One drag, from press to the moment the player has caught up.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Scrub {
    pub slider: Slider,
    /// Where the pointer is, as a fraction of the track.
    pub target: f32,
    /// Where the slider was when the drag started; Esc returns here.
    pub origin: f32,
    last_preview: Option<Instant>,
    released: Option<Instant>,
}

impl Scrub {
    /// A drag that starts at `target` (the press itself previews).
    pub(crate) fn new(slider: Slider, target: f32, origin: f32, now: Instant) -> Self {
        Self {
            slider,
            target,
            origin,
            last_preview: Some(now),
            released: None,
        }
    }

    /// The pointer moved to `fraction`; `true` when a preview seek is due.
    pub(crate) fn moved(&mut self, fraction: f32, now: Instant) -> bool {
        self.target = fraction.clamp(0.0, 1.0);
        let due = self
            .last_preview
            .is_none_or(|last| now.duration_since(last) >= PREVIEW_INTERVAL);
        if due {
            self.last_preview = Some(now);
        }
        due
    }

    /// The button was released.
    pub(crate) fn release(&mut self, now: Instant) {
        self.released = Some(now);
    }

    /// Whether the bar still shows the target rather than the player's value:
    /// always while dragging, and after release until the player reports
    /// (about) the target or the hold times out.
    pub(crate) fn shows_target(&self, now: Instant, reported: f32) -> bool {
        match self.released {
            None => true,
            Some(at) => now.duration_since(at) < HOLD && (reported - self.target).abs() > SETTLED,
        }
    }

    /// Whether the button is still down.
    pub(crate) fn is_dragging(&self) -> bool {
        self.released.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previews_are_throttled_to_ten_per_second() {
        let start = Instant::now();
        let mut scrub = Scrub::new(Slider::Progress, 0.1, 0.0, start);
        let mut previews = 0;
        for step in 1..=100 {
            // 100 moves in half a second.
            let now = start + Duration::from_millis(step * 5);
            previews += usize::from(scrub.moved(step as f32 / 100.0, now));
        }
        assert!((4..=6).contains(&previews), "{previews}");
        assert_eq!(scrub.target, 1.0);
    }

    #[test]
    fn the_target_is_shown_while_dragging_and_until_the_player_catches_up() {
        let start = Instant::now();
        let mut scrub = Scrub::new(Slider::Progress, 0.8, 0.2, start);
        assert!(
            scrub.shows_target(start, 0.2),
            "dragging ignores the player"
        );
        scrub.release(start);
        let soon = start + Duration::from_millis(100);
        assert!(scrub.shows_target(soon, 0.2), "a stale report is not shown");
        assert!(!scrub.shows_target(soon, 0.795), "caught up");
        assert!(!scrub.shows_target(start + HOLD, 0.2), "timed out");
    }
}
