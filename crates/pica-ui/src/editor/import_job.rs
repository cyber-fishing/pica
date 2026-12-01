//! Shared state of one running media import: a cancel flag the worker checks
//! and the progress the worker reports, readable from the UI thread.

use std::sync::{
    Mutex, PoisonError,
    atomic::{AtomicBool, Ordering},
};

use crate::task_center::Progress;

/// One import's cancellation flag and progress counters.
#[derive(Debug, Default)]
pub(super) struct ImportJob {
    cancel: AtomicBool,
    finished: AtomicBool,
    progress: Mutex<CopyProgress>,
}

#[derive(Debug, Default)]
struct CopyProgress {
    file: String,
    files_done: usize,
    files_total: usize,
    done: u64,
    total: u64,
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

    pub(super) fn start_file(&self, file: String, files_done: usize, files_total: usize) {
        *self.progress.lock().unwrap_or_else(PoisonError::into_inner) = CopyProgress {
            file,
            files_done,
            files_total,
            ..CopyProgress::default()
        };
    }

    pub(super) fn record(&self, done: u64, total: u64) {
        let mut progress = self.progress.lock().unwrap_or_else(PoisonError::into_inner);
        progress.total = total;
        progress.done = done.min(total);
    }

    pub(super) fn finish(&self) {
        self.finished.store(true, Ordering::Relaxed);
    }

    pub(super) fn is_finished(&self) -> bool {
        self.finished.load(Ordering::Relaxed)
    }

    pub(super) fn progress(&self, min_total: u64) -> Option<Progress> {
        let progress = self.progress.lock().unwrap_or_else(PoisonError::into_inner);
        if progress.total < min_total {
            return None;
        }
        Some(Progress::Import {
            file: progress.file.clone(),
            files_done: progress.files_done,
            files_total: progress.files_total,
            bytes_done: progress.done,
            bytes_total: progress.total,
        })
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
        assert_eq!(job.progress(100), None);
        job.record(10, 50);
        assert_eq!(job.progress(100), None);
        job.record(150, 200);
        assert_eq!(
            job.progress(100),
            Some(Progress::Import {
                file: String::new(),
                files_done: 0,
                files_total: 0,
                bytes_done: 150,
                bytes_total: 200
            })
        );
        job.record(300, 200);
        assert_eq!(
            job.progress(100),
            Some(Progress::Import {
                file: String::new(),
                files_done: 0,
                files_total: 0,
                bytes_done: 200,
                bytes_total: 200
            })
        );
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
