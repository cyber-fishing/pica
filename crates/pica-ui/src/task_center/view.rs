//! The status indicator and the task list observe the same lifecycle state.

use gpui::{
    Anchor, AppContext as _, ClipboardItem, Context, FocusHandle, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Subscription, Window,
    anchored, deferred, div, point, px,
};

use super::model::{Task, TaskId};
use super::{Completion, Phase, Progress, ResultAction, Scope, TaskCenter, TaskKind};
use crate::components::{
    Button, EmptyState, Icon, icon_button, progress_bar, test_target, tooltip,
};
use crate::i18n;
use crate::theme::{ShellTheme, Theme};

impl TaskCenter {
    fn close_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.list = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }
}

impl Render for TaskCenter {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let active = self.tasks.active();
        let shell = Theme::current(cx).shell;
        let count = active.len().to_string();
        let description = active.last().map_or_else(
            || {
                i18n::tr(if self.new_results {
                    "tasks.new_results"
                } else {
                    "tasks.title"
                })
            },
            |task| {
                i18n::text(
                    "tasks.active_label",
                    &[
                        ("count".into(), count.clone()),
                        ("status".into(), activity(task, shell).to_string()),
                    ],
                    "Active tasks",
                )
            },
        );
        let mut toggle = icon_button("task-center-button", Icon::Inbox, description)
            .track_focus(&self.focus)
            .small()
            .ghost()
            .selected(self.list.is_some())
            .toggled(self.list.is_some())
            .on_click(cx.listener(|this, _, window, cx| {
                if this.list.is_some() {
                    this.close_list(window, cx);
                } else {
                    let center = cx.entity();
                    let list = cx.new(|cx| TaskList::new(center, cx));
                    let focus = list.read(cx).focus.clone();
                    window.focus(&focus, cx);
                    this.list = Some(list);
                    this.new_results = false;
                    cx.notify();
                }
            }));
        if !active.is_empty() {
            toggle = toggle.label(count);
        }
        let viewport = window.viewport_size();
        div()
            .relative()
            .flex_none()
            .child(toggle)
            .children((self.new_results && active.is_empty()).then(|| {
                div()
                    .absolute()
                    .top(px(3.0))
                    .right(px(3.0))
                    .size(px(5.0))
                    .rounded_full()
                    .bg(shell.accent)
            }))
            .children(self.list.clone().map(|list| {
                deferred(
                    anchored()
                        .anchor(Anchor::BottomRight)
                        .position(point(
                            viewport.width - px(shell.space_sm),
                            viewport.height - px(shell.status_height + shell.space_sm),
                        ))
                        .child(list),
                )
            }))
    }
}

pub(super) struct TaskList {
    center: gpui::WeakEntity<TaskCenter>,
    focus: FocusHandle,
    expanded: Option<TaskId>,
    _updated: Subscription,
}

impl TaskList {
    fn new(center: gpui::Entity<TaskCenter>, cx: &mut Context<Self>) -> Self {
        let updated = cx.observe(&center, |_, _, cx| cx.notify());
        Self {
            center: center.downgrade(),
            focus: cx.focus_handle(),
            expanded: None,
            _updated: updated,
        }
    }

    fn close(&self, window: &mut Window, cx: &mut Context<Self>) {
        let _ = self
            .center
            .update(cx, |center, cx| center.close_list(window, cx));
    }

