//! Open-editorial in-editor staged proposal diff cards and compact file-op strip.
//!
//! Unifies `review-required` proposals (`ProposalAction::Edits` / `Create` /
//! `Rename` / `Export`) directly into the live editor canvas so users never have
//! to leave the document into a disconnected second review screen.

#[allow(unused_imports)]
use super::super::{chrome_tabs::*, document::*, launcher::*, leaves::*, *};
use super::visual_diff::render_visual_proposal_body;
use super::visual_diff_islands::VisualDiffEnv;

/// Wraps an editor block with block-aligned rendered visual diff previews
/// (`上下对照` / `左右对照`, with per-card `[源码]`/`[渲染]` toggle and
/// per-block accept/reject) for pending `review-required` text-edit proposals.
#[allow(clippy::too_many_arguments)]
pub(in crate::view) fn wrap_block_with_staged_proposals(
    ctx: &BlockRenderCtx<'_>,
    block_range: &Range<BufferOffset>,
    block_el: El,
    proposals: &[&crate::agent_inline_review::InlineProposalHunkSnapshot],
    active_target: Option<crate::agent_inline_review::ReviewNavTarget>,
    is_read_only: bool,
    mode: crate::agent_inline_review::InlineDiffViewMode,
    theme: WorkbenchTheme,
) -> El {
    let key_prefix = ctx.key_prefix;
    let wk = ctx.wk;
    let env = VisualDiffEnv {
        host: ctx.host,
        sheet: &ctx.sheet,
        theme,
        scale: ctx.scale,
        avail_width: ctx.avail_width,
        key_prefix,
    };
    let style = crate::diff_ui::EditorialDiffStyle::inline_review(theme);
    let mut wrap = col()
        .motion(rune::Spring::NONE)
        .instant_changes()
        .w_full()
        .min_w(0.0)
        .gap(6.0);
    let default_first_active = active_target.is_none() && ctx.host.app.inline_review.is_empty();
    for (prop_idx, prop) in proposals.iter().enumerate() {
        let pid = prop.proposal_id;
        let edit_idx = prop.edit_index;
        let nav_target = crate::agent_inline_review::ReviewNavTarget::ProposalEdit {
            proposal_id: pid,
            edit_index: edit_idx,
        };
        let is_active =
            active_target == Some(nav_target) || (default_first_active && prop_idx == 0);
        let source_mode = ctx.host.app.inline_review.is_source_mode(nav_target);

        let wk_rej = wk.clone();
        let wk_acc = wk.clone();
        let toggle_label = crate::i18n::tr(if source_mode {
            "review.view_rendered"
        } else {
            "review.view_source"
        });
        let header = row()
            .w_full()
            .min_w(0.0)
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(6.0)
            .child(
                text(prop.client.clone())
                    .font(theme.caption)
                    .color(theme.muted),
            )
            .child(
                row()
                    .min_w(0.0)
                    .shrink()
                    .flex_wrap()
                    .items_center()
                    .gap(4.0)
                    .child(
                        crate::ui_kit::action_chip_tx(
                            format!("{key_prefix}agent-proposal-view-toggle-{pid}-{edit_idx}"),
                            toggle_label,
                            crate::ui_kit::Tone::Subtle,
                            source_mode,
                            false,
                            theme,
                            move |s: &mut WorkbenchState, tx| {
                                tx.instant();
                                crate::workbench_host::inline_review_toggle_source_mode(
                                    s, nav_target,
                                );
                            },
                        )
                        .h(20.0)
                        .preserve_focus_on_press(true),
                    )
                    .child(
                        crate::ui_kit::action_chip_tx(
                            format!("{key_prefix}agent-proposal-reject-{pid}-{edit_idx}"),
                            crate::i18n::tr("review.inline_undo"),
                            crate::ui_kit::Tone::Danger,
                            false,
                            false,
                            theme,
                            wk_rej.on_tx(move |s, k, tx| {
                                tx.instant();
                                let _ =
                                    crate::workbench_host::inline_review_decide_proposal_and_advance(
                                        s, k, pid, false, tx,
                                    );
                            }),
                        )
                        .h(20.0)
                        .preserve_focus_on_press(true),
                    )
                    .child(
                        crate::ui_kit::action_chip_tx(
                            format!("{key_prefix}agent-proposal-accept-{pid}-{edit_idx}"),
                            crate::i18n::tr("review.inline_keep"),
                            crate::ui_kit::Tone::Primary,
                            true,
                            false,
                            theme,
                            wk_acc.on_tx(move |s, k, tx| {
                                tx.instant();
                                let _ =
                                    crate::workbench_host::inline_review_decide_proposal_and_advance(
                                        s, k, pid, true, tx,
                                    );
                            }),
                        )
                        .h(20.0)
                        .preserve_focus_on_press(true),
                    ),
            );

        let show_controls =
            is_active || mode == crate::agent_inline_review::InlineDiffViewMode::Split;
        let mut card = col()
            .key(format!("{key_prefix}agent-proposal-card-{pid}-{edit_idx}"))
            .motion(rune::Spring::NONE)
            .instant_changes()
            .w_full()
            .min_w(0.0)
            .gap(4.0);
        if mode == crate::agent_inline_review::InlineDiffViewMode::Clean {
            // Clean preview renders the proposed final text with zero diff marks/chrome.
            card = card.child(super::visual_diff::render_visual_side_blocks(
                &env,
                &format!("{key_prefix}review-prop-clean-{pid}-{edit_idx}"),
                &prop.block_after,
                &prop.block_after,
                super::visual_diff_islands::DiffSide::Neutral,
                ctx.avail_width.max(220.0),
                style,
                Some(nav_target),
            ));
        } else {
            if show_controls {
                card = card.child(header);
            } else {
                card = card
                    .role("region")
                    .label(format!(
                        "{} · {}",
                        prop.client,
                        crate::i18n::tr("review.inline_mode_inline")
                    ))
                    .on_press(move |s: &mut WorkbenchState, tx: &mut rune::Tx| {
                        tx.instant();
                        crate::workbench_host::inline_review_focus_target(s, nav_target);
                    });
            }
            card = card.child(render_visual_proposal_body(
                &env,
                wk,
                prop,
                mode,
                false,
                source_mode,
                style,
            ));
        }
        wrap = wrap.child(card);
    }
    let caret_or_sel_in_block = !is_read_only
        && ((ctx.caret_buffer >= block_range.start && ctx.caret_buffer < block_range.end)
            || (!ctx.selection_buffer.is_empty()
                && ctx.selection_buffer.start < block_range.end
                && ctx.selection_buffer.end > block_range.start));
    if caret_or_sel_in_block {
        wrap.child(block_el)
    } else {
        wrap
    }
}
