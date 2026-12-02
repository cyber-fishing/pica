//! "Import from Feishu…": a link in, a linked local note out.

use gpui::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, SharedString, Styled as _, Window, div, px,
};
use pica_lark::docx::{DocSource, ImportRequest, ImportedDoc, MediaLimits, import_document};
use pica_lark::{BaseSnapshot, CancelToken, LarkError, SyncRecord};
use pica_workspace::WorkspacePath;

use super::Env;
use super::bridge::{WorkspaceSink, failure_text, lark_cli, link_store, note_file_name};
use super::job::{self, Latest};
use crate::components::{self, Button, TextInput, ToastKind};
use crate::i18n;
use crate::shell::WorkbenchView;
use crate::task_center::Completion;
use crate::theme::Theme;

impl WorkbenchView {
    /// Opens the import dialog; the note is created in `directory` (the root
    /// when `None`).
    pub(in crate::shell) fn import_from_feishu(
        &mut self,
        directory: Option<WorkspacePath>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.model().is_none() {
            self.report(i18n::tr("site_export.no_workspace"), cx);
            return;
        }
        if components::has_dialog(window, cx) {
            return;
        }
        let host = cx.weak_entity();
        let dialog = cx.new(|cx| ImportDialog::new(directory, host, window, cx));
        let url = dialog.read(cx).url.clone();
        components::open_content_dialog(
            window,
            cx,
            i18n::tr("feishu_sync.import_title"),
            dialog.into(),
            |_, _| {},
        );
        url.update(cx, |input, cx| input.focus(window, cx));
    }

    fn start_feishu_import(
        &mut self,
        source: DocSource,
        directory: Option<WorkspacePath>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(env) = self.feishu_env(cx) else {
            return;
        };
        let note_dir = directory
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_default();
        let probe = env
            .model
            .read(cx)
            .session()
            .resolve(&join(&note_dir, "import.md"));
        let Ok(probe) = probe else {
            self.report(i18n::tr("feishu_sync.err_other"), cx);
            return;
        };
        let files = env.model.read(cx).session().media_files(&probe);
        let cancel = CancelToken::new();
        let Some(task) = job::begin(&env, "feishu_sync.task_import", &cancel, cx) else {
            return;
        };
        let latest = Latest::default();
        let cli_path = env.cli_path.clone();
        cx.spawn_in(window, async move |this, cx| {
            let (worker_cancel, worker_latest) = (cancel.clone(), latest.clone());
            let executor = cx.background_executor().clone();
            let work = executor.spawn(async move {
                let request = ImportRequest {
                    source: &source,
                    note_dir: &note_dir,
                    limits: MediaLimits::default(),
                };
                import_document(
                    &mut lark_cli(&cli_path),
                    &mut WorkspaceSink(files),
                    &request,
                    &mut |progress| worker_latest.publish(progress),
                    &worker_cancel,
                )
                .map(|imported| (imported, source.clone(), note_dir.clone()))
            });
            let task_for_progress = task.clone();
            let result = job::observe(executor, work, latest, |progress| {
                let _ =
                    cx.update(|_, cx| task_for_progress.report(job::task_progress(&progress), cx));
            })
            .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.finish_feishu_import(env, task, directory, result, window, cx);
            });
        })
        .detach();
    }

    fn finish_feishu_import(
        &mut self,
        env: Env,
        task: crate::task_center::TaskHandle,
        directory: Option<WorkspacePath>,
        result: Result<(ImportedDoc, DocSource, String), LarkError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (imported, source, _) = match result {
            Ok(done) => done,
            Err(LarkError::Cancelled) => {
                task.finish(Completion::Cancelled, String::new(), Vec::new(), None, cx);
                return;
            }
            Err(error) => {
                let message = failure_text(&error);
                task.finish(
                    Completion::Failed,
                    message.to_string(),
                    Vec::new(),
                    None,
                    cx,
                );
                components::toast(window, cx, ToastKind::Error, message);
                return;
            }
        };
        let created = self.create_imported_note(&env, directory.as_ref(), &imported, &source, cx);
        let path = match created {
            Ok(path) => path,
            Err(message) => {
                task.finish(
                    Completion::Failed,
                    message.to_string(),
                    Vec::new(),
                    None,
                    cx,
                );
                components::toast(window, cx, ToastKind::Error, message);
                return;
            }
        };
        let skipped = imported.report.skipped.len();
        let warnings = (skipped > 0)
            .then(|| skipped_text(skipped).to_string())
            .into_iter()
            .collect();
        let done = i18n::text(
            "feishu_sync.imported",
            &[("name".to_owned(), path.file_name().to_owned())],
            "Imported",
        );
        task.finish(Completion::Succeeded, done.to_string(), warnings, None, cx);
        if let Some(open) = &self.open {
            open.files.update(cx, |files, cx| files.refresh(cx));
        }
        self.open_or_report(&path, None, window, cx);
        components::toast(window, cx, ToastKind::Success, done);
        if skipped > 0 {
            components::toast(window, cx, ToastKind::Warning, skipped_text(skipped));
        }
    }

    /// Writes the note atomically and stores its link; a link that cannot be
    /// stored is reported while the note stays.
    fn create_imported_note(
        &mut self,
        env: &Env,
        directory: Option<&WorkspacePath>,
        imported: &ImportedDoc,
        source: &DocSource,
        cx: &mut Context<Self>,
    ) -> Result<WorkspacePath, SharedString> {
        let wanted = note_file_name(imported.title.as_deref(), imported.document_id.as_str());
        let linked = env.model.update(cx, |model, _| {
            let session = model.session_mut();
            let name = session
                .free_name(directory, &wanted, false)
                .map_err(|error| error.to_string())?;
            let path = session
                .resolve(&join(
                    &directory.map(ToString::to_string).unwrap_or_default(),
                    &name,
                ))
                .map_err(|error| error.to_string())?;
            session
                .create_file(&path, &imported.text, false)
                .map_err(|error| error.to_string())?;
            let local = std::fs::canonicalize(session.absolute(&path))
                .map_err(|error| error.to_string())?;
            let root = std::fs::canonicalize(session.root()).map_err(|error| error.to_string())?;
            Ok::<_, String>((path, root, local))
        });
        let (path, root, local) = linked.map_err(SharedString::from)?;
        let title = imported.title.clone().unwrap_or_else(|| wanted.clone());
        let record = SyncRecord::new_docx(
            root,
            local,
            imported.account.clone(),
            (&imported.document_id, source, &title),
            BaseSnapshot::new(imported.text.clone(), imported.revision.clone()),
            None,
        )
        .map_err(|error| error.to_string())
        .and_then(|record| {
            link_store(env.store_root.as_deref())
                .and_then(|store| store.save(&record))
                .map_err(|error| error.to_string())
        });
        record.map_err(|_| i18n::tr("feishu_sync.err_link_not_saved"))?;
        Ok(path)
    }
}

