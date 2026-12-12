//! Floating Task Center popover, task rows, and live bottom-right progress cards.

use pica_workbench::tasks::{Completion, Phase, Progress as CoreProgress, TaskActor};
use rune::{
    Align, Color, Edge, El, Icon, LiveRegion, ScrollSpec, Side, Spring, Transition, Tx, col, el,
    icon, row, text,
};
use rune_kit::glyphs;

use super::status_bar::StatusAction;
use super::task_center::{
    TaskCenterHost, TaskEntry, format_count, format_import_file, format_stage, import_percent,
    task_activity_summary, task_actor_label, task_kind_icon, task_phase_style,
    task_progress_fraction,
};
use super::{
    ICON_INBOX, TASK_POPOVER_KEY, TaskActionPayload, popover_transition, small_icon_button,
};
use crate::i18n::{tr, tr_fmt};
use crate::text_bounds::BoundedElExt;
use crate::theme::{WorkbenchTheme, frosted_surface};
use crate::ui_kit::{Tone, action_chip_tx, button_base, status_badge};

pub(super) fn live_task_progress_card_view<S: 'static>(
    task: &TaskEntry,
    theme: WorkbenchTheme,
    on_action: impl Fn(&mut S, StatusAction, &mut Tx) + Clone + 'static,
) -> El {
    let id = task.token.id;
    let frac = task_progress_fraction(task);
    let summary = task_activity_summary(task);
    let open_cb = on_action.clone();

    let mut header = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .justify_between()
        .gap(6.0)
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .items_center()
                .gap(5.0)
                .child(task_actor_badge(&task.actor, theme, None))
                .child(
                    text(task.title.as_str())
                        .font(theme.label_sm)
                        .color(theme.ink)
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0),
                ),
        );

    if task.cancellable {
        let cancel_cb = on_action;
        header = header.child(
            action_chip_tx(
                format!("live-task-cancel-{}", id.0),
                tr("tasks.cancel"),
                Tone::Neutral,
                false,
                false,
                theme,
                move |s: &mut S, tx| cancel_cb(s, StatusAction::CancelTask(id), tx),
            )
            .h(20.0)
            .px(6.0),
        );
    }

    let bar_fill = if task.phase == Phase::Cancelling {
        theme.warning
    } else {
        theme.accent
    };
    let bar_track = progress_bar_track(frac.unwrap_or(0.35), bar_fill, theme);
    let meta_row = progress_meta_row(summary, frac, theme);

    let card_inner = col()
        .key(format!("live-task-card-{}", id.0))
        .role("status")
        .label(task.title.clone())
        .live_region(LiveRegion::Polite)
        .w(316.0)
        .max_w(316.0)
        .min_w(0.0)
        .px(10.0)
        .py(8.0)
        .gap(5.0)
        .cursor(rune::Cursor::Pointer)
        .on_press(move |s: &mut S, tx: &mut Tx| {
            open_cb(s, StatusAction::ToggleTaskCenter, tx);
        })
        .child(header)
        .child(bar_track)
        .child(meta_row);

    frosted_surface(card_inner, theme, 9.0)
        .transition(Transition::move_edge(Edge::Bottom).combined(Transition::opacity()))
        .motion(Spring::new(0.26, 0.0))
}

fn task_actor_badge(actor: &TaskActor, theme: WorkbenchTheme, key: Option<String>) -> El {
    let tone = if matches!(actor, TaskActor::Agent(_)) {
        Tone::Accent
    } else {
        Tone::Subtle
    };
    let mut badge = status_badge(task_actor_label(actor), tone, theme)
        .px(5.0)
        .py(1.0)
        .radius(4.0);
    if let Some(k) = key {
        badge = badge.key(k);
    }
    badge
}

