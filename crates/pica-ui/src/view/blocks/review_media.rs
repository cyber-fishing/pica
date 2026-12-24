//! Inline Agent review diffs, hunk anchoring, and media resize/interaction callbacks.

#[allow(unused_imports)]
use super::super::{chrome_tabs::*, document::*, launcher::*, leaves::*, *};
#[allow(unused_imports)]
use super::{
    containers::*, leaf_islands::*, leaf_render::*, math_wrappers::*, semantic::*, table_code::*,
};

/// Resolves the single canonical top-level block index that owns an inline
/// Agent review hunk or merge conflict, skipping leading `BlankLines`.
pub(crate) fn range_anchor_block(
    doc: &pica_editor::DocumentSession,
    range: &Range<BufferOffset>,
) -> usize {
    let syntax = doc.syntax();
    let count = syntax.top_level_count();
    if count == 0 {
        return 0;
    }
    let mut idx = syntax
        .top_level_index_at(range.start)
        .unwrap_or_else(|| count.saturating_sub(1));
    while idx + 1 < count
        && syntax.top_level_kind(idx) == Some(pica_markdown::SyntaxKind::BlankLines)
        && syntax
            .top_level_range(idx)
            .is_some_and(|r| r.end < range.end)
    {
        idx += 1;
    }
    idx
}

pub(in crate::view) fn hunk_anchor_block(
    doc: &pica_editor::DocumentSession,
    hunk: &crate::agent_inline_review::InlineHunkSnapshot,
) -> usize {
    range_anchor_block(doc, &hunk.range)
}

fn range_end_block(doc: &pica_editor::DocumentSession, range: &Range<BufferOffset>) -> usize {
    let syntax = doc.syntax();
    let count = syntax.top_level_count();
    if count == 0 || range.is_empty() {
        return range_anchor_block(doc, range);
    }
    let last_byte = BufferOffset::new(range.end.get().saturating_sub(1));
    syntax
        .top_level_index_at(last_byte)
        .unwrap_or_else(|| count.saturating_sub(1))
}

/// Renders the `Before` side of a hunk with soft terracotta strikethrough on
/// deleted/replaced spans (no pill badges, no nested box border).
fn render_before_prose_el(
    ops: &[crate::agent_inline_review::DiffOp],
    style: crate::diff_ui::EditorialDiffStyle,
    sparse_only: bool,
) -> Option<El> {
    let mut body = String::new();
    let mut spans = Vec::new();
    let mut strikes = Vec::new();
    let mut highlights = Vec::new();

    if sparse_only {
        for op in ops {
            if let crate::agent_inline_review::DiffOp::Delete(s) = op {
                let piece = s.trim();
                if piece.is_empty() {
                    continue;
                }
                if !body.is_empty() {
                    let sep_start = body.len();
                    body.push_str("  ·  ");
                    spans.push(Span::new(sep_start, body.len()).color(style.equal_color));
                }
                let start = body.len();
                body.push_str(piece);
                let end = body.len();
                spans.push(Span::new(start, end).color(style.del_color));
                strikes.push((start, end, Some(style.del_strike_color)));
                highlights.push((start..end, style.del_bg));
            }
        }
        if body.is_empty() {
            return None;
        }
    } else {
        for op in ops {
            match op {
                crate::agent_inline_review::DiffOp::Equal(s) => {
                    let start = body.len();
                    body.push_str(s);
                    spans.push(Span::new(start, body.len()).color(style.equal_color));
                }
                crate::agent_inline_review::DiffOp::Delete(s) => {
                    let start = body.len();
                    body.push_str(s);
                    let end = body.len();
                    if end > start {
                        spans.push(Span::new(start, end).color(style.del_color));
                        strikes.push((start, end, Some(style.del_strike_color)));
                        highlights.push((start..end, style.del_bg));
                    }
                }
                crate::agent_inline_review::DiffOp::Insert(_) => {}
            }
        }
        if body.is_empty() {
            body.push_str(style.empty_placeholder);
        }
    }

    let mut t = text(body)
        .w_full()
        .min_w(0.0)
        .font(style.inline_font)
        .color(style.equal_color)
        .wrap_anywhere()
        .spans(spans)
        .strikes(strikes);
    for (range, bg) in highlights {
        t = t.text_highlight(rune::TextHighlight::new(range, bg));
    }
    Some(t)
}