fn join(directory: &str, name: &str) -> String {
    if directory.is_empty() {
        name.to_owned()
    } else {
        format!("{directory}/{name}")
    }
}

fn skipped_text(count: usize) -> SharedString {
    i18n::text(
        "feishu_sync.imported_skipped",
        &[("count".to_owned(), count.to_string())],
        "Some media stayed online",
    )
}

struct ImportDialog {
    url: Entity<TextInput>,
    directory: Option<WorkspacePath>,
    host: gpui::WeakEntity<WorkbenchView>,
    error: Option<SharedString>,
}

impl ImportDialog {
    fn new(
        directory: Option<WorkspacePath>,
        host: gpui::WeakEntity<WorkbenchView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let url = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder(i18n::tr("feishu_sync.import_placeholder"), window, cx)
                .aria_label(i18n::tr("feishu_sync.import_url_label"))
        });
        Self {
            url,
            directory,
            host,
            error: None,
        }
    }

    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let value = self.url.read(cx).value(cx).to_string();
        let Ok(source) = DocSource::parse(&value) else {
            self.error = Some(i18n::tr("feishu_sync.invalid_url"));
            cx.notify();
            return;
        };
        components::close_dialog(window, cx);
        let directory = self.directory.clone();
        let _ = self.host.update(cx, |view, cx| {
            view.start_feishu_import(source, directory, window, cx);
        });
    }
}

impl Render for ImportDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shell = Theme::current(cx).shell;
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(shell.space_md))
            .min_w_0()
            .child(
                div()
                    .text_size(px(shell.ui_font_size_small))
                    .text_color(shell.text_muted)
                    .child(i18n::tr("feishu_sync.import_url_label")),
            )
            .child(self.url.clone())
            .child(
                div()
                    .text_size(px(shell.ui_font_size_small))
                    .text_color(shell.text_muted)
                    .child(i18n::tr("feishu_sync.import_hint")),
            );
        if let Some(error) = &self.error {
            body = body.child(
                div()
                    .debug_selector(|| "feishu-import-error".to_owned())
                    .text_size(px(shell.ui_font_size))
                    .text_color(shell.danger)
                    .child(error.clone()),
            );
        }
        body.child(
            div()
                .flex()
                .justify_end()
                .gap(px(shell.space_sm))
                .child(
                    Button::new("feishu-import-cancel")
                        .label(i18n::tr("feishu_sync.cancel"))
                        .on_click(|_, window, cx| components::close_dialog(window, cx)),
                )
                .child(
                    Button::new("feishu-import-start")
                        .label(i18n::tr("feishu_sync.import_start"))
                        .primary()
                        .on_click(cx.listener(|this, _, window, cx| this.start(window, cx))),
                ),
        )
    }
}
