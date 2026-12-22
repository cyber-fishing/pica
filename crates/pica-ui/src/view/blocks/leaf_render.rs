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
    caret_here: bool,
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

    if is_standalone_media && let Some(embed) = leaf_embeds.first() {
        let media_cbs = make_media_callbacks(ctx);
        let (card, is_player) = render_media_embed_card(ctx, embed, &media_cbs);
        return if is_player {
            card
        } else {
            let key = format!(
                "{}{}",
                ctx.key_prefix,
                crate::document::indexed_leaf_key(block.index, leaf.index)
            );
            let stem = format!("{}image-b{}-{}", ctx.key_prefix, block.index, leaf.index);
            wrap_image_object_card(ctx, block.index, embed, key, stem, caret_here, card)
        };
    }

    let is_locked_live_code = is_live
        && matches!(leaf.kind, LeafKind::CodeBlock { .. })
        && (!leaf_revealed
            || crate::rich_editor::has_closing_code_fence(
                ctx.document.text().slice(leaf.range.clone()).as_ref(),
            ));
    let effective_leaf_revealed = if is_locked_live_code {
        false
    } else {
        leaf_revealed
    };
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
    let code_rich_actions = if is_live && let LeafKind::CodeBlock { language } = &leaf.kind {
        let blk_idx = block.index;
        let target_off = leaf.content_range.start;
        let edit_active = ctx
            .state
            .window
            .sub
            .rich_editor
            .active_range_for(ctx.id)
            .is_some_and(|r| r.start < leaf.range.end && r.end > leaf.range.start);
        let can_edit = !ctx.policy.is_read_only();
        let body_export = extract_code_body_text(ctx.document, block.index, leaf);
        let ext = super::object_toolbar::code_language_extension(language.as_deref().unwrap_or(""));
        let export_name = format!("snippet-{}.{ext}", block.index + 1);
        let wk_edit = ctx.wk.clone();
        let wk_export = ctx.wk.clone();
        let bar = super::object_toolbar::rich_object_icon_bar(
            super::object_toolbar::RichObjectBarSpec {
                key_stem: format!("{}code-b{}-{}", ctx.key_prefix, block.index, leaf.index),
                edit_active,
                visible_at_rest: caret_here || edit_active,
                copied: false,
                edit_tip: crate::i18n::tr("editor.edit_object"),
                copy_tip: crate::i18n::tr("editor.copy_source"),
                export_tip: crate::i18n::tr("editor.export_file"),
                on_edit: can_edit.then(|| {
                    wk_edit.on_tx(move |s, k, tx| {
                        let _ =
                            crate::rich_editor::open_rich_editor_at(s, k, blk_idx, target_off, tx);
                    })
                }),
                on_copy: None::<fn(&mut WorkbenchState, &mut rune::Tx)>,
                on_export: Some(wk_export.on_tx(move |_s, k, tx| {
                    crate::native_export::export_text_file(
                        body_export.clone(),
                        export_name.clone(),
                        ext.to_owned(),
                        k.to_owned(),
                        tx,
                    );
                })),
            },
            ctx.theme,
        );
        Some((caret_here || edit_active, bar))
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
        effective_leaf_revealed,
        block_is_quote,
        ctx.caret.clone(),
        leaf_diags,
        Some(ctx.wk.as_str()),
        (ctx.id, ctx.pane_id),
        inline_tools,
        code_lang_picker,
        code_overlay,
        code_rich_actions,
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
        for (embed_idx, embed) in leaf_embeds.iter().enumerate() {
            let (card, is_player) = render_media_embed_card(ctx, embed, &media_cbs);
            if is_player {
                stack = stack.child(card);
            } else {
                let key = format!(
                    "{}embed-img-b{}-{}-{embed_idx}",
                    ctx.key_prefix, block.index, leaf.index
                );
                let stem = format!(
                    "{}image-b{}-{}-e{embed_idx}",
                    ctx.key_prefix, block.index, leaf.index
                );
                stack = stack.child(wrap_image_object_card(
                    ctx,
                    block.index,
                    embed,
                    key,
                    stem,
                    false,
                    card,
                ));
            }
        }
        base = stack;
    }
    base
}

