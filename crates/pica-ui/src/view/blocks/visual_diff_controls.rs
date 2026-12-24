//! Shared aligned-row layout, per-block accept/reject controls, and code/image
//! block diff helpers split out of `visual_diff` and `visual_diff_islands`.

use std::collections::HashSet;

use pica_buffer::{BufferOffset, Rope, TextEdit};
use pica_markdown::SyntaxTree;
use rune::{El, col, row, text};

use crate::agent_inline_review::InlineProposalHunkSnapshot;
use crate::agent_inline_review::block_diff::{
    ParsedReviewBlock, VisualBlockDiffPlan, VisualBlockHunk,
};
use crate::diff_ui::EditorialDiffStyle;
use crate::theme::WorkbenchTheme;
use crate::ui_kit::{Tone, action_chip_tx};

use super::super::WinKey;
use super::visual_diff_islands::{DiffSide, VisualDiffEnv, wrap_rich_diff_wash};

#[allow(clippy::too_many_arguments)]
pub(super) fn render_aligned_block_row(
    kind_label: &str,
    before_label: String,
    after_label: String,
    left: Option<El>,
    right: Option<El>,
    actions: Option<El>,
    split: bool,
    theme: WorkbenchTheme,
) -> El {
    let mut header = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            text(kind_label.to_owned())
                .font(theme.micro)
                .color(theme.muted),
        );
    if let Some(act) = actions {
        header = header.child(act);
    }

    let content = if split {
        let left_slot = col()
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .pr(10.0)
            .child(left.unwrap_or_else(|| {
                text(format!("（{}）", crate::i18n::tr("review.block_added")))
                    .font(theme.caption)
                    .color(theme.muted.alpha(0.75))
            }));
        let right_slot = col()
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .pl(12.0)
            .border_sides([0.0, 0.0, 0.0, 1.0], theme.rule.alpha(0.35))
            .child(right.unwrap_or_else(|| {
                text(format!("（{}）", crate::i18n::tr("review.block_deleted")))
                    .font(theme.caption)
                    .color(theme.muted.alpha(0.75))
            }));
        row()
            .w_full()
            .min_w(0.0)
            .items_start()
            .child(left_slot)
            .child(right_slot)
    } else {
        let mut stacked = col().w_full().min_w(0.0).gap(5.0);
        if let Some(l) = left {
            stacked = stacked.child(
                col()
                    .w_full()
                    .min_w(0.0)
                    .gap(2.0)
                    .child(text(before_label).font(theme.micro).color(theme.muted))
                    .child(l),
            );
        }
        if let Some(r) = right {
            stacked = stacked.child(
                col()
                    .w_full()
                    .min_w(0.0)
                    .gap(2.0)
                    .pt(2.0)
                    .child(text(after_label).font(theme.micro).color(theme.muted))
                    .child(r),
            );
        }
        stacked
    };

    col()
        .motion(rune::Spring::NONE)
        .instant_changes()
        .w_full()
        .min_w(0.0)
        .pt(4.0)
        .gap(4.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], theme.rule.alpha(0.24))
        .child(header)
        .child(content)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_per_block_actions(
    env: &VisualDiffEnv<'_>,
    wk: &WinKey,
    prop: &InlineProposalHunkSnapshot,
    plan: &VisualBlockDiffPlan,
    hunk_idx: usize,
    before_idx: Option<usize>,
    after_idx: Option<usize>,
    enabled: bool,
    is_read_only: bool,
) -> Option<El> {
    if !enabled {
        return None;
    }
    let before_rel = match before_idx {
        Some(bi) => plan.before_blocks[bi].splice_range.clone(),
        None => {
            let pos = plan.hunks[..hunk_idx]
                .iter()
                .rev()
                .find_map(|h| match h {
                    VisualBlockHunk::Unchanged { before_indices, .. } => before_indices
                        .end
                        .checked_sub(1)
                        .map(|i| plan.before_blocks[i].splice_range.end),
                    VisualBlockHunk::Modified { before_idx, .. }
                    | VisualBlockHunk::Deleted { before_idx } => {
                        Some(plan.before_blocks[*before_idx].splice_range.end)
                    }
                    VisualBlockHunk::Inserted { .. } => None,
                })
                .unwrap_or(0);
            pos..pos
        }
    };
    let after_rel = match after_idx {
        Some(ai) => plan.after_blocks[ai].splice_range.clone(),
        None => {
            let pos = plan.hunks[..hunk_idx]
                .iter()
                .rev()
                .find_map(|h| match h {
                    VisualBlockHunk::Unchanged { after_indices, .. } => after_indices
                        .end
                        .checked_sub(1)
                        .map(|i| plan.after_blocks[i].splice_range.end),
                    VisualBlockHunk::Modified { after_idx, .. }
                    | VisualBlockHunk::Inserted { after_idx } => {
                        Some(plan.after_blocks[*after_idx].splice_range.end)
                    }
                    VisualBlockHunk::Deleted { .. } => None,
                })
                .unwrap_or(0);
            pos..pos
        }
    };
    if before_rel.end > prop.before_text.len() || after_rel.end > prop.after_text.len() {
        return None;
    }

    let pid = prop.proposal_id;
    let edit_idx = prop.edit_index;
    let mut rejected_replacement = String::with_capacity(prop.after_text.len());
    rejected_replacement.push_str(&prop.after_text[..after_rel.start]);
    rejected_replacement.push_str(&prop.before_text[before_rel.clone()]);
    rejected_replacement.push_str(&prop.after_text[after_rel.end..]);

    let accept_edit = TextEdit {
        range: BufferOffset::new(prop.range.start.get() + before_rel.start)
            ..BufferOffset::new(prop.range.start.get() + before_rel.end),
        replacement: prop.after_text[after_rel].to_owned(),
    };

    let wk_rej = wk.clone();
    let wk_acc = wk.clone();
    let rej_key = format!(
        "{}agent-proposal-blk-reject-{pid}-{edit_idx}-{hunk_idx}",
        env.key_prefix
    );
    let acc_key = format!(
        "{}agent-proposal-blk-accept-{pid}-{edit_idx}-{hunk_idx}",
        env.key_prefix
    );
    Some(
        row()
            .min_w(0.0)
            .shrink()
            .items_center()
            .gap(4.0)
            .child(
                action_chip_tx(
                    rej_key,
                    crate::i18n::tr("review.reject_block"),
                    Tone::Danger,
                    false,
                    is_read_only,
                    env.theme,
                    wk_rej.on_tx(move |s, k, tx| {
                        tx.instant();
                        let _ = crate::workbench_host::inline_review_decide_proposal_edit(
                            s,
                            k,
                            pid,
                            edit_idx,
                            false,
                            None,
                            Some(rejected_replacement.clone()),
                            tx,
                        );
                    }),
                )
                .h(20.0)
                .preserve_focus_on_press(true),
            )
            .child(
                action_chip_tx(
                    acc_key,
                    crate::i18n::tr("review.accept_block"),
                    Tone::Subtle,
                    true,
                    is_read_only,
                    env.theme,
                    wk_acc.on_tx(move |s, k, tx| {
                        tx.instant();
                        let _ = crate::workbench_host::inline_review_decide_proposal_edit(
                            s,
                            k,
                            pid,
                            edit_idx,
                            true,
                            Some(accept_edit.clone()),
                            None,
                            tx,
                        );
                    }),
                )
                .h(20.0)
                .preserve_focus_on_press(true),
            ),
    )
}

