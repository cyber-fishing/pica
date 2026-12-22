use std::rc::Rc;

use pica_workbench::review_engine::{
    AgentAttribution, EffectiveVerdict, RiskLevel, classify_paths,
};
use rune::{Color, El, ScrollSpec, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, ScrollBar as _};

use crate::i18n::{tr, tr_fmt};
use crate::theme::WorkbenchTheme;
use crate::ui_kit::button_base;
use crate::workbench_editorial::{
    editorial_empty_state, editorial_page_header, editorial_status_dot,
};

use super::state::ReviewState;
use super::types::{RenameUpdateSummary, ReviewCommand};
use super::view_detail::render_detail_pane;
use super::view_widgets::{
    render_decisions, render_rereview_queue, risk_badge_el, status_badge, verdict_badge_el,
};
use super::{REVIEW_LIST_KEY, REVIEW_PAGE_KEY};

/// Builds the Rune-native Agent Review Center main-pane page.
pub(crate) fn view<S: 'static>(
    state: &S,
    theme: WorkbenchTheme,
    get: impl Fn(&S) -> &ReviewState + Clone + 'static,
    get_mut: impl Fn(&mut S) -> &mut ReviewState + Clone + 'static,
    on_command: impl Fn(&mut S, ReviewCommand, &mut Tx) + Clone + 'static,
) -> El {
    let kit = Rc::new(theme.kit());
    let panel = get(state);
    let pending = panel.pending_count();
    let title = tr("status.agent_review");

    let mut header_actions = row().items_center().gap(8.0);
    if pending > 0 {
        let on_reject_all = on_command.clone();
        let on_accept_all = on_command.clone();
        header_actions = header_actions
            .child(
                Button::new(tr("review.reject_all"))
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut S, tx: &mut Tx| {
                        on_reject_all(s, ReviewCommand::RejectAll, tx)
                    })
                    .build(&kit)
                    .key("agent-review-reject-all"),
            )
            .child(
                Button::new(tr("review.accept_all"))
                    .variant(ButtonVariant::Submit)
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut S, tx: &mut Tx| {
                        on_accept_all(s, ReviewCommand::AcceptAll, tx)
                    })
                    .build(&kit)
                    .key("agent-review-accept-all"),
            );
    }

    let counter = (pending > 0).then(|| {
        (
            tr_fmt!("review.pending_counter", count => pending),
            Some("agent-review-pending-badge"),
            theme.accent,
        )
    });
    let header = editorial_page_header(
        "agent-review-header",
        tr("review.eyebrow"),
        title,
        counter,
        (!panel.manifests.is_empty()).then(|| tr("review.page_description")),
        header_actions,
        panel.manifests.is_empty().then_some(860.0),
        theme,
    );

    let mut page = col()
        .key(REVIEW_PAGE_KEY)
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .fill(theme.paper)
        .child(header);

    if let Some(error) = panel.error() {
        let (_, err_bg) = theme.callout_colors(crate::theme::CalloutFamily::Danger);
        page = page.child(
            row()
                .key("agent-review-error")
                .w_full()
                .px(20.0)
                .py(10.0)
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

    if let Some(summary) = panel.rename_summary() {
        page = page.child(render_rename_summary(
            summary,
            theme,
            &kit,
            on_command.clone(),
        ));
    }

    if panel.manifests.is_empty() {
        let mut inner = col()
            .w_full()
            .max_w(860.0)
            .min_w(0.0)
            .px(24.0)
            .py(20.0)
            .gap(20.0);
        if !panel.rereview_queue.is_empty() {
            inner = inner.child(render_rereview_queue(
                panel,
                theme,
                &kit,
                on_command.clone(),
            ));
        }
        inner = inner.child(editorial_empty_state(
            "agent-review-empty",
            tr("review.empty"),
            tr("review.empty_hint"),
            theme,
        ));
        if !panel.recent_decisions.is_empty() {
            inner = inner.child(render_decisions(&panel.recent_decisions, theme, &kit));
        }
        let scroll = col()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .items_center()
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .child(inner);
        return page.child(scroll.scroll_bar(&kit));
    }

    let list_col = render_proposal_list(panel, theme, &kit, on_command.clone());
    let detail_col = render_detail_pane(state, panel, theme, &kit, get, get_mut, on_command);
    page.child(
        row()
            .key("agent-review-body")
            .w_full()
            .grow(1.0)
            .min_w(0.0)
            .min_h(0.0)
            .child(list_col)
            .child(detail_col),
    )
}

fn render_rename_summary<S: 'static>(
    summary: &RenameUpdateSummary,
    theme: WorkbenchTheme,
    kit: &Kit,
    on_command: impl Fn(&mut S, ReviewCommand, &mut Tx) + Clone + 'static,
) -> El {
    let warn = summary.has_remaining || !summary.save_failed.is_empty();
    let tone = if warn { theme.warning } else { theme.saved };
    let bg = if warn {
        theme.callout_colors(crate::theme::CalloutFamily::Warning).1
    } else {
        theme.sunken
    };
    let mut card = col()
        .key("agent-rename-summary")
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
                .child(
                    text(format!(
                        "{} → {} ({}/{})",
                        summary.from, summary.to, summary.applied, summary.total
                    ))
                    .font(theme.ui)
                    .color(tone)
                    .truncate()
                    .shrink(),
                )
                .child(
                    Button::new(tr("components.close"))
                        .variant(ButtonVariant::GhostMuted)
                        .control_size(ControlSize::Small)
                        .on_press(move |s: &mut S, tx: &mut Tx| {
                            on_command(s, ReviewCommand::DismissRenameSummary, tx)
                        })
                        .build(kit)
                        .key("agent-rename-summary-close"),
                ),
        );
    for (idx, (path, err)) in summary.failed.iter().enumerate() {
        card = card.child(
            text(format!("{path}: {err}"))
                .key(format!("rename-failed-{idx}"))
                .font(theme.detail)
                .color(theme.error)
                .wrap_anywhere(),
        );
    }
    for (idx, (path, err)) in summary.save_failed.iter().enumerate() {
        card = card.child(
            text(format!("{path}: {err}"))
                .key(format!("rename-save-failed-{idx}"))
                .font(theme.detail)
                .color(theme.warning)
                .wrap_anywhere(),
        );
    }
    if let Some(retry_id) = summary.retry_id {
        card = card.child(
            text(format!("#{}", retry_id.get()))
                .key("rename-retry-id")
                .font(theme.detail)
                .color(theme.muted),
        );
    }
    card
}

