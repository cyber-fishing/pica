//! One cancel switch for the export and the git halves of a publish.

use pica_export::CancelToken as ExportCancel;
use pica_git::CancelToken as GitCancel;

/// Stops a running publish step from another thread: the site build and the
/// running git process both stop where they can. Clones share the switch.
#[derive(Clone, Debug, Default)]
pub struct Cancellation {
    export: ExportCancel,
    git: GitCancel,
}

impl Cancellation {
    /// A switch that has not been used.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Asks the running step to stop.
    pub fn cancel(&self) {
        self.export.cancel();
        self.git.cancel();
    }

    /// Whether [`Cancellation::cancel`] was called.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.export.is_cancelled()
    }

    /// The token the site exporter observes.
    #[must_use]
    pub fn export(&self) -> &ExportCancel {
        &self.export
    }

    /// The token the git operations observe.
    #[must_use]
    pub fn git(&self) -> &GitCancel {
        &self.git
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_cancel_reaches_both_halves_and_every_clone() {
        let cancel = Cancellation::new();
        let clone = cancel.clone();
        assert!(!clone.is_cancelled());
        cancel.cancel();
        assert!(clone.is_cancelled());
        assert!(clone.export().is_cancelled());
        assert!(clone.git().is_cancelled());
    }
}
