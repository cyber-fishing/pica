//! "Sync now" for a linked note: check in the background, show what would
//! happen, and only then apply, merge or push (see `apply`).

use std::sync::Arc;

use gpui::{AppContext as _, Context, Window};
use pica_lark::docx::{DocxPlan, plan_docx_sync, prepare_push};
use pica_lark::{CancelToken, LarkError, LocalSnapshot, RemoteKind, SyncRecord};
use pica_workspace::{DocumentId, WorkspacePath};

use super::Env;
use super::bridge::{NoteMedia, failure_text, lark_cli, link_store, with_context};
use super::job::{self, Latest};
use super::review::{Review, ReviewDialog};
use super::status::RemoteState;
use crate::components::{self, ToastKind};
use crate::i18n;
use crate::shell::WorkbenchView;
use crate::task_center::{Completion, TaskHandle};

/// The linked note one job works on.
pub(super) struct Target {
    pub env: Env,
    pub record: SyncRecord,
    pub path: WorkspacePath,
    pub document: DocumentId,
}

impl WorkbenchView {
    /// Checks the note against its Feishu document. `None` is the active note.
    pub(in crate::shell) fn sync_with_feishu(
        &mut self,
        path: Option<WorkspacePath>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(target) = self.linked_target(path, window, cx) {
            self.check_feishu(target, window, cx);
        }
    }

    /// The open, linked note `path` (or the active note); explains why not.
    pub(super) fn linked_target(
        &mut self,
        path: Option<WorkspacePath>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Target> {
        let Some(env) = self.feishu_env(cx) else {
            self.report(i18n::tr("site_export.no_workspace"), cx);
            return None;
        };
        let Some(path) = self.feishu_target(path, &env, cx) else {
            components::toast(window, cx, ToastKind::Info, i18n::tr("feishu_sync.no_note"));
            return None;
        };
        let record = match linked_record(&env, &path, cx) {
            Ok(Some(record)) => record,
            Ok(None) => {
                let message = i18n::tr("feishu_sync.not_linked");
                components::toast(window, cx, ToastKind::Info, message);
                return None;
            }
            Err(error) => {
                components::toast(window, cx, ToastKind::Error, failure_text(&error));
                return None;
            }
        };
        let document = self.open_note(&env, &path, window, cx)?;
        Some(Target {
            env,
            record,
            path,
            document,
        })
    }

    /// The document of `path`, opening it when needed.
    pub(super) fn open_note(
        &mut self,
        env: &Env,
        path: &WorkspacePath,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<DocumentId> {
        if let Some(document) = env.model.read(cx).session().find_open(path) {
            return Some(document);
        }
        self.open_or_report(path, None, window, cx);
        env.model.read(cx).session().find_open(path)
    }

    fn check_feishu(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        let model = target.env.model.read(cx);
        let Some(local) = model.document(target.document).map(LocalSnapshot::capture) else {
            return;
        };
        let files = model.session().media_files(&target.path);
        let cancel = CancelToken::new();
        let Some(task) = job::begin(&target.env, "feishu_sync.task_check", &cancel, cx) else {
            return;
        };
        let latest = Latest::default();
        let (cli_path, record) = (target.env.cli_path.clone(), target.record.clone());
        cx.spawn_in(window, async move |this, cx| {
            let (worker_cancel, worker_latest) = (cancel.clone(), latest.clone());
            let executor = cx.background_executor().clone();
            let work = executor.spawn(async move {
                with_context(&cli_path, files, &worker_cancel, |context| {
                    plan_docx_sync(&record, local, context, &mut |p| worker_latest.publish(p))
                })
            });
            let progress_task = task.clone();
            let plan = job::observe(executor, work, latest, |progress| {
                let _ = cx.update(|_, cx| progress_task.report(job::task_progress(&progress), cx));
            })
            .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.checked_feishu(target, task, plan, window, cx);
            });
        })
        .detach();
    }