/// Renders the compact, actor-attributed floating Task Center popover anchored above
/// `anchor_key` via [`El::anchored_fit`].
pub(crate) fn task_center_popover_view<S: 'static>(
    tasks: &TaskCenterHost,
    anchor_key: &str,
    theme: WorkbenchTheme,
    on_action: impl Fn(&mut S, StatusAction, &mut Tx) + Clone + 'static,
) -> El {
    let kit = theme.kit();
    let close_cb = on_action.clone();
    let esc_cb = on_action.clone();
    let (active, history) = (tasks.active(), tasks.history());

    let mut header_actions = row().items_center().gap(4.0);
    if !history.is_empty() {
        let clear_cb = on_action.clone();
        header_actions = header_actions.child(
            action_chip_tx(
                "task-center-clear-completed",
                tr("tasks.clear_completed"),
                Tone::Neutral,
                false,
                false,
                theme,
                move |s: &mut S, tx| clear_cb(s, StatusAction::ClearCompletedTasks, tx),
            )
            .h(20.0)
            .px(6.0),
        );
    }
    header_actions = header_actions.child(
        small_icon_button(&glyphs::CLOSE, tr("tasks.close"))
            .on_press(move |s: &mut S, tx: &mut Tx| close_cb(s, StatusAction::CloseTaskCenter, tx))
            .build(&kit)
            .key("task-center-close"),
    );

    let header = row()
        .key("task-center-header")
        .w_full()
        .min_w(0.0)
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            text(tr("tasks.title"))
                .font(theme.ui_strong)
                .color(theme.ink)
                .truncate()
                .min_w(0.0)
                .shrink(),
        )
        .child(header_actions.shrink_by(0.0));

    let mut list = col()
        .key("task-center-entries")
        .w_full()
        .min_w(0.0)
        .shrink()
        .min_h(0.0)
        .max_h(360.0)
        .pr(10.0)
        .gap(6.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });

    if active.is_empty() && history.is_empty() {
        list = list.child(
            row()
                .key("task-center-empty")
                .w_full()
                .py(14.0)
                .center()
                .gap(6.0)
                .child(icon(&ICON_INBOX, 13.5).color(theme.muted))
                .child(
                    text(tr("tasks.empty"))
                        .font(theme.caption)
                        .color(theme.muted),
                ),
        );
    } else {
        if !active.is_empty() {
            let rows = active
                .iter()
                .enumerate()
                .map(|(i, t)| task_row_view(t, tasks, &[], i != 0, theme, on_action.clone()));
            list = list.child(task_section(
                "task-center-active",
                "tasks.active",
                true,
                theme,
                rows,
            ));
        }
        if !history.is_empty() {
            let any_unread = history.iter().any(|t| tasks.is_unread_in_view(t.token.id));
            let rows = history.iter().enumerate().map(|(i, t)| {
                task_row_view(
                    t,
                    tasks,
                    tasks.actions_for(t.token.id),
                    i != 0,
                    theme,
                    on_action.clone(),
                )
            });
            list = list.child(task_section(
                "task-center-recent",
                if any_unread {
                    "tasks.completed_unread"
                } else {
                    "tasks.recent"
                },
                false,
                theme,
                rows,
            ));
            list = list.child(
                text(tr("tasks.auto_clean_hint"))
                    .key("task-center-auto-clean-hint")
                    .font(theme.micro)
                    .color(theme.muted.alpha(0.7))
                    .px(2.0)
                    .wrap_in_box(),
            );
        }
    }

    let panel = col()
        .key(TASK_POPOVER_KEY)
        .role("dialog")
        .label(tr("tasks.title"))
        .w(360.0)
        .min_h(0.0)
        .padding(9.0)
        .gap(6.0)
        .focus_return(anchor_key)
        .on_escape(move |s: &mut S, tx| esc_cb(s, StatusAction::CloseTaskCenter, tx))
        .child(header)
        .child(list);

    frosted_surface(panel, theme, 10.0)
        .transition(popover_transition())
        .anchored_fit(anchor_key, Side::Top, Align::End, 6.0)
        .anchored_margin(8.0)
}

fn task_section(
    key: &'static str,
    title_key: &'static str,
    boxed: bool,
    theme: WorkbenchTheme,
    rows: impl IntoIterator<Item = El>,
) -> El {
    let mut body = col().w_full().children(rows);
    if boxed {
        body = body.radius(7.0).fill(theme.sunken);
    }
    col()
        .key(key)
        .w_full()
        .gap(3.0)
        .child(
            text(tr(title_key))
                .font(theme.caption_strong)
                .color(theme.muted)
                .px(2.0),
        )
        .child(body)
}