fn wrap_image_object_card(
    ctx: &BlockRenderCtx<'_>,
    blk_idx: usize,
    embed: &crate::rich_islands::MediaEmbed,
    box_key: String,
    key_stem: String,
    caret_here: bool,
    card: El,
) -> El {
    let selected = ctx.selection_buffer == embed.node_range || caret_here;
    let edit_active = ctx
        .state
        .window
        .sub
        .rich_editor
        .active_range_for(ctx.id)
        .is_some_and(|r| r.start < embed.node_range.end && r.end > embed.node_range.start);
    let node_start = embed.node_range.start;
    let can_edit = !ctx.policy.is_read_only();
    let raw_md = ctx
        .document
        .text()
        .slice(embed.node_range.clone())
        .into_owned();
    let doc_id = ctx.id;
    let dest_copy_img = embed.destination.clone();
    let dest_export = embed.destination.clone();
    let doc_path_export = ctx.doc_path.cloned();
    let wk_edit = ctx.wk.clone();
    let wk_copy_img = ctx.wk.clone();
    let wk_copy = ctx.wk.clone();
    let wk_export = ctx.wk.clone();
    let action_bar = super::object_toolbar::rich_object_icon_bar_with_copy_image(
        super::object_toolbar::RichObjectBarSpec {
            key_stem,
            edit_active,
            visible_at_rest: selected || edit_active,
            copied: false,
            edit_tip: crate::i18n::tr("editor.edit_object"),
            copy_tip: crate::i18n::tr("editor.copy_image_link"),
            export_tip: crate::i18n::tr("editor.export_image"),
            on_edit: can_edit.then(|| {
                wk_edit.on_tx(move |s, k, tx| {
                    let _ = crate::rich_editor::open_rich_editor_at(s, k, blk_idx, node_start, tx);
                })
            }),
            on_copy: Some(wk_copy.on_tx(move |s, k, tx| {
                tx.copy(raw_md.clone());
                if let Some(w) = s.windows.get_mut(k) {
                    w.sub.toasts.push_success(
                        crate::i18n::tr("editor.copied_code"),
                        tx.clock(),
                        Some(tx),
                    );
                }
            })),
            on_export: doc_path_export.map(|open_doc_path| {
                wk_export.on_tx(move |s, k, tx| {
                    if let Some(rel) = crate::rich_islands::local_destination(&dest_export)
                        && let Some(abs) = s
                            .workspace
                            .media_files(&open_doc_path)
                            .resolve_local_preview(rel)
                    {
                        let name = abs
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("image.png")
                            .to_owned();
                        crate::native_export::export_local_file_copy(
                            s,
                            abs,
                            name,
                            k.to_owned(),
                            tx,
                        );
                    } else {
                        s.toast_warning(k, crate::i18n::tr("editor.export_image"), tx);
                    }
                })
            }),
        },
        Some((
            crate::i18n::tr("editor.copy_image"),
            wk_copy_img.on_tx(move |s, k, tx| {
                let _ =
                    crate::rich_editor::copy_image_to_clipboard(s, k, doc_id, &dest_copy_img, tx);
            }),
        )),
        ctx.theme,
    );
    let mut box_el = col()
        .key(box_key)
        .hover_group()
        .w_full()
        .radius(8.0)
        .gap(2.0)
        .fill(if selected {
            ctx.theme.accent.alpha(0.08)
        } else {
            Color::TRANSPARENT
        });
    if selected || edit_active {
        box_el = box_el.border(1.0, ctx.theme.accent.alpha(0.55));
    }
    box_el
        .child(
            row()
                .w_full()
                .px(4.0)
                .pt(2.0)
                .items_center()
                .child(rune::spacer())
                .child(action_bar),
        )
        .child(card)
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
            .child(block_inner.inert().a11y_hidden());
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
