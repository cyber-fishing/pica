//! Open-editorial in-editor multi-agent CoW merge conflict resolver and
//! unified CoW/proposal action chips for the editor review bar.

#[allow(unused_imports)]
use super::super::{chrome_tabs::*, document::*, launcher::*, leaves::*, *};
#[allow(unused_imports)]
use super::review_media::clamp_diff_preview;

/// Renders an open-editorial in-place multi-agent CoW merge conflict resolver
/// directly above the affected editor block (no stacked cards, no separate screen).
pub(in crate::view) fn wrap_block_with_merge_conflicts(
    key_prefix: &str,
    block_el: El,
    conflicts: &[&crate::agent_inline_review::InlineConflictSnapshot],
    is_read_only: bool,
    theme: WorkbenchTheme,
) -> El {
    let mut wrap = col().w_full().gap(6.0);
    for conflict in conflicts {
        let cid = conflict.id;
        let agents: Vec<&str> = conflict
            .variants
            .iter()
            .map(|v| v.client.as_str())
            .collect();
        let header_title = format!(
            "{} · {}",
            crate::i18n::tr("review.conflict_header"),
            agents.join(" / ")
        );
        let mut actions = row().items_center().flex_wrap().gap(6.0).child(
            crate::ui_kit::action_chip_tx(
                format!("{key_prefix}agent-conflict-keep-ours-{cid}"),
                crate::i18n::tr("review.conflict_keep_ours"),
                crate::ui_kit::Tone::Subtle,
                false,
                is_read_only,
                theme,
                move |s: &mut WorkbenchState, _tx| {
                    let _ = crate::workbench_host::inline_review_resolve_conflict(
                        s,
                        cid,
                        pica_mcp::MergeChoice::KeepOurs,
                    );
                },
            )
            .h(20.0)
            .preserve_focus_on_press(true),
        );
        for variant in &conflict.variants {
            let bid = variant.branch_id;
            let label = crate::i18n::tr_fmt!(
                "review.conflict_take_agent",
                client => variant.client.clone()
            );
            actions = actions.child(
                crate::ui_kit::action_chip_tx(
                    format!("{key_prefix}agent-conflict-take-{cid}-{bid}"),
                    label,
                    crate::ui_kit::Tone::Primary,
                    true,
                    is_read_only,
                    theme,
                    move |s: &mut WorkbenchState, _tx| {
                        let _ = crate::workbench_host::inline_review_resolve_conflict(
                            s,
                            cid,
                            pica_mcp::MergeChoice::TakeVariant { branch_id: bid },
                        );
                    },
                )
                .h(20.0)
                .preserve_focus_on_press(true),
            );
        }
        actions = actions.child(
            crate::ui_kit::action_chip_tx(
                format!("{key_prefix}agent-conflict-keep-both-{cid}"),
                crate::i18n::tr("review.conflict_keep_both"),
                crate::ui_kit::Tone::Subtle,
                false,
                is_read_only,
                theme,
                move |s: &mut WorkbenchState, _tx| {
                    let _ = crate::workbench_host::inline_review_resolve_conflict(
                        s,
                        cid,
                        pica_mcp::MergeChoice::KeepBoth,
                    );
                },
            )
            .h(20.0)
            .preserve_focus_on_press(true),
        );

        let style = crate::diff_ui::EditorialDiffStyle::inline_review(theme);
        let mut panel = col()
            .key(format!("{key_prefix}agent-conflict-card-{cid}"))
            .motion(rune::Spring::NONE)
            .w_full()
            .min_w(0.0)
            .gap(8.0)
            .pl(12.0)
            .pt(6.0)
            .pb(6.0)
            .border_sides([0.0, 0.0, 0.0, 2.0], theme.warning.alpha(0.85))
            .child(
                row()
                    .w_full()
                    .pb(4.0)
                    .border_sides([0.0, 0.0, 1.0, 0.0], theme.warning.alpha(0.32))
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .gap(8.0)
                    .child(
                        text(header_title)
                            .font(theme.caption_strong)
                            .color(theme.warning),
                    )
                    .child(actions),
            )
            .child(
                col()
                    .w_full()
                    .gap(2.0)
                    .child(
                        text(crate::i18n::tr("review.conflict_ours"))
                            .font(theme.micro)
                            .color(theme.muted),
                    )
                    .child(
                        text(clamp_diff_preview(&conflict.ours_text, 480))
                            .font(theme.ui)
                            .color(theme.ink)
                            .wrap_anywhere(),
                    ),
            );
        for variant in &conflict.variants {
            let ours_clamped = clamp_diff_preview(&conflict.ours_text, 480);
            let var_clamped = clamp_diff_preview(&variant.text, 480);
            let ops =
                crate::agent_inline_review::diff_editorial_tokens(&ours_clamped, &var_clamped);
            panel = panel.child(
                col()
                    .w_full()
                    .gap(2.0)
                    .pt(6.0)
                    .border_sides([1.0, 0.0, 0.0, 0.0], theme.rule.alpha(0.38))
                    .child(
                        text(variant.client.clone())
                            .font(theme.caption_strong)
                            .color(theme.accent),
                    )
                    .child(super::editorial_diff::editorial_after_only_diff_el(
                        &ops, style,
                    )),
            );
        }
        wrap = wrap.child(panel);
    }
    wrap.child(block_el)
}