    fn row(
        &self,
        task: &Task,
        results: &[ResultAction],
        divider: bool,
        shell: ShellTheme,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let token = task.token;
        let expanded = self.expanded == Some(token.id);
        let failed = task.phase == Phase::Finished(Completion::Failed);
        let can_expand = (failed && !task.message.is_empty()) || !task.warnings.is_empty();
        let mut row = div()
            .flex()
            .flex_none()
            .items_start()
            .gap(px(shell.space_md))
            .px(px(shell.space_md))
            .py(px(shell.space_sm));
        if divider {
            row = row.border_t_1().border_color(shell.border);
        }
        let icon = match (task.kind, task.scope) {
            (TaskKind::Export, Scope::Workspace | Scope::Plugin(_)) | (TaskKind::SiteExport, _) => {
                Icon::FolderOpen
            }
            (TaskKind::Export, Scope::Document(_)) => Icon::Export,
            (TaskKind::Publish, _) => Icon::ExternalLink,
            (TaskKind::Import, _) => Icon::FilePlus,
            (TaskKind::Search, _) => Icon::Search,
            (TaskKind::Check, _) => Icon::Warning,
            (TaskKind::Index, _) => Icon::FolderOpen,
            (TaskKind::Git, _) => Icon::GitBranch,
            (TaskKind::Open, _) | (TaskKind::Save, _) => Icon::FileText,
        };
        let (state, tone) = phase_style(task.phase, shell);
        let headline = div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap_x(px(shell.space_md))
            .gap_y(px(shell.space_xs))
            .child(
                div()
                    .id(("task-title", token.id.0))
                    .min_w(px(112.0))
                    .flex_1()
                    .truncate()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .tooltip(tooltip(task.title.clone()))
                    .child(task.title.clone()),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(shell.space_xs))
                    .text_size(px(shell.ui_font_size_small))
                    .text_color(shell.text_muted)
                    .child(div().size(px(6.0)).flex_none().rounded_full().bg(tone))
                    .child(i18n::tr(state)),
            );
        let mut body = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .gap(px(shell.space_xs))
            .child(headline)
            .children(work_progress(task, shell))
            .children(task_details(task, expanded, failed, shell));
        let results = results.iter().filter(|action| action.available(cx));
        if task.cancellable || results.clone().next().is_some() || can_expand {
            let center = self.center.clone();
            let actions = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(shell.space_sm))
                .pt(px(shell.space_xs))
                .children(task.cancellable.then(|| {
                    Button::new(("task-cancel", token.id.0))
                        .small()
                        .label(i18n::tr("tasks.cancel"))
                        .on_click(move |_, _, cx| {
                            let _ = center.update(cx, |center, cx| center.cancel(token, cx));
                        })
                }))
                .children(results.cloned().enumerate().map(|(index, action)| {
                    let icon = match action.label {
                        "tasks.retry" => Icon::Refresh,
                        "export.reveal" => Icon::Folder,
                        _ => Icon::ExternalLink,
                    };
                    let id = if index == 0 {
                        "task-result"
                    } else {
                        "task-followup"
                    };
                    let owner = self.center.clone();
                    Button::new((id, token.id.0))
                        .small()
                        .icon(icon)
                        .label(i18n::tr(action.label))
                        .on_click(move |_, window, cx| {
                            if !action.available(cx) {
                                return;
                            }
                            if action.label != "export.reveal" {
                                let _ =
                                    owner.update(cx, |center, cx| center.close_list(window, cx));
                            }
                            (action.run)(window, cx);
                        })
                }))
                .children(can_expand.then(|| {
                    Button::new(("task-details-toggle", token.id.0))
                        .small()
                        .ghost()
                        .icon(if expanded {
                            Icon::ChevronDown
                        } else {
                            Icon::ChevronRight
                        })
                        .label(i18n::tr(if expanded {
                            "tasks.hide_details"
                        } else {
                            "tasks.show_details"
                        }))
                        .toggled(expanded)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.expanded = (!expanded).then_some(token.id);
                            cx.notify();
                        }))
                }))
                .children((can_expand && expanded).then(|| {
                    let mut lines = Vec::new();
                    if let Progress::Stage {
                        label,
                        step,
                        total,
                        status,
                    } = task.progress
                    {
                        lines.push(stage(label, step, total).to_string());
                        lines.push(status.detail().to_string());
                    }
                    lines.extend(
                        std::iter::once(&task.message)
                            .chain(&task.warnings)
                            .filter(|line| !line.is_empty())
                            .cloned(),
                    );
                    let text = lines.join("\n");
                    Button::new(("task-copy-details", token.id.0))
                        .small()
                        .ghost()
                        .icon(Icon::Copy)
                        .label(i18n::tr("tasks.copy_details"))
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                        })
                }));
            body = body.child(actions);
        }
        row.child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .size(px(shell.field_height))
                .flex_none()
                .rounded(px(shell.radius_md))
                .bg(shell.control_background)
                .child(
                    icon.element()
                        .size(shell.inline_icon_size)
                        .color(shell.text_muted),
                ),
        )
        .child(body)
    }
}