#[allow(clippy::too_many_arguments)]
fn compact_task_chip_button<S: 'static>(
    key: String,
    label: String,
    glyph: Option<&'static Icon>,
    tone: Color,
    bg: Color,
    hover: Color,
    theme: WorkbenchTheme,
    on_press: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    let mut btn = button_base(key, label.clone(), theme)
        .shrink_by(0.0)
        .h(20.0)
        .px(6.0)
        .gap(4.0)
        .items_center()
        .radius(4.0)
        .fill(bg)
        .hover(hover)
        .on_press(on_press);
    if let Some(g) = glyph {
        btn = btn.child(icon(g, 10.5).color(tone).shrink_by(0.0).a11y_hidden());
    }
    btn.child(text(label).font(theme.micro).color(tone).a11y_hidden())
}

fn task_row_view<S: 'static>(
    task: &TaskEntry,
    host: &TaskCenterHost,
    actions: &[TaskActionPayload],
    divider: bool,
    theme: WorkbenchTheme,
    on_action: impl Fn(&mut S, StatusAction, &mut Tx) + Clone + 'static,
) -> El {
    let id = task.token.id;
    let expanded = host.is_expanded(id);
    let is_finished = matches!(task.phase, Phase::Finished(_));
    let is_unread = is_finished && host.is_unread_in_view(id);
    let failed = task.phase == Phase::Finished(Completion::Failed);
    let can_expand = (failed && !task.message.is_empty()) || !task.warnings.is_empty();
    let (phase_key, tone) = task_phase_style(task.phase, theme);

    let mut right_meta = row().items_center().gap(4.0).shrink_by(0.0);
    let mut context = row().w_full().min_w(0.0).items_center().gap(5.0);
    if is_unread {
        context = context.child(el().size(5.0, 5.0).radius(2.5).fill(if failed {
            theme.error
        } else {
            theme.accent
        }));
    }
    context = context
        .child(
            text(tr(phase_key))
                .font(theme.micro)
                .color(if failed { theme.error } else { tone }),
        )
        .child(text("·").font(theme.micro).color(theme.muted).a11y_hidden())
        .child(
            text(task_actor_label(&task.actor))
                .key(format!("task-actor-{}", id.0))
                .font(theme.micro)
                .color(theme.muted)
                .min_w(0.0)
                .truncate(),
        );
    if task.cancellable {
        let cb = on_action.clone();
        right_meta = right_meta.child(compact_task_chip_button(
            format!("task-cancel-{}", id.0),
            tr("tasks.cancel"),
            None,
            theme.muted,
            theme.hover,
            theme.rule,
            theme,
            move |s: &mut S, tx| cb(s, StatusAction::CancelTask(id), tx),
        ));
    }
    if is_finished {
        let dismiss_cb = on_action.clone();
        right_meta = right_meta.child(
            button_base(format!("task-dismiss-{}", id.0), tr("tasks.dismiss"), theme)
                .size(18.0, 18.0)
                .center()
                .radius(4.0)
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    dismiss_cb(s, StatusAction::DismissTask(id), tx)
                })
                .child(icon(&glyphs::CLOSE, 10.0).color(theme.muted).a11y_hidden()),
        );
    }

    let headline = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .justify_between()
        .gap(6.0)
        .child(
            text(task.title.as_str())
                .key(format!("task-title-{}", id.0))
                .font(theme.label_sm)
                .color(theme.ink)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(right_meta);

    let mut body = col()
        .grow(1.0)
        .min_w(0.0)
        .shrink()
        .gap(1.0)
        .child(headline)
        .child(context)
        .children(task_progress_view(task, theme))
        .children(task_details_view(task, expanded, failed, theme));

    if !actions.is_empty() || can_expand {
        let mut bar = row().w_full().flex_wrap().items_center().gap(4.0).pt(1.0);
        for (idx, payload) in actions.iter().enumerate() {
            let cb = on_action.clone();
            let action = payload.action.clone();
            let should_close = action.closes_task_center();
            bar = bar.child(compact_task_chip_button(
                format!("task-result-{}-{idx}", id.0),
                payload.display_label(),
                Some(action.icon()),
                theme.ink,
                theme.hover,
                theme.rule,
                theme,
                move |s: &mut S, tx| {
                    if should_close {
                        cb(s, StatusAction::CloseTaskCenter, tx);
                    }
                    cb(s, StatusAction::RunResultAction(action.clone()), tx);
                },
            ));
        }
        if can_expand {
            let cb = on_action.clone();
            bar = bar.child(compact_task_chip_button(
                format!("task-details-toggle-{}", id.0),
                tr(if expanded {
                    "tasks.hide_details"
                } else {
                    "tasks.show_details"
                }),
                Some(if expanded {
                    &glyphs::CHEVRON_DOWN
                } else {
                    &glyphs::CHEVRON_RIGHT
                }),
                theme.muted,
                Color::TRANSPARENT,
                theme.hover,
                theme,
                move |s: &mut S, tx| cb(s, StatusAction::ToggleTaskDetails(id), tx),
            ));
        }
        if can_expand && expanded {
            let copied = TaskCenterHost::details_clipboard_text(task);
            bar = bar.child(compact_task_chip_button(
                format!("task-copy-details-{}", id.0),
                tr("tasks.copy_details"),
                Some(&glyphs::COPY),
                theme.muted,
                Color::TRANSPARENT,
                theme.hover,
                theme,
                move |_s: &mut S, tx| tx.copy(copied.clone()),
            ));
        }
        body = body.child(bar);
    }

    let mut item = row()
        .key(format!("task-row-{}", id.0))
        .w_full()
        .min_w(0.0)
        .items_start()
        .gap(7.0)
        .px(7.0)
        .py(if is_finished && actions.is_empty() && !can_expand {
            3.0
        } else {
            5.0
        });
    if divider {
        item = item.border_sides([1.0, 0.0, 0.0, 0.0], theme.rule.alpha(0.28));
    }
    item.child(
        el().size(18.0, 18.0)
            .center()
            .radius(5.0)
            .shrink_by(0.0)
            .fill(theme.hover)
            .child(icon(task_kind_icon(task.kind, task.scope), 11.5).color(theme.muted)),
    )
    .child(body)
}

