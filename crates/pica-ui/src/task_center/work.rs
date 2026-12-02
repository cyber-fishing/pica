//! Progress from background publish workers. Each stage has one latest value;
//! a fast worker cannot make the UI queue a notification per page.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::future::{Either, select};
use gpui::{BackgroundExecutor, SharedString, Task};
use pica_export::{SiteBuildProgress, SiteProgress};

use crate::i18n;

pub(crate) trait ProgressReporter<P>: Send + Sync {
    fn report(&self, progress: P);
}

#[derive(Clone, Default)]
pub(crate) struct PublishProgress(Arc<Mutex<Option<Operation>>>);

impl ProgressReporter<Operation> for PublishProgress {
    fn report(&self, progress: Operation) {
        *self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(progress);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Operation {
    CheckTarget,
    CollectPages,
    Build(SiteBuildProgress),
    CheckPages,
    ConfigurePages,
    CompareBranch,
    BuildOverview,
    CheckVisibility,
    CreateRepository,
    Upload,
}

impl From<pica_publish::Step> for Operation {
    fn from(step: pica_publish::Step) -> Self {
        use pica_publish::Step;
        match step {
            Step::CheckTarget => Self::CheckTarget,
            Step::CollectPages => Self::CollectPages,
            Step::Build(event) => Self::Build(event),
            Step::CheckVisibility => Self::CheckVisibility,
            Step::CompareBranch => Self::CompareBranch,
            Step::Upload => Self::Upload,
        }
    }
}

/// Lets a publish target report its steps to a [`PublishProgress`].
pub(crate) struct StepSink(pub(crate) PublishProgress);

impl pica_publish::ProgressSink for StepSink {
    fn report(&self, step: pica_publish::Step) {
        self.0.report(Operation::from(step));
    }
}

impl Operation {
    pub(crate) fn text(self) -> SharedString {
        use SiteBuildProgress::{Finishing, Preparing, Writing};
        let key = match self {
            Self::CheckTarget => "publish_progress.check_target",
            Self::CollectPages => "publish_progress.collect",
            Self::Build(Preparing(pages)) => return page_count("publish_progress.prepare", pages),
            Self::Build(Writing(pages)) => return page_count("publish_progress.write", pages),
            Self::Build(Finishing) => "publish_progress.finish",
            Self::CheckPages => "publish_progress.check_pages",
            Self::ConfigurePages => "publish_progress.configure_pages",
            Self::CompareBranch => "publish_progress.compare",
            Self::BuildOverview => "publish_progress.overview",
            Self::CheckVisibility => "publish_progress.visibility",
            Self::CreateRepository => "publish_progress.create",
            Self::Upload => "publish_progress.upload",
        };
        i18n::tr(key)
    }
}

fn page_count(key: &str, pages: SiteProgress) -> SharedString {
    i18n::text(
        key,
        &[
            ("done".into(), pages.done.to_string()),
            ("total".into(), pages.total.to_string()),
        ],
        "Building pages",
    )
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct WorkStatus {
    pub(crate) operation: Option<Operation>,
    seconds: u64,
}

impl WorkStatus {
    pub(crate) fn detail(self) -> SharedString {
        let elapsed = self.elapsed();
        self.operation.map_or_else(
            || elapsed.clone(),
            |operation| format!("{} · {}", operation.text(), elapsed).into(),
        )
    }

    fn elapsed(self) -> SharedString {
        i18n::text(
            "publish_progress.elapsed",
            &[("seconds".into(), self.seconds.to_string())],
            "Elapsed time",
        )
    }
}

/// Observes an owned worker until completion. The final sample is always
/// delivered, including when the worker fails before the first timer tick.
pub(crate) async fn observe<T: 'static>(
    executor: BackgroundExecutor,
    work: Task<T>,
    progress: PublishProgress,
    mut report: impl FnMut(WorkStatus),
) -> T {
    let start = Instant::now();
    let mut work = Box::pin(work);
    let mut previous = WorkStatus::default();
    loop {
        let timer = Box::pin(executor.timer(Duration::from_millis(250)));
        let event = select(work, timer).await;
        let status = WorkStatus {
            operation: *progress
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            seconds: start.elapsed().as_secs(),
        };
        if status != previous {
            report(status);
            previous = status;
        }
        match event {
            Either::Left((result, _)) => return result,
            Either::Right(((), pending)) => work = pending,
        }
    }
}

pub(crate) fn git_timeout(duration: Duration) -> SharedString {
    i18n::text(
        "publish_progress.git_timeout",
        &[("seconds".into(), duration.as_secs().to_string())],
        "The Git command timed out.",
    )
}

pub(crate) fn push_timeout(duration: Duration) -> SharedString {
    i18n::text(
        "publish_progress.upload_timeout",
        &[("seconds".into(), duration.as_secs().to_string())],
        "The push timed out. Compare with the remote branch again before retrying.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_keeps_only_the_latest_operation_across_worker_clones() {
        let progress = PublishProgress::default();
        let worker = progress.clone();
        worker.report(Operation::CollectPages);
        worker.report(Operation::Build(SiteBuildProgress::Finishing));
        assert_eq!(
            *progress.0.lock().expect("snapshot"),
            Some(Operation::Build(SiteBuildProgress::Finishing))
        );
    }
}