impl Render for TaskList {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shell = Theme::current(cx).shell;
        let viewport = window.viewport_size();
        let height = (f32::from(viewport.height) - shell.status_height - 88.0).clamp(56.0, 380.0);
        let width = (f32::from(viewport.width) - 2.0 * shell.space_sm).clamp(120.0, 420.0);
        let mut list = div()
            .id("task-center-entries")
            .overflow_y_scroll()
            .max_h(px(height))
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(shell.space_md));
        let empty = if let Some(entity) = self.center.upgrade() {
            let center = entity.read(cx);
            let active = center.tasks.active();
            let history = center.tasks.history();
            list = list
                .children((!active.is_empty()).then(|| {
                    section(
                        "task-center-active",
                        "tasks.active",
                        shell,
                        true,
                        active
                            .iter()
                            .enumerate()
                            .map(|(index, task)| self.row(task, &[], index != 0, shell, cx)),
                    )
                }))
                .children((!history.is_empty()).then(|| {
                    section(
                        "task-center-recent",
                        "tasks.recent",
                        shell,
                        false,
                        history.iter().enumerate().map(|(index, task)| {
                            self.row(
                                task,
                                center
                                    .results
                                    .get(&task.token.id)
                                    .map_or(&[], Vec::as_slice),
                                index != 0,
                                shell,
                                cx,
                            )
                        }),
                    )
                }));
            active.is_empty() && history.is_empty()
        } else {
            true
        };
        div()
            .id("task-center-popover")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    this.close(window, cx);
                }
            }))
            .w(px(width))
            .flex()
            .flex_col()
            .gap(px(shell.space_sm))
            .p(px(shell.space_md))
            .rounded(px(shell.radius_lg))
            .border_1()
            .border_color(shell.border)
            .bg(shell.surface)
            .shadow(shell.elevation())
            .occlude()
            .text_color(shell.text)
            .text_size(px(shell.ui_font_size))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(i18n::tr("tasks.title")),
                    )
                    .child(
                        icon_button("task-center-close", Icon::Close, i18n::tr("tasks.close"))
                            .small()
                            .ghost()
                            .on_click(cx.listener(|this, _, window, cx| this.close(window, cx))),
                    ),
            )
            .child(
                list.children(empty.then(|| EmptyState::new(Icon::Inbox, i18n::tr("tasks.empty")))),
            )
    }
}

fn section(
    id: &'static str,
    label: &'static str,
    shell: ShellTheme,
    active: bool,
    rows: impl IntoIterator<Item = impl IntoElement>,
) -> impl IntoElement {
    let mut body = div().flex().flex_col().children(rows);
    if active {
        body = body
            .border_1()
            .border_color(shell.border)
            .rounded(px(shell.radius_lg))
            .bg(shell.field_background);
    }
    test_target(
        div()
            .id(id)
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(shell.space_sm))
            .child(
                secondary(shell)
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(i18n::tr(label)),
            )
            .child(body),
    )
}

fn phase_style(phase: Phase, shell: ShellTheme) -> (&'static str, gpui::Hsla) {
    match phase {
        Phase::Queued => ("tasks.queued", shell.text_muted),
        Phase::Running => ("tasks.running", shell.accent),
        Phase::WaitingForConfirmation => ("tasks.waiting", shell.warning),
        Phase::Cancelling => ("tasks.cancelling", shell.warning),
        Phase::Finished(Completion::Succeeded) => ("tasks.succeeded", shell.success),
        Phase::Finished(Completion::Failed) => ("tasks.failed", shell.danger),
        Phase::Finished(Completion::Cancelled) => ("tasks.cancelled", shell.text_muted),
    }
}

fn secondary(shell: ShellTheme) -> gpui::Div {
    div()
        .text_size(px(shell.ui_font_size_small))
        .text_color(shell.text_muted)
}

fn work_progress(task: &Task, shell: ShellTheme) -> Option<gpui::Div> {
    match &task.progress {
        Progress::Label(label) if task.phase == Phase::Running => {
            Some(secondary(shell).child(i18n::tr(label)))
        }
        Progress::Count { label, done, total } if task.phase == Phase::Running => {
            Some(secondary(shell).child(count(label, *done, *total)))
        }
        Progress::Operation(operation) if task.phase == Phase::Running => {
            Some(secondary(shell).child(operation.text()))
        }
        Progress::Stage {
            label,
            step,
            total,
            status,
        } if task.phase != Phase::Finished(Completion::Succeeded) => Some(
            secondary(shell)
                .whitespace_normal()
                .child(stage(label, *step, *total))
                .children(
                    (task.phase != Phase::WaitingForConfirmation)
                        .then_some(status.operation)
                        .flatten()
                        .map(|operation| div().mt(px(shell.space_xs)).child(operation.text())),
                ),
        ),
        Progress::Import {
            file,
            files_done,
            files_total,
            bytes_done,
            bytes_total,
        } if task.phase == Phase::Running => {
            let value = import_percent(*bytes_done, *bytes_total);
            let batch = current_file(*files_done, *files_total, file);
            let reading = div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(shell.space_sm))
                .child(
                    secondary(shell)
                        .id(("task-import-file", task.token.id.0))
                        .min_w_0()
                        .truncate()
                        .tooltip(tooltip(batch.clone()))
                        .child(batch),
                )
                .children(value.map(|percent| {
                    div()
                        .flex_none()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(format!("{percent}%"))
                }));
            Some(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(shell.space_xs))
                    .child(reading)
                    .children(value.map(|percent| {
                        progress_bar(
                            ("task-import-progress", task.token.id.0),
                            task.title.clone(),
                            percent,
                            shell,
                        )
                    })),
            )
        }
        _ => None,
    }
}

