//! A workspace batch waits for one atomic save at a time without blocking the window.

use gpui::{Context, Task, WeakEntity};
use pica_workspace::{DocumentId, ScanCancel};

use super::WorkbenchView;
use crate::model::WorkspaceModel;
use crate::task_center::{Completion, Progress, Scope, TaskHandle, TaskKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BatchOutcome {
    Saved,
    Cancelled,
    Incomplete,
}

impl WorkbenchView {
    pub(super) fn save_all(&mut self, cx: &mut Context<Self>) -> Task<BatchOutcome> {
        let dirty = self
            .dirty_documents(cx)
            .into_iter()
            .map(|(doc, _)| doc)
            .collect();
        self.save_batch(dirty, true, cx)
    }

    pub(super) fn save_documents(
        &mut self,
        docs: Vec<DocumentId>,
        cx: &mut Context<Self>,
    ) -> Task<BatchOutcome> {
        self.save_batch(docs, false, cx)
    }

    fn save_batch(
        &mut self,
        docs: Vec<DocumentId>,
        whole_workspace: bool,
        cx: &mut Context<Self>,
    ) -> Task<BatchOutcome> {
        if docs.is_empty() {
            return Task::ready(BatchOutcome::Saved);
        }
        let Some(model) = self.model() else {
            return Task::ready(BatchOutcome::Cancelled);
        };
        let center = model.read(cx).task_center();
        if center
            .as_ref()
            .is_some_and(|center| center.read(cx).has_active(TaskKind::Save, Scope::Workspace))
        {
            return Task::ready(BatchOutcome::Cancelled);
        }
        let model = model.downgrade();
        let cancel = ScanCancel::new();
        let stop = cancel.clone();
        let total = docs.len();
        let task = TaskHandle::start(
            center,
            TaskKind::Save,
            Scope::Workspace,
            crate::i18n::tr("tasks.save_all").to_string(),
            Progress::Count {
                label: "tasks.files_saved",
                done: 0,
                total,
            },
            move || stop.cancel(),
            cx,
        );
        cx.spawn(async move |this, cx| {
            let mut done = 0;
            for doc in docs {
                if cancel.is_cancelled() {
                    break;
                }
                // Finish any older write before taking a new snapshot.
                wait_for_document(&this, &model, doc, cx).await;
                let started = this
                    .update(cx, |this, cx| {
                        if cancel.is_cancelled() || !same_workspace(this, &model) {
                            return false;
                        }
                        if !is_clean(this, doc, cx) {
                            this.save_in_background(doc, cx);
                        }
                        true
                    })
                    .unwrap_or(false);
                if !started {
                    cancel.cancel();
                    break;
                }
                wait_for_document(&this, &model, doc, cx).await;
                let saved = this
                    .update(cx, |this, cx| {
                        same_workspace(this, &model) && is_clean(this, doc, cx)
                    })
                    .unwrap_or(false);
                if saved {
                    done += 1;
                    if let Some(task) = &task {
                        cx.update(|cx| {
                            task.report(
                                Progress::Count {
                                    label: "tasks.files_saved",
                                    done,
                                    total,
                                },
                                cx,
                            )
                        });
                    }
                }
            }
            let remaining = this
                .update(cx, |this, cx| {
                    !same_workspace(this, &model)
                        || whole_workspace && !this.dirty_documents(cx).is_empty()
                })
                .unwrap_or(true);
            let (outcome, result) = if cancel.is_cancelled() {
                (Completion::Cancelled, BatchOutcome::Cancelled)
            } else if done != total || remaining {
                (Completion::Failed, BatchOutcome::Incomplete)
            } else {
                (Completion::Succeeded, BatchOutcome::Saved)
            };
            if let Some(task) = task {
                let message = crate::i18n::text(
                    "tasks.stage",
                    &[
                        (
                            "name".into(),
                            crate::i18n::tr("tasks.files_saved").to_string(),
                        ),
                        ("step".into(), done.to_string()),
                        ("total".into(), total.to_string()),
                    ],
                    &format!("{done}/{total}"),
                )
                .to_string();
                cx.update(|cx| task.finish_simple(outcome, message, cx));
            }
            result
        })
    }
}

fn same_workspace(view: &WorkbenchView, model: &WeakEntity<WorkspaceModel>) -> bool {
    model
        .upgrade()
        .as_ref()
        .is_some_and(|model| view.model() == Some(model))
}

fn is_clean(view: &WorkbenchView, doc: DocumentId, cx: &gpui::App) -> bool {
    view.model()
        .and_then(|model| model.read(cx).document(doc))
        .is_some_and(|doc| !doc.is_dirty())
}

async fn wait_for_document(
    view: &WeakEntity<WorkbenchView>,
    model: &WeakEntity<WorkspaceModel>,
    doc: DocumentId,
    cx: &mut gpui::AsyncApp,
) {
    let ticket = view
        .update(cx, |view, _| {
            same_workspace(view, model)
                .then(|| view.write_ticket(doc))
                .flatten()
        })
        .ok()
        .flatten();
    if let Some((token, done)) = ticket {
        done.await;
        let _ = view.update(cx, |view, cx| {
            if same_workspace(view, model)
                && let Some(written) = view.settle_write(doc, token, cx)
            {
                view.after_write(doc, written, cx);
            }
        });
    }
}
