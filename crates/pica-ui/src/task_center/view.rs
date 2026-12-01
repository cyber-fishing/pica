//! The task indicator updates independently of the workbench and document canvas.

use gpui::{
    AppContext as _, Context, InteractiveElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Window, div, px,
};

use super::model::Task;
use super::{Completion, Phase, Progress, Scope, TaskCenter, TaskKind};
use crate::components::{Button, Icon, close_dialog, open_content_dialog};
use crate::i18n;
use crate::theme::Theme;

impl Render for TaskCenter {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        let active = self.tasks.active();
        let label = active.last().map_or_else(
            || i18n::tr("tasks.title"),
            |task| {
                i18n::text(
                    "tasks.active_label",
                    &[
                        ("count".into(), active.len().to_string()),
                        ("status".into(), activity(task).to_string()),
                    ],
                    "Active tasks",
                )
            },
        );
        div().children(
            (!active.is_empty() || !self.tasks.history().is_empty()).then(|| {
                Button::new("task-center-button")
                    .icon(Icon::Inbox)
                    .label(label.clone())
                    .tooltip(label)
                    .track_focus(&self.focus)
                    .small()
                    .ghost()
                    .on_click(cx.listener(|_, _, window, cx| {
                        let center = cx.entity();
                        let list = cx.new(|cx| TaskList::new(center, cx));
                        open_content_dialog(
                            window,
                            cx,
                            i18n::tr("tasks.title"),
                            list.into(),
                            |_, _| {},
                        );
                    }))
            }),
        )
    }
}

struct TaskList {
    center: gpui::WeakEntity<TaskCenter>,
    _updated: Subscription,
}

impl TaskList {
    fn new(center: gpui::Entity<TaskCenter>, cx: &mut Context<Self>) -> Self {
        let updated = cx.observe(&center, |_, _, cx| cx.notify());
        Self {
            center: center.downgrade(),
            _updated: updated,
        }
    }
}

impl Render for TaskList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        let center = self.center.upgrade();
        let shell = Theme::current(cx).shell;
        let cards = center
            .iter()
            .flat_map(|entity| {
                let center = entity.read(cx);
                center
                    .tasks
                    .active()
                    .iter()
                    .chain(center.tasks.history())
                    .map(move |task| (center, task))
            })
            .map(|(center, task)| {
                let token = task.token;
                let action = center.results.get(&token.id).cloned();
                let card = div()
                    .flex()
                    .flex_none()
                    .flex_col()
                    .gap(px(shell.space_xs))
                    .p(px(shell.space_sm))
                    .border_1()
                    .border_color(shell.border)
                    .rounded(px(6.0))
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(task.title.clone()),
                    )
                    .child(div().text_color(shell.text_muted).child(activity(task)))
                    .children(
                        matches!(
                            (task.kind, task.scope),
                            (TaskKind::Publish, Scope::Workspace)
                        )
                        .then(|| {
                            div()
                                .text_color(shell.text_muted)
                                .child(i18n::tr("tasks.workspace_publish"))
                        }),
                    )
                    .children(
                        matches!(
                            (task.phase, &task.progress),
                            (
                                Phase::Running,
                                Progress::Stage {
                                    label: "github.docs_enabling_pages",
                                    ..
                                }
                            )
                        )
                        .then(|| {
                            div()
                                .text_color(shell.text_muted)
                                .child(i18n::tr("tasks.pages_cannot_cancel"))
                        }),
                    )
                    .children((!task.message.is_empty()).then(|| div().child(task.message.clone())))
                    .children(
                        task.warnings
                            .iter()
                            .map(|warning| div().text_color(shell.warning).child(warning.clone())),
                    )
                    .children(task.cancellable.then(|| {
                        let center = self.center.clone();
                        Button::new(("task-cancel", token.id.0))
                            .small()
                            .label(i18n::tr("tasks.cancel"))
                            .on_click(move |_, _, cx| {
                                let _ = center.update(cx, |center, cx| center.cancel(token, cx));
                            })
                    }));
                card.children(action.map(|action| {
                    Button::new(("task-result", token.id.0))
                        .small()
                        .label(i18n::tr(action.label))
                        .on_click(move |_, window, cx| (action.run)(window, cx))
                }))
            });
        div()
            .flex()
            .flex_col()
            .gap(px(shell.space_sm))
            .child(
                div()
                    .id("task-center-entries")
                    .overflow_y_scroll()
                    .max_h(px(320.0))
                    .flex()
                    .flex_col()
                    .gap(px(shell.space_sm))
                    .children(cards),
            )
            .child(
                Button::new("task-center-close")
                    .small()
                    .label(i18n::tr("tasks.close"))
                    .on_click(|_, window, cx| close_dialog(window, cx)),
            )
    }
}

fn activity(task: &Task) -> SharedString {
    match task.phase {
        Phase::Queued => i18n::tr("tasks.queued"),
        Phase::WaitingForConfirmation => i18n::tr("tasks.waiting"),
        Phase::Cancelling => i18n::tr("tasks.cancelling"),
        Phase::Finished(Completion::Succeeded) => i18n::tr("tasks.succeeded"),
        Phase::Finished(Completion::Failed) => i18n::tr("tasks.failed"),
        Phase::Finished(Completion::Cancelled) => i18n::tr("tasks.cancelled"),
        Phase::Running => match &task.progress {
            Progress::Stage { label, step, total } => i18n::text(
                "tasks.stage",
                &[
                    ("step".into(), step.to_string()),
                    ("total".into(), total.to_string()),
                    ("name".into(), i18n::tr(label).to_string()),
                ],
                "Working",
            ),
            Progress::Import {
                file,
                files_done,
                files_total,
                bytes_done,
                bytes_total,
            } => {
                let mut values = vec![
                    ("file".into(), file.clone()),
                    ("index".into(), (files_done + 1).to_string()),
                    ("total".into(), files_total.to_string()),
                ];
                let key = if let Some(percent) =
                    bytes_done.saturating_mul(100).checked_div(*bytes_total)
                {
                    values.push(("percent".into(), percent.min(100).to_string()));
                    "tasks.import_percent"
                } else {
                    "tasks.import_file"
                };
                i18n::text(key, &values, "Importing media")
            }
            Progress::Indeterminate => i18n::tr("tasks.running"),
        },
    }
}