pub(super) fn render_visual_code(
    env: &VisualDiffEnv<'_>,
    scope_key: &str,
    lang: Option<&str>,
    code: &str,
    counterpart: Option<(&Rope, &SyntaxTree, &ParsedReviewBlock)>,
    side: DiffSide,
    style: EditorialDiffStyle,
) -> El {
    let other_lines: HashSet<String> = counterpart
        .map(|(_, _, ob)| {
            extract_fenced_lang_and_body(&ob.norm_src)
                .1
                .lines()
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let has_other = counterpart.is_some();
    let mut box_el = col()
        .key(format!("{scope_key}-code"))
        .w_full()
        .min_w(0.0)
        .px(10.0)
        .py(8.0)
        .gap(2.0)
        .radius(4.0)
        .fill(env.theme.sunken.alpha(0.75));
    if let Some(l) = lang.filter(|s| !s.is_empty()) {
        box_el = box_el.child(
            text(l.to_owned())
                .font(env.theme.mono_xs)
                .color(env.theme.muted),
        );
    }
    let lines: Vec<&str> = code.lines().collect();
    for (idx, line) in lines.iter().enumerate() {
        let changed = side != DiffSide::Neutral && (!has_other || !other_lines.contains(*line));
        let mut r = row()
            .w_full()
            .min_w(0.0)
            .gap(8.0)
            .child(
                text(format!("{:>3}", idx + 1))
                    .font(env.theme.mono_xs)
                    .color(env.theme.muted.alpha(0.70))
                    .shrink_by(0.0),
            )
            .child(
                text(if line.is_empty() { " " } else { *line })
                    .w_full()
                    .min_w(0.0)
                    .font(env.theme.source)
                    .color(env.theme.ink)
                    .wrap_anywhere(),
            );
        if changed {
            r = r.radius(2.0).fill(if side == DiffSide::Before {
                style.del_bg.alpha(0.50)
            } else {
                style.ins_bg.alpha(0.50)
            });
        }
        box_el = box_el.child(r);
    }
    box_el
}

pub(super) fn render_visual_image(
    env: &VisualDiffEnv<'_>,
    scope_key: &str,
    norm_src: &str,
    side: DiffSide,
    style: EditorialDiffStyle,
) -> El {
    let inner = norm_src
        .strip_prefix("![")
        .and_then(|s| s.split_once("]("))
        .map(|(alt, rest)| (alt, rest.trim_end_matches(')')))
        .unwrap_or(("", norm_src));
    let label = if inner.0.is_empty() {
        format!("🖼 {}", inner.1)
    } else {
        format!("🖼 {} ({})", inner.0, inner.1)
    };
    let card = col()
        .key(format!("{scope_key}-img"))
        .w_full()
        .min_w(0.0)
        .px(10.0)
        .py(8.0)
        .radius(4.0)
        .fill(env.theme.sunken.alpha(0.65))
        .child(
            text(label)
                .w_full()
                .min_w(0.0)
                .font(env.theme.detail)
                .color(env.theme.ink)
                .wrap_anywhere(),
        );
    wrap_rich_diff_wash(card, side, style)
}

pub(super) fn extract_fenced_inner(norm_src: &str) -> String {
    extract_fenced_lang_and_body(norm_src).1
}

pub(super) fn extract_fenced_lang_and_body(norm_src: &str) -> (Option<String>, String) {
    let mut lines = norm_src.lines();
    let first = lines.next().unwrap_or("");
    let fence = if first.trim_start().starts_with("```") {
        "```"
    } else if first.trim_start().starts_with("~~~") {
        "~~~"
    } else {
        return (None, norm_src.to_owned());
    };
    let lang_raw = first
        .trim_start()
        .trim_start_matches(fence.chars().next().unwrap_or('`'))
        .trim();
    let lang = (!lang_raw.is_empty()).then(|| lang_raw.to_owned());
    let mut body: Vec<&str> = lines.collect();
    if body
        .last()
        .is_some_and(|l| l.trim_start().starts_with(fence))
    {
        body.pop();
    }
    (lang, body.join("\n"))
}
