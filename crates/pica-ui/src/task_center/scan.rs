//! Shared task lifecycle for interruptible workspace scans.

use gpui::{App, AsyncApp, Entity};
use pica_workspace::{ScanCancel, ScanProgress};

use super::{Completion, Progress, Scope, TaskCenter, TaskHandle, TaskKind, work};
use crate::i18n;

pub(crate) struct ScanTask {
    handle: Option<TaskHandle>,
    pub(crate) cancel: ScanCancel,
}

impl ScanTask {
    pub(crate) fn start(
        center: Option<Entity<TaskCenter>>,
        kind: TaskKind,
        scope: Scope,
        title: &'static str,
        cx: &mut App,
    ) -> Self {
        let cancel = ScanCancel::new();
        let stop = cancel.clone();
        Self {
            handle: TaskHandle::start(
                center,
                kind,
                scope,
                i18n::tr(title).to_string(),
                Progress::Label("tasks.discover"),
                move || stop.cancel(),
                cx,
            ),
            cancel,
        }
    }

    pub(crate) async fn run<R: Send + 'static>(
        &self,
        cx: &AsyncApp,
        run: impl FnOnce(&ScanCancel, &dyn work::ProgressReporter<ScanProgress>) -> R + Send + 'static,
    ) -> R {
        let cancel = self.cancel.clone();
        work::spawn(
            cx.background_executor().clone(),
            move |report: &dyn work::ProgressReporter<ScanProgress>| run(&cancel, report),
        )
        .observe(|progress| {
            if let Some(task) = &self.handle {
                let progress = match progress {
                    ScanProgress::Discovering => Progress::Label("tasks.discover"),
                    ScanProgress::Files { done, total } => Progress::Count {
                        label: "tasks.files",
                        done,
                        total,
                    },
                };
                cx.update(|cx| task.report(progress, cx));
            }
        })
        .await
    }

    pub(crate) fn finish_reported(self, outcome: Completion, message: String, cx: &mut App) {
        if let Some(handle) = self.handle {
            handle.finish_simple(outcome, message, cx);
        }
    }

    pub(crate) fn finish(self, outcome: Completion, message: String, cx: &mut App) -> bool {
        let cancelled = self.cancel.is_cancelled();
        let (outcome, message) = if cancelled {
            (Completion::Cancelled, String::new())
        } else {
            (outcome, message)
        };
        self.finish_reported(outcome, message, cx);
        cancelled
    }
}
