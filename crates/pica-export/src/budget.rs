//! The lifetime budget of one export: a cancel token and an overall deadline
//! that every preparation stage polls.

use std::time::{Duration, Instant};

use crate::error::ExportError;
use crate::pandoc::CancelToken;

/// When an export has to stop, and how it is told to.
#[derive(Clone, Debug, Default)]
pub(crate) struct Budget {
    deadline: Option<Instant>,
    cancel: Option<CancelToken>,
}

impl Budget {
    /// Never expires and cannot be cancelled.
    pub(crate) fn unbounded() -> Self {
        Self::default()
    }

    /// Expires `timeout` after now and is cancelled with `cancel`. A timeout
    /// too large to represent never expires.
    pub(crate) fn starting_now(timeout: Duration, cancel: &CancelToken) -> Self {
        Self {
            deadline: Instant::now().checked_add(timeout),
            cancel: Some(cancel.clone()),
        }
    }

    /// Cancellation wins over expiry, so an explicit stop is reported as one.
    ///
    /// # Errors
    ///
    /// [`ExportError::Cancelled`] or [`ExportError::Timeout`].
    pub(crate) fn check(&self) -> Result<(), ExportError> {
        if self.cancel.as_ref().is_some_and(CancelToken::is_cancelled) {
            return Err(ExportError::Cancelled);
        }
        if self
            .deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            return Err(ExportError::Timeout);
        }
        Ok(())
    }

    /// The time left for a later stage.
    ///
    /// # Errors
    ///
    /// As [`check`](Self::check), also when nothing is left.
    pub(crate) fn remaining(&self) -> Result<Duration, ExportError> {
        self.check()?;
        Ok(self.deadline.map_or(Duration::MAX, |deadline| {
            deadline.saturating_duration_since(Instant::now())
        }))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::Budget;
    use crate::error::ExportError;
    use crate::pandoc::CancelToken;

    #[test]
    fn an_unbounded_budget_never_stops() {
        assert!(Budget::unbounded().check().is_ok());
        assert_eq!(Budget::unbounded().remaining().ok(), Some(Duration::MAX));
    }

    #[test]
    fn a_spent_deadline_times_out() {
        let budget = Budget::starting_now(Duration::ZERO, &CancelToken::new());
        assert!(matches!(budget.check(), Err(ExportError::Timeout)));
        assert!(matches!(budget.remaining(), Err(ExportError::Timeout)));
    }

    #[test]
    fn cancellation_wins_over_an_expired_deadline() {
        let cancel = CancelToken::new();
        cancel.cancel();
        let budget = Budget::starting_now(Duration::ZERO, &cancel);
        assert!(matches!(budget.check(), Err(ExportError::Cancelled)));
    }

    #[test]
    fn remaining_shrinks_but_stays_within_the_timeout() {
        let budget = Budget::starting_now(Duration::from_secs(60), &CancelToken::new());
        assert!(
            budget
                .remaining()
                .is_ok_and(|left| left <= Duration::from_secs(60))
        );
    }

    #[test]
    fn an_unrepresentable_timeout_does_not_expire() {
        let budget = Budget::starting_now(Duration::MAX, &CancelToken::new());
        assert!(budget.check().is_ok());
    }
}
