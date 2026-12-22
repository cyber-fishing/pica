use std::ops::Range;
use std::rc::Rc;

use pica_mcp::{PreviewHunk, PreviewStatus};
use pica_workbench::review_engine::{
    AgentAttribution, EffectiveVerdict, ReviewVerdict, classify_paths,
};
use rune::{El, Tx, col, row, spacer, text};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Kit, Loader};

use crate::diff_ui::{
    VirtualDiffFile, diff_mode_toggle, diff_stat_badges, virtual_diff_view_tracked,
};
use crate::i18n::{tr, tr_fmt};
use crate::theme::WorkbenchTheme;
use crate::ui_kit::{icon_button, sunken_card};

use super::REVIEW_DIFF_KEY;
use super::state::ReviewState;
use super::types::{ReviewCommand, skipped_rename_notice};
use super::view_widgets::{
    render_review_collision_banner, render_viewport_read_bar, risk_badge_el, status_badge,
    verdict_badge_el, wrap_label,
};

#[allow(clippy::too_many_arguments)]
pub(super) fn render_detail_pane<S: 'static>(
    _state: &S,
    panel: &ReviewState,
    theme: WorkbenchTheme,
    kit: &Rc<Kit>,
    get: impl Fn(&S) -> &ReviewState + Clone + 'static,
    get_mut: impl Fn(&mut S) -> &mut ReviewState + Clone + 'static,
    on_command: impl Fn(&mut S, ReviewCommand, &mut Tx) + Clone + 'static,
) -> El {
    let Some(manifest) = panel
        .selected
        .and_then(|id| panel.manifests.iter().find(|m| m.id == id))
    else {
        return col().grow(1.0).min_w(0.0).min_h(0.0);
    };

    let id = manifest.id;
    let navigable = matches!(manifest.status, PreviewStatus::Ready);
    let (status_label, status_var) = status_badge(&manifest.status);
    let display_client = AgentAttribution::from_client(&manifest.client).display_name;
    let risk = classify_paths(&manifest.paths);
    let verdict = panel.effective_verdict_for_manifest(manifest);
    let (mode_cmd, wrap_cmd, tech_cmd, approve_cmd, dismiss_cmd) = (
        on_command.clone(),
        on_command.clone(),
        on_command.clone(),
        on_command.clone(),
        on_command.clone(),
    );

    let status_color = match status_var {
        BadgeVariant::Warning => theme.warning,
        BadgeVariant::Success => theme.saved,
        _ => theme.muted,
    };
    let mut title_row = row()
        .w_full()
        .min_w(0.0)
        .flex_wrap()
        .items_center()
        .gap(8.0)
        .child(
            text(tr_fmt!("review.paths", paths => manifest.paths.join(", ")))
                .font(theme.ui_strong)
                .color(theme.ink)
                .truncate()
                .min_w(0.0)
                .shrink(),
        )
        .child(
            text(format!("{display_client} · {status_label}"))
                .font(theme.caption)
                .color(status_color)
                .single_line()
                .shrink_by(0.0),
        );
    if let Some(rb) = risk_badge_el(risk, theme, kit) {
        title_row = title_row.child(rb);
    }
    if let Some(vb) = verdict_badge_el(&verdict, kit) {
        title_row = title_row.child(vb);
    }
    title_row = title_row
        .child(spacer())
        .child(
            Button::new(tr("review.mark_reviewed"))
                .variant(
                    if matches!(
                        verdict,
                        EffectiveVerdict::Active {
                            verdict: ReviewVerdict::Approved,
                            ..
                        }
                    ) {
                        ButtonVariant::Neutral
                    } else {
                        ButtonVariant::Ghost
                    },
                )
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    approve_cmd(s, ReviewCommand::MarkVerdict(ReviewVerdict::Approved), tx)
                })
                .build(kit)
                .key("agent-verdict-approve"),
        )
        .child(
            Button::new(tr("review.mark_dismissed"))
                .variant(
                    if matches!(
                        verdict,
                        EffectiveVerdict::Active {
                            verdict: ReviewVerdict::Dismissed,
                            ..
                        }
                    ) {
                        ButtonVariant::Neutral
                    } else {
                        ButtonVariant::Ghost
                    },
                )
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    dismiss_cmd(s, ReviewCommand::MarkVerdict(ReviewVerdict::Dismissed), tx)
                })
                .build(kit)
                .key("agent-verdict-dismiss"),
        );

    let controls_row = row()
        .w_full()
        .min_w(0.0)
        .flex_wrap()
        .items_center()
        .gap(6.0)
        .pt(6.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], theme.rule.alpha(0.35))
        .child(diff_mode_toggle(
            "agent-diff-mode",
            panel.diff.mode(),
            kit,
            move |s: &mut S, mode, tx| mode_cmd(s, ReviewCommand::SetDiffMode(mode), tx),
        ))
        .child(
            Button::new(wrap_label())
                .variant(if panel.diff.wrap() {
                    ButtonVariant::Neutral
                } else {
                    ButtonVariant::Ghost
                })
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    wrap_cmd(s, ReviewCommand::ToggleDiffWrap, tx)
                })
                .build(kit)
                .key("agent-diff-wrap"),
        )
        .child(spacer())
        .child(
            Button::new(tr("workbench.tech"))
                .variant(if panel.technical_details {
                    ButtonVariant::Neutral
                } else {
                    ButtonVariant::Ghost
                })
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    tech_cmd(s, ReviewCommand::ToggleTechnicalDetails, tx)
                })
                .build(kit)
                .key("review-technical"),
        );

    let mut manifest_box = col()
        .key("agent-manifest")
        .w_full()
        .min_w(0.0)
        .px(20.0)
        .py(12.0)
        .gap(8.0)
        .fill(theme.paper)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.55))
        .child(title_row)
        .child(controls_row);

    if let Some((path, alert)) = panel.selected_collision() {
        let on_dismiss = on_command.clone();
        let fp = alert.fingerprint.clone();
        manifest_box = manifest_box.child(render_review_collision_banner(
            &alert.summary,
            theme,
            kit,
            move |s: &mut S, tx: &mut Tx| {
                on_dismiss(
                    s,
                    ReviewCommand::DismissCollision {
                        path: path.clone(),
                        fingerprint: fp.clone(),
                    },
                    tx,
                );
            },
        ));
    }

    let vp_progress = panel.viewport_read_progress();
    if vp_progress.total_units > 0 {
        manifest_box = manifest_box.child(render_viewport_read_bar(&vp_progress, theme));
    }

    if let Some(skipped) = skipped_rename_notice(manifest) {
        manifest_box = manifest_box.child(
            text(skipped)
                .key("agent-rename-skipped")
                .font(theme.detail)
                .color(theme.warning)
                .wrap_anywhere(),
        );
    }

    if panel.technical_details {
        let hash_line = tr_fmt!("review.plan_hash", hash => manifest.plan_hash);
        let mut meta = format!("ID #{}", manifest.id.get());
        if let Some(base_rev) = panel.selected_base_revision {
            meta.push_str(&format!(" · base rev {base_rev}"));
        }
        if let PreviewStatus::Stale { current: Some(cur) } = manifest.status {
            meta.push_str(&format!(" · current rev {}", cur.get()));
        }
        manifest_box = manifest_box.child(
            sunken_card(theme)
                .key("agent-technical-details")
                .px(10.0)
                .py(8.0)
                .gap(4.0)
                .radius(6.0)
                .child(text(meta).font(theme.detail.mono()).color(theme.muted))
                .child(
                    text(hash_line)
                        .font(theme.detail.mono())
                        .color(theme.muted)
                        .wrap_anywhere(),
                ),
        );
    }

    if let Some(reason) = panel.accept_block_reason() {
        manifest_box = manifest_box.child(
            text(reason)
                .key("agent-accept-reason")
                .font(theme.detail)
                .color(theme.warning)
                .wrap_anywhere(),
        );
    }

    let diff_area = if panel.diff.files().is_empty() {
        col()
            .key("agent-diff-empty")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .center()
            .px(24.0)
            .gap(6.0)
            .child(text(tr("git.diff_empty")).font(theme.ui).color(theme.muted))
            .child(
                text(manifest.paths.join(", "))
                    .font(theme.detail)
                    .color(theme.muted)
                    .wrap_anywhere(),
            )
    } else {
        let (diff_get, hdr_get, hdr_mut, vis_mut) = (get.clone(), get, get_mut.clone(), get_mut);
        let (hdr_cmd, hdr_kit) = (on_command.clone(), Rc::clone(kit));
        virtual_diff_view_tracked(
            REVIEW_DIFF_KEY,
            "agent-diff-rows",
            &panel.diff,
            theme,
            kit,
            move |s: &S| &diff_get(s).diff,
            Some(Rc::new(move |s: &S, file_idx: usize, collapsed: bool| {
                let st = hdr_get(s);
                let hunk = st.review.page().and_then(|p| p.hunks.get(file_idx));
                let file = st.diff.files().get(file_idx);
                let (toggle_mut, reveal_cmd) = (hdr_mut.clone(), hdr_cmd.clone());
                render_hunk_header(
                    file_idx,
                    collapsed,
                    hunk,
                    file,
                    navigable,
                    theme,
                    &hdr_kit,
                    move |s: &mut S| toggle_mut(s).diff.set_collapsed(file_idx, !collapsed),
                    move |s: &mut S, tx| reveal_cmd(s, ReviewCommand::RevealHunk(file_idx), tx),
                )
            })),
            Some(Rc::new(move |s: &mut S, range: Range<usize>| {
                vis_mut(s).on_visible_diff_rows(range)
            })),
        )
    };

    let (prev_cmd, next_cmd, reject_cmd, accept_cmd) = (
        on_command.clone(),
        on_command.clone(),
        on_command.clone(),
        on_command,
    );
    let page_num = panel.review.page_number().unwrap_or(1);
    let exporting = panel.is_exporting(id);

    let mut accept_btn = Button::new(tr("review.accept"))
        .variant(if exporting {
            ButtonVariant::Loading
        } else {
            ButtonVariant::Contrast
        })
        .control_size(ControlSize::Small)
        .disabled(panel.accept_disabled())
        .on_press(move |s: &mut S, tx: &mut Tx| accept_cmd(s, ReviewCommand::Accept(id), tx));
    if exporting {
        accept_btn = accept_btn.leading(Loader::new().size(12.0).color(theme.accent).build(kit));
    }

    let footer = row()
        .key("agent-review-footer")
        .w_full()
        .flex_wrap()
        .items_center()
        .gap(8.0)
        .px(16.0)
        .py(10.0)
        .fill(theme.paper)
        .border_sides([1.0, 0.0, 0.0, 0.0], theme.rule)
        .child(
            Button::new(tr("review.previous"))
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .disabled(!panel.review.has_previous())
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    prev_cmd(s, ReviewCommand::PreviousPage, tx)
                })
                .build(kit)
                .key("agent-previous"),
        )
        .child(
            text(tr_fmt!("review.page", page => page_num))
                .key("agent-page-indicator")
                .font(theme.detail)
                .color(theme.muted),
        )
        .child(
            Button::new(tr("review.next"))
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .disabled(!panel.review.has_next())
                .on_press(move |s: &mut S, tx: &mut Tx| next_cmd(s, ReviewCommand::NextPage, tx))
                .build(kit)
                .key("agent-next"),
        )
        .child(spacer())
        .child(
            Button::new(tr("review.reject"))
                .variant(ButtonVariant::Danger)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    reject_cmd(s, ReviewCommand::Reject(id), tx)
                })
                .build(kit)
                .key("agent-reject"),
        )
        .child(accept_btn.build(kit).key("agent-accept"));

    col()
        .key("agent-review-detail")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .h_full()
        .child(manifest_box)
        .child(diff_area)
        .child(footer)
}

