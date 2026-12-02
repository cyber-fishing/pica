//! "Create Feishu document from note…": choose where the document goes, see
//! the title, the destination and every file that will be uploaded (or not),
//! then create and link it through `pica-lark`'s create path. A note edited
//! while the dialog was open is never sent as it was.

use std::sync::Arc;

use gpui::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, SharedString, Styled as _, WeakEntity, Window, div, px,
};
use pica_lark::docx::{CreateParent, NewDocument, Upload, create_document, prepare_create};
use pica_lark::{CancelToken, LocalSnapshot};
use pica_workspace::{DocumentId, MediaFiles, WorkspacePath};

use super::bridge::{NoteMedia, link_store, with_context};
use super::job;
use super::review_text::{column, line, upload_lines};
use super::sync::linked_record;
use crate::components::{self, Button, SegmentedControl, TextInput, ToastKind};
use crate::i18n;
use crate::shell::WorkbenchView;
use crate::theme::Theme;

/// Everything a create needs besides the destination.
#[derive(Clone)]
struct Draft {
    request: NewDocument,
    local: LocalSnapshot,
    files: MediaFiles,
    document: DocumentId,
}

struct CreateDialog {
    draft: Draft,
    location: usize,
    token: Entity<TextInput>,
    upload: Option<Arc<Upload>>,
    error: Option<SharedString>,
    host: WeakEntity<WorkbenchView>,
}

impl WorkbenchView {
    /// Asks where to create a document from `path` (the active note).
    pub(in crate::shell) fn create_feishu_document(
        &mut self,
        path: Option<WorkspacePath>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(draft) = self.create_draft(path, window, cx) else {
            return;
        };
        if components::has_dialog(window, cx) {
            return;
        }
        let host = cx.weak_entity();
        let dialog = cx.new(|cx| CreateDialog {
            draft,
            location: 0,
            token: cx.new(|cx| {
                TextInput::new(window, cx)
                    .placeholder(i18n::tr("feishu_sync.parent_placeholder"), window, cx)
                    .aria_label(i18n::tr("feishu_sync.parent_token"))
            }),
            upload: None,
            error: None,
            host,
        });
        let title = i18n::tr("feishu_sync.create_title");
        components::open_content_dialog(window, cx, title, dialog.into(), |_, _| {});
    }

    fn create_draft(
        &mut self,
        path: Option<WorkspacePath>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Draft> {
        let env = self.feishu_env(cx)?;
        let Some(path) = self.feishu_target(path, &env, cx) else {
            components::toast(window, cx, ToastKind::Info, i18n::tr("feishu_sync.no_note"));
            return None;
        };
        if !matches!(linked_record(&env, &path, cx), Ok(None)) {
            let message = i18n::tr("feishu_sync.already_linked");
            components::toast(window, cx, ToastKind::Info, message);
            return None;
        }
        let document = self.open_note(&env, &path, window, cx)?;
        let model = env.model.read(cx);
        let session = model.session();
        let workspace_root = std::fs::canonicalize(session.root()).ok()?;
        let local_path = std::fs::canonicalize(session.absolute(&path)).ok()?;
        let fallback_title = path.file_name().trim_end_matches(".md").to_owned();
        Some(Draft {
            request: NewDocument {
                workspace_root,
                local_path,
                fallback_title,
                parent: CreateParent::Root,
            },
            local: model.document(document).map(LocalSnapshot::capture)?,
            files: session.media_files(&path),
            document,
        })
    }

    /// `Ok` when the note still reads as `local`; otherwise its current text
    /// (`None` when it is no longer open).
    fn recheck_note(
        &self,
        document: DocumentId,
        local: &LocalSnapshot,
        cx: &mut Context<Self>,
    ) -> Result<(), Option<LocalSnapshot>> {
        let env = self.feishu_env(cx).ok_or(None)?;
        let model = env.model.read(cx);
        let note = model.document(document).ok_or(None)?;
        local
            .verify_current(note)
            .map_err(|_| Some(LocalSnapshot::capture(note)))
    }

    fn start_feishu_create(
        &mut self,
        draft: Draft,
        upload: Arc<Upload>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(env) = self.feishu_env(cx) else {
            return;
        };
        let cancel = CancelToken::new();
        let Some(task) = job::begin(&env, "feishu_sync.task_create", &cancel, cx) else {
            return;
        };
        let (store_root, cli_path) = (env.store_root.clone(), env.cli_path.clone());
        let document = draft.document;
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = executor
                .spawn(async move {
                    let store = link_store(store_root.as_deref())?;
                    with_context(&cli_path, draft.files, &cancel, |context| {
                        create_document(&draft.request, &draft.local, &upload, context, &store)
                    })
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.written_feishu(task, result, "feishu_sync.created", document, window, cx);
            });
        })
        .detach();
    }
}

impl CreateDialog {
    fn parent(&self, cx: &Context<Self>) -> Result<CreateParent, SharedString> {
        match self.location {
            0 => Ok(CreateParent::Root),
            1 => Ok(CreateParent::Position("my_library".to_owned())),
            _ => CreateParent::from_link(&self.token.read(cx).value(cx))
                .map_err(|_| i18n::tr("feishu_sync.invalid_parent")),
        }
    }