/// Appends unified CoW branch (`Merge` / `Discard`) and pending structural
/// proposal (`Accept all` / `Reject all`) chips into the editor's single top
/// review bar.
pub(in crate::view) fn append_unified_cow_and_proposal_actions(
    mut actions: El,
    wk: &WinKey,
    cow_branches: usize,
    pending_proposals: usize,
    theme: WorkbenchTheme,
) -> El {
    if cow_branches > 0 {
        let wk_merge = wk.clone();
        actions = actions
            .child(
                crate::ui_kit::action_chip_tx(
                    "agent-cow-discard-all",
                    crate::i18n::tr("review.cow_discard_all"),
                    crate::ui_kit::Tone::Danger,
                    false,
                    false,
                    theme,
                    |s: &mut WorkbenchState, _| {
                        let _ = crate::workbench_host::inline_review_discard_cow_branches(s);
                    },
                )
                .h(26.0)
                .radius(6.0)
                .preserve_focus_on_press(true),
            )
            .child(
                crate::ui_kit::action_chip_tx(
                    "agent-cow-merge-all",
                    crate::i18n::tr("review.cow_merge_all"),
                    crate::ui_kit::Tone::Primary,
                    true,
                    false,
                    theme,
                    wk_merge.on_tx(|s, k, tx| {
                        let _ = crate::workbench_host::inline_review_merge_cow_branches(s, k, tx);
                    }),
                )
                .h(26.0)
                .radius(6.0)
                .preserve_focus_on_press(true),
            );
    }
    if pending_proposals > 0 {
        let (wk_rej, wk_acc) = (wk.clone(), wk.clone());
        actions = actions
            .child(
                crate::ui_kit::action_chip_tx(
                    "agent-inline-reject-proposals",
                    crate::i18n::tr("review.reject_all"),
                    crate::ui_kit::Tone::Danger,
                    false,
                    false,
                    theme,
                    wk_rej.on_tx(|s, k, tx| {
                        let _ = crate::workbench_host::inline_review_decide_all_proposals(
                            s, k, false, tx,
                        );
                    }),
                )
                .h(26.0)
                .radius(6.0)
                .preserve_focus_on_press(true),
            )
            .child(
                crate::ui_kit::action_chip_tx(
                    "agent-inline-accept-proposals",
                    crate::i18n::tr("review.accept_all"),
                    crate::ui_kit::Tone::Primary,
                    true,
                    false,
                    theme,
                    wk_acc.on_tx(|s, k, tx| {
                        let _ = crate::workbench_host::inline_review_decide_all_proposals(
                            s, k, true, tx,
                        );
                    }),
                )
                .h(26.0)
                .radius(6.0)
                .preserve_focus_on_press(true),
            );
    }
    actions
}
