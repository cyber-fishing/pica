//! Rune-native presentation for the `#425` Artifact history, virtualized diff,
//! safe restore, and re-review panel (`artifact_panel`).

use std::rc::Rc;

use pica_workbench::review_engine::ArtifactSummary;
use rune::{El, ScrollSpec, Tx, col, row, spacer, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, Loader, ScrollBar as _, SegmentedControl};

use super::{
    ARTIFACT_DIFF_KEY, ARTIFACT_LIST_KEY, ARTIFACT_PAGE_KEY, ArtifactCommand,
    ArtifactDiffCompareTarget, ArtifactPanelState,
};
use crate::diff_ui::{diff_mode_toggle, diff_stat_badges, virtual_diff_view};
use crate::i18n::{SIMPLIFIED_CHINESE, current_locale, tr, tr_fmt};
use crate::theme::{TNUM, WorkbenchTheme};
use crate::ui_kit::button_base;
use crate::workbench_editorial::{
    editorial_empty_state, editorial_page_header, editorial_status_dot,
};

fn drift_status(summary: &ArtifactSummary, theme: WorkbenchTheme) -> El {
    let (label, color) = if !summary.live_file_exists {
        (tr("artifacts.drift_missing"), theme.error)
    } else if summary.live_differs_from_latest {
        (tr("artifacts.drift_modified"), theme.warning)
    } else {
        (tr("artifacts.drift_synced"), theme.saved)
    };
    row()
        .items_center()
        .gap(5.0)
        .child(editorial_status_dot(color))
        .child(
            text(label)
                .font(theme.caption)
                .color(theme.muted)
                .truncate()
                .min_w(0.0)
                .shrink(),
        )
}

fn small_btn<S: 'static>(
    label: impl Into<String>,
    variant: ButtonVariant,
    key: impl Into<String>,
    kit: &Kit,
    on_press: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    Button::new(label)
        .variant(variant)
        .control_size(ControlSize::Small)
        .on_press(on_press)
        .build(kit)
        .key(key.into())
}

fn wrap_row(gap: f32) -> El {
    row()
        .w_full()
        .min_w(0.0)
        .flex_wrap()
        .items_center()
        .gap(gap)
}

fn bar_box(key: &'static str, borders: [f32; 4], theme: WorkbenchTheme) -> El {
    col()
        .key(key)
        .w_full()
        .min_w(0.0)
        .px(16.0)
        .py(10.0)
        .gap(6.0)
        .fill(theme.paper)
        .border_sides(borders, theme.rule)
}

fn wrap_label() -> &'static str {
    if current_locale() == SIMPLIFIED_CHINESE {
        "自动换行"
    } else {
        "Wrap"
    }
}

/// Builds the Rune-native `#425` Artifact History, Diff & Restore surface.
pub(crate) fn view<S: 'static>(
    state: &S,
    theme: WorkbenchTheme,
    get: impl Fn(&S) -> &ArtifactPanelState + Clone + 'static,
    on_command: impl Fn(&mut S, ArtifactCommand, &mut Tx) + Clone + 'static,
) -> El {
    let kit = Rc::new(theme.kit());
    let panel = get(state);
    let refresh_cmd = on_command.clone();
    let refresh_btn = small_btn(
        tr("artifacts.refresh"),
        ButtonVariant::Ghost,
        "artifact-refresh",
        &kit,
        move |s: &mut S, tx| refresh_cmd(s, ArtifactCommand::Refresh, tx),
    );
    let header = editorial_page_header(
        "artifact-header",
        tr("artifacts.eyebrow"),
        tr("artifacts.title"),
        (!panel.summaries.is_empty()).then(|| {
            (
                panel.summaries.len().to_string(),
                Some("artifact-count-badge"),
                theme.accent,
            )
        }),
        (!panel.summaries.is_empty()).then(|| tr("artifacts.subtitle")),
        refresh_btn,
        panel.summaries.is_empty().then_some(860.0),
        theme,
    );

    let mut page = col()
        .key(ARTIFACT_PAGE_KEY)
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .fill(if panel.summaries.is_empty() {
            theme.paper
        } else {
            theme.canvas
        })
        .child(header);
    if let Some(error) = panel.error.as_deref() {
        let (_, err_bg) = theme.callout_colors(crate::theme::CalloutFamily::Danger);
        page = page.child(
            row()
                .key("artifact-error")
                .w_full()
                .min_w(0.0)
                .px(16.0)
                .py(8.0)
                .fill(err_bg)
                .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule)
                .child(
                    text(error.to_owned())
                        .font(theme.detail)
                        .color(theme.error)
                        .wrap_anywhere(),
                ),
        );
    }
    if panel.is_loading() && panel.summaries.is_empty() {
        return page.child(
            row()
                .key("artifact-loading")
                .w_full()
                .grow(1.0)
                .center()
                .gap(8.0)
                .child(Loader::new().size(14.0).color(theme.accent).build(&kit))
                .child(
                    text(tr("artifacts.loading"))
                        .font(theme.ui)
                        .color(theme.muted),
                ),
        );
    }
    if panel.summaries.is_empty() {
        return page.child(
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .items_center()
                .px(24.0)
                .child(
                    col()
                        .w_full()
                        .max_w(860.0)
                        .min_w(0.0)
                        .child(editorial_empty_state(
                            "artifact-empty",
                            tr("artifacts.title"),
                            tr("artifacts.empty"),
                            theme,
                        )),
                ),
        );
    }
    let list_col = render_artifact_list(panel, theme, &kit, on_command.clone());
    let detail_col = render_artifact_detail(panel, theme, &kit, get, on_command);
    page.child(
        row()
            .key("artifact-body")
            .w_full()
            .grow(1.0)
            .min_w(0.0)
            .min_h(0.0)
            .child(list_col)
            .child(detail_col),
    )
}