    fn checked_feishu(
        &mut self,
        target: Target,
        task: TaskHandle,
        plan: Result<DocxPlan, LarkError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let plan = match plan {
            Ok(plan) => plan,
            Err(error) => return self.sync_failed(task, &error, window, cx),
        };
        let remote = match &plan {
            DocxPlan::Pull(_) => Some(RemoteState::Updated),
            DocxPlan::Conflict(_) => Some(RemoteState::Conflict),
            _ => None,
        };
        self.mark_feishu_remote(&target.path, remote, cx);
        let checked = i18n::tr("feishu_sync.checked").to_string();
        match plan {
            DocxPlan::LocalChanges => return self.prepare_feishu_push(target, task, window, cx),
            DocxPlan::ResourceLimit(_) | DocxPlan::RelinkRequired(_) => {
                return self.sync_failed(task, &LarkError::InvalidInput("relink"), window, cx);
            }
            _ => {
                task.finish(Completion::Succeeded, checked, Vec::new(), None, cx);
            }
        }
        match plan {
            DocxPlan::Pull(pull) => {
                let review = Review::Pull(Arc::new(*pull));
                self.review_feishu(review, Some(target.document), window, cx);
            }
            DocxPlan::Conflict(conflict) => {
                self.review_feishu_conflict(Arc::new(*conflict), target.document, window, cx);
            }
            _ => {
                let message = i18n::tr("feishu_sync.up_to_date");
                components::toast(window, cx, ToastKind::Success, message);
            }
        }
    }

    pub(super) fn sync_failed(
        &mut self,
        task: TaskHandle,
        error: &LarkError,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(error, LarkError::Cancelled) {
            task.finish(Completion::Cancelled, String::new(), Vec::new(), None, cx);
            return;
        }
        let message = failure_text(error);
        task.finish(
            Completion::Failed,
            message.to_string(),
            Vec::new(),
            None,
            cx,
        );
        components::toast(window, cx, ToastKind::Error, message);
    }

    fn prepare_feishu_push(
        &mut self,
        target: Target,
        task: TaskHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let model = target.env.model.read(cx);
        let Some(local) = model.document(target.document).map(LocalSnapshot::capture) else {
            return self.sync_failed(task, &LarkError::StalePlan, window, cx);
        };
        let files = model.session().media_files(&target.path);
        let (cancel, cli_path) = (CancelToken::new(), target.env.cli_path.clone());
        let stop = cancel.clone();
        let mut task = task;
        if !task.enter(
            crate::task_center::Phase::Running,
            crate::task_center::Progress::Indeterminate,
            Some(Box::new(move || stop.cancel())),
            cx,
        ) {
            return self.sync_failed(task, &LarkError::Cancelled, window, cx);
        }
        let (record, document) = (target.record, target.document);
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |this, cx| {
            let plan = executor
                .spawn(async move {
                    prepare_push(
                        &record,
                        local,
                        &NoteMedia(files),
                        &mut lark_cli(&cli_path),
                        &cancel,
                    )
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| match plan {
                Ok(push) => {
                    let checked = i18n::tr("feishu_sync.checked").to_string();
                    task.finish(Completion::Succeeded, checked, Vec::new(), None, cx);
                    this.review_feishu(Review::Push(Arc::new(push)), Some(document), window, cx);
                }
                Err(error) => this.sync_failed(task, &error, window, cx),
            });
        })
        .detach();
    }

    pub(super) fn review_feishu(
        &mut self,
        review: Review,
        document: Option<DocumentId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if components::has_dialog(window, cx) {
            return;
        }
        let title = ReviewDialog::title(&review);
        let host = cx.weak_entity();
        let dialog = cx.new(|_| ReviewDialog::new(review, document, host));
        components::open_content_dialog(window, cx, title, dialog.into(), |_, _| {});
    }
}

/// The Docx link of the note at `path`, if it has one.
pub(super) fn linked_record(
    env: &Env,
    path: &WorkspacePath,
    cx: &gpui::App,
) -> Result<Option<SyncRecord>, LarkError> {
    let session = env.model.read(cx).session();
    let Ok(local) = std::fs::canonicalize(session.absolute(path)) else {
        return Ok(None);
    };
    let store = link_store(env.store_root.as_deref())?;
    Ok(store
        .list()?
        .into_iter()
        .find(|record| record.remote_kind == RemoteKind::Docx && record.local_path == local))
}
