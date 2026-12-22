use std::borrow::Cow;
use std::rc::Rc;

use rune::{El, GrowthSpec, ScrollSpec, Tx, col, el, row, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Kit, Loader, ScrollBar as _,
    SegmentedControl,
};

use crate::i18n::{tr, tr_fmt};
use crate::theme::WorkbenchTheme;

use super::state::ProblemsState;
use super::types::{DisplayRowKind, ProblemFilter, ProblemsCommand, WorkspaceFixNotice};
use super::view_rows::render_display_row;
use super::{PROBLEMS_LIST_KEY, PROBLEMS_PAGE_KEY, PROBLEMS_SCROLL_KEY};

/// Builds the Rune-native Workspace Problems main-pane page.
pub(crate) fn view<S: 'static>(
    state: &S,
    theme: WorkbenchTheme,
    get: impl Fn(&S) -> &ProblemsState + Clone + 'static,
    on_command: impl Fn(&mut S, ProblemsCommand, &mut Tx) + Clone + 'static,
) -> El {
    let kit = Rc::new(theme.kit());
    let panel = get(state);
    let counts = panel.counts();
    let scanning = panel.is_scanning();
    let visible_count = panel
        .display_rows
        .iter()
        .filter(|r| matches!(r.kind, DisplayRowKind::Diagnostic { .. }))
        .count();
    let count_var = if counts.errors > 0 {
        BadgeVariant::Danger
    } else if counts.total > 0 {
        BadgeVariant::Warning
    } else {
        BadgeVariant::Neutral
    };

    let (scan_cmd, cancel_cmd, fix_all_cmd, filter_cmd) = (
        on_command.clone(),
        on_command.clone(),
        on_command.clone(),
        on_command.clone(),
    );

    let mut scan_btn = Button::new(tr("problems.scan"))
        .variant(if scanning {
            ButtonVariant::Loading
        } else {
            ButtonVariant::Neutral
        })
        .control_size(ControlSize::Small)
        .disabled(scanning)
        .on_press(move |s: &mut S, tx: &mut Tx| scan_cmd(s, ProblemsCommand::ScanWorkspace, tx));
    if scanning {
        scan_btn = scan_btn.leading(Loader::new().size(12.0).color(theme.accent).build(&kit));
    }

    let mut actions_bar = row()
        .key("problems-actions")
        .flex_wrap()
        .items_center()
        .gap(8.0)
        .child(scan_btn.build(&kit).key("workspace-scan"));
    if scanning {
        actions_bar = actions_bar.child(
            Button::new(tr("problems.cancel_scan"))
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    cancel_cmd(s, ProblemsCommand::CancelScan, tx)
                })
                .build(&kit)
                .key("workspace-cancel-scan"),
        );
    }
    actions_bar = actions_bar.child(
        Button::new(tr("problems.fix_safe_all"))
            .variant(ButtonVariant::Submit)
            .control_size(ControlSize::Small)
            .disabled(scanning || counts.fixable_files == 0)
            .on_press(move |s: &mut S, tx: &mut Tx| {
                fix_all_cmd(s, ProblemsCommand::ApplyAllSafeFixes, tx)
            })
            .build(&kit)
            .key("workspace-fix-all"),
    );

    let filter_labels = [
        tr("problems.filter_all"),
        tr("problems.filter_errors"),
        tr("problems.filter_fixable"),
    ];
    let filter_control = SegmentedControl::new(&filter_labels, Some(panel.filter().index()))
        .label(tr("problems.workspace_title"))
        .trailing(
            0,
            Badge::new(counts.total.to_string())
                .variant(BadgeVariant::Subtle)
                .mono()
                .build(&kit),
        )
        .trailing(
            1,
            Badge::new(counts.errors.to_string())
                .variant(if counts.errors > 0 {
                    BadgeVariant::Danger
                } else {
                    BadgeVariant::Subtle
                })
                .mono()
                .build(&kit),
        )
        .trailing(
            2,
            Badge::new(counts.fixable.to_string())
                .variant(if counts.fixable > 0 {
                    BadgeVariant::Accent
                } else {
                    BadgeVariant::Subtle
                })
                .mono()
                .build(&kit),
        )
        .fit()
        .on_pick(move |s: &mut S, idx, tx| {
            filter_cmd(
                s,
                ProblemsCommand::SetFilter(ProblemFilter::from_index(idx)),
                tx,
            )
        })
        .build(&kit)
        .key("problems-filter");

    let header = col()
        .key("problems-header")
        .w_full()
        .px(20.0)
        .py(16.0)
        .gap(10.0)
        .fill(theme.paper)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(
                    row()
                        .min_w(0.0)
                        .items_center()
                        .gap(8.0)
                        .child(
                            text(tr("problems.workspace_title"))
                                .font(theme.heading_md)
                                .color(theme.ink),
                        )
                        .child(
                            Badge::new(visible_count.to_string())
                                .variant(count_var)
                                .mono()
                                .build(&kit)
                                .key("problems-visible-count"),
                        ),
                )
                .child(filter_control),
        )
        .child(
            text(tr("problems.workspace_description"))
                .font(theme.detail)
                .color(theme.muted)
                .wrap_anywhere(),
        )
        .child(actions_bar);

    let mut page = col()
        .key(PROBLEMS_PAGE_KEY)
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .fill(theme.canvas)
        .child(header);

    if let Some(report) = panel.workspace_report() {
        let summary = tr_fmt!("problems.scan_summary", files => report.files.len(), problems => report.problem_count(), skipped => report.skipped.len());
        page = page.child(
            row()
                .key("problems-scan-summary")
                .w_full()
                .px(20.0)
                .py(8.0)
                .items_center()
                .fill(theme.canvas)
                .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule)
                .child(text(summary).font(theme.detail).color(theme.muted)),
        );
    }

    if let Some(notice) = panel.last_fix_notice() {
        page = page.child(render_fix_notice(notice, theme, &kit, on_command.clone()));
    }

    let body = if panel.workspace_report().is_none() {
        render_empty_state(
            "problems-scanning-empty",
            tr("problems.scanning"),
            tr("problems.scanning_description"),
            scanning,
            theme,
            &kit,
        )
    } else if panel.display_rows.is_empty() {
        let none = counts.total == 0;
        render_empty_state(
            "problems-no-rows",
            tr(if none {
                "problems.workspace_none"
            } else {
                "problems.no_filter_results"
            }),
            tr(if none {
                "problems.workspace_none_description"
            } else {
                "problems.no_filter_results_description"
            }),
            false,
            theme,
            &kit,
        )
    } else {
        let row_count = panel.display_rows.len();
        let rows_version = panel.rows_version;
        let sticky_headers: Vec<usize> = panel
            .display_rows
            .iter()
            .enumerate()
            .filter_map(|(i, r)| matches!(r.kind, DisplayRowKind::FileHeader { .. }).then_some(i))
            .collect();
        let (key_get, build_get, build_kit, build_cmd) =
            (get.clone(), get, Rc::clone(&kit), on_command);
        let list = col()
            .key(PROBLEMS_LIST_KEY)
            .role("list")
            .w_full()
            .growth(GrowthSpec::default())
            .virtual_rows(
                row_count,
                44.0,
                move |s: &S, idx| {
                    key_get(s)
                        .display_rows
                        .get(idx)
                        .map_or(Cow::Borrowed(""), |r| Cow::Borrowed(r.key.as_str()))
                },
                move |s: &S, idx| {
                    let st = build_get(s);
                    st.display_rows.get(idx).map_or_else(el, |r| {
                        render_display_row(
                            r,
                            st.is_scanning(),
                            theme,
                            &build_kit,
                            build_cmd.clone(),
                        )
                    })
                },
            )
            .virtual_rows_version(rows_version)
            .virtual_sticky_headers(sticky_headers);

        col()
            .key(PROBLEMS_SCROLL_KEY)
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .child(list)
            .scroll_bar(&kit)
    };

    page.child(body)
}

