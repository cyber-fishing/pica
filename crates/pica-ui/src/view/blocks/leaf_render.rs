//! Default text leaf rendering, callout headers, and semantic block wrapper finalization.

#[allow(unused_imports)]
use super::super::{chrome_tabs::*, document::*, launcher::*, leaves::*, *};
#[allow(unused_imports)]
use super::{
    BlockControl, DisplayChange, containers::*, cow_conflicts::*, leaf_islands::*,
    math_wrappers::*, review_media::*, semantic::*, staged_proposals::*, table_code::*,
};

#[allow(clippy::too_many_arguments)]
pub(super) fn render_default_leaf(
    ctx: &BlockRenderCtx<'_>,
    block: &BlockSnapshot,
    leaf: &LeafSnapshot,
    leaf_revealed: bool,
    block_is_quote: bool,
    display: LeafDisplay,
    leaf_diags: &[LeafDiagEntry],
    overlays: &mut Option<&mut Vec<El>>,
) -> El {
    let is_live = ctx.is_live;
    let (leaf_embeds, is_standalone_media) = if ctx.note_media_enabled {
        leaf_media_embeds(ctx.document, leaf)
    } else {
        (Vec::new(), false)
    };

    if is_standalone_media
        && let Some(embed) = leaf_embeds.first()
        && (!leaf_revealed || ctx.selection_buffer == embed.node_range)
    {
        let media_cbs = make_media_callbacks(ctx);
        let (card, is_player) = render_media_embed_card(ctx, embed, &media_cbs);
        return if is_player {
            card
        } else {
            col()
                .key(format!(
                    "{}{}",
                    ctx.key_prefix,
                    crate::document::indexed_leaf_key(block.index, leaf.index)
                ))
                .w_full()
                .radius(8.0)
                .fill(if ctx.selection_buffer == embed.node_range {
                    ctx.theme.accent.alpha(0.10)
                } else {
                    Color::TRANSPARENT
                })
                .child(card)
        };
    }

    let inline_tools = is_live
        && !ctx.state.window.syntax_studio.is_open()
        && !crate::workbench_chrome::actions::focused(ctx.state.window)
        && (ctx.policy.is_read_only() || !object_inspector_visible(ctx.state.window));
    let code_lang_picker = if inline_tools
        && !ctx.policy.is_read_only()
        && let LeafKind::CodeBlock { language } = &leaf.kind
        && code_actions::code_node(ctx.document, block.index, &leaf.content_range)
            .is_some_and(|node| node.kind() == pica_markdown::SyntaxKind::FencedCodeBlock)
    {
        let rel_off = leaf
            .content_range
            .start
            .get()
            .saturating_sub(block.range.start.get());
        Some((ctx.id, rel_off, language.clone().unwrap_or_default()))
    } else {
        None
    };
    let code_overlay = if is_live && matches!(leaf.kind, LeafKind::CodeBlock { .. }) {
        let mut overlay = code_actions::overlay(
            ctx.state.window,
            ctx.id,
            ctx.document.revision(),
            block.index,
            block.range.start,
            &leaf.content_range,
        );
        if ctx.active_find_in(&leaf.range) {
            overlay.folded = false;
        }
        Some(overlay)
    } else {
        None
    };
    let source_start_line =
        (!is_live).then(|| ctx.document.text().offset_to_point(leaf.range.start).row as usize + 1);
    let mut base = leaf_element(
        ctx.key_prefix,
        block.index,
        block.range.start,
        leaf,
        display,
        ctx.theme,
        &ctx.sheet,
        is_live,
        leaf_revealed,
        block_is_quote,
        ctx.caret.clone(),
        leaf_diags,
        Some(ctx.wk.as_str()),
        (ctx.id, ctx.pane_id),
        inline_tools,
        code_lang_picker,
        code_overlay,
        source_start_line,
        ctx.typography.font_family.as_deref(),
    );
    if ctx.math_enabled
        && is_live
        && leaf_revealed
        && let Some(ov) = overlays.as_deref_mut()
    {
        mount_live_math_edit_previews(ctx, block.index, leaf, ov);
    }
    if !leaf_embeds.is_empty() {
        let media_cbs = make_media_callbacks(ctx);
        let mut stack = col().w_full().gap(8.0).child(base);
        for embed in &leaf_embeds {
            let (card, _) = render_media_embed_card(ctx, embed, &media_cbs);
            stack = stack.child(card);
        }
        base = stack;
    }
    base
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_callout_title_row(
    ctx: &BlockRenderCtx<'_>,
    block: &BlockSnapshot,
    leaf: &LeafSnapshot,
    kind: &str,
    callout_fold: Option<bool>,
    callout_fold_key: Option<&str>,
    callout_is_collapsed: bool,
    empty_callout_title: bool,
    rendered_leaf: El,
) -> El {
    let theme = ctx.theme;
    let family = CalloutFamily::from_kind(kind);
    let (accent, _) = theme.callout_colors(family);
    let title_content = if empty_callout_title {
        let blk_idx = block.index;
        let rel_off = leaf
            .content_range
            .start
            .get()
            .saturating_sub(block.range.start.get());
        text(callout_default_title(kind))
            .key(format!(
                "{}{}",
                ctx.key_prefix,
                crate::document::indexed_leaf_key(block.index, leaf.index)
            ))
            .font(TextStyle::new(theme.label_sm.size, 620.0).lh(theme.label_sm.line_height))
            .color(accent)
            .cursor(Cursor::Pointer)
            .on_press(move |s: &mut WorkbenchState, tx: &mut rune::Tx| {
                focus_block_offset(s, tx, blk_idx, rel_off);
            })
    } else {
        rendered_leaf
    };
    let mut title_row = row()
        .w_full()
        .gap(8.0)
        .items_center()
        .child(el().grow(1.0).min_w(0.0).child(title_content));
    if callout_fold.is_some() {
        let control = BlockControl {
            id: ctx.id,
            revision: ctx.document.revision(),
            fold_key: callout_fold_key.map(str::to_owned),
        };
        let blk_idx_fold = block.index;
        let next_collapsed = !callout_is_collapsed;
        let chevron = if callout_is_collapsed { "▸" } else { "▾" };
        let toggle_btn = crate::ui_kit::button_base(
            format!("{}callout-fold-b{blk_idx_fold}", ctx.key_prefix),
            if callout_is_collapsed {
                "Expand callout"
            } else {
                "Collapse callout"
            },
            theme,
        )
        .size(22.0, 22.0)
        .center()
        .radius(4.0)
        .on_press(ctx.wk.on_tx(move |s, k, tx| {
            control.apply(
                s,
                k,
                blk_idx_fold,
                DisplayChange::Callout(next_collapsed),
                tx,
            );
        }))
        .child(
            text(chevron)
                .font(theme.label_sm)
                .color(accent)
                .a11y_hidden(),
        );
        title_row = title_row.child(toggle_btn);
    }
    title_row
}

#[allow(clippy::too_many_arguments)]
pub(super) fn finalize_block_wrapper(
    ctx: &BlockRenderCtx<'_>,
    block: &BlockSnapshot,
    root_block_key: String,
    mut block_element: El,
    outer: &OutermostBlockContainer,
    block_level_hunks: &[&crate::agent_inline_review::InlineHunkSnapshot],
    active_hunk_id: Option<u64>,
    inline_diff_mode: crate::agent_inline_review::InlineDiffViewMode,
    collapsed_blank_only: bool,
    all_blank_leaves: bool,
    inside_expanded_details: bool,
    is_blank_block: bool,
) -> El {
    let theme = ctx.theme;
    let is_live = ctx.is_live;
    let mut outer_box = block
        .leaves
        .first()
        .map_or(ctx.sheet.paragraph, |l| ctx.sheet.block_for_leaf(&l.kind));
    if let Some(ref kind) = outer.callout_kind {
        let family = CalloutFamily::from_kind(kind);
        let (accent, default_fill) = theme.callout_colors(family);
        let cb = ctx.sheet.callout;
        outer_box = cb;
        let fill = cb.background.unwrap_or(default_fill);
        let mut card = col()
            .w_full()
            .min_w(0.0)
            .px(cb.padding_x)
            .py(cb.padding_y)
            .radius(cb.radius)
            .fill(fill);
        if cb.border_left > 0.0 {
            card = card.border_sides([0.0, 0.0, 0.0, cb.border_left], accent.alpha(0.50));
        }
        block_element = card.child(block_element);
    } else if outer.is_quote {
        let qb = ctx.sheet.quote;
        outer_box = qb;
        let mut q = col()
            .w_full()
            .min_w(0.0)
            .pl(qb.padding_x)
            .pr(qb.padding_x.min(16.0))
            .py(qb.padding_y)
            .radius(qb.radius);
        if let Some(bg) = qb.background {
            q = q.fill(bg);
        }
        if qb.border_left > 0.0 {
            q = q.border_sides([0.0, 0.0, 0.0, qb.border_left], qb.accent_color);
        }
        block_element = q.child(block_element);
    }
    if !block_level_hunks.is_empty() {
        let is_active =
            active_hunk_id.is_some_and(|aid| block_level_hunks.iter().any(|h| h.id == aid));
        block_element = wrap_block_with_inline_review(
            ctx.key_prefix,
            block_element,
            block_level_hunks,
            is_active,
            ctx.policy.is_read_only(),
            inline_diff_mode,
            ctx.avail_width,
            theme,
        );
    }
    let block_conflicts: Vec<&crate::agent_inline_review::InlineConflictSnapshot> = ctx
        .inline_conflicts
        .iter()
        .filter(|c| range_anchor_block(ctx.document, &c.range) == block.index)
        .collect();
    if !block_conflicts.is_empty() {
        block_element = wrap_block_with_merge_conflicts(
            ctx.key_prefix,
            block_element,
            &block_conflicts,
            ctx.policy.is_read_only(),
            theme,
        );
    }
    let block_proposals: Vec<&crate::agent_inline_review::InlineProposalHunkSnapshot> = ctx
        .inline_proposals
        .iter()
        .filter(|p| range_anchor_block(ctx.document, &p.range) == block.index)
        .collect();
    if !block_proposals.is_empty() {
        block_element = wrap_block_with_staged_proposals(
            ctx.key_prefix,
            ctx.wk,
            block_element,
            &block_proposals,
            ctx.host.app.inline_review.active_proposal_target(),
            ctx.policy.is_read_only(),
            inline_diff_mode,
            ctx.avail_width,
            theme,
        );
    }
    let is_plain_live_paragraph = is_live
        && !ctx.policy.is_read_only()
        && !all_blank_leaves
        && !ctx.sheet.paragraph_margin_bottom_explicit
        && outer.callout_kind.is_none()
        && !outer.is_quote
        && ctx.document.syntax().top_level_kind(block.index)
            == Some(pica_markdown::SyntaxKind::Paragraph)
        && ctx.sheet.paragraph.background.is_none()
        && ctx.sheet.paragraph.border_left == 0.0;
    let (is_first_visible, prev_mb) = ctx.sheet.preceding_block_margin_bottom(
        ctx.document.syntax(),
        ctx.document.text(),
        block.index,
        ctx.policy,
        ctx.frontmatter_card_shown,
        ctx.typography.paragraph_spacing.max(0.0),
    );
    let mt = if is_live && !collapsed_blank_only && !all_blank_leaves {
        outer_box.collapsed_margin_top(is_first_visible, prev_mb)
    } else {
        0.0
    };
    let mb = if is_live && !collapsed_blank_only && !all_blank_leaves && !is_plain_live_paragraph {
        outer_box.margin_bottom
    } else {
        0.0
    };
    // A live blank line already provides a full, editable line of whitespace.
    // Count it towards the surrounding margins instead of moving the caret.
    let absorb_blank = |index, margin: f32| {
        if ctx.policy == pica_editor::ProjectionPolicy::LiveWysiwyg
            && ctx.document.syntax().top_level_kind(index)
                == Some(pica_markdown::SyntaxKind::BlankLines)
        {
            (margin - ctx.sheet.paragraph.font.line_px() * 0.5).max(0.)
        } else {
            margin
        }
    };
    let mt = absorb_blank(block.index.saturating_sub(1), mt);
    let mb = absorb_blank(block.index + 1, mb);
    if inside_expanded_details {
        block_element = col()
            .w_full()
            .min_w(0.0)
            .pl(14.0)
            .border_sides([0.0, 0.0, 0.0, 2.0], theme.rule.alpha(0.6))
            .child(block_element);
    }
    let studio_wrap = ctx.state.window.syntax_studio.is_open() && !is_blank_block;
    let block_inner = if mt > 0.0 || mb > 0.0 || !block_level_hunks.is_empty() {
        col().w_full().pt(mt).pb(mb).child(block_element)
    } else {
        block_element
    };
    if studio_wrap {
        use crate::style_customizer::SyntaxStyleTarget as Style;
        use crate::syntax_studio::StudioSelection;
        use pica_markdown::SyntaxKind;
        let style = match ctx.document.syntax().top_level_kind(block.index) {
            Some(SyntaxKind::Callout) => Style::Callout,
            Some(SyntaxKind::BlockQuote) => Style::Quote,
            Some(SyntaxKind::Table) => Style::Table,
            _ => match block.leaves.first().map(|l| &l.kind) {
                Some(LeafKind::Heading { level: 1 }) => Style::H1,
                Some(LeafKind::Heading { level: 2 }) => Style::H2,
                Some(LeafKind::Heading { level: 3 }) => Style::H3,
                Some(LeafKind::MathBlock) => Style::MathBlock,
                Some(LeafKind::CodeBlock { .. }) => Style::CodeBlock,
                _ => Style::Paragraph,
            },
        };
        let selected = ctx.state.window.syntax_studio.selection == StudioSelection::Builtin(style);
        let mut target = col()
            .key(root_block_key)
            .w_full()
            .min_w(0.)
            .role("button")
            .label(style.label())
            .radius(5.)
            .child(block_inner.inert());
        if selected && style != Style::Paragraph {
            target = target.outline(1., 3., theme.accent.alpha(0.22));
        }
        return target
            .cursor(rune::Cursor::Pointer)
            .hover(theme.accent.alpha(0.055))
            .on_press(
                ctx.wk
                    .on_win(move |w| w.syntax_studio.select(StudioSelection::Builtin(style))),
            );
    }
    let block_root = block_inner.key(root_block_key).motion(rune::Spring::NONE);
    if is_blank_block {
        block_root.no_scroll_anchor()
    } else {
        block_root
    }
}
