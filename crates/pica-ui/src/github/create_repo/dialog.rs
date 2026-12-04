//! The "Create repository on GitHub…" dialog: a name, an optional description, a
//! note that repositories are created public, and Create and Cancel. The steps
//! run in the background. A step that stops short leaves the dialog open with
//! what the user can do next: agree to replace an existing `origin`, or link the
//! folder to the repository that was just created.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    App, AppContext as _, Context, Div, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, Styled as _, Window, div, px,
};

use super::CreateError;
use super::messages::{created_message, failure_message};
use super::steps::Step;
use crate::components::{self, Button, TextInput, ToastKind};
use crate::github::service::{CreatedRepository, NewRepository, RepositoryService};
use crate::github::{self};
use crate::i18n;
use crate::task_center::{Completion, Progress, Scope, TaskCenter, TaskHandle, TaskKind};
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
    tasks: Option<Entity<TaskCenter>>,
    on_created: impl Fn(&mut Window, &mut App) + 'static,
) {
    if !github::PLUGIN.enabled(cx) || components::has_dialog(window, cx) {
        return;
    }
    let Some(repositories) = crate::github::repositories(cx) else {
        return;
    };
    let name = pica_github::suggest_repo_name(folder);
    let on_created: AfterCreate = Rc::new(on_created);
    let view = cx.new(|cx| {
        cx.observe_global_in::<crate::official_plugins::ActivePlugins>(
            window,
            |view: &mut CreateView, window, cx| {
                if !github::PLUGIN.enabled(cx) {
                    if let Some(cancel) = &view.cancel {
                        cancel.cancel();
                    }
                    components::close_dialog(window, cx);
                }
            },
        )
        .detach();
        CreateView::new(window, cx, root, name, repositories, tasks, on_created)
    });
    components::open_content_dialog(
        window,
        cx,
        i18n::tr("github.create_repository"),
        view.into(),
        |_, _| {},
    );
}

/// What the dialog offers after a step stopped short.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum Pending {
    /// The fields are the request, and the user can send it.
    #[default]
    Idle,
    /// The folder's `origin` would be replaced: the user must agree first.
    ReplaceOrigin,
    /// The repository exists; the folder still has to be linked to it.
    Link {
        created: CreatedRepository,
        replace_origin: bool,
    },
}

/// The dialog's body: the fields, the note and the buttons.
struct CreateView {
    root: PathBuf,
    repositories: Arc<dyn RepositoryService>,
    name: Entity<TextInput>,
    description: Entity<TextInput>,
    busy: bool,
    cancel: Option<pica_git::CancelToken>,
    task: Option<TaskHandle>,
    tasks: Option<gpui::WeakEntity<TaskCenter>>,
    error: Option<SharedString>,
    pending: Pending,
    on_created: AfterCreate,
}

impl Drop for CreateView {
    fn drop(&mut self) {
        if let Some(cancel) = &self.cancel {
            cancel.cancel();
        }
    }
}

