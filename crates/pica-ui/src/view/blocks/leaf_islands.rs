//! Rich island leaf builders (glossary, math, Mermaid, table) and inline leaf extras.

#[allow(unused_imports)]
use super::super::{chrome_tabs::*, document::*, launcher::*, leaves::*, *};
#[allow(unused_imports)]
use super::{
    containers::*, leaf_render::*, math_wrappers::*, review_media::*, semantic::*, table_code::*,
};

pub(super) fn render_glossary_leaf_card(
    ctx: &BlockRenderCtx<'_>,
    gl_block: &pica_markdown::GlossaryBlock,
) -> El {
    let doc_id = ctx.id;
    let expanded = ctx
        .state
        .window
        .sub
        .expanded_glossary_blocks
        .contains(&(doc_id, gl_block.block_index));
    crate::definitions::glossary_block_card::<WorkbenchState>(
        ctx.key_prefix,
        gl_block,
        expanded,
        ctx.policy.is_read_only(),
        ctx.theme,
        ctx.wk.on_action_tx(move |s, k, blk_idx, _| {
            s.with_window_mut(k, |w| {
                toggle_doc_block_flag(&mut w.sub.expanded_glossary_blocks, doc_id, blk_idx);
            });
        }),
        ctx.wk.on_action_tx(focus_fixed_offset),
        ctx.wk.on_tx(|s, k, tx| {
            let root = s.workspace.root().to_path_buf();
            s.with_window_mut(k, |w| {
                crate::window::shortcuts::capture_overlay_origin(w, tx);
                w.dismiss_competing_transient_modals(Some(
                    crate::ui_layers::ActiveModalLayer::GlossaryBrowser,
                ));
                let gdir = w
                    .settings_panel
                    .applied_settings()
                    .glossary
                    .global_dir_path();
                w.sub.schedule_glossary_reload(root, gdir);
                w.sub.glossary_browser.open_modal();
            });
            tx.focus_when_shown(crate::glossary_panel::GLOSSARY_SEARCH_KEY, false);
        }),
    )
}

pub(super) fn render_math_block_leaf(
    ctx: &BlockRenderCtx<'_>,
    block: &BlockSnapshot,
    leaf: &LeafSnapshot,
    caret_here: bool,
) -> El {
    let theme = ctx.theme;
    let body_owned = extract_block_math_body(ctx, leaf);
    let blk_idx = block.index;
    let rel_off = leaf
        .content_range
        .start
        .get()
        .saturating_sub(block.range.start.get());
    let target_off = leaf.content_range.start;
    let eq_label = ctx
        .math_block_numbers
        .get(&leaf.content_range.start.get())
        .or_else(|| ctx.math_block_numbers.get(&leaf.range.start.get()))
        .or_else(|| ctx.math_block_numbers.get(&block.range.start.get()))
        .map(String::as_str);
    let eq_key = eq_label.map(|_| {
        format!(
            "{}math-eq-num-b{}-{}",
            ctx.key_prefix, block.index, leaf.index
        )
    });
    let stable_id = ctx
        .state
        .window
        .virtual_height_table
        .borrow()
        .stable_id(ctx.id, block.index);
    let capture_key = format!(
        "{}math-capture-b{}-{}",
        ctx.key_prefix, block.index, leaf.index
    );
    let slot_key = format!("{}math-s{stable_id}-l{}", ctx.key_prefix, leaf.index);
    let math_inner = crate::rich_islands::math::block_math_element_styled_slot(
        &ctx.host.app.islands.math,
        Some(&slot_key),
        body_owned.as_str(),
        theme,
        &ctx.sheet,
        ctx.scale,
        eq_label,
        eq_key,
        Some(ctx.avail_width),
    )
    .key(capture_key);

    let edit_active = ctx
        .state
        .window
        .sub
        .rich_editor
        .active_range_for(ctx.id)
        .is_some_and(|r| r.start < leaf.range.end && r.end > leaf.range.start);
    let can_edit = !ctx.policy.is_read_only();
    let wk_edit = ctx.wk.clone();
    let wk_copy = ctx.wk.clone();
    let wk_export = ctx.wk.clone();
    let copy_src = body_owned.clone();
    let export_src = body_owned;
    let export_name = format!("formula-{}.svg", block.index + 1);
    let action_bar = super::object_toolbar::rich_object_icon_bar(
        super::object_toolbar::RichObjectBarSpec {
            key_stem: format!("{}math-b{}-{}", ctx.key_prefix, block.index, leaf.index),
            edit_active,
            visible_at_rest: caret_here || edit_active,
            copied: false,
            edit_tip: crate::i18n::tr("editor.edit_object"),
            copy_tip: crate::i18n::tr("editor.copy_source"),
            export_tip: crate::i18n::tr("editor.export_svg"),
            on_edit: can_edit.then(|| {
                wk_edit.on_tx(move |s, k, tx| {
                    let _ = crate::rich_editor::open_rich_editor_at(s, k, blk_idx, target_off, tx);
                })
            }),
            on_copy: Some(wk_copy.on_tx(move |s, k, tx| {
                tx.copy(copy_src.clone());
                if let Some(w) = s.windows.get_mut(k) {
                    w.sub.toasts.push_success(
                        crate::i18n::tr("editor.copied_code"),
                        tx.clock(),
                        Some(tx),
                    );
                }
            })),
            on_export: Some(wk_export.on_tx(move |s, k, tx| {
                match crate::rich_islands::render_math_svg(
                    export_src.as_str(),
                    true,
                    18.0,
                    theme.ink,
                ) {
                    Ok(svg) => crate::native_export::export_svg_file(
                        svg,
                        export_name.clone(),
                        k.to_owned(),
                        tx,
                    ),
                    Err(err) => s.toast_warning(k, err.to_string(), tx),
                }
            })),
        },
        theme,
    );
    let mut wrap = col()
        .key(format!(
            "{}{}",
            ctx.key_prefix,
            crate::document::stable_leaf_key(stable_id, leaf.index)
        ))
        .motion(rune::Spring::NONE)
        .instant_changes()
        .hover_group()
        .hover_delays(
            std::time::Duration::ZERO,
            std::time::Duration::from_millis(140),
        )
        .w_full()
        .min_w(0.0)
        .radius(6.0)
        .gap(2.0);
    if caret_here || edit_active {
        wrap = wrap.border(1.0, theme.accent.alpha(0.55));
    }
    wrap.child(
        row()
            .w_full()
            .px(4.0)
            .pt(2.0)
            .items_center()
            .child(rune::spacer())
            .child(action_bar),
    )
    .child(
        el().w_full()
            .min_w(0.0)
            .cursor(Cursor::Pointer)
            .on_press(move |s: &mut WorkbenchState, tx: &mut rune::Tx| {
                focus_block_offset(s, tx, blk_idx, rel_off);
            })
            .child(math_inner),
    )
}

