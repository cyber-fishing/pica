//! Block-aligned visual diff organizer for Agent proposals, inline hunks, and
//! multi-agent CoW conflicts.
//!
//! Organizes multi-block changes into 1-to-1 aligned visual block rows with
//! collapsible unchanged context bars, optional per-block Accept/Reject chips,
//! overflow paging (zero mid-LaTeX truncation), and a per-card `[源码]`/`[渲染]`
//! view toggle.

use rune::{El, col, row, text};

use crate::agent_inline_review::block_diff::{VisualBlockHunk, compute_visual_block_diff};
use crate::agent_inline_review::{
    InlineDiffViewMode, InlineProposalHunkSnapshot, ReviewNavTarget, diff_editorial_tokens,
};
use crate::diff_ui::EditorialDiffStyle;
use crate::state::WorkbenchState;
use crate::theme::WorkbenchTheme;
use crate::ui_kit::{Tone, action_chip_tx};

use super::super::WinKey;
use super::editorial_diff::editorial_stacked_diff_el;
use super::visual_diff_controls::{build_per_block_actions, render_aligned_block_row};
use super::visual_diff_islands::{DiffSide, VisualDiffEnv, render_single_visual_block};

/// Minimum available width (pt) before `Split` falls back to stacked layout (#585 §4).
pub(super) const VISUAL_SPLIT_MIN_WIDTH: f32 = crate::agent_inline_review::SIDE_BY_SIDE_MIN_WIDTH;
/// Maximum changed blocks rendered before collapsing the remainder behind an
/// explicit expand button (never slicing mid-formula).
const MAX_VISIBLE_CHANGED_BLOCKS: usize = 12;