#[allow(clippy::too_many_arguments)]
fn render_hunk_header<S: 'static>(
    file_idx: usize,
    collapsed: bool,
    hunk: Option<&PreviewHunk>,
    file: Option<&VirtualDiffFile>,
    navigable: bool,
    theme: WorkbenchTheme,
    kit: &Kit,
    on_toggle: impl Fn(&mut S) + 'static,
    on_reveal: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    let path = hunk
        .map(|h| h.path.as_str())
        .or_else(|| file.map(VirtualDiffFile::path))
        .unwrap_or("");
    let (op_label, op_variant, subtitle) = match hunk {
        Some(h) => {
            let (before_start, after_start) = (h.before_offset.get(), h.after_offset.get());
            let (op_key, variant) = if h.before_complete && before_start == 0 && h.before.is_empty()
            {
                ("workbench.insert", BadgeVariant::Success)
            } else if h.after_complete && after_start == 0 && h.after.is_empty() {
                ("workbench.delete", BadgeVariant::Danger)
            } else {
                ("workbench.replace", BadgeVariant::Accent)
            };
            let change_text = tr_fmt!(if before_start > 0 || after_start > 0 {
                    "review.continuation"
                } else {
                    "review.change_offset"
                }, edit => (h.edit_index + 1).to_string(), offset => h.start.get());
            let orig = chunk_label(
                "review.original_chunk",
                before_start,
                h.before.len(),
                h.before_complete,
            );
            let repl = chunk_label(
                "review.replacement_chunk",
                after_start,
                h.after.len(),
                h.after_complete,
            );
            (
                tr(op_key),
                variant,
                format!("{change_text} · {orig} · {repl}"),
            )
        }
        None => (tr("workbench.replace"), BadgeVariant::Subtle, String::new()),
    };

    let (adds, dels) = (
        file.map_or(0, VirtualDiffFile::additions),
        file.map_or(0, VirtualDiffFile::deletions),
    );
    let mut top = row()
        .w_full()
        .items_center()
        .gap(6.0)
        .child(icon_button(
            format!("agent-hunk-toggle-{file_idx}"),
            if collapsed { "▸" } else { "▾" },
            if collapsed { "Expand" } else { "Collapse" },
            20.0,
            theme,
            on_toggle,
        ))
        .child(
            text(path.to_owned())
                .font(theme.heading_sm)
                .color(theme.ink)
                .truncate()
                .shrink(),
        )
        .child(Badge::new(op_label).variant(op_variant).build(kit));

    for stat in diff_stat_badges(adds, dels, theme) {
        top = top.child(stat);
    }
    top = top.child(spacer());
    if navigable {
        top = top.child(
            Button::new(tr("review.show_in_document"))
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(on_reveal)
                .build(kit)
                .key(format!("agent-hunk-reveal-{file_idx}")),
        );
    }

    col()
        .w_full()
        .h_full()
        .px(12.0)
        .py(6.0)
        .gap(2.0)
        .fill(theme.raised)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule)
        .child(top)
        .child(
            text(subtitle)
                .font(theme.detail)
                .color(theme.muted)
                .truncate(),
        )
}

fn chunk_label(key: &'static str, start: usize, len: usize, complete: bool) -> String {
    let state = tr(if complete {
        "review.complete"
    } else {
        "review.continues"
    });
    tr_fmt!(key, start => start, end => start + len, state => state)
}
