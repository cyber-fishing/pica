//! Carrying out what the user confirmed: apply a pull (one undoable change,
//! with the note's previous text kept as a recovery copy), resolve a conflict
//! block by block, overwrite the document, unlink.

use std::sync::Arc;

use gpui::{Context, Window};
use pica_lark::docx::{DocxConflict, DocxPull, DocxPush, Keep, WriteOutcome};
use pica_lark::{CancelToken, LarkError};
use pica_workspace::DocumentId;

use super::bridge::{lark_cli, link_store, with_context};
use super::job;
use super::review::Review;
use crate::components::{self, ToastKind};
use crate::i18n;
use crate::shell::WorkbenchView;
use crate::task_center::{Completion, TaskHandle};

impl WorkbenchView {
    /// The user confirmed a review dialog.
    pub(super) fn confirmed_feishu(
        &mut self,
        review: Review,
        document: Option<DocumentId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match (review, document) {
            (Review::Unlink(record), _) => self.unlink_record(&record, window, cx),
            (Review::Pull(pull) | Review::Rendering(pull), Some(document)) => {
                self.apply_feishu_pull(pull, document, window, cx);
            }
            (Review::Push(push), Some(document)) => {
                self.execute_feishu_push(push, document, window, cx);
            }
            _ => {}
        }
    }

    /// The user chose a side for every conflict block.
    pub(super) fn resolve_feishu_conflict(
        &mut self,
        conflict: &DocxConflict,
        choices: &[Keep],
        document: DocumentId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match conflict.resolve(choices) {
            Ok(pull) => self.apply_feishu_pull(Arc::new(pull), document, window, cx),
            Err(error) => {
                let message = super::bridge::failure_text(&error);
                components::toast(window, cx, ToastKind::Error, message);
            }
        }
    }

    pub(super) fn apply_feishu_pull(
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
            let recheck = executor
                .spawn(async move { checked.recheck_remote(&mut lark_cli(&cli_path), &cancel) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                if let Err(error) = recheck {
                    return this.sync_failed(task, &error, window, cx);
                }
                let applied = env.model.update(cx, |model, cx| {
                    let store = link_store(env.store_root.as_deref())?;
                    model
                        .update_document(document, cx, |session| {
                            pull.apply(session, &store, crate::findbar::now())
                        })
                        .unwrap_or(Err(LarkError::StalePlan))
                });
                match applied {
                    Ok(_) => this.feishu_done(task, "feishu_sync.applied", document, window, cx),
                    Err(error) => this.sync_failed(task, &error, window, cx),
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
        let (current, files) = {
            let model = env.model.read(cx);
            let session = model.session();
            (
                model.document(document).map(|note| push.verify_local(note)),
                session
                    .document_path(document)
                    .map(|path| session.media_files(path)),
            )
        };
        let cancel = CancelToken::new();
        let Some(task) = job::begin(&env, "feishu_sync.task_push", &cancel, cx) else {
            return;
        };
        let (Ok(approval), Some(Ok(())), Some(files)) =
            (push.approve(&acknowledged), current, files)
        else {
            return self.sync_failed(task, &LarkError::StalePlan, window, cx);
        };
        let (store_root, cli_path) = (env.store_root.clone(), env.cli_path.clone());
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = executor
                .spawn(async move {
                    let store = link_store(store_root.as_deref())?;
                    with_context(&cli_path, files, &cancel, |context| {
                        push.execute(&approval, context, &store)
                    })
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.written_feishu(task, result, "feishu_sync.pushed", document, window, cx);
            });
        })
        .detach();
    }

    /// A create or overwrite finished: report it and, when Feishu stored the
    /// note differently, offer to bring the note to Feishu's version.
    pub(super) fn written_feishu(
        &mut self,
        task: TaskHandle,
        result: Result<WriteOutcome, LarkError>,
        done_key: &str,
        document: DocumentId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(outcome) => {
                self.feishu_done(task, done_key, document, window, cx);
                if let Some(pull) = outcome.follow_up {
                    self.review_feishu(
                        Review::Rendering(Arc::new(pull)),
                        Some(document),
                        window,
                        cx,
                    );
                }
            }
            Err(error) => {
                self.refresh_feishu_status(cx);
                self.sync_failed(task, &error, window, cx);
            }
        }
    }

    pub(super) fn feishu_done(
        &mut self,
        task: TaskHandle,
        key: &str,
        document: DocumentId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let done = i18n::tr(key);
        task.finish(
            Completion::Succeeded,
            done.to_string(),
            Vec::new(),
            None,
            cx,
        );
        components::toast(window, cx, ToastKind::Success, done);
        if let Some(env) = self.feishu_env(cx)
            && let Some(path) = env
                .model
                .read(cx)
                .session()
                .document_path(document)
                .cloned()
        {
            self.mark_feishu_remote(&path, None, cx);
        }
        self.refresh_feishu_status(cx);
    }
}