pub(super) fn render_mermaid_leaf(
    ctx: &BlockRenderCtx<'_>,
    block: &BlockSnapshot,
    leaf: &LeafSnapshot,
    caret_here: bool,
) -> El {
    let code = extract_code_body_text(ctx.document, block.index, leaf);
    let doc_id = ctx.id;
    let pane_id = ctx.pane_id;
    let diagram_offset = leaf.content_range.start.get();
    let target_off = leaf.content_range.start;
    let stable_id = ctx
        .state
        .window
        .virtual_height_table
        .borrow()
        .stable_id(doc_id, block.index);
    let zoom_key =
        crate::rich_islands::MermaidZoomMap::diagram_key(doc_id, pane_id, diagram_offset);
    let elem_key = format!("{}mermaid-s{stable_id}-l{}", ctx.key_prefix, leaf.index);
    let zoom_lens = ctx.wk.lens(|w| &mut w.sub.mermaid_zoom);
    let current_zoom = ctx.state.window.sub.mermaid_zoom.get(&zoom_key);
    let blk_idx = block.index;
    let rel_off = leaf
        .content_range
        .start
        .get()
        .saturating_sub(block.range.start.get());
    let edit_active = ctx
        .state
        .window
        .sub
        .rich_editor
        .active_range_for(ctx.id)
        .is_some_and(|r| r.start < leaf.range.end && r.end > leaf.range.start);
    let can_edit = !ctx.policy.is_read_only();
    let wk_edit = ctx.wk.clone();
    let wk_copy = ctx.wk.clone();
    let wk_export = ctx.wk.clone();
    let copy_src = code.clone();
    let export_src = code.clone();
    let export_name = format!("diagram-{}.svg", block.index + 1);
    let theme = ctx.theme;
    let actions = super::object_toolbar::rich_object_icon_bar(
        super::object_toolbar::RichObjectBarSpec {
            key_stem: format!("{}mermaid-b{}-{}", ctx.key_prefix, block.index, leaf.index),
            edit_active,
            visible_at_rest: caret_here || edit_active,
            copied: false,
            edit_tip: crate::i18n::tr("editor.edit_object"),
            copy_tip: crate::i18n::tr("editor.copy_source"),
            export_tip: crate::i18n::tr("editor.export_svg"),
            on_edit: can_edit.then(|| {
                wk_edit.on_tx(move |s, k, tx| {
                    let _ = crate::rich_editor::open_rich_editor_at(s, k, blk_idx, target_off, tx);
                })
            }),
            on_copy: Some(wk_copy.on_tx(move |s, k, tx| {
                tx.copy(copy_src.clone());
                if let Some(w) = s.windows.get_mut(k) {
                    w.sub.toasts.push_success(
                        crate::i18n::tr("editor.copied_code"),
                        tx.clock(),
                        Some(tx),
                    );
                }
            })),
            on_export: Some(wk_export.on_tx(move |s, k, tx| {
                match crate::rich_islands::render_mermaid_svg(export_src.as_str(), theme) {
                    Ok(svg) => crate::native_export::export_svg_file(
                        svg,
                        export_name.clone(),
                        k.to_owned(),
                        tx,
                    ),
                    Err(err) => s.toast_warning(k, err, tx),
                }
            })),
        },
        theme,
    );
    let card = ctx
        .host
        .app
        .islands
        .mermaid
        .render_zoomable_card_with_actions::<WorkbenchState>(
            &elem_key,
            &code,
            theme,
            ctx.avail_width,
            current_zoom,
            move |s| zoom_lens(s).get_mut_for(doc_id, pane_id, diagram_offset),
            Some(move |s: &mut WorkbenchState, tx: &mut rune::Tx| {
                focus_block_offset(s, tx, blk_idx, rel_off);
            }),
            actions,
        );
    let mut outer = col()
        .key(format!(
            "{}{}",
            ctx.key_prefix,
            crate::document::stable_leaf_key(stable_id, leaf.index)
        ))
        .motion(rune::Spring::NONE)
        .instant_changes()
        .hover_group()
        .hover_delays(
            std::time::Duration::ZERO,
            std::time::Duration::from_millis(140),
        )
        .w_full()
        .min_w(0.0)
        .radius(6.0);
    if caret_here || edit_active {
        outer = outer.border(1.0, theme.accent.alpha(0.55));
    }
    outer.child(card)
}

