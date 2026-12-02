//! "Sync now" for a linked note: check in the background, show what would
//! happen, and only then apply, merge or push.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{AppContext as _, Context, Window};
use pica_buffer::Timestamp;
use pica_lark::docx::{
    DocxPlan, DocxPull, DocxPush, MediaLimits, SyncContext, plan_docx_sync, prepare_push,
};
use pica_lark::{CancelToken, LarkError, LocalSnapshot, RemoteKind, SyncRecord};
use pica_workspace::{DocumentId, WorkspacePath};

use super::Env;
use super::bridge::{NoteMedia, WorkspaceSink, failure_text, lark_cli, link_store};
use super::job::{self, Latest};
use super::review::{Choice, Review, ReviewDialog};
use crate::components::{self, ToastKind};
use crate::i18n;
use crate::shell::WorkbenchView;
use crate::task_center::{Completion, TaskHandle};

/// The linked note one sync works on.
struct Target {
    env: Env,
    record: SyncRecord,
    path: WorkspacePath,
    document: DocumentId,
}

impl WorkbenchView {
    /// Checks the note against its Feishu document. `None` is the active note.
    pub(in crate::shell) fn sync_with_feishu(
        &mut self,
        path: Option<WorkspacePath>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(env) = self.feishu_env(cx) else {
            self.report(i18n::tr("site_export.no_workspace"), cx);
            return;
        };
        let Some(path) = path.or_else(|| self.active_note_path(&env, cx)) else {
            components::toast(window, cx, ToastKind::Info, i18n::tr("feishu_sync.no_note"));
            return;
        };
        let record = match linked_record(&env, &path, cx) {
            Ok(Some(record)) => record,
            Ok(None) => {
                components::toast(
                    window,
                    cx,
                    ToastKind::Info,
                    i18n::tr("feishu_sync.not_linked"),
                );
                return;
            }
            Err(error) => {
                components::toast(window, cx, ToastKind::Error, failure_text(&error));
                return;
            }
        };
        let document = match env.model.read(cx).session().find_open(&path) {
            Some(document) => document,
            None => {
                self.open_or_report(&path, None, window, cx);
                match env.model.read(cx).session().find_open(&path) {
                    Some(document) => document,
                    None => return,
                }
            }
        };
        self.check_feishu(
            Target {
                env,
                record,
                path,
                document,
            },
            window,
            cx,
        );
    }

    fn active_note_path(&self, env: &Env, cx: &gpui::App) -> Option<WorkspacePath> {
        let document = self.active_document()?;
        env.model
            .read(cx)
            .session()
            .document_path(document)
            .cloned()
    }