fn render_proposal_list<S: 'static>(
    panel: &ReviewState,
    theme: WorkbenchTheme,
    kit: &Kit,
    on_command: impl Fn(&mut S, ReviewCommand, &mut Tx) + Clone + 'static,
) -> El {
    let mut list = col()
        .key(REVIEW_LIST_KEY)
        .w(312.0)
        .h_full()
        .min_h(0.0)
        .px(12.0)
        .py(12.0)
        .gap(2.0)
        .fill(theme.paper)
        .border_sides([0.0, 1.0, 0.0, 0.0], theme.rule.alpha(0.55))
        .scroll(ScrollSpec {
            stick_bottom: false,
        });

    for manifest in &panel.manifests {
        let id = manifest.id;
        let active = panel.selected == Some(id);
        let (status_label, status_var) = status_badge(&manifest.status);
        let status_color = match status_var {
            rune_kit::BadgeVariant::Warning => theme.warning,
            rune_kit::BadgeVariant::Success => theme.saved,
            _ => theme.muted,
        };
        let cmd = on_command.clone();
        let display_client = AgentAttribution::from_client(&manifest.client).display_name;
        let client_kind =
            tr_fmt!("review.client_kind", client => display_client, kind => manifest.kind);
        let counts = tr_fmt!("review.files_edits", files => manifest.file_count, edits => manifest.edit_count);
        let risk = classify_paths(&manifest.paths);
        let verdict = panel.effective_verdict_for_manifest(manifest);
        let mut card_col = col()
            .w_full()
            .min_w(0.0)
            .gap(4.0)
            .child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .items_center()
                    .justify_between()
                    .gap(6.0)
                    .child(
                        text(client_kind)
                            .font(theme.caption)
                            .color(theme.muted)
                            .truncate()
                            .min_w(0.0)
                            .shrink(),
                    )
                    .child(
                        row()
                            .items_center()
                            .gap(5.0)
                            .shrink_by(0.0)
                            .child(editorial_status_dot(status_color))
                            .child(
                                text(status_label)
                                    .font(theme.caption)
                                    .color(status_color)
                                    .single_line(),
                            ),
                    ),
            )
            .child(
                text(manifest.paths.join(", "))
                    .font(theme.ui_strong)
                    .color(theme.ink)
                    .wrap_anywhere(),
            );
        if risk.level != RiskLevel::Normal || !matches!(verdict, EffectiveVerdict::Pending) {
            let mut meta_badges = row()
                .w_full()
                .min_w(0.0)
                .flex_wrap()
                .items_center()
                .gap(6.0);
            if let Some(rb) = risk_badge_el(risk, theme, kit) {
                meta_badges = meta_badges.child(rb);
            }
            if let Some(vb) = verdict_badge_el(&verdict, kit) {
                meta_badges = meta_badges.child(vb);
            }
            card_col = card_col.child(meta_badges);
        }
        card_col = card_col.child(text(counts).font(theme.detail).color(theme.muted));
        list = list.child(
            button_base(
                format!("agent-proposal-{}", id.get()),
                manifest.paths.join(", "),
                theme,
            )
            .w_full()
            .px(10.0)
            .py(10.0)
            .fill(if active {
                theme.active_tab
            } else {
                Color::TRANSPARENT
            })
            .hover_fill(if active {
                theme.active_tab
            } else {
                theme.hover
            })
            .border_sides(
                if active {
                    [0.0, 0.0, 1.0, 2.0]
                } else {
                    [0.0, 0.0, 1.0, 0.0]
                },
                if active {
                    theme.accent
                } else {
                    theme.rule.alpha(0.45)
                },
            )
            .on_press(move |s: &mut S, tx: &mut Tx| cmd(s, ReviewCommand::Select(id), tx))
            .child(card_col),
        );
    }

    if !panel.rereview_queue.is_empty() {
        list = list.child(render_rereview_queue(panel, theme, kit, on_command));
    }

    if !panel.recent_decisions.is_empty() {
        list = list.child(render_decisions(&panel.recent_decisions, theme, kit));
    }
    list.scroll_bar(kit)
}