pub(super) fn try_render_table_leaf(
    ctx: &BlockRenderCtx<'_>,
    block: &BlockSnapshot,
    leaf: &LeafSnapshot,
    leaf_revealed: bool,
    caret_rendered: &mut bool,
    overlays: &mut Option<&mut Vec<El>>,
) -> Option<El> {
    if !ctx.is_live || !matches!(leaf.kind, LeafKind::Table) {
        return None;
    }
    let table_view = TableView::at(ctx.document.syntax(), leaf.content_range.start)?;
    let active_cell_edit = if leaf_revealed {
        build_active_table_cell(ctx, block.index, leaf, &table_view)
    } else {
        None
    };
    let has_cross_table_selection = !ctx.selection_buffer.is_empty()
        && ctx.selection_buffer.start < leaf.range.end
        && ctx.selection_buffer.end > leaf.range.start;
    if leaf_revealed && active_cell_edit.is_none() && !has_cross_table_selection {
        return None;
    }
    if active_cell_edit.is_some() {
        *caret_rendered = true;
    }
    let proj_runs = leaf.to_editor_runs();
    let stable_id = ctx
        .state
        .window
        .virtual_height_table
        .borrow()
        .stable_id(ctx.id, block.index);
    let model = TableModel::from_table(
        ctx.document.text(),
        ctx.document.syntax(),
        &table_view,
        &proj_runs,
        ctx.document.revision(),
        ctx.key_prefix,
    )
    .with_stable_block_id(stable_id, ctx.document.syntax(), ctx.key_prefix);
    let mut callbacks = make_table_callbacks(ctx.wk, ctx.id, ctx.pane_id, ctx.document.revision());
    callbacks.inspector_trigger = object_inspector_visible(ctx.state.window);
    let table_math = ctx
        .math_enabled
        .then_some(crate::rich_islands::TableMathContext {
            store: &ctx.host.app.islands.math,
            scale: ctx.scale,
        });
    let table_media = ctx
        .note_media_enabled
        .then_some(crate::rich_islands::TableMediaContext {
            store: &ctx.host.app.islands.media,
            doc_rel: ctx.doc_rel,
        });
    let table_selection = (!ctx.selection_buffer.is_empty()).then_some(&ctx.selection_buffer);
    let allow_operations = ctx.table_ops_enabled && ctx.key_prefix.is_empty();
    let table_pres = if ctx.host.is_workspace_session(ctx.wk) {
        ctx.state
            .window
            .sub
            .sidecar
            .for_document(ctx.id)
            .and_then(|s| s.table_for_range(&model.range))
            .map(|lk| TablePresentationContext {
                table_key: lk.table_key,
                presentation: lk.presentation,
                live_resize: ctx
                    .state
                    .window
                    .sub
                    .table_resize_preview
                    .as_ref()
                    .filter(|(tk, _, _)| tk == lk.table_key)
                    .map(|(_, c, w)| (*c, *w)),
                can_persist: allow_operations,
            })
    } else {
        None
    };
    let inactive_menu = crate::rich_islands::TableMenuState::default();
    let table_menu = if ctx.key_prefix.is_empty() {
        &ctx.state.window.sub.table_menu
    } else {
        &inactive_menu
    };
    let allow_table_popover =
        crate::ui_layers::resolve_active_popover(ctx.host, ctx.state.window, ctx.wk)
            == Some(crate::ui_layers::ActivePopoverLayer::TableMenu);
    let table_el = table_island_view_with_edit(
        model,
        [
            ctx.avail_width,
            ctx.state
                .window
                .last_window_size
                .map_or(720., |size| size[1]),
        ],
        table_menu,
        ctx.theme,
        callbacks,
        if allow_table_popover {
            overlays.as_deref_mut()
        } else {
            None
        },
        allow_operations,
        active_cell_edit.as_ref(),
        table_math,
        table_media,
        Some(ctx.glossary),
        Some(&ctx.sheet),
        table_selection,
        table_pres,
    );
    if active_cell_edit.is_some()
        && ctx.math_enabled
        && let Some(ov) = overlays.as_deref_mut()
    {
        mount_live_math_edit_previews(ctx, block.index, leaf, ov);
    }
    Some(table_el)
}