/// Builds a clean top/bottom (`上下对照`) pre-edit section directly above the
/// live `block_el` (showing the full un-interleaved original text with deleted
/// spans gently highlighted, separated from the live `After` block by a hairline).
/// Returns `None` for pure insertions so nothing extra clutters the document.
fn join_hunk_texts(hunks: &[&crate::agent_inline_review::InlineHunkSnapshot]) -> (String, String) {
    let mut before_all = String::new();
    let mut after_all = String::new();
    for h in hunks {
        if !before_all.is_empty() && !h.before_text.is_empty() {
            before_all.push('\n');
        }
        before_all.push_str(h.before_text.trim());
        if !after_all.is_empty() && !h.after_text.is_empty() {
            after_all.push('\n');
        }
        after_all.push_str(h.after_text.trim());
    }
    (before_all, after_all)
}

fn build_open_deleted_strip(
    ctx: &BlockRenderCtx<'_>,
    first_id: u64,
    before_md: &str,
    after_md: &str,
    ops: &[crate::agent_inline_review::DiffOp],
    source_mode: bool,
    theme: WorkbenchTheme,
) -> Option<El> {
    let has_deletions = ops.iter().any(|op| {
        matches!(
            op,
            crate::agent_inline_review::DiffOp::Delete(s) if !s.trim().is_empty()
        )
    });
    if !has_deletions {
        return None;
    }
    let key_prefix = ctx.key_prefix;
    let style = crate::diff_ui::EditorialDiffStyle::inline_review(theme);
    let body = if source_mode {
        render_before_prose_el(ops, style, false)?
    } else {
        let env = super::visual_diff_islands::VisualDiffEnv {
            host: ctx.host,
            sheet: &ctx.sheet,
            theme,
            scale: ctx.scale,
            avail_width: ctx.avail_width,
            key_prefix,
        };
        super::visual_diff::render_visual_side_blocks(
            &env,
            &format!("{key_prefix}review-hunk-b-{first_id}"),
            before_md,
            after_md,
            super::visual_diff_islands::DiffSide::Before,
            (ctx.avail_width - 28.0).max(200.0),
            style,
            Some(crate::agent_inline_review::ReviewNavTarget::Hunk(first_id)),
        )
    };
    Some(
        col()
            .key(format!("{key_prefix}agent-hunk-diff-{first_id}"))
            .motion(rune::Spring::NONE)
            .instant_changes()
            .w_full()
            .min_w(0.0)
            .pb(6.0)
            .gap(4.0)
            .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.32))
            .child(
                row()
                    .items_center()
                    .gap(5.0)
                    .child(
                        text("−")
                            .font(theme.detail.mono())
                            .color(theme.error.alpha(0.75))
                            .shrink_by(0.0),
                    )
                    .child(
                        text(crate::i18n::tr("review.inline_before_label"))
                            .font(theme.micro)
                            .color(theme.muted)
                            .truncate()
                            .min_w(0.0),
                    ),
            )
            .child(body),
    )
}

#[allow(clippy::too_many_arguments)]
fn build_open_split_comparison(
    ctx: &BlockRenderCtx<'_>,
    first_id: u64,
    before_md: &str,
    after_md: &str,
    ops: &[crate::agent_inline_review::DiffOp],
    source_mode: bool,
    block_el: El,
    theme: WorkbenchTheme,
) -> El {
    let key_prefix = ctx.key_prefix;
    let style = crate::diff_ui::EditorialDiffStyle::inline_review(theme);
    let before_el = if before_md.trim().is_empty() {
        text("—").font(style.split_font).color(theme.muted)
    } else if source_mode {
        render_before_prose_el(ops, style, false)
            .unwrap_or_else(|| text("—").font(style.split_font).color(theme.muted))
    } else {
        let env = super::visual_diff_islands::VisualDiffEnv {
            host: ctx.host,
            sheet: &ctx.sheet,
            theme,
            scale: ctx.scale,
            avail_width: ctx.avail_width,
            key_prefix,
        };
        super::visual_diff::render_visual_side_blocks(
            &env,
            &format!("{key_prefix}review-hunk-s-{first_id}"),
            before_md,
            after_md,
            super::visual_diff_islands::DiffSide::Before,
            ((ctx.avail_width - 48.0) * 0.5).max(180.0),
            style,
            Some(crate::agent_inline_review::ReviewNavTarget::Hunk(first_id)),
        )
    };
    let left_col = col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .pr(14.0)
        .gap(4.0)
        .child(
            text(crate::i18n::tr("review.inline_before_label"))
                .font(theme.micro)
                .color(theme.muted)
                .truncate()
                .min_w(0.0),
        )
        .child(before_el);
    let right_col = col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .pl(14.0)
        .gap(4.0)
        .border_sides([0.0, 0.0, 0.0, 1.0], theme.rule.alpha(0.42))
        .child(
            text(crate::i18n::tr("review.inline_after_label"))
                .font(theme.micro)
                .color(theme.muted)
                .truncate()
                .min_w(0.0),
        )
        .child(block_el);
    row()
        .key(format!("{key_prefix}agent-hunk-split-{first_id}"))
        .motion(rune::Spring::NONE)
        .instant_changes()
        .w_full()
        .min_w(0.0)
        .items_start()
        .pt(2.0)
        .child(left_col)
        .child(right_col)
}

