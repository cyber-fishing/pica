//! Running one wizard step in the background with progress and cancel.

use gpui::{Context, Window};
use pica_git::GitError;
use pica_publish::{Cancellation, PublishError};

use super::wizard::{Pending, PublishWizard, Step};
use crate::task_center::work::{self, PublishProgress, WorkStatus};

impl PublishWizard {
    pub(super) fn start<R: Send + 'static>(
        &mut self,
        label: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
        work: impl FnOnce(&Cancellation, &PublishProgress) -> Result<R, PublishError> + Send + 'static,
        done: impl FnOnce(&mut Self, R, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if self.pending.is_some() {
            return;
        }
        self.error = None;
        self.failed_step = None;
        self.disclosed = [0; 4];
        let cancel = Cancellation::new();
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
                return;
            }
            let _ = this.update_in(cx, |this, window, cx| {
                let finished = this.pending.take();
                match result {
                    Ok(value) => done(this, value, window, cx),
                    Err(error) => this.failed(error, finished, window, cx),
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
        if matches!(
            error,
            PublishError::Git(GitError::StalePlan) | PublishError::VisibilityChanged
        ) {
            self.set_step(Step::Settings);
            self.preview_with_notice(Some(error), window, cx);
            return;
        }
        if matches!(
            error,
            PublishError::Git(GitError::PushRejected { .. }) | PublishError::PushTimeout(_)
        ) {
            self.set_step(Step::Settings);
            if let Some(form) = &mut self.form {
                form.clear_one_shots();
            }
        }
        self.failed_step = finished.map(|step| (step.label, step.status));
        self.error = Some(error);
    }
}