pub(super) type LeafDiagEntry = (
    usize,
    Range<BufferOffset>,
    pica_markdown::DiagnosticSeverity,
    &'static str,
    String,
);

pub(super) struct LeafInlineExtras {
    pub(super) code_highlights: Option<Vec<(Range<BufferOffset>, Color)>>,
    pub(super) inline_anchors: Vec<(BufferOffset, f32, El)>,
    pub(super) inline_images: Vec<(Range<BufferOffset>, rune::InlineImage)>,
    pub(super) inline_replacements: Vec<(Range<BufferOffset>, f32, f32, f32, El)>,
    pub(super) leaf_diags: Vec<LeafDiagEntry>,
}

pub(super) fn collect_leaf_inline_extras(
    ctx: &BlockRenderCtx<'_>,
    block: &BlockSnapshot,
    leaf: &LeafSnapshot,
    block_is_quote: bool,
) -> LeafInlineExtras {
    let theme = ctx.theme;
    let is_live = ctx.is_live;

    // Tree-sitter fenced-code highlight spans (when enabled & ready).
    let stable_id = ctx.block_stable_id(block.index);
    let code_highlights: Option<Vec<(Range<BufferOffset>, Color)>> = if ctx.highlight_enabled
        && let LeafKind::CodeBlock {
            language: Some(lang),
        } = &leaf.kind
    {
        extract_fenced_code_source(ctx.document, block.index, leaf).and_then(|src| {
            let (_, slot) = ctx.host.app.islands.highlight.lookup_for_owner_in_block(
                ctx.id,
                stable_id,
                &src,
                lang,
                ctx.document.revision(),
            )?;
            match slot {
                HighlightSlot::Ready(scopes) => Some(
                    scopes
                        .iter()
                        .flat_map(|sp| src.map_scope(&sp.range, sp.scope))
                        .map(|b| (b.range, theme.syntax.code_scope_color(b.scope, theme.ink)))
                        .collect(),
                ),
                _ => None,
            }
        })
    } else {
        None
    };

    let host_font_sz = leaf_font(leaf, is_live, block_is_quote, theme, &ctx.sheet).size;
    let mut inline_anchors: Vec<(BufferOffset, f32, El)> = Vec::new();
    let mut inline_images: Vec<(Range<BufferOffset>, rune::InlineImage)> = Vec::new();
    let mut inline_replacements: Vec<(Range<BufferOffset>, f32, f32, f32, El)> = Vec::new();

    if ctx.math_enabled && is_live {
        let raw_runs = leaf.to_editor_runs();
        let leaf_math_size = ctx.sheet.inline_math_size(&leaf.kind);
        let leaf_math_color = ctx.sheet.block_for_leaf(&leaf.kind).color;
        for (span_idx, sp) in inline_math_spans(ctx.document.text(), &raw_runs)
            .into_iter()
            .enumerate()
        {
            if !ctx.policy.is_read_only() && range_touches_reveal(&sp.range, ctx.reveal) {
                let anchor_key = format!(
                    "{}math-inline-anchor-b{}-l{}-s{span_idx}",
                    ctx.key_prefix, block.index, leaf.index
                );
                let ah = host_font_sz.max(1.0);
                inline_anchors.push((
                    sp.range.start,
                    ah,
                    el().key(anchor_key).size(0.0, ah).a11y_hidden(),
                ));
                continue;
            }
            let body_src = ctx.document.text().slice(sp.body.clone()).to_string();
            let span_has_newline = ctx.document.text().slice(sp.range.clone()).contains('\n');
            if !span_has_newline {
                if let Some(img) = inline_math_image_sized_mode(
                    &ctx.host.app.islands.math,
                    &body_src,
                    sp.display,
                    leaf_math_size,
                    leaf_math_color,
                    ctx.scale,
                    false,
                ) {
                    inline_images.push((sp.range, img));
                }
                continue;
            }
            let Some((w, h, baseline, el)) = inline_math_box_sized_mode(
                &ctx.host.app.islands.math,
                &body_src,
                sp.display,
                leaf_math_size,
                leaf_math_color,
                ctx.scale,
                false,
            ) else {
                continue;
            };
            let blk_idx = block.index;
            let rel_off = sp.body.start.get().saturating_sub(block.range.start.get());
            let clickable = el.cursor(Cursor::Pointer).on_press(
                move |s: &mut WorkbenchState, tx: &mut rune::Tx| {
                    focus_block_offset(s, tx, blk_idx, rel_off);
                },
            );
            let math_key = format!(
                "{}inline-math-b{}-l{}-s{span_idx}",
                ctx.key_prefix, block.index, leaf.index
            );
            inline_replacements.push((
                sp.range,
                w + 4.0,
                h,
                baseline,
                row()
                    .key(math_key)
                    .motion(rune::Spring::NONE)
                    .px(2.0)
                    .items_center()
                    .child(clickable),
            ));
        }
    }

    if is_live
        && leaf
            .runs
            .iter()
            .any(|r| r.style.contains(RunStyle::FOOTNOTE_REF))
    {
        let cst_fn_ranges = footnote_ref_node_ranges(
            ctx.document.syntax(),
            ctx.document.text(),
            block.index,
            &leaf.range,
        );
        let fn_groups = group_footnote_ref_runs(&leaf.runs, &cst_fn_ranges);
        for (fn_idx, (fn_range, fn_raw)) in fn_groups.into_iter().enumerate() {
            if !ctx.policy.is_read_only() && range_touches_reveal(&fn_range, ctx.reveal) {
                continue;
            }
            let anchor_key = format!(
                "{}footnote-ref-b{}-l{}-{fn_idx}",
                ctx.key_prefix, block.index, leaf.index
            );
            let doc_id_fn = ctx.id;
            if let Some((w, h, baseline, pill)) =
                crate::definitions::footnote_chip_for_raw::<WorkbenchState>(
                    &fn_raw,
                    anchor_key,
                    Some(ctx.glossary),
                    host_font_sz,
                    theme,
                    ctx.wk.on_action_tx(move |s, k, pop, _| {
                        open_definition_popover(s, k, doc_id_fn, pop);
                    }),
                )
            {
                inline_replacements.push((fn_range, w, h, baseline, pill));
            }
        }
    }

    let leaf_diags = ctx
        .active_diags
        .iter()
        .enumerate()
        .filter(|(_, r)| {
            r.diagnostic.span.start < leaf.range.end && r.diagnostic.span.end > leaf.range.start
        })
        .map(|(idx, r)| {
            (
                idx,
                r.diagnostic.span.clone(),
                r.diagnostic.severity,
                r.diagnostic.code.as_str(),
                crate::i18n::diagnostic_message(&r.diagnostic),
            )
        })
        .collect();

    LeafInlineExtras {
        code_highlights,
        inline_anchors,
        inline_images,
        inline_replacements,
        leaf_diags,
    }
}
