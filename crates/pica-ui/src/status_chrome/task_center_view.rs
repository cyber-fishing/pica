//! Task Center page, task rows, and live bottom-right progress cards.

use pica_workbench::tasks::{Completion, Phase, Progress as CoreProgress, TaskActor};
use rune::{
    Color, Edge, El, Icon, LiveRegion, ScrollSpec, Spring, Transition, Tx, col, el, icon, row, text,
};
use rune_kit::{ScrollBar as _, glyphs};

use super::status_bar::StatusAction;
use super::task_center::{
    TaskCenterHost, TaskEntry, format_count, format_import_file, format_stage, import_percent,
    task_activity_summary, task_actor_label, task_kind_icon, task_phase_style,
    task_progress_fraction,
};
use super::{TASK_PAGE_KEY, TaskActionPayload, small_icon_button};
use crate::i18n::{tr, tr_fmt};
use crate::text_bounds::BoundedElExt;
use crate::theme::{TNUM, WorkbenchTheme, frosted_surface};
use crate::ui_kit::{Tone, action_chip_tx, button_base, status_badge};
use crate::workbench_editorial::{
    editorial_empty_state, editorial_page_header, editorial_section_rule, editorial_status_dot,
};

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
    let bar_track = frac.map(|f| progress_bar_track(f, bar_fill, theme));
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
        .children(bar_track)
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