impl CreateView {
    fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        root: PathBuf,
        name: String,
        repositories: Arc<dyn RepositoryService>,
        tasks: Option<Entity<TaskCenter>>,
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
            busy: false,
            cancel: None,
            task: None,
            tasks: tasks.map(|tasks| tasks.downgrade()),
            error: None,
            pending: Pending::Idle,
            on_created,
        }
    }

    /// The primary button does what the dialog is waiting for.
    fn primary(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.pending.clone() {
            Pending::Idle => self.create(false, window, cx),
            Pending::ReplaceOrigin => self.create(true, window, cx),
            Pending::Link {
                created,
                replace_origin,
            } => self.run(
                Step::Link {
                    created,
                    replace_origin,
                },
                window,
                cx,
            ),
        }
    }

    /// Creates the repository from the fields, replacing `origin` only if
    /// `replace_origin` says the user agreed.
    fn create(&mut self, replace_origin: bool, window: &mut Window, cx: &mut Context<Self>) {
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
            private: false,
        };
        self.run(
            Step::Create {
                repository,
                replace_origin,
            },
            window,
            cx,
        );
    }

    /// Starts `step` in the background, unless a step is already running.
    fn run(&mut self, step: Step, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || !github::PLUGIN.enabled(cx) {
            return;
        }
        self.busy = true;
        self.error = None;
        let cancel = pica_git::CancelToken::new();
        self.cancel = Some(cancel.clone());
        let stop = cancel.clone();
        let title = match step {
            Step::Create { .. } => "github.create_repository",
            Step::Link { .. } => "github.link_folder",
        };
        let task = TaskHandle::start(
            self.tasks.as_ref().and_then(gpui::WeakEntity::upgrade),
            TaskKind::Git,
            Scope::Plugin(github::PLUGIN.id),
            i18n::tr(title).to_string(),
            Progress::Indeterminate,
            move || stop.cancel(),
            cx,
        );
        self.task = task.clone();
        cx.notify();
        let repositories = Arc::clone(&self.repositories);
        let root = self.root.clone();
        let next = step.clone();
        cx.spawn_in(window, async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move { step.run(repositories.as_ref(), &root, &cancel) })
                .await;
            if let Some(task) = task {
                let (phase, message) = match &outcome {
                    Ok(created) => (Completion::Succeeded, created_message(created).to_string()),
                    Err(error) => {
                        let phase = match error {
                            CreateError::Git(pica_git::GitError::Cancelled) => {
                                Completion::Cancelled
                            }
                            CreateError::Linking(failure)
                                if matches!(failure.error, pica_git::GitError::Cancelled) =>
                            {
                                Completion::Cancelled
                            }
                            _ => Completion::Failed,
                        };
                        (phase, failure_message(error).to_string())
                    }
                };
                gpui::AsyncApp::update(cx, |cx| task.finish_simple(phase, message, cx));
            }
            this.update_in(cx, |this, window, cx| {
                this.finish(next, outcome, window, cx)
            })
            .ok();
        })
        .detach();
    }

    /// The step ended: the dialog closes with a toast, or says what failed and
    /// what can be done about it.
    fn finish(
        &mut self,
        step: Step,
        outcome: Result<CreatedRepository, CreateError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel = None;
        self.task = None;
        github::show_pending_notices(window, cx);
        match outcome {
            Ok(created) => {
                components::close_dialog(window, cx);
                let message = created_message(&created);
                components::toast(window, cx, ToastKind::Success, message);
                let after = Rc::clone(&self.on_created);
                after(window, cx);
            }
            Err(error) => {
                if let CreateError::Account(account) = &error {
                    github::account_failed(account, window, cx);
                }
                self.busy = false;
                self.pending = pending_after(&step, &error);
                self.error = Some(failure_message(&error));
                cx.notify();
            }
        }
    }
}

/// What the dialog offers after `step` failed with `error`.
fn pending_after(step: &Step, error: &CreateError) -> Pending {
    match (step, error) {
        (_, CreateError::OriginExists { .. }) => Pending::ReplaceOrigin,
        (_, CreateError::Linking(failure)) => Pending::Link {
            created: failure.created.clone(),
            replace_origin: step.replaces_origin(),
        },
        (
            Step::Link {
                created,
                replace_origin,
            },
            _,
        ) => Pending::Link {
            created: created.clone(),
            replace_origin: *replace_origin,
        },
        _ => Pending::Idle,
    }
}

impl Render for CreateView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shell = Theme::current(cx).shell;
        let mut body = column(shell.space_md)
            .child(field_label(shell, i18n::tr("github.repository_name")))
            .child(self.name.clone())
            .child(field_label(shell, i18n::tr("github.description")))
            .child(self.description.clone())
            .child(
                div()
                    .debug_selector(|| "github-public-note".to_owned())
                    .text_size(px(shell.ui_font_size_small))
                    .text_color(shell.warning)
                    .child(i18n::tr("github.public_only")),
            );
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
            .on_click(cx.listener(|this, _, window, cx| {
                if let Some(task) = &this.task {
                    task.cancel(cx);
                } else if let Some(cancel) = &this.cancel {
                    cancel.cancel();
                } else {
                    components::close_dialog(window, cx);
                }
            }));
        let label = match self.pending {
            Pending::Idle => i18n::tr("github.create"),
            Pending::ReplaceOrigin => i18n::tr("github.replace_origin"),
            Pending::Link { .. } => i18n::tr("github.link_folder"),
        };
        let primary = Button::new("github-create-confirm")
            .label(label)
            .primary()
            .loading(self.busy)
            .disabled(self.busy)
            .on_click(cx.listener(|this, _, window, cx| this.primary(window, cx)));
        div()
            .flex()
            .justify_end()
            .gap(px(shell.space_sm))
            .child(cancel)
            .child(primary)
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
