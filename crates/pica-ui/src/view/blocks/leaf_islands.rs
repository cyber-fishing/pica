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
        ctx.wk.on_tx(|s, k, _| {
            let root = s.workspace.root().to_path_buf();
            s.with_window_mut(k, |w| {
                let gdir = w
                    .settings_panel
                    .applied_settings()
                    .glossary
                    .global_dir_path();
                w.sub.reload_glossary_now(&root, gdir.as_deref());
                w.sub.glossary_browser.open_modal();
            });
        }),
    )
}

pub(super) fn render_math_block_leaf(
    ctx: &BlockRenderCtx<'_>,
    block: &BlockSnapshot,
    leaf: &LeafSnapshot,
) -> El {
    let theme = ctx.theme;
    let body_owned = extract_block_math_body(ctx, leaf);
    let blk_idx = block.index;
    let rel_off = leaf
        .content_range
        .start
        .get()
        .saturating_sub(block.range.start.get());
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
    let export_cap_key = capture_key.clone();
    let export_name = format!("formula-{}.png", block.index + 1);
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
    let export_btn = crate::ui_kit::button_base(
        format!(
            "{}math-export-png-b{}-{}",
            ctx.key_prefix, block.index, leaf.index
        ),
        crate::i18n::tr("editor.export_png"),
        theme,
    )
    .help(crate::i18n::tr("editor.export_png"))
    .h(20.0)
    .px(6.0)
    .shrink_by(0.0)
    .items_center()
    .radius(4.0)
    .on_press(ctx.wk.on_tx(move |_s, k, tx| {
        crate::native_export::export_subtree_as_png(
            export_cap_key.clone(),
            export_name.clone(),
            k.to_owned(),
            tx,
        );
    }))
    .child(
        text("PNG")
            .font(theme.mono_xs)
            .color(theme.muted)
            .a11y_hidden(),
    );
    row()
        .key(format!(
            "{}{}",
            ctx.key_prefix,
            crate::document::indexed_leaf_key(block.index, leaf.index)
        ))
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .items_center()
        .child(
            el().grow(1.0)
                .min_w(0.0)
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut WorkbenchState, tx: &mut rune::Tx| {
                    focus_block_offset(s, tx, blk_idx, rel_off);
                })
                .child(math_inner),
        )
        .child(export_btn)
}

pub(super) fn render_mermaid_leaf(
    ctx: &BlockRenderCtx<'_>,
    block: &BlockSnapshot,
    leaf: &LeafSnapshot,
) -> El {
    let code = extract_code_body_text(ctx.document, block.index, leaf);
    let doc_id = ctx.id;
    let pane_id = ctx.pane_id;
    let diagram_offset = leaf.content_range.start.get();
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
    let export_cap_key = format!("{elem_key}-capture");
    let export_name = format!("diagram-{}.png", block.index + 1);
    ctx.host
        .app
        .islands
        .mermaid
        .render_zoomable_card::<WorkbenchState>(
            &elem_key,
            &code,
            ctx.theme,
            ctx.avail_width,
            current_zoom,
            move |s| zoom_lens(s).get_mut_for(doc_id, pane_id, diagram_offset),
            Some(move |s: &mut WorkbenchState, tx: &mut rune::Tx| {
                focus_block_offset(s, tx, blk_idx, rel_off);
            }),
            Some(ctx.wk.on_tx(move |_s, k, tx| {
                crate::native_export::export_subtree_as_png(
                    export_cap_key.clone(),
                    export_name.clone(),
                    k.to_owned(),
                    tx,
                );
            })),
        )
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
    let code_highlights: Option<Vec<(Range<BufferOffset>, Color)>> = if ctx.highlight_enabled
        && let LeafKind::CodeBlock {
            language: Some(lang),
        } = &leaf.kind
    {
        extract_fenced_code_source(ctx.document, block.index, leaf).and_then(|src| {
            let (_, slot) = ctx.host.app.islands.highlight.lookup_for_owner_in_block(
                ctx.id,
                block.index,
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