    fn check_feishu(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        let Target {
            env,
            record,
            path,
            document,
        } = target;
        let Some(local) = env
            .model
            .read(cx)
            .document(document)
            .map(LocalSnapshot::capture)
        else {
            return;
        };
        let files = env.model.read(cx).session().media_files(&path);
        let cancel = CancelToken::new();
        let Some(task) = job::begin(&env, "feishu_sync.task_check", &cancel, cx) else {
            return;
        };
        let latest = Latest::default();
        let cli_path = env.cli_path.clone();
        cx.spawn_in(window, async move |this, cx| {
            let (worker_cancel, worker_latest) = (cancel.clone(), latest.clone());
            let executor = cx.background_executor().clone();
            let worker_record = record.clone();
            let work = executor.spawn(async move {
                let mut cli = lark_cli(&cli_path);
                let mut sink = WorkspaceSink(files);
                let mut context = SyncContext {
                    transport: &mut cli,
                    sink: &mut sink,
                    limits: MediaLimits::default(),
                    cancel: &worker_cancel,
                };
                plan_docx_sync(&worker_record, local, &mut context, &mut |p| {
                    worker_latest.publish(p);
                })
            });
            let progress_task = task.clone();
            let plan = job::observe(executor, work, latest, |progress| {
                let _ = cx.update(|_, cx| progress_task.report(job::task_progress(&progress), cx));
            })
            .await;
            let _ = this.update_in(cx, |this, window, cx| {
                let target = Target {
                    env,
                    record,
                    path,
                    document,
                };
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
        let checked = i18n::tr("feishu_sync.checked").to_string();
        match plan {
            DocxPlan::UpToDate => {
                task.finish(Completion::Succeeded, checked, Vec::new(), None, cx);
                components::toast(
                    window,
                    cx,
                    ToastKind::Success,
                    i18n::tr("feishu_sync.up_to_date"),
                );
            }
            DocxPlan::LocalChanges => {
                self.prepare_feishu_push(target, task, window, cx);
            }
            DocxPlan::Pull(pull) => {
                task.finish(Completion::Succeeded, checked, Vec::new(), None, cx);
                self.review_feishu(
                    Review::Pull(Arc::new(*pull)),
                    Some(target.document),
                    window,
                    cx,
                );
            }
            DocxPlan::Conflict(conflict) => {
                task.finish(Completion::Succeeded, checked, Vec::new(), None, cx);
                self.review_feishu(
                    Review::Conflict(Arc::new(*conflict)),
                    Some(target.document),
                    window,
                    cx,
                );
            }
            DocxPlan::ResourceLimit(_) | DocxPlan::RelinkRequired(_) => {
                let message = i18n::tr("feishu_sync.err_other");
                task.finish(
                    Completion::Failed,
                    message.to_string(),
                    Vec::new(),
                    None,
                    cx,
                );
                components::toast(window, cx, ToastKind::Error, message);
            }
        }
    }

    fn sync_failed(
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
        let Target {
            env,
            record,
            path,
            document,
        } = target;
        let Some(local) = env
            .model
            .read(cx)
            .document(document)
            .map(LocalSnapshot::capture)
        else {
            return;
        };
        let files = env.model.read(cx).session().media_files(&path);
        let cancel = CancelToken::new();
        let cli_path = env.cli_path.clone();
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |this, cx| {
            let worker_cancel = cancel.clone();
            let plan = executor
                .spawn(async move {
                    prepare_push(
                        &record,
                        local,
                        &NoteMedia(files),
                        &mut lark_cli(&cli_path),
                        &worker_cancel,
                    )
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| match plan {
                Ok(push) => {
                    task.finish(
                        Completion::Succeeded,
                        i18n::tr("feishu_sync.checked").to_string(),
                        Vec::new(),
                        None,
                        cx,
                    );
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

    /// The user decided in the review dialog.
    pub(super) fn decided_feishu(
        &mut self,
        review: Review,
        document: Option<DocumentId>,
        choice: Choice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Review::Unlink(record) = &review {
            if choice == Choice::Confirm {
                self.unlink_record(record, window, cx);
            }
            return;
        }
        let Some(document) = document else {
            return;
        };
        match (review, choice) {
            (Review::Pull(pull), Choice::Confirm) => {
                self.apply_feishu_pull(pull, document, window, cx);
            }
            (Review::Conflict(conflict), Choice::Keep(keep)) => {
                self.apply_feishu_pull(Arc::new(conflict.resolve(keep)), document, window, cx);
            }
            (Review::Push(push), Choice::Confirm) => {
                self.execute_feishu_push(push, document, window, cx);
            }
            _ => {}
        }
    }

    fn apply_feishu_pull(
        &mut self,
        pull: Arc<DocxPull>,
        document: DocumentId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(env) = self.feishu_env(cx) else {
            return;
        };
        let cancel = CancelToken::new();
        let Some(task) = job::begin(&env, "feishu_sync.task_apply", &cancel, cx) else {
            return;
        };
        let cli_path = env.cli_path.clone();
        let executor = cx.background_executor().clone();
        let checked = Arc::clone(&pull);
        cx.spawn_in(window, async move |this, cx| {
            let worker_cancel = cancel.clone();
            let recheck = executor
                .spawn(
                    async move { checked.recheck_remote(&mut lark_cli(&cli_path), &worker_cancel) },
                )
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                if let Err(error) = recheck {
                    return this.sync_failed(task, &error, window, cx);
                }
                let applied = env.model.update(cx, |model, cx| {
                    let store = link_store(env.store_root.as_deref())?;
                    let result = model.update_document(document, cx, |session| {
                        pull.apply(session, &store, now())
                    });
                    Ok::<_, LarkError>(result)
                });
                match applied {
                    Ok(Some(Ok(_))) => {
                        let done = i18n::tr("feishu_sync.applied");
                        task.finish(
                            Completion::Succeeded,
                            done.to_string(),
                            Vec::new(),
                            None,
                            cx,
                        );
                        components::toast(window, cx, ToastKind::Success, done);
                    }
                    Ok(Some(Err(error))) | Err(error) => this.sync_failed(task, &error, window, cx),
                    Ok(None) => this.sync_failed(task, &LarkError::StalePlan, window, cx),
                }
            });
        })
        .detach();
    }

    fn execute_feishu_push(
        &mut self,
        push: Arc<DocxPush>,
        document: DocumentId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(env) = self.feishu_env(cx) else {
            return;
        };
        let acknowledged: Vec<_> = push.losses.iter().map(|loss| loss.kind).collect();
        let approval = push.approve(&acknowledged);
        let current = env
            .model
            .read(cx)
            .document(document)
            .map(|session| push.verify_local(session));
        let cancel = CancelToken::new();
        let Some(task) = job::begin(&env, "feishu_sync.task_push", &cancel, cx) else {
            return;
        };
        let (approval, Some(Ok(()))) = (approval, current) else {
            return self.sync_failed(task, &LarkError::StalePlan, window, cx);
        };
        let Ok(approval) = approval else {
            return self.sync_failed(task, &LarkError::WrongPlan, window, cx);
        };
        let store_root = env.store_root.clone();
        let cli_path = env.cli_path.clone();
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |this, cx| {
            let worker_cancel = cancel.clone();
            let result = executor
                .spawn(async move {
                    let store = link_store(store_root.as_deref())?;
                    push.execute(&approval, &mut lark_cli(&cli_path), &store, &worker_cancel)
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(_) => {
                    let done = i18n::tr("feishu_sync.pushed");
                    task.finish(
                        Completion::Succeeded,
                        done.to_string(),
                        Vec::new(),
                        None,
                        cx,
                    );
                    components::toast(window, cx, ToastKind::Success, done);
                }
                Err(error) => this.sync_failed(task, &error, window, cx),
            });
        })
        .detach();
    }
}

/// The Docx link of the note at `path`, if it has one.
pub(super) fn linked_record(
    env: &Env,
    path: &WorkspacePath,
    cx: &gpui::App,
) -> Result<Option<SyncRecord>, LarkError> {
    let model = env.model.read(cx);
    let session = model.session();
    let Ok(local) = std::fs::canonicalize(session.absolute(path)) else {
        return Ok(None);
    };
    let store = link_store(env.store_root.as_deref())?;
    Ok(store
        .list()?
        .into_iter()
        .find(|record| record.remote_kind == RemoteKind::Docx && record.local_path == local))
}

fn now() -> Timestamp {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        });
    Timestamp::from_millis(millis)
}