fn render_artifact_list<S: 'static>(
    panel: &ArtifactPanelState,
    theme: WorkbenchTheme,
    kit: &Kit,
    on_command: impl Fn(&mut S, ArtifactCommand, &mut Tx) + Clone + 'static,
) -> El {
    let mut list = col()
        .key(ARTIFACT_LIST_KEY)
        .w(240.0)
        .shrink_by(0.0)
        .h_full()
        .min_h(0.0)
        .pl(10.0)
        .pr(12.0)
        .py(10.0)
        .gap(8.0)
        .fill(theme.canvas)
        .border_sides([0.0, 1.0, 0.0, 0.0], theme.rule)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });
    for summary in &panel.summaries {
        let active = panel.selected_id.as_deref() == Some(summary.id.as_str());
        let id_select = summary.id.clone();
        let cmd = on_command.clone();
        let ver_text = text(format!("v{}", summary.latest_version))
            .font(theme.mono_xs.features(TNUM))
            .color(if active { theme.accent } else { theme.muted })
            .shrink_by(0.0);
        let top = row()
            .w_full()
            .min_w(0.0)
            .items_center()
            .justify_between()
            .gap(6.0)
            .child(
                text(summary.title.clone())
                    .font(theme.ui_strong)
                    .color(theme.ink)
                    .truncate()
                    .min_w(0.0)
                    .shrink(),
            )
            .child(ver_text);
        let body = col()
            .w_full()
            .min_w(0.0)
            .gap(4.0)
            .child(top)
            .child(
                text(summary.path.clone())
                    .font(theme.detail)
                    .color(theme.muted)
                    .wrap_anywhere(),
            )
            .child(drift_status(summary, theme));
        let fill = if active {
            theme.active_tab
        } else {
            rune::Color::TRANSPARENT
        };
        let hover = if active {
            theme.active_tab
        } else {
            theme.hover
        };
        let mut row_btn = button_base(
            format!("artifact-item-{}", summary.id),
            summary.title.clone(),
            theme,
        )
        .w_full()
        .px(10.0)
        .py(9.0)
        .fill(fill)
        .hover_fill(hover)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.55))
        .on_press(move |s: &mut S, tx: &mut Tx| {
            cmd(s, ArtifactCommand::SelectArtifact(id_select.clone()), tx)
        })
        .child(body.a11y_hidden());
        if active {
            row_btn = row_btn.border_sides([0.0, 0.0, 0.0, 2.0], theme.accent);
        }
        list = list.child(row_btn);
    }
    list.scroll_bar(kit)
}