fn render_fix_notice<S: 'static>(
    notice: &WorkspaceFixNotice,
    theme: WorkbenchTheme,
    kit: &Kit,
    on_command: impl Fn(&mut S, ProblemsCommand, &mut Tx) + Clone + 'static,
) -> El {
    let failed = notice.failed > 0;
    let tone = if failed { theme.error } else { theme.saved };
    let bg = if failed {
        theme.callout_colors(crate::theme::CalloutFamily::Danger).1
    } else {
        theme.sunken
    };
    let mut box_el = col()
        .key("problems-fix-notice")
        .w_full()
        .px(20.0)
        .py(10.0)
        .gap(4.0)
        .fill(bg)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule)
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(text(notice.summary_text()).font(theme.ui).color(tone))
                .child(
                    Button::new(tr("components.close"))
                        .variant(ButtonVariant::GhostMuted)
                        .control_size(ControlSize::Small)
                        .on_press(move |s: &mut S, tx: &mut Tx| {
                            on_command(s, ProblemsCommand::DismissFixNotice, tx)
                        })
                        .build(kit)
                        .key("problems-dismiss-fix-notice"),
                ),
        );
    for (idx, (path, error)) in notice.failures.iter().enumerate() {
        box_el = box_el.child(
            text(format!("{}: {error}", path.as_str()))
                .key(format!("problems-fix-failure-{idx}"))
                .font(theme.detail)
                .color(theme.error)
                .wrap_anywhere(),
        );
    }
    box_el
}

fn render_empty_state(
    key: &'static str,
    title: String,
    description: String,
    loading: bool,
    theme: WorkbenchTheme,
    kit: &Kit,
) -> El {
    let mut box_el = col()
        .key(key)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .center()
        .px(24.0)
        .gap(8.0);
    if loading {
        box_el = box_el.child(Loader::new().size(20.0).color(theme.accent).build(kit));
    }
    box_el
        .child(text(title).font(theme.heading_md).color(theme.ink))
        .child(
            text(description)
                .font(theme.detail)
                .color(theme.muted)
                .wrap_anywhere(),
        )
}