fn progress_bar_track(frac: f32, fill: Color, theme: WorkbenchTheme) -> El {
    row()
        .w_full()
        .h(3.5)
        .radius(999.0)
        .clip_rounded(999.0)
        .fill(theme.hover)
        .child(
            el().h_full()
                .w_frac(frac.clamp(0.0, 1.0))
                .radius(999.0)
                .fill(fill),
        )
}

fn progress_meta_row(label: String, frac: Option<f32>, theme: WorkbenchTheme) -> El {
    let pct = frac.map(|f| format!("{}%", (f.clamp(0.0, 1.0) * 100.0).round() as u32));
    let mut meta = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .justify_between()
        .gap(6.0)
        .child(
            text(label)
                .font(theme.micro)
                .color(theme.muted)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        );
    if let Some(p) = pct {
        meta = meta.child(
            text(p)
                .font(theme.mono_xs)
                .color(theme.muted)
                .shrink_by(0.0),
        );
    }
    meta
}

fn compact_progress_row(
    key: String,
    label: String,
    frac: Option<f32>,
    theme: WorkbenchTheme,
) -> El {
    col()
        .key(key)
        .w_full()
        .min_w(0.0)
        .gap(2.5)
        .children(frac.map(|f| progress_bar_track(f, theme.accent, theme)))
        .child(progress_meta_row(label, frac, theme))
}