fn render_artifact_detail<S: 'static>(
    panel: &ArtifactPanelState,
    theme: WorkbenchTheme,
    kit: &Rc<Kit>,
    get: impl Fn(&S) -> &ArtifactPanelState + Clone + 'static,
    on_command: impl Fn(&mut S, ArtifactCommand, &mut Tx) + Clone + 'static,
) -> El {
    let Some(history) = &panel.history else {
        return col().grow(1.0).min_w(0.0).min_h(0.0);
    };
    let selected_ver = panel.selected_version.unwrap_or(history.record.version);
    let (cmp_cmd, mode_cmd, wrap_cmd, open_cmd, rereview_cmd, restore_cmd) = (
        on_command.clone(),
        on_command.clone(),
        on_command.clone(),
        on_command.clone(),
        on_command.clone(),
        on_command.clone(),
    );
    let cmp_labels = [
        tr("artifacts.compare_previous"),
        tr("artifacts.compare_live"),
    ];
    let cmp_idx = usize::from(panel.compare_target == ArtifactDiffCompareTarget::LiveFile);

    let mut rev_chips = wrap_row(6.0).key("artifact-revision-strip").child(
        text(tr("artifacts.revisions"))
            .font(theme.caption)
            .color(theme.muted),
    );
    for rev in &history.revisions_newest_first {
        let ver = rev.version;
        let pick_cmd = on_command.clone();
        let meta =
            tr_fmt!("artifacts.version_meta", version => ver, author => rev.template.clone());
        let var = if ver == selected_ver {
            ButtonVariant::Contrast
        } else {
            ButtonVariant::Outline
        };
        rev_chips = rev_chips.child(small_btn(
            meta,
            var,
            format!("artifact-rev-v{ver}"),
            kit,
            move |s: &mut S, tx| pick_cmd(s, ArtifactCommand::SelectRevision(ver), tx),
        ));
    }

    let (adds, dels) = panel
        .diff
        .files()
        .first()
        .map_or((0, 0), |f| (f.additions(), f.deletions()));
    let mut toolbar = wrap_row(8.0).child(
        text(history.record.path.clone())
            .font(theme.ui_strong)
            .color(theme.ink)
            .truncate()
            .min_w(0.0)
            .shrink(),
    );
    for stat in diff_stat_badges(adds, dels, theme) {
        toolbar = toolbar.child(stat);
    }
    let cmp_seg = SegmentedControl::new(&cmp_labels, Some(cmp_idx))
        .fit()
        .on_pick(move |s: &mut S, idx, tx| {
            let t = if idx == 1 {
                ArtifactDiffCompareTarget::LiveFile
            } else {
                ArtifactDiffCompareTarget::PreviousRevision
            };
            cmp_cmd(s, ArtifactCommand::SetCompareTarget(t), tx);
        })
        .build(kit)
        .key("artifact-compare-target");
    let mode_seg = diff_mode_toggle(
        "artifact-diff-mode",
        panel.diff.mode(),
        kit,
        move |s: &mut S, mode, tx| mode_cmd(s, ArtifactCommand::SetDiffMode(mode), tx),
    );
    let wrap_var = if panel.diff.wrap() {
        ButtonVariant::Neutral
    } else {
        ButtonVariant::Ghost
    };
    let wrap_btn = small_btn(
        wrap_label(),
        wrap_var,
        "artifact-diff-wrap",
        kit,
        move |s: &mut S, tx| wrap_cmd(s, ArtifactCommand::ToggleDiffWrap, tx),
    );
    toolbar = toolbar
        .child(spacer())
        .child(cmp_seg)
        .child(mode_seg)
        .child(wrap_btn);

    let detail_header = bar_box("artifact-detail-header", [0.0, 0.0, 1.0, 0.0], theme)
        .child(toolbar)
        .child(rev_chips);
    let diff_area = if panel.diff.files().is_empty() {
        col()
            .key("artifact-diff-empty")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .center()
            .px(20.0)
            .child(
                text(tr("artifacts.no_diff"))
                    .font(theme.ui)
                    .color(theme.muted)
                    .wrap_anywhere(),
            )
    } else {
        virtual_diff_view(
            ARTIFACT_DIFF_KEY,
            "artifact-diff-rows",
            &panel.diff,
            theme,
            kit,
            move |s: &S| &get(s).diff,
            None,
        )
    };

    let open_btn = small_btn(
        tr("artifacts.open_file"),
        ButtonVariant::Ghost,
        "artifact-open-file",
        kit,
        move |s: &mut S, tx| open_cmd(s, ArtifactCommand::OpenTargetFile, tx),
    );
    let rereview_btn = small_btn(
        tr("artifacts.assign_rereview"),
        ButtonVariant::Outline,
        "artifact-assign-rereview",
        kit,
        move |s: &mut S, tx| rereview_cmd(s, ArtifactCommand::AssignRereview, tx),
    );
    let restore_btn = small_btn(
        tr_fmt!("artifacts.restore", version => selected_ver),
        ButtonVariant::Contrast,
        "artifact-restore-revision",
        kit,
        move |s: &mut S, tx| restore_cmd(s, ArtifactCommand::RestoreSelected, tx),
    );
    let footer = bar_box("artifact-detail-footer", [1.0, 0.0, 0.0, 0.0], theme).child(
        wrap_row(8.0)
            .child(open_btn)
            .child(spacer())
            .child(rereview_btn)
            .child(restore_btn),
    );
    col()
        .key("artifact-detail")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .h_full()
        .child(detail_header)
        .child(diff_area)
        .child(footer)
}
