//! "Link to Feishu document…": joins an existing note and an existing
//! document. With no common Base yet, the user keeps one side once (seeing
//! the difference first); nothing is merged and nothing is written to Feishu.
//! Media is written to the workspace, and the link kept, only once Feishu's
//! version was chosen and applied.

use std::sync::Arc;

use gpui::{
    AppContext as _, Context, IntoElement, ParentElement as _, Render, Styled as _, WeakEntity,
    Window, div, px,
};
use pica_lark::docx::{FirstLink, LinkRequest, prepare_link};
use pica_lark::{CancelToken, LarkError, LocalSnapshot, line_diff};
use pica_workspace::{DocumentId, WorkspacePath};

use super::bridge::{failure_text, link_store, with_context};
use super::diff::diff_view;
use super::job::{self, Latest};
use super::review_text::{column, line};
use super::sync::linked_record;
use super::url_dialog::UrlPurpose;
use crate::components::{self, Button, ToastKind};
use crate::i18n;
use crate::shell::WorkbenchView;
use crate::task_center::Completion;
use crate::theme::Theme;

impl WorkbenchView {
    /// Asks for the document to link `path` (the active note when `None`) to.
    pub(in crate::shell) fn link_to_feishu(
        &mut self,
        path: Option<WorkspacePath>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(env) = self.feishu_env(cx) else {
            self.report(i18n::tr("site_export.no_workspace"), cx);
            return;
        };
        let Some(path) = self.feishu_target(path, &env, cx) else {
            components::toast(window, cx, ToastKind::Info, i18n::tr("feishu_sync.no_note"));
            return;
        };
        if !matches!(linked_record(&env, &path, cx), Ok(None)) {
            let message = i18n::tr("feishu_sync.already_linked");
            components::toast(window, cx, ToastKind::Info, message);
            return;
        }
        self.ask_feishu_url(UrlPurpose::Link(path), window, cx);
    }

    pub(super) fn start_feishu_link(
        &mut self,
        source: pica_lark::docx::DocSource,
        path: WorkspacePath,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(env) = self.feishu_env(cx) else {
            return;
        };
        let Some(document) = self.open_note(&env, &path, window, cx) else {
            return;
        };
        let model = env.model.read(cx);
        let session = model.session();
        let request = std::fs::canonicalize(session.root())
            .and_then(|root| Ok((root, std::fs::canonicalize(session.absolute(&path))?)))
            .map(|(workspace_root, local_path)| LinkRequest {
                workspace_root,
                local_path,
                source,
            });
        let (Ok(request), Some(local)) = (
            request,
            model.document(document).map(LocalSnapshot::capture),
        ) else {
            return;
        };
        let files = session.media_files(&path);
        let cancel = CancelToken::new();
        let Some(task) = job::begin(&env, "feishu_sync.task_link", &cancel, cx) else {
            return;
        };
        let (latest, cli_path) = (Latest::default(), env.cli_path.clone());
        cx.spawn_in(window, async move |this, cx| {
            let worker_latest = latest.clone();
            let executor = cx.background_executor().clone();
            let work = executor.spawn(async move {
                with_context(&cli_path, files, &cancel, |context| {
                    prepare_link(&request, local, context, &mut |p| worker_latest.publish(p))
                })
            });
            let progress = task.clone();
            let link = job::observe(executor, work, latest, |p| {
                let _ = cx.update(|_, cx| progress.report(job::task_progress(&p), cx));
            })
            .await;
            let _ = this.update_in(cx, |this, window, cx| match link {
                Ok(link) => {
                    let done = i18n::tr("feishu_sync.checked").to_string();
                    task.finish(Completion::Succeeded, done, Vec::new(), None, cx);
                    this.choose_first_link(Arc::new(link), document, window, cx);
                }
                Err(error) => this.sync_failed(task, &error, window, cx),
            });
        })
        .detach();
    }

    fn choose_first_link(
        &mut self,
        link: Arc<FirstLink>,
        document: DocumentId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if link.is_identical() {
            return self.keep_first_link(link, false, document, window, cx);
        }
        if components::has_dialog(window, cx) {
            return;
        }
        let host = cx.weak_entity();
        let dialog = cx.new(|_| FirstLinkDialog {
            link,
            document,
            host,
        });
        let title = i18n::tr("feishu_sync.link_title");
        components::open_content_dialog(window, cx, title, dialog.into(), |_, _| {});
    }