fn task_details(task: &Task, expanded: bool, failed: bool, shell: ShellTheme) -> Option<gpui::Div> {
    if task.message.is_empty() && task.warnings.is_empty() {
        return None;
    }
    let mut details = div().flex().flex_col().gap(px(shell.space_xs));
    if failed {
        details = details
            .mt(px(shell.space_xs))
            .rounded(px(shell.radius_sm))
            .bg(shell.danger.opacity(0.08))
            .px(px(shell.space_sm))
            .py(px(shell.space_xs));
    }
    Some(
        details
            .children((!task.message.is_empty()).then(|| {
                let mut message = if failed {
                    div().text_size(px(shell.ui_font_size_small))
                } else {
                    secondary(shell)
                };
                if !expanded {
                    message = message.line_clamp(2);
                }
                test_target(
                    message
                        .id(("task-message", task.token.id.0))
                        .min_w_0()
                        .whitespace_normal()
                        .aria_label(task.message.clone())
                        .tooltip(tooltip(task.message.clone()))
                        .child(task.message.clone()),
                )
            }))
            .children((!task.warnings.is_empty()).then(|| {
                let label = i18n::text(
                    "tasks.warnings",
                    &[("count".into(), task.warnings.len().to_string())],
                    "Warnings",
                );
                secondary(shell)
                    .flex()
                    .items_center()
                    .gap(px(shell.space_xs))
                    .child(
                        Icon::Warning
                            .element()
                            .size(shell.inline_icon_size)
                            .color(shell.warning),
                    )
                    .child(label)
            }))
            .children(expanded.then(|| {
                secondary(shell)
                    .flex()
                    .flex_col()
                    .gap(px(shell.space_xs))
                    .children(
                        task.warnings
                            .iter()
                            .map(|warning| div().child(warning.clone())),
                    )
            })),
    )
}

fn activity(task: &Task, shell: ShellTheme) -> SharedString {
    if task.phase != Phase::Running {
        return i18n::tr(phase_style(task.phase, shell).0);
    }
    match &task.progress {
        Progress::Label(label) => i18n::tr(label),
        Progress::Operation(operation) => operation.text(),
        Progress::Count { label, done, total } => count(label, *done, *total),
        Progress::Stage {
            label, step, total, ..
        } => stage(label, *step, *total),
        Progress::Import {
            file,
            files_done,
            files_total,
            bytes_done,
            bytes_total,
        } => {
            let file = current_file(*files_done, *files_total, file);
            if let Some(percent) = import_percent(*bytes_done, *bytes_total) {
                i18n::text(
                    "tasks.status_progress",
                    &[
                        ("file".into(), file.to_string()),
                        ("percent".into(), percent.to_string()),
                    ],
                    &file,
                )
            } else {
                file
            }
        }
        Progress::Indeterminate => i18n::tr("tasks.running"),
    }
}

fn count(label: &str, done: usize, total: usize) -> SharedString {
    i18n::text(
        "tasks.stage",
        &[
            ("name".into(), i18n::tr(label).to_string()),
            ("step".into(), done.to_string()),
            ("total".into(), total.to_string()),
        ],
        &format!("{} ({done}/{total})", i18n::tr(label)),
    )
}

fn stage(label: &str, step: u8, total: u8) -> SharedString {
    i18n::text(
        "tasks.stage",
        &[
            ("step".into(), step.to_string()),
            ("total".into(), total.to_string()),
            ("name".into(), i18n::tr(label).to_string()),
        ],
        "Working",
    )
}

fn current_file(done: usize, total: usize, file: &str) -> SharedString {
    if total == 0 {
        return SharedString::from(file.to_owned());
    }
    i18n::text(
        "tasks.import_file",
        &[
            ("file".into(), file.to_owned()),
            (
                "index".into(),
                done.saturating_add(1).min(total).to_string(),
            ),
            ("total".into(), total.to_string()),
        ],
        "Importing media",
    )
}

fn import_percent(done: u64, total: u64) -> Option<u8> {
    (u128::from(done.min(total)) * 100)
        .checked_div(u128::from(total))
        .and_then(|percent| u8::try_from(percent).ok())
}

#[cfg(test)]
mod tests {
    use super::import_percent;

    #[test]
    fn import_progress_uses_bytes_and_hides_unknown_totals() {
        assert_eq!(import_percent(768, 1024), Some(75));
        assert_eq!(import_percent(5, 0), None);
        assert_eq!(import_percent(9, 8), Some(100));
        assert_eq!(import_percent(u64::MAX / 2 + 1, u64::MAX), Some(50));
    }
}
