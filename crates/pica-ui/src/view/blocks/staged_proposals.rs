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
    for prop in proposals {
        let pid = prop.proposal_id;
        let edit_idx = prop.edit_index;
        let nav_target = crate::agent_inline_review::ReviewNavTarget::ProposalEdit {
            proposal_id: pid,
            edit_index: edit_idx,
        };
        let is_active = active_target == Some(nav_target);
        let source_mode = ctx.host.app.inline_review.is_source_mode(nav_target);
        let ops =
            crate::agent_inline_review::diff_editorial_tokens(&prop.before_text, &prop.after_text);
        let (mut adds, mut dels) = (0usize, 0usize);
        for op in &ops {
            match op {
                crate::agent_inline_review::DiffOp::Equal(_) => {}
                crate::agent_inline_review::DiffOp::Insert(s) => {
                    adds += s.chars().filter(|c| !c.is_whitespace()).count();
                }
                crate::agent_inline_review::DiffOp::Delete(s) => {
                    dels += s.chars().filter(|c| !c.is_whitespace()).count();
                }
            }
        }

        let mut meta = row()
            .min_w(0.0)
            .shrink()
            .flex_wrap()
            .items_center()
            .gap(8.0)
            .child(
                text(format!(
                    "{} · {}",
                    prop.client,
                    crate::i18n::tr("status.review_short")
                ))
                .font(if is_active {
                    theme.caption_strong
                } else {
                    theme.caption
                })
                .color(if is_active { theme.ink } else { theme.muted }),
            );
        for stat in crate::diff_ui::diff_stat_badges(adds, dels, theme) {
            meta = meta.child(stat);
        }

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
            .gap(8.0)
            .child(meta)
            .child(
                row()
                    .min_w(0.0)
                    .shrink()
                    .flex_wrap()
                    .items_center()
                    .gap(6.0)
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
                        .h(22.0)
                        .preserve_focus_on_press(true),
                    )
                    .child(
                        crate::ui_kit::action_chip_tx(
                            format!("{key_prefix}agent-proposal-reject-{pid}-{edit_idx}"),
                            crate::i18n::tr("review.reject"),
                            crate::ui_kit::Tone::Danger,
                            false,
                            is_read_only,
                            theme,
                            wk_rej.on_tx(move |s, k, tx| {
                                tx.instant();
                                let _ = crate::workbench_host::inline_review_decide_proposal(
                                    s, k, pid, false, tx,
                                );
                            }),
                        )
                        .h(22.0)
                        .preserve_focus_on_press(true),
                    )
                    .child(
                        crate::ui_kit::action_chip_tx(
                            format!("{key_prefix}agent-proposal-accept-{pid}-{edit_idx}"),
                            crate::i18n::tr("review.accept"),
                            crate::ui_kit::Tone::Primary,
                            true,
                            is_read_only,
                            theme,
                            wk_acc.on_tx(move |s, k, tx| {
                                tx.instant();
                                let _ = crate::workbench_host::inline_review_decide_proposal(
                                    s, k, pid, true, tx,
                                );
                            }),
                        )
                        .h(22.0)
                        .preserve_focus_on_press(true),
                    ),
            );

        let rail_color = if is_active {
            theme.accent.alpha(if theme.dark { 0.90 } else { 0.85 })
        } else {
            theme.accent.alpha(if theme.dark { 0.48 } else { 0.42 })
        };
        let mut card = col()
            .key(format!("{key_prefix}agent-proposal-card-{pid}-{edit_idx}"))
            .motion(rune::Spring::NONE)
            .instant_changes()
            .w_full()
            .min_w(0.0)
            .pl(12.0)
            .pt(6.0)
            .pb(6.0)
            .gap(6.0)
            .border_sides([0.0, 0.0, 0.0, 2.0], rail_color)
            .child(
                row()
                    .w_full()
                    .pb(4.0)
                    .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.32))
                    .child(header),
            );
        if mode != crate::agent_inline_review::InlineDiffViewMode::Clean {
            card = card.child(render_visual_proposal_body(
                &env,
                wk,
                prop,
                mode,
                is_read_only,
                source_mode,
                style,
            ));
        }
        wrap = wrap.child(card);
    }
    // Avoid triple-rendering Before + After + Live when the proposal card already
    // displays Before & After side-by-side/stacked and the user is not actively
    // editing this block (#599 G3).
    let caret_or_sel_in_block = !is_read_only
        && ((ctx.caret_buffer >= block_range.start && ctx.caret_buffer < block_range.end)
            || (!ctx.selection_buffer.is_empty()
                && ctx.selection_buffer.start < block_range.end
                && ctx.selection_buffer.end > block_range.start));
    if mode == crate::agent_inline_review::InlineDiffViewMode::Clean || caret_or_sel_in_block {
        wrap.child(block_el)
    } else {
        wrap
    }
}