fn task_progress_view(task: &TaskEntry, theme: WorkbenchTheme) -> Option<El> {
    match &task.progress {
        CoreProgress::Label(key) if task.phase == Phase::Running => Some(
            text(tr(key))
                .font(theme.micro)
                .color(theme.muted)
                .truncate(),
        ),
        CoreProgress::Operation(action) if task.phase == Phase::Running => Some(
            text(action.label())
                .font(theme.micro)
                .color(theme.muted)
                .truncate(),
        ),
        CoreProgress::Count { label, done, total } if task.phase == Phase::Running => {
            let frac = (*total > 0).then(|| ((*done).min(*total) as f32) / (*total as f32));
            Some(compact_progress_row(
                format!("task-progress-{}", task.token.id.0),
                format_count(label, *done, *total),
                frac,
                theme,
            ))
        }
        CoreProgress::Stage {
            label,
            step,
            total,
            status,
        } if task.phase != Phase::Finished(Completion::Succeeded) => {
            let frac = (*total > 0).then(|| f32::from((*step).min(*total)) / f32::from(*total));
            let mut block = col()
                .w_full()
                .min_w(0.0)
                .gap(2.0)
                .child(compact_progress_row(
                    format!("task-stage-{}", task.token.id.0),
                    format_stage(label, *step, *total),
                    frac,
                    theme,
                ));
            if task.phase != Phase::WaitingForConfirmation && !status.is_empty() {
                block = block.child(
                    text(status.as_str())
                        .font(theme.micro)
                        .color(theme.muted)
                        .truncate(),
                );
            }
            Some(block)
        }
        CoreProgress::Import {
            file,
            files_done,
            files_total,
            bytes_done,
            bytes_total,
        } if task.phase == Phase::Running => {
            let frac = import_percent(*bytes_done, *bytes_total).map(|p| f32::from(p) / 100.0);
            Some(compact_progress_row(
                format!("task-import-progress-{}", task.token.id.0),
                format_import_file(*files_done, *files_total, file),
                frac,
                theme,
            ))
        }
        CoreProgress::Indeterminate if task.phase == Phase::Running => Some(compact_progress_row(
            format!("task-progress-{}", task.token.id.0),
            tr("tasks.running"),
            None,
            theme,
        )),
        _ => None,
    }
}

fn task_details_view(
    task: &TaskEntry,
    expanded: bool,
    failed: bool,
    theme: WorkbenchTheme,
) -> Option<El> {
    let trimmed_msg = task.message.trim();
    let redundant_ok = task.phase == Phase::Finished(Completion::Succeeded)
        && (trimmed_msg.is_empty() || trimmed_msg == tr("tasks.succeeded"));
    let show_message = !trimmed_msg.is_empty() && !redundant_ok;
    if !show_message && task.warnings.is_empty() {
        return None;
    }
    let mut box_el = col().w_full().min_w(0.0).gap(3.0);
    if failed {
        box_el = box_el
            .px(6.0)
            .py(4.0)
            .radius(5.0)
            .fill(theme.error.alpha(if theme.dark { 0.14 } else { 0.08 }))
            .clip_rounded(5.0);
    }
    if show_message {
        let mut msg = text(trimmed_msg)
            .key(format!("task-message-{}", task.token.id.0))
            .font(theme.micro)
            .color(if failed { theme.ink } else { theme.muted })
            .wrap_in_box();
        if !expanded {
            msg = msg.max_lines(1);
        }
        box_el = box_el.child(msg);
    }
    if !task.warnings.is_empty() {
        let count_label = tr_fmt!("tasks.warnings", count => task.warnings.len());
        box_el = box_el.child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(4.0)
                .child(icon(&glyphs::WARNING, 11.5).color(theme.warning))
                .child(
                    text(count_label)
                        .font(theme.micro)
                        .color(theme.muted)
                        .truncate()
                        .min_w(0.0)
                        .shrink(),
                ),
        );
    }
    if expanded && !task.warnings.is_empty() {
        let mut warn_list = col().w_full().min_w(0.0).gap(2.0);
        for (idx, warning) in task.warnings.iter().enumerate() {
            warn_list = warn_list.child(
                text(warning.as_str())
                    .key(format!("task-warning-{}-{idx}", task.token.id.0))
                    .font(theme.micro)
                    .color(theme.muted)
                    .wrap_in_box(),
            );
        }
        box_el = box_el.child(warn_list);
    }
    Some(box_el)
}
