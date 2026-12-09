//! Double-press quit confirmation guard (macOS `Cmd+Q` accidental-quit protection).

use std::time::{Duration, Instant};

/// Window within which a second distinct quit keypress confirms exit.
pub const QUIT_CONFIRMATION: Duration = Duration::from_secs(2);

/// How a quit request entered the application.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuitInput {
    /// Explicit menu action, command palette, or OS session termination.
    Explicit,
    /// Fresh keyboard shortcut press.
    KeyPress,
    /// OS key-repeat generated while holding the shortcut down.
    KeyRepeat,
}

/// Outcome of evaluating one quit request against [`QuitConfirmation`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuitDecision {
    /// Ignore key repeat without changing the timer.
    Ignore,
    /// First press: display the confirmation prompt and wait for a second press.
    Warn,
    /// Confirmed: proceed to workspace dirty-check and exit.
    Quit,
}

/// One recorded quit press attempt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QuitAttempt<W> {
    /// Window key or identity that received the press.
    pub window: Option<W>,
    /// Monotonic timestamp of the press.
    pub started: Instant,
}

/// Tracks the two-second double-press quit confirmation state.
#[derive(Clone, Debug)]
pub struct QuitConfirmation<W>(Option<QuitAttempt<W>>);

impl<W> Default for QuitConfirmation<W> {
    fn default() -> Self {
        Self(None)
    }
}

impl<W: Eq> QuitConfirmation<W> {
    /// Evaluates `input` at `attempt` and returns whether to ignore, warn, or quit.
    pub fn accept(&mut self, input: QuitInput, attempt: QuitAttempt<W>) -> QuitDecision {
        if input == QuitInput::KeyRepeat {
            return QuitDecision::Ignore;
        }
        let previous = self.0.take();
        if input == QuitInput::Explicit
            || previous.is_some_and(|previous| {
                previous.window == attempt.window
                    && attempt.started.duration_since(previous.started) < QUIT_CONFIRMATION
            })
        {
            QuitDecision::Quit
        } else {
            self.0 = Some(attempt);
            QuitDecision::Warn
        }
    }

    /// Clears any pending confirmation state.
    pub fn reset(&mut self) {
        self.0 = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_two_distinct_presses_within_two_seconds() {
        let start = Instant::now();
        let attempt = |age| QuitAttempt {
            window: Some("main"),
            started: start + age,
        };
        let mut guard = QuitConfirmation::default();
        assert_eq!(
            guard.accept(QuitInput::KeyPress, attempt(Duration::ZERO)),
            QuitDecision::Warn
        );
        assert_eq!(
            guard.accept(QuitInput::KeyRepeat, attempt(Duration::from_millis(200))),
            QuitDecision::Ignore
        );
        assert_eq!(
            guard.accept(QuitInput::KeyPress, attempt(Duration::from_secs(1))),
            QuitDecision::Quit
        );
        assert_eq!(
            guard.accept(QuitInput::KeyPress, attempt(Duration::from_secs(2))),
            QuitDecision::Warn
        );
        assert_eq!(
            guard.accept(QuitInput::Explicit, attempt(Duration::from_secs(5))),
            QuitDecision::Quit
        );
    }
}
