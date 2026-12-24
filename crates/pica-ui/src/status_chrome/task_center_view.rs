//! Task Center Tab page, single-row quick filter strip, and live bottom-right progress cards.

use pica_workbench::tasks::{Completion, Phase};
use rune::{Color, Edge, El, LiveRegion, ScrollSpec, Spring, Transition, Tx, col, icon, row, text};
use rune_kit::{ScrollBar as _, glyphs};

use super::status_bar::StatusAction;
use super::task_center::{
    TaskCenterHost, TaskEntry, TaskFilter, aggregate_progress_fraction, task_activity_summary,
    task_progress_fraction,
};
use super::task_center_rows::{
    progress_bar_track, progress_meta_row, task_actor_badge, task_row_view,
};
use super::{LIVE_TASKS_AGGREGATE_PILL_KEY, TASK_PAGE_KEY};
use crate::i18n::{tr, tr_fmt};
use crate::theme::{TNUM, WorkbenchTheme, frosted_surface};
use crate::ui_kit::{Tone, action_chip_tx, button_base};
use crate::workbench_editorial::{
    editorial_empty_state, editorial_page_header, editorial_section_rule,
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

/// Single compact aggregate capsule shown in the bottom-right corner whenever
/// more than one long-running task is active concurrently (`active.len() > 1`),
/// replacing stacked `316px` floating cards. Clicking opens/focuses the Task Center tab.
pub(super) fn live_tasks_aggregate_pill_view<S: 'static>(
    active_tasks: &[&TaskEntry],
    theme: WorkbenchTheme,
    on_action: impl Fn(&mut S, StatusAction, &mut Tx) + Clone + 'static,
) -> El {
    let kit = theme.kit();
    let count = active_tasks.len();
    let frac = aggregate_progress_fraction(active_tasks);
    let label = match frac {
        Some(f) => {
            let pct = (f.clamp(0.0, 1.0) * 100.0).round() as u32;
            tr_fmt!("tasks.aggregate_active_pct", count => count, percent => pct)
        }
        None => tr_fmt!("tasks.aggregate_active", count => count),
    };
    let spinner = rune_kit::Spinner::new()
        .size(12.0)
        .color(theme.accent)
        .build(&kit);
    let mut inner = col().w_full().min_w(0.0).gap(5.0).child(
        row()
            .w_full()
            .min_w(0.0)
            .items_center()
            .justify_between()
            .gap(8.0)
            .child(
                row()
                    .min_w(0.0)
                    .grow(1.0)
                    .items_center()
                    .gap(7.0)
                    .child(spinner)
                    .child(
                        text(label.clone())
                            .font(theme.label_sm.features(TNUM))
                            .color(theme.ink)
                            .truncate()
                            .a11y_hidden(),
                    ),
            )
            .child(
                icon(&glyphs::CHEVRON_RIGHT, 12.0)
                    .color(theme.muted)
                    .shrink_by(0.0)
                    .a11y_hidden(),
            ),
    );
    if let Some(f) = frac {
        inner = inner.child(progress_bar_track(f, theme.accent, theme));
    }

    let pill = button_base(LIVE_TASKS_AGGREGATE_PILL_KEY, label, theme)
        .help(tr("tasks.title"))
        .w(248.0)
        .max_w(268.0)
        .min_w(0.0)
        .px(12.0)
        .py(8.0)
        .radius(10.0)
        .on_press(move |s: &mut S, tx: &mut Tx| {
            on_action(s, StatusAction::ToggleTaskCenter, tx);
        })
        .child(inner);

    frosted_surface(pill, theme, 10.0)
        .transition(Transition::move_edge(Edge::Bottom).combined(Transition::opacity()))
        .motion(Spring::new(0.26, 0.0))
}