#[allow(clippy::too_many_arguments)]
pub(in crate::view) fn wrap_block_with_inline_review(
    ctx: &BlockRenderCtx<'_>,
    block_el: El,
    hunks: &[&crate::agent_inline_review::InlineHunkSnapshot],
    is_active: bool,
    is_read_only: bool,
    mode: crate::agent_inline_review::InlineDiffViewMode,
    theme: WorkbenchTheme,
) -> El {
    use crate::agent_inline_review::{
        AdaptiveDiffStrategy, InlineDiffViewMode, ReviewNavTarget, SIDE_BY_SIDE_MIN_WIDTH,
        SIDE_BY_SIDE_VIEWPORT_MIN_WIDTH, classify_adaptive_diff,
    };

    let key_prefix = ctx.key_prefix;
    let first_id = hunks[0].id;
    let nav_target = ReviewNavTarget::Hunk(first_id);

    // Clean Preview (`终稿预览`): hide ALL diff marks, chrome, and bars so the
    // author reads the clean final document untouched (#585 research comment).
    if mode == InlineDiffViewMode::Clean {
        return col()
            .key(format!("{key_prefix}agent-hunk-card-{first_id}"))
            .motion(rune::Spring::NONE)
            .instant_changes()
            .w_full()
            .min_w(0.0)
            .child(block_el);
    }

    let source_mode = ctx.host.app.inline_review.is_source_mode(nav_target);
    let compare_expanded = ctx.host.app.inline_review.is_compare_expanded(nav_target);
    let ids_keep: Vec<u64> = hunks.iter().map(|h| h.id).collect();
    let ids_revert = ids_keep.clone();
    let client_name =
        pica_workbench::review_engine::AgentAttribution::from_client(&hunks[0].client).display_name;
    let (before_md, after_md) = join_hunk_texts(hunks);
    let spans_multiple_blocks = hunks.iter().any(|h| {
        let start_b = range_anchor_block(ctx.document, &h.range);
        let end_b = range_end_block(ctx.document, &h.range);
        end_b > start_b
    });
    let strategy = classify_adaptive_diff(&before_md, &after_md, spans_multiple_blocks);
    let ops = crate::agent_inline_review::diff_editorial_tokens(&before_md, &after_md);
    let has_deletions = ops.iter().any(|op| {
        matches!(
            op,
            crate::agent_inline_review::DiffOp::Delete(s) if !s.trim().is_empty()
        )
    });
    let effective_strategy = if !has_deletions && strategy != AdaptiveDiffStrategy::PureDeletion {
        AdaptiveDiffStrategy::PureInsertion
    } else {
        strategy
    };

    let caret_inside = !is_read_only
        && hunks.iter().any(|h| {
            (ctx.caret_buffer >= h.range.start && ctx.caret_buffer <= h.range.end)
                || (!ctx.selection_buffer.is_empty()
                    && ctx.selection_buffer.start <= h.range.end
                    && ctx.selection_buffer.end >= h.range.start)
        });

    let show_controls = is_active || mode == InlineDiffViewMode::Split || compare_expanded;
    let wk = ctx.wk;
    let wk_keep = wk.clone();
    let wk_rev = wk.clone();

    // Quiet single-line floating action row shown ONLY on the active focused change
    // (or expanded comparison), with zero `+X -Y` colored pill badges (#583 + #585 §4).
    let build_quiet_action_row = || {
        let mut caption_parts = vec![client_name.clone()];
        if strategy == AdaptiveDiffStrategy::HeavyRewriteClean {
            caption_parts.push(crate::i18n::tr("review.heavy_rewrite_note"));
        } else if strategy == AdaptiveDiffStrategy::PureInsertion {
            caption_parts.push(crate::i18n::tr("review.pure_addition"));
        } else if strategy == AdaptiveDiffStrategy::PureDeletion {
            caption_parts.push(crate::i18n::tr("review.pure_deletion"));
        }
        let meta = text(caption_parts.join(" · "))
            .font(theme.caption)
            .color(theme.muted);

        let mut btns = row()
            .min_w(0.0)
            .shrink()
            .flex_wrap()
            .items_center()
            .gap(4.0);

        // On heavy rewrite or in-place prose, offer a 1-click "Compare original" toggle.
        if mode == InlineDiffViewMode::Inline
            && matches!(
                strategy,
                AdaptiveDiffStrategy::HeavyRewriteClean | AdaptiveDiffStrategy::InPlaceEditorial
            )
        {
            let cmp_label = crate::i18n::tr(if compare_expanded {
                "review.hide_comparison"
            } else {
                "review.compare_original"
            });
            btns = btns.child(
                crate::ui_kit::action_chip_tx(
                    format!("{key_prefix}agent-hunk-compare-toggle-{first_id}"),
                    cmp_label,
                    crate::ui_kit::Tone::Subtle,
                    compare_expanded,
                    false,
                    theme,
                    move |s: &mut WorkbenchState, tx| {
                        tx.instant();
                        crate::workbench_host::inline_review_toggle_compare_expanded(s, nav_target);
                    },
                )
                .h(20.0)
                .preserve_focus_on_press(true),
            );
        }

        // Source / Rendered toggle when comparing or inspecting rich blocks.
        if mode == InlineDiffViewMode::Split
            || compare_expanded
            || matches!(
                strategy,
                AdaptiveDiffStrategy::VisualMedia
                    | AdaptiveDiffStrategy::StructuredTable
                    | AdaptiveDiffStrategy::CodeLineDiff
            )
        {
            let toggle_label = crate::i18n::tr(if source_mode {
                "review.view_rendered"
            } else {
                "review.view_source"
            });
            btns = btns.child(
                crate::ui_kit::action_chip_tx(
                    format!("{key_prefix}agent-hunk-view-toggle-{first_id}"),
                    toggle_label,
                    crate::ui_kit::Tone::Subtle,
                    source_mode,
                    false,
                    theme,
                    move |s: &mut WorkbenchState, tx| {
                        tx.instant();
                        crate::workbench_host::inline_review_toggle_source_mode(s, nav_target);
                    },
                )
                .h(20.0)
                .preserve_focus_on_press(true),
            );
        }

        // Discard / Accept work in Reading mode too (#585 §5.3) and auto-advance (#585 §5.1)!
        btns = btns
            .child(
                crate::ui_kit::action_chip_tx(
                    format!("{key_prefix}agent-hunk-revert-{first_id}"),
                    crate::i18n::tr("review.inline_undo"),
                    crate::ui_kit::Tone::Danger,
                    false,
                    false,
                    theme,
                    wk_rev.on_tx(move |s, k, tx| {
                        let _ = crate::workbench_host::inline_review_revert_hunks_and_advance(
                            s,
                            k,
                            &ids_revert,
                            tx,
                        );
                    }),
                )
                .h(20.0)
                .preserve_focus_on_press(true),
            )
            .child(
                crate::ui_kit::action_chip_tx(
                    format!("{key_prefix}agent-hunk-keep-{first_id}"),
                    crate::i18n::tr("review.inline_keep"),
                    crate::ui_kit::Tone::Primary,
                    true,
                    false,
                    theme,
                    wk_keep.on_tx(move |s, k, tx| {
                        let _ = crate::workbench_host::inline_review_keep_hunks_and_advance(
                            s, k, &ids_keep, tx,
                        );
                    }),
                )
                .h(20.0)
                .preserve_focus_on_press(true),
            );

        row()
            .key(format!("{key_prefix}agent-hunk-actions-{first_id}"))
            .w_full()
            .min_w(0.0)
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(6.0)
            .pb(2.0)
            .child(meta)
            .child(btns)
    };

    let mut wrap = col()
        .key(format!("{key_prefix}agent-hunk-card-{first_id}"))
        .motion(rune::Spring::NONE)
        .instant_changes()
        .w_full()
        .min_w(0.0)
        .gap(4.0);

    // Non-active hunks in Editorial mode stay completely open & borderless (#583 + #585 §4):
    // no 2px left rail, no divider rule, no stacked card chrome. Clicking focuses the hunk.
    if show_controls {
        wrap = wrap.child(build_quiet_action_row());
    } else {
        wrap = wrap
            .role("region")
            .label(format!(
                "{} · {}",
                client_name,
                crate::i18n::tr("review.inline_mode_inline")
            ))
            .on_press(move |s: &mut WorkbenchState, tx: &mut rune::Tx| {
                tx.instant();
                crate::workbench_host::inline_review_focus_target(s, nav_target);
            });
    }

    let viewport_width = ctx
        .host
        .with_window(ctx.wk.as_str(), |w| w.sub.viewport_width)
        .unwrap_or(ctx.avail_width);

    match mode {
        InlineDiffViewMode::Inline => {
            if compare_expanded || source_mode {
                if let Some(deleted_strip) = build_open_deleted_strip(
                    ctx,
                    first_id,
                    &before_md,
                    &after_md,
                    &ops,
                    source_mode,
                    theme,
                ) {
                    wrap = wrap.child(deleted_strip);
                }
                return wrap.child(block_el);
            }
            match effective_strategy {
                AdaptiveDiffStrategy::InPlaceEditorial => {
                    if !caret_inside {
                        let env = super::visual_diff_islands::VisualDiffEnv {
                            host: ctx.host,
                            sheet: &ctx.sheet,
                            theme,
                            scale: ctx.scale,
                            avail_width: ctx.avail_width,
                            key_prefix,
                        };
                        let style = crate::diff_ui::EditorialDiffStyle::inline_review(theme);
                        if let Some(inline_prose) =
                            super::editorial_inline::render_in_place_editorial_prose(
                                &env,
                                &format!("{key_prefix}agent-hunk-diff-{first_id}"),
                                &before_md,
                                &after_md,
                                style,
                                ctx.avail_width.max(200.0),
                                nav_target,
                            )
                        {
                            return wrap.child(
                                col()
                                    .key(format!("{key_prefix}agent-hunk-diff-{first_id}"))
                                    .w_full()
                                    .min_w(0.0)
                                    .child(inline_prose),
                            );
                        }
                    }
                    if let Some(deleted_strip) = build_open_deleted_strip(
                        ctx, first_id, &before_md, &after_md, &ops, false, theme,
                    ) {
                        wrap = wrap.child(deleted_strip);
                    }
                    wrap.child(block_el)
                }
                AdaptiveDiffStrategy::PureInsertion => {
                    let style = crate::diff_ui::EditorialDiffStyle::inline_review(theme);
                    wrap.child(
                        col()
                            .w_full()
                            .min_w(0.0)
                            .radius(4.0)
                            .fill(style.ins_bg.alpha(0.55))
                            .child(block_el),
                    )
                }
                AdaptiveDiffStrategy::PureDeletion => {
                    if let Some(deleted_strip) = build_open_deleted_strip(
                        ctx, first_id, &before_md, &after_md, &ops, false, theme,
                    ) {
                        wrap = wrap.child(deleted_strip);
                    }
                    wrap.child(block_el)
                }
                AdaptiveDiffStrategy::HeavyRewriteClean => {
                    // Heavy rewrite (>= 40% or multi-block): show clean rendered new prose
                    // with zero red/green word mosaic! User clicks "Compare original" if desired.
                    let style = crate::diff_ui::EditorialDiffStyle::inline_review(theme);
                    wrap.child(
                        col()
                            .key(format!("{key_prefix}agent-hunk-diff-{first_id}"))
                            .w_full()
                            .min_w(0.0)
                            .radius(4.0)
                            .fill(style.ins_bg.alpha(0.28))
                            .child(block_el),
                    )
                }
                AdaptiveDiffStrategy::VisualMedia
                | AdaptiveDiffStrategy::StructuredTable
                | AdaptiveDiffStrategy::CodeLineDiff => {
                    if let Some(deleted_strip) = build_open_deleted_strip(
                        ctx, first_id, &before_md, &after_md, &ops, false, theme,
                    ) {
                        wrap = wrap.child(deleted_strip);
                    }
                    wrap.child(block_el)
                }
            }
        }
        InlineDiffViewMode::Split => {
            if viewport_width >= SIDE_BY_SIDE_VIEWPORT_MIN_WIDTH
                && ctx.avail_width >= SIDE_BY_SIDE_MIN_WIDTH
                && !spans_multiple_blocks
            {
                wrap.child(build_open_split_comparison(
                    ctx,
                    first_id,
                    &before_md,
                    &after_md,
                    &ops,
                    source_mode,
                    block_el,
                    theme,
                ))
            } else {
                if let Some(deleted_strip) = build_open_deleted_strip(
                    ctx,
                    first_id,
                    &before_md,
                    &after_md,
                    &ops,
                    source_mode,
                    theme,
                ) {
                    wrap = wrap.child(deleted_strip);
                }
                wrap.child(block_el)
            }
        }
        InlineDiffViewMode::Clean => wrap.child(block_el),
    }
}