/// Renders a quiet hairline strip directly under the unified editor review bar
/// for non-inline file-level proposals (`Create` / `Rename` / `Export`) so every
/// staged proposal can be inspected, jumped to, and decided without leaving the editor.
pub(in crate::view) fn build_staged_file_proposals_strip(
    host: &WorkbenchState,
    window_key: &str,
    theme: WorkbenchTheme,
) -> Option<El> {
    let items = crate::agent_inline_review::staged_file_proposals(&host.workspace);
    if items.is_empty() {
        return None;
    }
    let wk = WinKey::new(window_key);
    let mut list = col()
        .key("agent-staged-proposals-strip")
        .motion(rune::Spring::NONE)
        .instant_changes()
        .w_full()
        .min_w(0.0)
        .px(16.0)
        .py(6.0)
        .gap(4.0)
        .fill(theme.paper)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.65));

    for item in items {
        let pid = item.proposal_id;
        let wk_rej = wk.clone();
        let wk_acc = wk.clone();
        let mut row_el = row()
            .key(format!("agent-staged-file-proposal-{pid}"))
            .w_full()
            .min_w(0.0)
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(8.0)
            .child(
                row()
                    .min_w(0.0)
                    .shrink()
                    .items_center()
                    .gap(8.0)
                    .child(
                        text(format!("{} · {}", item.client, item.kind))
                            .font(theme.caption)
                            .color(theme.muted)
                            .shrink_by(0.0),
                    )
                    .child(
                        text(item.summary)
                            .font(theme.detail)
                            .color(theme.ink)
                            .truncate()
                            .min_w(0.0)
                            .shrink(),
                    ),
            );
        let mut btns = row()
            .min_w(0.0)
            .shrink()
            .flex_wrap()
            .items_center()
            .gap(6.0);
        if let Some(jump_path) = item.jump_path {
            let wk_open = wk.clone();
            btns = btns.child(
                crate::ui_kit::action_chip_tx(
                    format!("agent-staged-proposal-open-{pid}"),
                    crate::i18n::tr("review.show_in_document"),
                    crate::ui_kit::Tone::Neutral,
                    false,
                    false,
                    theme,
                    wk_open.on_tx(move |s, k, tx| {
                        let _ = crate::workbench_host::open_workspace_path(
                            s,
                            k,
                            jump_path.as_str(),
                            false,
                            tx,
                        );
                    }),
                )
                .h(24.0)
                .preserve_focus_on_press(true),
            );
        }
        btns = btns
            .child(
                crate::ui_kit::action_chip_tx(
                    format!("agent-staged-proposal-reject-{pid}"),
                    crate::i18n::tr("review.reject"),
                    crate::ui_kit::Tone::Danger,
                    false,
                    false,
                    theme,
                    wk_rej.on_tx(move |s, k, tx| {
                        tx.instant();
                        let _ = crate::workbench_host::inline_review_decide_proposal(
                            s, k, pid, false, tx,
                        );
                    }),
                )
                .h(24.0)
                .preserve_focus_on_press(true),
            )
            .child(
                crate::ui_kit::action_chip_tx(
                    format!("agent-staged-proposal-accept-{pid}"),
                    crate::i18n::tr("review.accept"),
                    crate::ui_kit::Tone::Primary,
                    true,
                    false,
                    theme,
                    wk_acc.on_tx(move |s, k, tx| {
                        tx.instant();
                        let _ = crate::workbench_host::inline_review_decide_proposal(
                            s, k, pid, true, tx,
                        );
                    }),
                )
                .h(24.0)
                .preserve_focus_on_press(true),
            );
        row_el = row_el.child(btns);
        list = list.child(row_el);
    }
    Some(list)
}