    fn keep_first_link(
        &mut self,
        link: Arc<FirstLink>,
        remote: bool,
        document: DocumentId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if remote {
            return self.take_feishu_first_link(link, document, window, cx);
        }
        let root = self.feishu.store_root.clone();
        let kept = link_store(root.as_deref())
            .map_err(LarkError::from)
            .and_then(|store| link.keep_local(&store));
        self.refresh_feishu_status(cx);
        match kept {
            Ok(_) => {
                let message = i18n::tr("feishu_sync.linked");
                components::toast(window, cx, ToastKind::Success, message);
            }
            Err(error) => components::toast(window, cx, ToastKind::Error, failure_text(&error)),
        }
    }

    /// Stores the media of Feishu's version in the background, then replaces
    /// the note with it; the link is kept only when that succeeded.
    fn take_feishu_first_link(
        &mut self,
        link: Arc<FirstLink>,
        document: DocumentId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(env) = self.feishu_env(cx) else {
            return;
        };
        let session = env.model.read(cx).session();
        let Some(files) = session
            .document_path(document)
            .map(|path| session.media_files(path))
        else {
            return;
        };
        let cancel = CancelToken::new();
        let Some(task) = job::begin(&env, "feishu_sync.task_apply", &cancel, cx) else {
            return;
        };
        let (cli_path, worker) = (env.cli_path.clone(), Arc::clone(&link));
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |this, cx| {
            let fetched = executor
                .spawn(async move {
                    with_context(&cli_path, files, &cancel, |context| {
                        worker.fetch_media(context)
                    })
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                let applied = fetched.and_then(|()| {
                    env.model.update(cx, |model, cx| {
                        let store = link_store(env.store_root.as_deref())?;
                        model
                            .update_document(document, cx, |session| {
                                link.keep_remote(session, &store, crate::findbar::now())
                            })
                            .unwrap_or(Err(LarkError::StalePlan))
                    })
                });
                match applied {
                    Ok(_) => this.feishu_done(task, "feishu_sync.applied", document, window, cx),
                    Err(error) => {
                        this.refresh_feishu_status(cx);
                        this.sync_failed(task, &error, window, cx);
                    }
                }
            });
        })
        .detach();
    }
}

struct FirstLinkDialog {
    link: Arc<FirstLink>,
    document: DocumentId,
    host: WeakEntity<WorkbenchView>,
}

impl FirstLinkDialog {
    fn keep(&mut self, remote: bool, window: &mut Window, cx: &mut Context<Self>) {
        components::close_dialog(window, cx);
        let (link, document) = (Arc::clone(&self.link), self.document);
        let _ = self.host.update(cx, |view, cx| {
            view.keep_first_link(link, remote, document, window, cx);
        });
    }
}

impl Render for FirstLinkDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shell = Theme::current(cx).shell;
        let lines = line_diff(
            &self.link.local.rope.to_string(),
            &self.link.remote_text,
            2,
            200,
        );
        let choice = |id: &'static str, key: &'static str, remote: bool, cx: &mut Context<Self>| {
            Button::new(id)
                .label(i18n::tr(key))
                .on_click(cx.listener(move |this, _, window, cx| this.keep(remote, window, cx)))
        };
        column(shell.space_md)
            .child(line(shell, i18n::tr("feishu_sync.link_summary")))
            .child(diff_view(shell, &lines))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_end()
                    .gap(px(shell.space_sm))
                    .child(
                        Button::new("feishu-review-cancel")
                            .label(i18n::tr("feishu_sync.cancel"))
                            .on_click(|_, window, cx| components::close_dialog(window, cx)),
                    )
                    .child(choice(
                        "feishu-link-local",
                        "feishu_sync.keep_local",
                        false,
                        cx,
                    ))
                    .child(choice(
                        "feishu-link-remote",
                        "feishu_sync.keep_remote",
                        true,
                        cx,
                    )),
            )
    }
}