/// Full pane shared by task shortcuts, progress cards, and dock navigation.
pub(crate) fn task_center_view<S: 'static>(
    tasks: &TaskCenterHost,
    theme: WorkbenchTheme,
    on_action: impl Fn(&mut S, StatusAction, &mut Tx) + Clone + 'static,
) -> El {
    let kit = theme.kit();
    let close_cb = on_action.clone();
    let esc_cb = on_action.clone();
    let (active, history) = (tasks.active(), tasks.history());
    let total_count = active.len() + history.len();

    let mut header_actions = row().items_center().gap(6.0);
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
            .h(24.0)
            .px(8.0),
        );
    }
    header_actions = header_actions.child(
        small_icon_button(&glyphs::CLOSE, tr("tasks.close"))
            .on_press(move |s: &mut S, tx: &mut Tx| close_cb(s, StatusAction::CloseTaskCenter, tx))
            .build(&kit)
            .key("task-center-close"),
    );

    let counter = if !active.is_empty() {
        Some((
            tr_fmt!("tasks.active_counter", count => active.len()),
            None,
            theme.accent,
        ))
    } else if total_count > 0 {
        Some((
            tr_fmt!("tasks.total_counter", count => total_count),
            None,
            theme.muted,
        ))
    } else {
        None
    };

    let header = editorial_page_header(
        "task-center-header",
        tr("tasks.eyebrow"),
        tr("tasks.title"),
        counter,
        Some(tr("tasks.subtitle")),
        header_actions,
        Some(860.0),
        theme,
    );

    let mut list = col()
        .key("task-center-entries")
        .w_full()
        .max_w(860.0)
        .min_w(0.0)
        .grow(1.0)
        .min_h(0.0)
        .px(24.0)
        .py(20.0)
        .gap(24.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });

    if active.is_empty() && history.is_empty() {
        list = list.child(editorial_empty_state(
            "task-center-empty",
            tr("tasks.empty"),
            tr("tasks.empty_hint"),
            theme,
        ));
    } else {
        for (key, label, group, accent) in [
            (
                "task-center-attention",
                "tasks.attention",
                0,
                Some(theme.warning),
            ),
            ("task-center-active", "tasks.active", 1, Some(theme.accent)),
            ("task-center-recent", "tasks.recent", 2, None),
        ] {
            let entries: Vec<&TaskEntry> = history
                .iter()
                .chain(active)
                .filter(|task| {
                    let section = match task.phase {
                        Phase::Finished(Completion::Failed) => 0,
                        Phase::Finished(_) if !task.warnings.is_empty() => 0,
                        Phase::Finished(_) => 2,
                        _ => 1,
                    };
                    section == group
                })
                .collect();
            if !entries.is_empty() {
                let count = entries.len();
                let rows = entries.into_iter().enumerate().map(|(i, t)| {
                    task_row_view(
                        t,
                        tasks,
                        tasks.actions_for(t.token.id),
                        i != 0,
                        theme,
                        on_action.clone(),
                    )
                });
                list = list.child(
                    col()
                        .key(key)
                        .w_full()
                        .min_w(0.0)
                        .gap(4.0)
                        .child(editorial_section_rule(
                            tr(label),
                            Some(count),
                            accent,
                            theme,
                        ))
                        .child(col().w_full().min_w(0.0).children(rows)),
                );
            }
        }
    }

    col()
        .key(TASK_PAGE_KEY)
        .role("tabpanel")
        .label(tr("tasks.title"))
        .w_full()
        .h_full()
        .min_w(0.)
        .min_h(0.)
        .fill(theme.paper)
        .items_center()
        .on_escape(move |s: &mut S, tx| esc_cb(s, StatusAction::CloseTaskCenter, tx))
        .child(header)
        .child(list.scroll_bar(&theme.kit()))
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
        .h(26.0)
        .px(8.0)
        .gap(4.0)
        .items_center()
        .radius(4.0)
        .fill(bg)
        .hover(hover)
        .on_press(on_press);
    if let Some(g) = glyph {
        btn = btn.child(icon(g, 10.5).color(tone).shrink_by(0.0).a11y_hidden());
    }
    btn.child(
        text(label)
            .font(theme.caption_strong)
            .color(tone)
            .a11y_hidden(),
    )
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
    let can_copy = !task.message.trim().is_empty() || !task.warnings.is_empty();
    let (phase_key, tone) = task_phase_style(task.phase, theme);

    let mut right_meta = row().items_center().gap(8.0).shrink_by(0.0);
    if is_unread {
        right_meta = right_meta.child(editorial_status_dot(if failed {
            theme.error
        } else {
            theme.accent
        }));
    }
    right_meta = right_meta.child(
        text(tr(phase_key))
            .key(format!("task-phase-{}", id.0))
            .font(theme.caption.features(TNUM))
            .color(if failed { theme.error } else { tone }),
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

    let title = text(task.title.as_str())
        .help(task_actor_label(&task.actor))
        .key(format!("task-title-{}", id.0))
        .font(theme.ui_strong)
        .color(theme.ink)
        .grow(1.0)
        .min_w(0.0);
    let cb = on_action.clone();
    let disclosure = button_base(
        format!("task-details-toggle-{}", id.0),
        format!(
            "{} · {}",
            task.title,
            tr(if expanded {
                "tasks.hide_details"
            } else {
                "tasks.show_details"
            })
        ),
        theme,
    )
    .expanded(expanded)
    .grow(1.)
    .min_w(0.)
    .min_h(26.)
    .items_center()
    .gap(6.)
    .radius(5.)
    .hover(theme.hover)
    .on_press(move |s: &mut S, tx: &mut Tx| cb(s, StatusAction::ToggleTaskDetails(id), tx))
    .child(
        icon(
            if expanded {
                &glyphs::CHEVRON_DOWN
            } else {
                &glyphs::CHEVRON_RIGHT
            },
            13.,
        )
        .color(theme.muted),
    )
    .child(if expanded {
        title.wrap_in_box()
    } else {
        title.truncate()
    });
    let headline = row()
        .w_full()
        .min_w(0.)
        .items_center()
        .gap(8.)
        .child(disclosure)
        .child(right_meta);

    let mut body = col()
        .grow(1.0)
        .min_w(0.0)
        .shrink()
        .gap(1.0)
        .child(headline)
        .children(expanded.then(|| {
            row().w_full().child(task_actor_badge(
                &task.actor,
                theme,
                Some(format!("task-actor-{}", id.0)),
            ))
        }))
        .children(task_progress_view(task, theme))
        .children(task_details_view(task, expanded, failed, theme));

    if !actions.is_empty() || (expanded && can_copy) {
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
        if can_copy && expanded {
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
        .gap(10.0)
        .px(6.0)
        .py(if expanded { 12.0 } else { 6.0 });
    if divider {
        item = item.border_sides([1.0, 0.0, 0.0, 0.0], theme.rule.alpha(0.35));
    }
    item.child(el().size(18.0, 24.0).center().shrink_by(0.0).child(
        icon(task_kind_icon(task.kind, task.scope), 13.0).color(if failed {
            theme.error
        } else {
            theme.muted
        }),
    ))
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
        let (_, err_bg) = theme.callout_colors(crate::theme::CalloutFamily::Danger);
        box_el = box_el
            .px(8.0)
            .py(5.0)
            .fill(err_bg)
            .border_sides([0.0, 0.0, 0.0, 2.0], theme.error.alpha(0.65));
    }
    if show_message {
        let mut msg = text(trimmed_msg)
            .key(format!("task-message-{}", task.token.id.0))
            .font(theme.ui)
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