/// Renders the full body of a staged `review-required` proposal card:
/// - In `source_mode`: full untruncated editorial source diff (`Split` or `Stacked`).
/// - In visual mode (default): block-aligned rendered Markdown/Math/Mermaid/Table
///   diff rows with collapsed unchanged context and per-block accept/reject.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_visual_proposal_body(
    env: &VisualDiffEnv<'_>,
    wk: &WinKey,
    prop: &InlineProposalHunkSnapshot,
    mode: InlineDiffViewMode,
    is_read_only: bool,
    source_mode: bool,
    style: EditorialDiffStyle,
) -> El {
    let before_label = crate::i18n::tr("review.inline_before_label");
    let after_label = crate::i18n::tr("review.inline_after_label");
    let viewport_width = env
        .host
        .with_window(wk.as_str(), |w| w.sub.viewport_width)
        .unwrap_or(env.avail_width);
    let split = mode == InlineDiffViewMode::Split
        && viewport_width >= crate::agent_inline_review::SIDE_BY_SIDE_VIEWPORT_MIN_WIDTH
        && env.avail_width >= VISUAL_SPLIT_MIN_WIDTH;

    if source_mode {
        let ops = diff_editorial_tokens(&prop.before_text, &prop.after_text);
        return if split {
            crate::diff_ui::editorial_split_diff_el(
                &ops,
                before_label,
                after_label,
                style,
                env.theme,
            )
        } else {
            editorial_stacked_diff_el(&ops, before_label, after_label, style, env.theme)
        };
    }

    let plan = compute_visual_block_diff(&prop.block_before, &prop.block_after);
    if plan.is_plain_single_paragraph || plan.hunks.is_empty() {
        let ops = diff_editorial_tokens(&prop.before_text, &prop.after_text);
        return if split {
            crate::diff_ui::editorial_split_diff_el(
                &ops,
                before_label,
                after_label,
                style,
                env.theme,
            )
        } else {
            editorial_stacked_diff_el(&ops, before_label, after_label, style, env.theme)
        };
    }

    let pid = prop.proposal_id;
    let edit_idx = prop.edit_index;
    let nav_target = ReviewNavTarget::ProposalEdit {
        proposal_id: pid,
        edit_index: edit_idx,
    };
    let overflow_expanded = env.host.app.inline_review.is_overflow_expanded(nav_target);
    let can_per_block_decide = plan.changed_count > 1 && prop.edit_prefix_bytes == 0;
    let pane_w = if split {
        ((env.avail_width - 48.0) * 0.5).max(200.0)
    } else {
        (env.avail_width - 28.0).max(220.0)
    };

    let mut body = col()
        .key(format!(
            "{}agent-proposal-body-{pid}-{edit_idx}",
            env.key_prefix
        ))
        .motion(rune::Spring::NONE)
        .instant_changes()
        .w_full()
        .min_w(0.0)
        .gap(8.0);
    if split {
        body = body.child(
            split_column_headers(&before_label, &after_label, env.theme).key(format!(
                "{}agent-proposal-hdr-{pid}-{edit_idx}",
                env.key_prefix
            )),
        );
    }

    let mut shown_changed = 0usize;
    let mut hidden_changed = 0usize;

    for (hunk_idx, hunk) in plan.hunks.iter().enumerate() {
        let scope = format!(
            "{}review-blk-p{pid}-e{edit_idx}-h{hunk_idx}",
            env.key_prefix
        );
        match hunk {
            VisualBlockHunk::Unchanged {
                before_indices,
                summary,
                ..
            } => {
                let expanded = env
                    .host
                    .app
                    .inline_review
                    .is_unchanged_expanded(nav_target, hunk_idx);
                let count = before_indices.len();
                let pill_label = if expanded {
                    crate::i18n::tr_fmt!("review.unchanged_collapse_hide", count => count)
                } else {
                    crate::i18n::tr_fmt!(
                        "review.unchanged_collapsed",
                        count => count,
                        summary => summary.clone()
                    )
                };
                let mut wrap = col()
                    .key(format!("{scope}-unchanged-wrap"))
                    .w_full()
                    .min_w(0.0)
                    .gap(6.0)
                    .child(
                        action_chip_tx(
                            format!(
                                "{}agent-proposal-unchanged-{pid}-{edit_idx}-{hunk_idx}",
                                env.key_prefix
                            ),
                            pill_label,
                            Tone::Subtle,
                            false,
                            false,
                            env.theme,
                            move |s: &mut WorkbenchState, tx| {
                                tx.instant();
                                crate::workbench_host::inline_review_toggle_unchanged(
                                    s, nav_target, hunk_idx,
                                );
                            },
                        )
                        .h(22.0)
                        .preserve_focus_on_press(true),
                    );
                if expanded {
                    let mut ctx_col = col()
                        .key(format!("{scope}-unchanged-ctx"))
                        .w_full()
                        .min_w(0.0)
                        .pl(8.0)
                        .gap(4.0)
                        .border_sides([0.0, 0.0, 0.0, 1.0], env.theme.rule.alpha(0.45));
                    for bi in before_indices.clone() {
                        ctx_col = ctx_col.child(
                            render_single_visual_block(
                                env,
                                &format!("{scope}-u{bi}"),
                                &plan.before_rope,
                                &plan.before_tree,
                                &plan.before_blocks[bi],
                                None,
                                DiffSide::Neutral,
                                env.avail_width - 36.0,
                                style,
                            )
                            .key(format!("{scope}-u{bi}-wrap")),
                        );
                    }
                    wrap = wrap.child(ctx_col);
                }
                body = body.child(wrap);
            }
            VisualBlockHunk::Modified {
                before_idx,
                after_idx,
            } => {
                if !overflow_expanded && shown_changed >= MAX_VISIBLE_CHANGED_BLOCKS {
                    hidden_changed += 1;
                    continue;
                }
                shown_changed += 1;
                let bb = &plan.before_blocks[*before_idx];
                let ab = &plan.after_blocks[*after_idx];
                let kind_label = crate::i18n::tr(ab.family.badge_i18n_key());
                let actions = build_per_block_actions(
                    env,
                    wk,
                    prop,
                    &plan,
                    hunk_idx,
                    Some(*before_idx),
                    Some(*after_idx),
                    can_per_block_decide,
                    is_read_only,
                );
                let left = render_single_visual_block(
                    env,
                    &format!("{scope}-b"),
                    &plan.before_rope,
                    &plan.before_tree,
                    bb,
                    Some((&plan.after_rope, &plan.after_tree, ab)),
                    DiffSide::Before,
                    pane_w,
                    style,
                );
                let right = render_single_visual_block(
                    env,
                    &format!("{scope}-a"),
                    &plan.after_rope,
                    &plan.after_tree,
                    ab,
                    Some((&plan.before_rope, &plan.before_tree, bb)),
                    DiffSide::After,
                    pane_w,
                    style,
                );
                body = body.child(
                    render_aligned_block_row(
                        &kind_label,
                        before_label.clone(),
                        after_label.clone(),
                        Some(left),
                        Some(right),
                        actions,
                        split,
                        env.theme,
                    )
                    .key(format!("{scope}-row")),
                );
            }
            VisualBlockHunk::Deleted { before_idx } => {
                if !overflow_expanded && shown_changed >= MAX_VISIBLE_CHANGED_BLOCKS {
                    hidden_changed += 1;
                    continue;
                }
                shown_changed += 1;
                let bb = &plan.before_blocks[*before_idx];
                let kind_label = format!(
                    "{} · {}",
                    crate::i18n::tr("review.block_deleted"),
                    crate::i18n::tr(bb.family.badge_i18n_key())
                );
                let actions = build_per_block_actions(
                    env,
                    wk,
                    prop,
                    &plan,
                    hunk_idx,
                    Some(*before_idx),
                    None,
                    can_per_block_decide,
                    is_read_only,
                );
                let left = render_single_visual_block(
                    env,
                    &format!("{scope}-d"),
                    &plan.before_rope,
                    &plan.before_tree,
                    bb,
                    None,
                    DiffSide::Before,
                    pane_w,
                    style,
                );
                body = body.child(
                    render_aligned_block_row(
                        &kind_label,
                        before_label.clone(),
                        after_label.clone(),
                        Some(left),
                        None,
                        actions,
                        split,
                        env.theme,
                    )
                    .key(format!("{scope}-row")),
                );
            }
            VisualBlockHunk::Inserted { after_idx } => {
                if !overflow_expanded && shown_changed >= MAX_VISIBLE_CHANGED_BLOCKS {
                    hidden_changed += 1;
                    continue;
                }
                shown_changed += 1;
                let ab = &plan.after_blocks[*after_idx];
                let kind_label = format!(
                    "{} · {}",
                    crate::i18n::tr("review.block_added"),
                    crate::i18n::tr(ab.family.badge_i18n_key())
                );
                let actions = build_per_block_actions(
                    env,
                    wk,
                    prop,
                    &plan,
                    hunk_idx,
                    None,
                    Some(*after_idx),
                    can_per_block_decide,
                    is_read_only,
                );
                let right = render_single_visual_block(
                    env,
                    &format!("{scope}-i"),
                    &plan.after_rope,
                    &plan.after_tree,
                    ab,
                    None,
                    DiffSide::After,
                    pane_w,
                    style,
                );
                body = body.child(
                    render_aligned_block_row(
                        &kind_label,
                        before_label.clone(),
                        after_label.clone(),
                        None,
                        Some(right),
                        actions,
                        split,
                        env.theme,
                    )
                    .key(format!("{scope}-row")),
                );
            }
        }
    }

    if hidden_changed > 0 || (overflow_expanded && plan.changed_count > MAX_VISIBLE_CHANGED_BLOCKS)
    {
        let label = if overflow_expanded {
            crate::i18n::tr("review.collapse_more_blocks")
        } else {
            crate::i18n::tr_fmt!("review.expand_more_blocks", count => hidden_changed)
        };
        body = body.child(
            action_chip_tx(
                format!("{}agent-proposal-more-{pid}-{edit_idx}", env.key_prefix),
                label,
                Tone::Neutral,
                false,
                false,
                env.theme,
                move |s: &mut WorkbenchState, tx| {
                    tx.instant();
                    crate::workbench_host::inline_review_toggle_overflow(s, nav_target);
                },
            )
            .h(22.0)
            .preserve_focus_on_press(true),
        );
    }

    body
}

