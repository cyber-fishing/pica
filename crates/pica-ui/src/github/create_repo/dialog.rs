//! The "Create repository on GitHub…" dialog: a name, an optional description,
//! Public or Private, and Create and Cancel. The steps run in the background,
//! and a failure stays in the dialog so that the user can change the name.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    App, AppContext as _, Context, Div, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, Styled as _, Window, div, px,
};
use pica_git::CancelToken;

use super::{CreateError, create_and_link};
use crate::components::{self, Button, SegmentedControl, TextInput, ToastKind};
use crate::git;
use crate::github::service::{CreatedRepository, NewRepository, RepositoryService};
use crate::github::text;
use crate::i18n;
use crate::theme::{ShellTheme, Theme};

/// What runs after a repository was created and linked.
type AfterCreate = Rc<dyn Fn(&mut Window, &mut App)>;

/// Opens the dialog for the workspace at `root`, whose folder is called
/// `folder`. `on_created` runs once the repository exists and `origin` points
/// at it. The dialog does nothing while another dialog is open, and nothing
/// without a GitHub backend.
pub(crate) fn open(
    window: &mut Window,
    cx: &mut App,
    root: PathBuf,
    folder: &str,
    on_created: impl Fn(&mut Window, &mut App) + 'static,
) {
    if components::has_dialog(window, cx) {
        return;
    }
    let Some(repositories) = crate::github::repositories(cx) else {
        return;
    };
    let name = super::default_name(folder);
    let on_created: AfterCreate = Rc::new(on_created);
    let view = cx.new(|cx| CreateView::new(window, cx, root, name, repositories, on_created));
    components::open_content_dialog(
        window,
        cx,
        i18n::tr("github.create_repository"),
        view.into(),
        |_, _| {},
    );
}

/// The dialog's body: the fields, the visibility choice and the buttons.
struct CreateView {
    root: PathBuf,
    repositories: Arc<dyn RepositoryService>,
    name: Entity<TextInput>,
    description: Entity<TextInput>,
    private: bool,
    busy: bool,
    error: Option<SharedString>,
    on_created: AfterCreate,
}

impl CreateView {
    fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        root: PathBuf,
        name: String,
        repositories: Arc<dyn RepositoryService>,
        on_created: AfterCreate,
    ) -> Self {
        let name_field =
            cx.new(|cx| TextInput::new(window, cx).aria_label(i18n::tr("github.repository_name")));
        name_field.update(cx, |field, cx| field.set_text(name, window, cx));
        let description = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder(i18n::tr("github.description_placeholder"), window, cx)
                .aria_label(i18n::tr("github.description"))
        });
        Self {
            root,
            repositories,
            name: name_field,
            description,
            private: false,
            busy: false,
            error: None,
            on_created,
        }
    }

    /// Starts the steps for what the fields say, in the background.
    fn create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let name = self.name.read(cx).value(cx).trim().to_owned();
        if name.is_empty() {
            self.error = Some(i18n::tr("github.name_required"));
            cx.notify();
            return;
        }
        let description = self.description.read(cx).value(cx).trim().to_owned();
        let repository = NewRepository {
            name,
            description: (!description.is_empty()).then_some(description),
            private: self.private,
        };
        self.busy = true;
        self.error = None;
        cx.notify();
        let repositories = Arc::clone(&self.repositories);
        let root = self.root.clone();
        cx.spawn_in(window, async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    create_and_link(
                        repositories.as_ref(),
                        &root,
                        &repository,
                        &CancelToken::new(),
                    )
                })
                .await;
            this.update_in(cx, |this, window, cx| this.finish(outcome, window, cx))
                .ok();
        })
        .detach();
    }

    /// The steps ended: the dialog closes with a toast, or shows what failed.
    fn finish(
        &mut self,
        outcome: Result<CreatedRepository, CreateError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match outcome {
            Ok(created) => {
                components::close_dialog(window, cx);
                let message = created_message(&created);
                components::toast(window, cx, ToastKind::Success, message);
                let after = Rc::clone(&self.on_created);
                after(window, cx);
            }
            Err(error) => {
                self.busy = false;
                self.error = Some(failure_message(&error));
                cx.notify();
            }
        }
    }
}

impl Render for CreateView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shell = Theme::current(cx).shell;
        let view = cx.entity();
        let visibility = SegmentedControl::new("github-repository-visibility")
            .option(i18n::tr("github.visibility_public"))
            .option(i18n::tr("github.visibility_private"))
            .selected(usize::from(self.private))
            .on_change(move |index, _, cx| {
                view.update(cx, |this, cx| {
                    this.private = index == 1;
                    cx.notify();
                });
            });
        let mut body = column(shell.space_md)
            .child(field_label(shell, i18n::tr("github.repository_name")))
            .child(self.name.clone())
            .child(field_label(shell, i18n::tr("github.description")))
            .child(self.description.clone())
            .child(field_label(shell, i18n::tr("github.visibility")))
            .child(visibility);
        if !self.private {
            body = body.child(
                div()
                    .debug_selector(|| "github-public-warning".to_owned())
                    .text_size(px(shell.ui_font_size_small))
                    .text_color(shell.warning)
                    .child(i18n::tr("github.public_warning")),
            );
        }
        if let Some(error) = &self.error {
            body = body.child(
                div()
                    .debug_selector(|| "github-create-error".to_owned())
                    .text_size(px(shell.ui_font_size))
                    .text_color(shell.danger)
                    .child(error.clone()),
            );
        }
        body.child(self.footer(cx))
    }
}

impl CreateView {
    fn footer(&self, cx: &mut Context<Self>) -> Div {
        let shell = Theme::current(cx).shell;
        let cancel = Button::new("github-create-cancel")
            .label(i18n::tr("github.cancel"))
            .on_click(|_, window, cx| components::close_dialog(window, cx));
        let create = Button::new("github-create-confirm")
            .label(i18n::tr("github.create"))
            .primary()
            .loading(self.busy)
            .disabled(self.busy)
            .on_click(cx.listener(|this, _, window, cx| this.create(window, cx)));
        div()
            .flex()
            .justify_end()
            .gap(px(shell.space_sm))
            .child(cancel)
            .child(create)
    }
}

/// A column of the dialog's lines and fields.
fn column(gap: f32) -> Div {
    div().flex().flex_col().gap(px(gap)).min_w_0()
}

fn field_label(shell: ShellTheme, text: SharedString) -> Div {
    div()
        .text_size(px(shell.ui_font_size_small))
        .text_color(shell.text_muted)
        .child(text)
}

/// The toast after a repository was created: its full name and what to do next.
fn created_message(created: &CreatedRepository) -> SharedString {
    i18n::text(
        "github.repository_created",
        &[(
            "repository".to_owned(),
            format!("{}/{}", created.owner, created.name),
        )],
        "Created the repository. Commit and push from the Git panel.",
    )
}

/// What a failed step says in the dialog.
fn failure_message(error: &CreateError) -> SharedString {
    match error {
        CreateError::Account(error) => text::explain(error),
        CreateError::Git(error) => git::describe(error),
    }
}