    fn next(&mut self, cx: &mut Context<Self>) {
        let built = self.parent(cx).and_then(|parent| {
            self.draft.request.parent = parent;
            let resolver = NoteMedia(self.draft.files.clone());
            prepare_create(&self.draft.request, &self.draft.local, &resolver)
                .map_err(|error| super::bridge::failure_text(&error))
        });
        match built {
            Ok(upload) => (self.upload, self.error) = (Some(Arc::new(upload)), None),
            Err(error) => self.error = Some(error),
        }
        cx.notify();
    }

    fn create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(upload) = self.upload.clone() else {
            return;
        };
        let (document, local) = (self.draft.document, &self.draft.local);
        let checked = self
            .host
            .update(cx, |view, cx| view.recheck_note(document, local, cx));
        match checked {
            Ok(Ok(())) => {}
            Ok(Err(current)) => {
                if let Some(current) = current {
                    self.draft.local = current;
                }
                self.upload = None;
                self.error = Some(i18n::tr("feishu_sync.note_changed"));
                cx.notify();
                return;
            }
            Err(_) => return,
        }
        components::close_dialog(window, cx);
        let draft = self.draft.clone();
        let _ = self.host.update(cx, |view, cx| {
            view.start_feishu_create(draft, upload, window, cx);
        });
    }

    fn location(&self, cx: &mut Context<Self>) -> gpui::Div {
        let view = cx.entity();
        let control = SegmentedControl::new("feishu-create-location")
            .option(i18n::tr("feishu_sync.parent_root"))
            .option(i18n::tr("feishu_sync.parent_library"))
            .option(i18n::tr("feishu_sync.parent_token"))
            .selected(self.location)
            .on_change(move |choice, _, cx| {
                view.update(cx, |this, cx| {
                    this.location = choice;
                    cx.notify();
                });
            });
        let mut body = column(0.).child(control);
        if self.location == 2 {
            body = body.child(div().pt(px(8.)).child(self.token.clone()));
        }
        body
    }
}

impl Render for CreateDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shell = Theme::current(cx).shell;
        let mut body = column(shell.space_md);
        let (id, key) = match &self.upload {
            None => {
                body = body
                    .child(line(shell, i18n::tr("feishu_sync.create_location")))
                    .child(self.location(cx));
                ("feishu-create-next", "feishu_sync.create_next")
            }
            Some(upload) => {
                let title = i18n::text(
                    "feishu_sync.create_summary",
                    &[("title".to_owned(), upload.title.clone())],
                    "Create",
                );
                let target = i18n::text(
                    "feishu_sync.create_target",
                    &[("target".to_owned(), target_name(&self.draft.request.parent))],
                    "Location",
                );
                body = body
                    .child(line(shell, title))
                    .child(line(shell, target).debug_selector(|| "feishu-create-target".to_owned()))
                    .children(upload_lines(shell, upload));
                ("feishu-create-confirm", "feishu_sync.create_confirm")
            }
        };
        if let Some(error) = &self.error {
            body = body.child(
                line(shell, error.clone())
                    .debug_selector(|| "feishu-create-error".to_owned())
                    .text_color(shell.danger),
            );
        }
        let confirming = self.upload.is_some();
        body.child(
            div()
                .flex()
                .justify_end()
                .gap(px(shell.space_sm))
                .child(
                    Button::new("feishu-review-cancel")
                        .label(i18n::tr("feishu_sync.cancel"))
                        .on_click(|_, window, cx| components::close_dialog(window, cx)),
                )
                .child(
                    Button::new(id)
                        .label(i18n::tr(key))
                        .primary()
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if confirming {
                                this.create(window, cx);
                            } else {
                                this.next(cx);
                            }
                        })),
                ),
        )
    }
}

/// Where the document goes, in the words of the location choice.
fn target_name(parent: &CreateParent) -> String {
    match parent {
        CreateParent::Root => i18n::tr("feishu_sync.parent_root").to_string(),
        CreateParent::Position(_) => i18n::tr("feishu_sync.parent_library").to_string(),
        CreateParent::Token(token) => format!(
            "{} {}",
            i18n::tr("feishu_sync.parent_token"),
            token.as_str()
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_confirmation_names_every_kind_of_destination() {
        assert_eq!(
            target_name(&CreateParent::Root),
            i18n::tr("feishu_sync.parent_root").to_string()
        );
        let library = CreateParent::Position("my_library".to_owned());
        assert_eq!(
            target_name(&library),
            i18n::tr("feishu_sync.parent_library").to_string()
        );
        let folder = CreateParent::from_link("https://t.feishu.cn/drive/folder/fldFolder_1")
            .map(|parent| target_name(&parent));
        assert!(
            folder
                .as_deref()
                .is_ok_and(|text| text.ends_with(" fldFolder_1")),
            "{folder:?}"
        );
    }
}
