//! Shared state of one running media import: a cancel flag the worker checks
//! and the progress the worker reports, readable from the UI thread.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// One import's cancellation flag and progress counters.
#[derive(Debug, Default)]
pub(super) struct ImportJob {
    cancel: AtomicBool,
    finished: AtomicBool,
    done: AtomicU64,
    total: AtomicU64,
}

impl ImportJob {
    pub(super) fn cancel_flag(&self) -> &AtomicBool {
        &self.cancel
    }

    pub(super) fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub(super) fn was_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    pub(super) fn record(&self, done: u64, total: u64) {
        self.total.store(total, Ordering::Relaxed);
        self.done.store(done, Ordering::Relaxed);
    }

    pub(super) fn finish(&self) {
        self.finished.store(true, Ordering::Relaxed);
    }

    pub(super) fn is_finished(&self) -> bool {
        self.finished.load(Ordering::Relaxed)
    }

    /// Percent of the current file copied, once that file is at least
    /// `min_total` bytes; `None` for small files and before any progress.
    pub(super) fn percent_of_at_least(&self, min_total: u64) -> Option<u64> {
        let total = self.total.load(Ordering::Relaxed);
        if total < min_total {
            return None;
        }
        Some((self.done.load(Ordering::Relaxed).min(total) * 100) / total)
    }
}

/// A handle that cancels one running import, carried by
/// [`super::EditorEvent::ImportStarted`] so the workbench can offer a Cancel
/// action.
#[derive(Clone, Debug)]
pub struct ImportCancel(std::sync::Arc<ImportJob>);

impl ImportCancel {
    pub(super) fn new(job: std::sync::Arc<ImportJob>) -> Self {
        Self(job)
    }

    /// Cancels the import: the file being copied is discarded, files already
    /// stored stay and their embeds are still inserted.
    pub fn cancel(&self) {
        self.0.cancel();
    }
}

impl PartialEq for ImportCancel {
    fn eq(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for ImportCancel {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_is_reported_only_for_large_files() {
        let job = ImportJob::default();
        assert_eq!(job.percent_of_at_least(100), None);
        job.record(10, 50);
        assert_eq!(job.percent_of_at_least(100), None);
        job.record(150, 200);
        assert_eq!(job.percent_of_at_least(100), Some(75));
        job.record(300, 200);
        assert_eq!(job.percent_of_at_least(100), Some(100));
    }

    #[test]
    fn cancel_and_finish_are_sticky_flags() {
        let job = ImportJob::default();
        assert!(!job.was_cancelled() && !job.is_finished());
        job.cancel();
        job.finish();
        assert!(job.was_cancelled() && job.is_finished());
        assert!(job.cancel_flag().load(Ordering::Relaxed));
    }
}
