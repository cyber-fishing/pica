//! Running one Feishu job on the background executor under a task-center
//! task: progress is sampled, cancelling reaches the CLI and the end of the job
//! is always reported.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures::future::{Either, select};
use gpui::{App, BackgroundExecutor, Entity};
use pica_lark::CancelToken;
use pica_lark::docx::ImportProgress;

use super::Env;
use crate::i18n;
use crate::task_center::{Phase, Progress, Scope, TaskCenter, TaskHandle, TaskKind};

/// The newest progress a worker published.
#[derive(Clone, Default)]
pub(super) struct Latest(Arc<Mutex<Option<ImportProgress>>>);

impl Latest {
    pub(super) fn publish(&self, progress: ImportProgress) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(progress);
    }

    fn take(&self) -> Option<ImportProgress> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take()
    }
}

/// Starts a cancellable task named by the `title_key` string.
pub(super) fn begin(
    env: &Env,
    title_key: &str,
    cancel: &CancelToken,
    cx: &mut App,
) -> Option<TaskHandle> {
    if !crate::official_plugins::FEISHU.enabled(cx) {
        return None;
    }
    let center: Entity<TaskCenter> = env.tasks.upgrade()?;
    let mut handle = center.update(cx, |center, cx| {
        center.begin(
            TaskKind::Import,
            Scope::Workspace,
            i18n::tr(title_key).to_string(),
            cx,
        )
    });
    let cancel = cancel.clone();
    handle.enter(
        Phase::Running,
        Progress::Indeterminate,
        Some(Box::new(move || cancel.cancel())),
        cx,
    );
    Some(handle)
}

/// Waits for `work`, reporting its published progress every 250 ms.
pub(super) async fn observe<T: 'static>(
    executor: BackgroundExecutor,
    work: gpui::Task<T>,
    latest: Latest,
    mut report: impl FnMut(ImportProgress),
) -> T {
    let mut work = Box::pin(work);
    loop {
        let timer = Box::pin(executor.timer(Duration::from_millis(250)));
        match select(work, timer).await {
            Either::Left((result, _)) => return result,
            Either::Right(((), pending)) => {
                work = pending;
                if let Some(progress) = latest.take() {
                    report(progress);
                }
            }
        }
    }
}

/// The task-center form of media progress.
pub(super) fn task_progress(progress: &ImportProgress) -> Progress {
    Progress::Import {
        file: i18n::text(
            "feishu_sync.media_progress",
            &[
                ("done".to_owned(), progress.done.to_string()),
                ("total".to_owned(), progress.total.to_string()),
            ],
            "Media",
        )
        .to_string(),
        files_done: progress.done,
        files_total: progress.total,
        bytes_done: 0,
        bytes_total: 0,
    }
}