/// Renders a visual `Before` preview (rendered headings, prose, inline/block
/// RaTeX math, Mermaid, tables, code) for `InlineChangeHunk` (`review_media.rs`)
/// and multi-agent CoW conflict cards (`cow_conflicts.rs`).
#[allow(clippy::too_many_arguments)]
pub(super) fn render_visual_side_blocks(
    env: &VisualDiffEnv<'_>,
    scope_key: &str,
    primary_md: &str,
    counterpart_md: &str,
    side: DiffSide,
    pane_width: f32,
    style: EditorialDiffStyle,
    nav_target: Option<ReviewNavTarget>,
) -> El {
    let plan = match side {
        DiffSide::Before => compute_visual_block_diff(primary_md, counterpart_md),
        DiffSide::After | DiffSide::Neutral => {
            compute_visual_block_diff(counterpart_md, primary_md)
        }
    };
    let overflow_expanded =
        nav_target.is_some_and(|target| env.host.app.inline_review.is_overflow_expanded(target));
    let mut stack = col()
        .motion(rune::Spring::NONE)
        .instant_changes()
        .w_full()
        .min_w(0.0)
        .gap(6.0);
    let mut shown = 0usize;
    let mut hidden = 0usize;
    for (hi, hunk) in plan.hunks.iter().enumerate() {
        match (side, hunk) {
            (
                DiffSide::Before,
                VisualBlockHunk::Modified {
                    before_idx,
                    after_idx,
                },
            ) => {
                if !overflow_expanded && shown >= MAX_VISIBLE_CHANGED_BLOCKS {
                    hidden += 1;
                    continue;
                }
                shown += 1;
                stack = stack.child(render_single_visual_block(
                    env,
                    &format!("{scope_key}-m{hi}"),
                    &plan.before_rope,
                    &plan.before_tree,
                    &plan.before_blocks[*before_idx],
                    Some((
                        &plan.after_rope,
                        &plan.after_tree,
                        &plan.after_blocks[*after_idx],
                    )),
                    DiffSide::Before,
                    pane_width,
                    style,
                ));
            }
            (DiffSide::Before, VisualBlockHunk::Deleted { before_idx }) => {
                if !overflow_expanded && shown >= MAX_VISIBLE_CHANGED_BLOCKS {
                    hidden += 1;
                    continue;
                }
                shown += 1;
                stack = stack.child(render_single_visual_block(
                    env,
                    &format!("{scope_key}-d{hi}"),
                    &plan.before_rope,
                    &plan.before_tree,
                    &plan.before_blocks[*before_idx],
                    None,
                    DiffSide::Before,
                    pane_width,
                    style,
                ));
            }
            (
                DiffSide::After,
                VisualBlockHunk::Modified {
                    before_idx,
                    after_idx,
                },
            ) => {
                if !overflow_expanded && shown >= MAX_VISIBLE_CHANGED_BLOCKS {
                    hidden += 1;
                    continue;
                }
                shown += 1;
                stack = stack.child(render_single_visual_block(
                    env,
                    &format!("{scope_key}-m{hi}"),
                    &plan.after_rope,
                    &plan.after_tree,
                    &plan.after_blocks[*after_idx],
                    Some((
                        &plan.before_rope,
                        &plan.before_tree,
                        &plan.before_blocks[*before_idx],
                    )),
                    DiffSide::After,
                    pane_width,
                    style,
                ));
            }
            (DiffSide::After, VisualBlockHunk::Inserted { after_idx }) => {
                if !overflow_expanded && shown >= MAX_VISIBLE_CHANGED_BLOCKS {
                    hidden += 1;
                    continue;
                }
                shown += 1;
                stack = stack.child(render_single_visual_block(
                    env,
                    &format!("{scope_key}-i{hi}"),
                    &plan.after_rope,
                    &plan.after_tree,
                    &plan.after_blocks[*after_idx],
                    None,
                    DiffSide::After,
                    pane_width,
                    style,
                ));
            }
            (DiffSide::Neutral, VisualBlockHunk::Unchanged { after_indices, .. }) => {
                for bi in after_indices.clone() {
                    if !overflow_expanded && shown >= MAX_VISIBLE_CHANGED_BLOCKS {
                        hidden += 1;
                        continue;
                    }
                    shown += 1;
                    stack = stack.child(render_single_visual_block(
                        env,
                        &format!("{scope_key}-n{hi}-{bi}"),
                        &plan.after_rope,
                        &plan.after_tree,
                        &plan.after_blocks[bi],
                        None,
                        DiffSide::Neutral,
                        pane_width,
                        style,
                    ));
                }
            }
            _ => {}
        }
    }
    if shown == 0 && hidden == 0 {
        let (rope, tree, blocks) = if side == DiffSide::Before {
            (&plan.before_rope, &plan.before_tree, &plan.before_blocks)
        } else {
            (&plan.after_rope, &plan.after_tree, &plan.after_blocks)
        };
        let limit = if overflow_expanded {
            blocks.len()
        } else {
            MAX_VISIBLE_CHANGED_BLOCKS
        };
        for (bi, blk) in blocks.iter().take(limit).enumerate() {
            shown += 1;
            stack = stack.child(render_single_visual_block(
                env,
                &format!("{scope_key}-f{bi}"),
                rope,
                tree,
                blk,
                None,
                side,
                pane_width,
                style,
            ));
        }
        hidden = blocks.len().saturating_sub(shown);
    }
    if let Some(target) = nav_target
        && (hidden > 0 || (overflow_expanded && shown > MAX_VISIBLE_CHANGED_BLOCKS))
    {
        let label = if overflow_expanded {
            crate::i18n::tr("review.collapse_more_blocks")
        } else {
            crate::i18n::tr_fmt!("review.expand_more_blocks", count => hidden)
        };
        stack = stack.child(
            action_chip_tx(
                format!("{scope_key}-more"),
                label,
                Tone::Neutral,
                false,
                false,
                env.theme,
                move |s: &mut WorkbenchState, tx| {
                    tx.instant();
                    crate::workbench_host::inline_review_toggle_overflow(s, target);
                },
            )
            .h(22.0)
            .preserve_focus_on_press(true),
        );
    }
    stack
}

fn split_column_headers(before_label: &str, after_label: &str, theme: WorkbenchTheme) -> El {
    row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .child(
            col().grow(1.0).shrink().min_w(0.0).pr(10.0).child(
                text(before_label.to_owned())
                    .font(theme.micro)
                    .color(theme.muted),
            ),
        )
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .pl(12.0)
                .border_sides([0.0, 0.0, 0.0, 1.0], theme.rule.alpha(0.35))
                .child(
                    text(after_label.to_owned())
                        .font(theme.micro)
                        .color(theme.muted),
                ),
        )
}