/// Full pane shared by task shortcuts, progress cards, and dock navigation.
///
/// Retains the standalone Tab page morphology: closing is owned exclusively by
/// the Tab strip `×` and `Escape` (zero redundant in-page close button).
pub(crate) fn task_center_view<S: 'static>(
    tasks: &TaskCenterHost,
    theme: WorkbenchTheme,
    on_action: impl Fn(&mut S, StatusAction, &mut Tx) + Clone + 'static,
) -> El {
    let esc_cb = on_action.clone();
    let (active, history) = (tasks.active(), tasks.history());
    let total_count = active.len() + history.len();
    let current_filter = tasks.filter();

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

    let filter_bar =
        task_filter_bar_view(active, history, current_filter, theme, on_action.clone());

    let mut list = col()
        .key("task-center-entries")
        .w_full()
        .max_w(860.0)
        .min_w(0.0)
        .grow(1.0)
        .min_h(0.0)
        .px(24.0)
        .py(18.0)
        .gap(22.0)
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
        let filtered: Vec<&TaskEntry> = history
            .iter()
            .chain(active)
            .filter(|task| current_filter.matches(task))
            .collect();
        if filtered.is_empty() {
            let reset_cb = on_action.clone();
            list = list.child(
                col()
                    .key("task-center-filter-empty")
                    .w_full()
                    .py(36.0)
                    .gap(10.0)
                    .items_center()
                    .child(
                        text(tr("tasks.filter_empty"))
                            .font(theme.ui)
                            .color(theme.muted),
                    )
                    .child(
                        action_chip_tx(
                            "task-filter-reset",
                            tr("tasks.filter_reset"),
                            Tone::Neutral,
                            false,
                            false,
                            theme,
                            move |s: &mut S, tx| {
                                reset_cb(s, StatusAction::SetTaskFilter(TaskFilter::All), tx)
                            },
                        )
                        .h(26.0)
                        .px(10.0),
                    ),
            );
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
                let entries: Vec<&TaskEntry> = filtered
                    .iter()
                    .copied()
                    .filter(|task| {
                        let section = match task.phase {
                            Phase::Finished(Completion::Failed) => 0,
                            Phase::WaitingForConfirmation => 0,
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
                    let mut group_rows = col().w_full().min_w(0.0).children(rows);
                    if group == 0 {
                        group_rows = group_rows.px(6.0).py(4.0).radius(8.0).fill(theme.sunken);
                    }
                    list = list.child(
                        col()
                            .key(key)
                            .w_full()
                            .min_w(0.0)
                            .gap(6.0)
                            .child(editorial_section_rule(
                                tr(label),
                                Some(count),
                                accent,
                                theme,
                            ))
                            .child(group_rows),
                    );
                }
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
        .child(filter_bar)
        .child(list.scroll_bar(&theme.kit()))
}

fn task_filter_bar_view<S: 'static>(
    active: &[TaskEntry],
    history: &std::collections::VecDeque<TaskEntry>,
    current: TaskFilter,
    theme: WorkbenchTheme,
    on_action: impl Fn(&mut S, StatusAction, &mut Tx) + Clone + 'static,
) -> El {
    let mut tabs = row()
        .key("task-center-filters")
        .role("tablist")
        .label(tr("tasks.title"))
        .w_full()
        .max_w(860.0)
        .min_w(0.0)
        .flex_wrap()
        .px(24.0)
        .pt(8.0)
        .pb(4.0)
        .gap(6.0)
        .items_center();

    for filter in TaskFilter::ALL {
        let count = history
            .iter()
            .chain(active)
            .filter(|t| filter.matches(t))
            .count();
        let selected = current == filter;
        let label = tr(filter.label_key());
        let accessible = if count > 0 && filter != TaskFilter::All {
            format!("{label} ({count})")
        } else {
            label.clone()
        };
        let cb = on_action.clone();
        let mut pill = row()
            .key(filter.key())
            .role("tab")
            .label(accessible)
            .a11y_selected(selected)
            .focusable(true)
            .preserve_focus_on_press(true)
            .cursor(rune::Cursor::Pointer)
            .h(26.0)
            .px(10.0)
            .gap(5.0)
            .items_center()
            .radius(999.0)
            .fill(if selected {
                theme.active_tab
            } else {
                Color::TRANSPARENT
            })
            .hover(theme.hover)
            .focus_ring(1.5, 1.0, crate::theme::focus_color(theme))
            .on_press(move |s: &mut S, tx: &mut Tx| {
                cb(s, StatusAction::SetTaskFilter(filter), tx);
            })
            .child(
                text(label)
                    .font(if selected {
                        theme.caption_strong
                    } else {
                        theme.caption
                    })
                    .color(if selected { theme.ink } else { theme.muted })
                    .a11y_hidden(),
            );
        if count > 0 && filter != TaskFilter::All {
            let count_color = if filter == TaskFilter::Attention {
                theme.warning
            } else if selected {
                theme.accent
            } else {
                theme.muted
            };
            pill = pill.child(
                text(count.to_string())
                    .font(theme.mono_xs.features(TNUM))
                    .color(count_color)
                    .a11y_hidden(),
            );
        }
        tabs = tabs.child(pill);
    }
    tabs
}
