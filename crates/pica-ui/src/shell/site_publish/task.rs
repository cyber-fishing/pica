//! Running one wizard step in the background with progress and cancel.

use gpui::{App, Context, Window};
use pica_publish::{Cancellation, FailureKind, PublishError};

use super::wizard::{Pending, PublishWizard, Step};
use crate::i18n;
use crate::task_center::work::{self, PublishProgress, WorkStatus};
use crate::task_center::{Completion, Phase, Progress, Scope, TaskHandle, TaskKind};

impl PublishWizard {
    pub(super) fn start<R: Send + 'static>(
        &mut self,
        label: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
        work: impl FnOnce(&Cancellation, &PublishProgress) -> Result<R, PublishError> + Send + 'static,
        done: impl FnOnce(&mut Self, R, Option<TaskHandle>, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if !self.hooks.session.active() || self.pending.is_some() {
            return;
        }
        self.error = None;
        self.failed_step = None;
        self.disclosed = [0; 4];
        let cancel = Cancellation::new();
        let task = self
            .hooks
            .tasks
            .as_ref()
            .and_then(gpui::WeakEntity::upgrade)
            .map(|center| {
                let title = i18n::tr(label).to_string();
                let mut task = center.update(cx, |center, cx| {
                    center.begin(TaskKind::Publish, Scope::Workspace, title, cx)
                });
                let stop = cancel.clone();
                task.enter(
                    Phase::Running,
                    Progress::Label(label),
                    Some(Box::new(move || stop.cancel())),
                    cx,
                );
                task
            });
        self.pending = Some(Pending {
            label,
            cancel: cancel.clone(),
            status: WorkStatus::default(),
        });
        cx.spawn_in(window, async move |this, cx| {
            let worker_cancel = cancel.clone();
            let progress = PublishProgress::default();
            let worker_progress = progress.clone();
            let executor = cx.background_executor().clone();
            let worker = executor.spawn(async move { work(&worker_cancel, &worker_progress) });
            let result = work::observe(executor, worker, progress, |status| {
                if !cancel.is_cancelled() {
                    if let Some(task) = &task
                        && let Some(operation) = status.operation
                    {
                        let _ = cx.update(|_, cx| task.report(Progress::Operation(operation), cx));
                    }
                    let _ = this.update_in(cx, |this, _, cx| {
                        if let Some(pending) = &mut this.pending {
                            pending.status = status;
                            cx.notify();
                        }
                    });
                }
            })
            .await;
            if cancel.is_cancelled() {
                let _ = cx.update(|_, cx| {
                    if label == "site_publish.pushing" && result.is_ok() {
                        if let Some(task) = task {
                            task.finish_simple(Completion::Succeeded, String::new(), cx);
                        }
                    } else {
                        finish_cancelled(task, label, cx);
                    }
                });
                let _ = this.update(cx, |wizard, cx| {
                    wizard.pending = None;
                    cx.notify();
                });
                return;
            }
            let _ = this.update_in(cx, |this, window, cx| {
                let finished = this.pending.take();
                match result {
                    Ok(value) => done(this, value, task, window, cx),
                    Err(error) => {
                        if let Some(task) = task {
                            task.finish(
                                Completion::Failed,
                                error.to_string(),
                                Vec::new(),
                                None,
                                cx,
                            );
                        }
                        this.failed(error, finished, window, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn failed(
        &mut self,
        error: PublishError,
        finished: Option<Pending>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let kind = error.kind();
        if kind == FailureKind::NeedsPreview {
            self.set_step(Step::Settings);
            self.preview_with_notice(Some(error), window, cx);
            return;
        }
        if matches!(kind, FailureKind::Rejected | FailureKind::UploadTimedOut(_)) {
            self.set_step(Step::Settings);
            if let Some(form) = &mut self.form {
                form.clear_one_shots();
            }
        }
        self.failed_step = finished.map(|step| (step.label, step.status));
        self.error = Some(error);
    }
}

fn finish_cancelled(task: Option<TaskHandle>, label: &str, cx: &mut App) {
    if let Some(task) = task {
        let message = if label == "site_publish.pushing" {
            i18n::tr("publish_progress.upload_cancelled").to_string()
        } else {
            String::new()
        };
        task.finish(Completion::Cancelled, message, Vec::new(), None, cx);
    }
}
