//! Semantic block rendering, rich islands, editorial inline diffs, and container wrappers.

#[allow(unused_imports)]
use super::{chrome_tabs::*, document::*, launcher::*, leaves::*, *};

#[allow(clippy::too_many_lines)]
pub(super) fn render_semantic_block(
    ctx: &BlockRenderCtx<'_>,
    block: &BlockSnapshot,
    initial_prev_buf_end: BufferOffset,
    caret_rendered: &mut bool,
    mut overlays: Option<&mut Vec<El>>,
) -> El {
    let theme = ctx.theme;
    let is_live = ctx.is_live;

    // Live custom block rendering (`:::card`, `:::fold`, `:::columns`, single-line directive).
    // Reveals raw lossless Markdown whenever the caret or selection enters the block range.
    if is_live
        && let Some(custom_match) = ctx
            .custom_blocks
            .iter()
            .find(|cb| block.index >= cb.start_block_index && block.index <= cb.end_block_index)
    {
        let cb_buf_range = BufferOffset::new(custom_match.byte_range.start)
            ..BufferOffset::new(custom_match.byte_range.end);
        let custom_revealed = !ctx.policy.is_read_only()
            && (range_touches_reveal(&cb_buf_range, ctx.reveal)
                || (ctx.caret_buffer >= cb_buf_range.start && ctx.caret_buffer < cb_buf_range.end));
        if !custom_revealed {
            let root_block_key = format!("{}{}", ctx.key_prefix, block_key(ctx.id, block.index));
            if block.index > custom_match.start_block_index {
                return el().key(root_block_key).w_full().h(0.0);
            }
            let doc_id = ctx.id;
            let wkey_tog = ctx.window_key.to_owned();
            let wkey_edit = ctx.window_key.to_owned();
            let default_collapsed = custom_match.effective_rule.collapsible.unwrap_or(false)
                && custom_match
                    .effective_rule
                    .default_collapsed
                    .unwrap_or(false);
            let toggled = ctx
                .state
                .window
                .sub
                .toggled_custom_blocks
                .contains(&(doc_id, custom_match.start_block_index));
            let is_collapsed = default_collapsed ^ toggled;
            let math_ctx = ctx
                .math_enabled
                .then_some((&ctx.host.app.islands.math, ctx.scale));
            let follow_link_cb: crate::custom_syntax::FollowLinkCallback<WorkbenchState> = Rc::new(
                move |s: &mut WorkbenchState, dest: &str, tx: &mut rune::Tx| {
                    use crate::state::WindowHost as _;
                    s.follow_link(dest, tx);
                },
            );
            let card = crate::custom_syntax::render_custom_block_card_rich::<WorkbenchState>(
                format!(
                    "{}custom-syntax-card-{}",
                    ctx.key_prefix, custom_match.start_block_index
                ),
                custom_match,
                ctx.compiled_custom_syntax,
                is_collapsed,
                ctx.policy.is_read_only(),
                ctx.avail_width,
                theme,
                &ctx.sheet,
                math_ctx,
                Some(follow_link_cb),
                move |s, blk_idx, _| {
                    if let Some(w) = s.windows.get_mut(&wkey_tog) {
                        let pair = (doc_id, blk_idx);
                        if !w.sub.toggled_custom_blocks.remove(&pair) {
                            w.sub.toggled_custom_blocks.insert(pair);
                        }
                    }
                },
                move |s, offset, tx| {
                    use crate::state::WindowHost as _;
                    let _ = s.route(&wkey_edit, |w| {
                        w.select_buffer_range(offset..offset, false);
                    });
                    tx.focus(EDITOR_KEY, false);
                },
            );
            return col().key(root_block_key).w_full().min_w(0.0).child(card);
        }
    }

    // Native collapsible `<details>` / `<summary>` rendering when `safe_inline_html` is enabled.
    let mut inside_expanded_details = false;
    if is_live
        && let Some(details) = ctx
            .html_details_blocks
            .iter()
            .find(|d| block.index >= d.start_block_index && block.index <= d.end_block_index)
    {
        let root_block_key = format!("{}{}", ctx.key_prefix, block_key(ctx.id, block.index));
        let toggled = ctx
            .state
            .window
            .sub
            .toggled_details_blocks
            .contains(&(ctx.id, details.start_block_index));
        let expanded = details.default_open ^ toggled;

        if !details.is_multi_block() {
            let full_range = BufferOffset::new(details.byte_range.start)
                ..BufferOffset::new(details.byte_range.end);
            let revealed = !ctx.policy.is_read_only()
                && (range_touches_reveal(&full_range, ctx.reveal)
                    || (ctx.caret_buffer >= full_range.start && ctx.caret_buffer < full_range.end));
            if !revealed {
                let card = render_html_details_card(ctx, details, expanded);
                return col()
                    .key(root_block_key)
                    .w_full()
                    .min_w(0.0)
                    .py(4.0)
                    .child(card);
            }
        } else if block.index == details.start_block_index {
            let open_range = BufferOffset::new(details.opener_byte_range.start)
                ..BufferOffset::new(details.opener_byte_range.end);
            let revealed = !ctx.policy.is_read_only()
                && (range_touches_reveal(&open_range, ctx.reveal)
                    || (ctx.caret_buffer >= open_range.start && ctx.caret_buffer < open_range.end));
            if !revealed {
                let card = render_html_details_card(ctx, details, expanded);
                return col()
                    .key(root_block_key)
                    .w_full()
                    .min_w(0.0)
                    .pt(4.0)
                    .pb(if expanded { 2.0 } else { 4.0 })
                    .child(card);
            }
        } else if block.index == details.end_block_index {
            let close_range = BufferOffset::new(details.closer_byte_range.start)
                ..BufferOffset::new(details.closer_byte_range.end);
            let revealed = !ctx.policy.is_read_only()
                && (range_touches_reveal(&close_range, ctx.reveal)
                    || (ctx.caret_buffer >= close_range.start
                        && ctx.caret_buffer < close_range.end));
            if !revealed {
                return el().key(root_block_key).w_full().h(0.0).no_scroll_anchor();
            }
        } else {
            let interior_revealed = !ctx.policy.is_read_only()
                && (range_touches_reveal(&block.range, ctx.reveal)
                    || (ctx.caret_buffer >= block.range.start
                        && ctx.caret_buffer < block.range.end));
            if !expanded && !interior_revealed {
                return el().key(root_block_key).w_full().h(0.0).no_scroll_anchor();
            }
            inside_expanded_details = true;
        }
    }

    // Detect outermost block-level Callout or Quote container (`containers[0]`)
    // so multi-leaf callouts and blockquotes render as ONE cohesive outer card/rail
    // while keeping ALL inner nested quotes (`> > >`) and quote/callout nesting
    // (`> [!NOTE]\n> > inner`, `> > [!NOTE]`) intact in `wrap_containers`.
    let block_callout: Option<(String, Range<BufferOffset>, Option<bool>)> =
        if is_live && !block.leaves.is_empty() {
            let first = match block.leaves[0].containers.first() {
                Some(Container::Callout { kind, range, fold }) => {
                    Some((kind.clone(), range.clone(), *fold))
                }
                _ => None,
            };
            first.filter(|(kind, range, _)| {
                block.leaves.iter().all(|l| {
                matches!(
                    l.containers.first(),
                    Some(Container::Callout { kind: k, range: r, .. }) if k == kind && r == range
                )
            })
            })
        } else {
            None
        };
    let block_callout_kind = block_callout.as_ref().map(|(kind, _, _)| kind.clone());
    let block_callout_fold = block_callout.as_ref().and_then(|(_, _, fold)| *fold);
    let block_is_quote = is_live
        && block_callout_kind.is_none()
        && !block.leaves.is_empty()
        && block
            .leaves
            .iter()
            .all(|l| matches!(l.containers.first(), Some(Container::Quote)));
    let skip_outermost_container = block_callout_kind.is_some() || block_is_quote;
    let callout_body_touched = block_callout_fold.is_some()
        && !ctx.policy.is_read_only()
        && block.leaves.iter().skip(1).any(|l| {
            leaf_touches_reveal(&l.range, ctx.document.text(), ctx.reveal)
                || (ctx.caret_buffer >= l.range.start && ctx.caret_buffer < l.range.end)
        });
    let callout_is_collapsed = if let Some(default_collapsed) = block_callout_fold {
        let toggled = ctx
            .state
            .window
            .sub
            .toggled_callouts
            .contains(&(ctx.id, block.index));
        (default_collapsed ^ toggled) && !callout_body_touched
    } else {
        false
    };

    let root_block_key = format!("{}{}", ctx.key_prefix, block_key(ctx.id, block.index));
    let mut block_element = col().w_full().gap(if is_live {
        ctx.typography.leaf_spacing.max(0.0)
    } else {
        0.0
    });
    let mut collapsed_blank_only = ctx.policy.is_read_only() && !block.leaves.is_empty();
    let is_blank_block = ctx.document.syntax().top_level_kind(block.index)
        == Some(pica_markdown::SyntaxKind::BlankLines)
        || (!block.leaves.is_empty()
            && block
                .leaves
                .iter()
                .all(|l| matches!(l.kind, LeafKind::Blank)));
    let all_blank_leaves = is_live && is_blank_block;
    if let Some(total_bytes) = block.oversized_bytes {
        let kb = total_bytes.div_ceil(1024);
        let notice = crate::i18n::tr_fmt!("editor.oversized_block_notice", kb => kb);
        block_element = block_element.child(
            row()
                .key(format!(
                    "{}oversized-notice-{}",
                    ctx.key_prefix, block.index
                ))
                .w_full()
                .min_w(0.0)
                .px(10.0)
                .py(5.0)
                .radius(6.0)
                .fill(theme.warning.alpha(if theme.dark { 0.12 } else { 0.09 }))
                .border(
                    1.0,
                    theme.warning.alpha(if theme.dark { 0.28 } else { 0.24 }),
                )
                .child(
                    text(notice)
                        .w_full()
                        .min_w(0.0)
                        .font(theme.caption)
                        .color(theme.warning)
                        .wrap_anywhere(),
                ),
        );
    }
    let mut prev_buf_end = initial_prev_buf_end;
    let leaf_count = block.leaves.len();

    // Partition inline Agent review hunks anchored to THIS block:
    // - Each hunk anchors to exactly ONE non-blank top-level block (eliminating
    //   duplicate cards across multi-block section edits & BlankLines!).
    // - Inside multi-leaf containers (e.g. a 7-item bullet list where only item #7
    //   changed), attach single-leaf hunks directly to that changed leaf so the
    //   diff comparison sits right next to the edited line instead of 6 items above.
    let active_hunk_id = ctx.host.app.inline_review.active_hunk_id();
    let inline_diff_mode = ctx.host.app.inline_review.view_mode();
    let mut leaf_hunks_map: Vec<Vec<&crate::agent_inline_review::InlineHunkSnapshot>> =
        vec![Vec::new(); leaf_count];
    let mut block_level_hunks: Vec<&crate::agent_inline_review::InlineHunkSnapshot> = Vec::new();
    if !ctx.inline_hunks.is_empty() {
        for h in ctx.inline_hunks {
            if hunk_anchor_block(ctx.document, h) != block.index {
                continue;
            }
            if leaf_count > 1
                && let Some(leaf_pos) = block.leaves.iter().position(|leaf| {
                    matches!(
                        leaf.kind,
                        LeafKind::Paragraph | LeafKind::Heading { .. } | LeafKind::HtmlBlock
                    ) && if h.range.is_empty() {
                        h.range.start >= leaf.range.start && h.range.start <= leaf.range.end
                    } else {
                        h.range.start >= leaf.range.start && h.range.end <= leaf.range.end
                    }
                })
            {
                leaf_hunks_map[leaf_pos].push(h);
                continue;
            }
            block_level_hunks.push(h);
        }
    }

    let trailing_empty_line =
        crate::document::has_trailing_empty_line(ctx.document.text(), ctx.policy);
    for (leaf_idx, leaf) in block.leaves.iter().enumerate() {
        let leaf_upper = if leaf_idx + 1 == leaf_count {
            leaf.range.end.max(block.range.end)
        } else {
            leaf.range.end
        };
        if callout_is_collapsed && leaf_idx > 0 {
            prev_buf_end = leaf_upper;
            continue;
        }
        let is_final_leaf = leaf_upper == ctx.document.text().end() && !trailing_empty_line;
        let caret_here = !*caret_rendered
            && ctx.caret_buffer >= prev_buf_end
            && (ctx.caret_buffer < leaf_upper || (is_final_leaf && ctx.caret_buffer == leaf_upper));
        let leaf_revealed = !ctx.policy.is_read_only()
            && leaf_touches_reveal(&leaf.range, ctx.document.text(), ctx.reveal);

        // Collapsible document-bottom Glossary Card for pure `*[Term]: Definition` blocks.
        if is_live
            && !leaf_revealed
            && leaf_count == 1
            && let Some(gl_block) = ctx.glossary.glossary_block_at(block.index)
        {
            let doc_id = ctx.id;
            let wkey_tog = ctx.window_key.to_owned();
            let wkey_edit = ctx.window_key.to_owned();
            let wkey_vault = ctx.window_key.to_owned();
            let expanded = ctx
                .state
                .window
                .sub
                .expanded_glossary_blocks
                .contains(&(doc_id, gl_block.block_index));
            let card = crate::definitions::glossary_block_card::<WorkbenchState>(
                gl_block,
                expanded,
                ctx.policy.is_read_only(),
                theme,
                move |s, blk_idx, _| {
                    if let Some(w) = s.windows.get_mut(&wkey_tog) {
                        let pair = (doc_id, blk_idx);
                        if !w.sub.expanded_glossary_blocks.remove(&pair) {
                            w.sub.expanded_glossary_blocks.insert(pair);
                        }
                    }
                },
                move |s, offset, tx| {
                    use crate::state::WindowHost as _;
                    let _ = s.route(&wkey_edit, |w| {
                        w.select_buffer_range(offset..offset, false);
                    });
                    tx.focus(EDITOR_KEY, false);
                },
                move |s, _| {
                    let root = s.workspace.root().to_path_buf();
                    if let Some(w) = s.windows.get_mut(&wkey_vault) {
                        let gdir = w
                            .settings_panel
                            .applied_settings()
                            .glossary
                            .global_dir_path();
                        w.sub.reload_glossary_now(&root, gdir.as_deref());
                        w.sub.glossary_browser.open_modal();
                    }
                },
            );
            block_element = block_element.child(card);
            prev_buf_end = leaf_upper;
            continue;
        }

        // Hide raw Frontmatter text when Live card is active and cursor is outside.
        if ctx.frontmatter_card_shown
            && matches!(leaf.kind, LeafKind::Frontmatter)
            && !leaf_revealed
        {
            prev_buf_end = leaf_upper;
            continue;
        }

        // Collapse completely folded LinkReferenceDefinition and HTML comment blocks
        // when unrevealed/Reading so they leave zero ghost gap or empty padding.
        if is_live
            && !leaf_revealed
            && matches!(leaf.kind, LeafKind::Definition | LeafKind::HtmlBlock)
            && leaf.runs.is_empty()
        {
            prev_buf_end = leaf_upper;
            continue;
        }

        // In Read-Only (`Reading`) mode, collapse single BlankLines separators so
        // `paragraph.margin_bottom` sets a crisp book rhythm without adding a full
        // empty line between paragraphs.
        // In editable `LiveWysiwyg` mode, ALWAYS render `LeafKind::Blank` as its real
        // `leaf-b{block}-{leaf}` element at exact `N * line_px` height so pressing Enter
        // multiple times or moving Up/Down across blank lines never collapses/explodes
        // layout height, never reverses caret motion, keeps `visual_goal` intact, and
        // leaves every blank line directly clickable.
        if ctx.policy.is_read_only() && matches!(leaf.kind, LeafKind::Blank) {
            let raw_blank = ctx.document.text().slice(leaf.range.clone());
            let newline_count = raw_blank.as_bytes().iter().filter(|&&b| b == b'\n').count();
            let extra_blank_lines = newline_count.saturating_sub(1);
            let spacer_h = (extra_blank_lines as f32) * 14.0;
            block_element = block_element.child(
                el().key(format!(
                    "{}blank-sep-b{}-{}",
                    ctx.key_prefix, block.index, leaf.index
                ))
                .w_full()
                .h(spacer_h),
            );
            prev_buf_end = leaf_upper;
            continue;
        }
        collapsed_blank_only = false;

        // Live Thematic Break hairline (wrapped in enclosing containers such as `> ---` or `- ---`).
        if is_live && matches!(leaf.kind, LeafKind::ThematicBreak) && !leaf_revealed {
            let hr = ctx.sheet.thematic_break;
            let hr_el = el()
                .key(format!(
                    "{}{}",
                    ctx.key_prefix,
                    crate::document::indexed_leaf_key(block.index, leaf.index)
                ))
                .w_full()
                .py(hr.padding_y.max(4.0))
                .child(
                    el().w_full()
                        .h(hr.border_bottom.max(1.0))
                        .fill(hr.accent_color),
                );
            block_element = block_element.child(wrap_containers(
                block.index,
                block.range.start,
                leaf,
                hr_el,
                theme,
                &ctx.sheet,
                ctx.glossary,
                is_live,
                skip_outermost_container,
            ));
            prev_buf_end = leaf_upper;
            continue;
        }

        // Live Block Math (`$$ ... $$` and `\[ ... \]`) via RaTeX direct rasterizer + stylesheet box metrics.
        if ctx.math_enabled && matches!(leaf.kind, LeafKind::MathBlock) && !leaf_revealed {
            let body_owned = block_math_body_from_text_runs(&leaf.runs).unwrap_or_else(|| {
                let raw = ctx
                    .document
                    .text()
                    .slice(leaf.content_range.clone())
                    .to_string();
                raw.trim()
                    .strip_prefix("$$")
                    .and_then(|s| s.strip_suffix("$$"))
                    .or_else(|| {
                        raw.trim()
                            .strip_prefix("\\[")
                            .and_then(|s| s.strip_suffix("\\]"))
                    })
                    .unwrap_or(raw.as_str())
                    .trim()
                    .to_owned()
            });
            let body = body_owned.as_str();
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
            let capture_key = format!(
                "{}math-capture-b{}-{}",
                ctx.key_prefix, block.index, leaf.index
            );
            let export_wkey = ctx.window_key.to_owned();
            let export_cap_key = capture_key.clone();
            let export_name = format!("formula-{}.png", block.index + 1);
            let math_inner = block_math_element_styled_numbered(
                &ctx.host.app.islands.math,
                body,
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
            .on_press_tx(move |_s: &mut WorkbenchState, tx| {
                crate::native_export::export_subtree_as_png(
                    export_cap_key.clone(),
                    export_name.clone(),
                    export_wkey.clone(),
                    tx,
                );
            })
            .child(
                text("PNG")
                    .font(theme.mono_xs)
                    .color(theme.muted)
                    .a11y_hidden(),
            );
            let math_el = row()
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
                        .on_press_tx(move |s: &mut WorkbenchState, tx| {
                            let k = WorkbenchState::event_key(tx).to_owned();
                            s.route(&k, |w| {
                                if let Some(at) = resolve_block_offset(w, blk_idx, rel_off) {
                                    w.select_buffer_range(at..at, false);
                                }
                            });
                            tx.focus(EDITOR_KEY, false);
                        })
                        .child(math_inner),
                )
                .child(export_btn);
            block_element = block_element.child(wrap_containers(
                block.index,
                block.range.start,
                leaf,
                math_el,
                theme,
                &ctx.sheet,
                ctx.glossary,
                is_live,
                skip_outermost_container,
            ));
            prev_buf_end = leaf_upper;
            continue;
        }

        // Live Mermaid Diagram (`rune-mermaid` GPU vectors + ZoomPan + click-to-edit).
        if ctx.mermaid_enabled
            && !leaf_revealed
            && let LeafKind::CodeBlock {
                language: Some(lang),
            } = &leaf.kind
            && is_mermaid_language(lang)
        {
            let code = extract_code_body_text(ctx.document, block.index, leaf);
            let doc_id = ctx.id;
            let pane_id = ctx.pane_id;
            let diagram_offset = leaf.content_range.start.get();
            let dkey =
                crate::rich_islands::MermaidZoomMap::diagram_key(doc_id, pane_id, diagram_offset);
            let wkey_z = ctx.window_key.to_owned();
            let current_zoom = ctx.state.window.sub.mermaid_zoom.get(&dkey);
            let blk_idx = block.index;
            let rel_off = leaf
                .content_range
                .start
                .get()
                .saturating_sub(block.range.start.get());
            let export_cap_key = format!("{dkey}-capture");
            let export_wkey = ctx.window_key.to_owned();
            let export_name = format!("diagram-{}.png", block.index + 1);
            let diagram = ctx
                .host
                .app
                .islands
                .mermaid
                .render_zoomable_card::<WorkbenchState>(
                    &dkey,
                    &code,
                    theme,
                    ctx.avail_width,
                    current_zoom,
                    move |s| {
                        s.windows
                            .get_mut(&wkey_z)
                            .unwrap_or_else(|| unreachable!("window exists"))
                            .sub
                            .mermaid_zoom
                            .get_mut_for(doc_id, pane_id, diagram_offset)
                    },
                    Some(move |s: &mut WorkbenchState, tx: &mut rune::Tx| {
                        let k = WorkbenchState::event_key(tx).to_owned();
                        s.route(&k, |w| {
                            if let Some(at) = resolve_block_offset(w, blk_idx, rel_off) {
                                w.select_buffer_range(at..at, false);
                            }
                        });
                        tx.focus(EDITOR_KEY, false);
                    }),
                    Some(move |_s: &mut WorkbenchState, tx: &mut rune::Tx| {
                        crate::native_export::export_subtree_as_png(
                            export_cap_key.clone(),
                            export_name.clone(),
                            export_wkey.clone(),
                            tx,
                        );
                    }),
                );
            block_element = block_element.child(wrap_containers(
                block.index,
                block.range.start,
                leaf,
                diagram,
                theme,
                &ctx.sheet,
                ctx.glossary,
                is_live,
                skip_outermost_container,
            ));
            prev_buf_end = leaf_upper;
            continue;
        }

        // Live Interactive 2D GFM Table (`TableModel` + anchored `TableMenuState`).
        // Stays a crisp 2D grid while editing inside a single cell OR when a range
        // selection (`Cmd/Ctrl+A`, cross-table drag) spans across cells!
        if is_live
            && matches!(leaf.kind, LeafKind::Table)
            && let Some(table_view) = TableView::at(ctx.document.syntax(), leaf.content_range.start)
        {
            let active_cell_edit = if leaf_revealed {
                build_active_table_cell(ctx, block.index, leaf, &table_view)
            } else {
                None
            };
            let has_cross_table_selection = !ctx.selection_buffer.is_empty()
                && ctx.selection_buffer.start < leaf.range.end
                && ctx.selection_buffer.end > leaf.range.start;
            if !leaf_revealed || active_cell_edit.is_some() || has_cross_table_selection {
                if active_cell_edit.is_some() {
                    *caret_rendered = true;
                }
                let proj_runs: Vec<pica_editor::Run> = leaf
                    .runs
                    .iter()
                    .map(|r| pica_editor::Run {
                        range: r.range.clone(),
                        style: r.style,
                        class: r.class,
                        link: r.link.clone(),
                    })
                    .collect();
                let model = TableModel::from_table(
                    ctx.document.text(),
                    ctx.document.syntax(),
                    &table_view,
                    &proj_runs,
                    ctx.document.revision(),
                );
                let callbacks = make_table_callbacks(ctx.window_key, ctx.id);
                let table_math =
                    ctx.math_enabled
                        .then_some(crate::rich_islands::TableMathContext {
                            store: &ctx.host.app.islands.math,
                            scale: ctx.scale,
                        });
                let table_media =
                    ctx.note_media_enabled
                        .then_some(crate::rich_islands::TableMediaContext {
                            store: &ctx.host.app.islands.media,
                            doc_rel: ctx.doc_rel,
                        });
                let table_selection =
                    (!ctx.selection_buffer.is_empty()).then_some(&ctx.selection_buffer);
                let table_el = table_island_view_with_edit(
                    &model,
                    &ctx.state.window.sub.table_menu,
                    theme,
                    callbacks,
                    overlays.as_deref_mut(),
                    ctx.table_ops_enabled,
                    active_cell_edit.as_ref(),
                    table_math,
                    table_media,
                    Some(ctx.glossary),
                    Some(&ctx.sheet),
                    table_selection,
                );
                if active_cell_edit.is_some()
                    && ctx.math_enabled
                    && let Some(ref mut ov) = overlays
                {
                    mount_live_math_edit_previews(ctx, block.index, leaf, ov);
                }
                block_element = block_element.child(wrap_containers(
                    block.index,
                    block.range.start,
                    leaf,
                    table_el,
                    theme,
                    &ctx.sheet,
                    ctx.glossary,
                    is_live,
                    skip_outermost_container,
                ));
                prev_buf_end = leaf_upper;
                continue;
            }
        }

        // Tree-sitter fenced-code highlight spans (when enabled & ready), using the
        // CST `CodeBody` + projected non-SYNTAX runs so quote/list container prefixes
        // and closing fences are excluded and scopes map back segment-by-segment.
        let code_highlights: Option<Vec<(Range<BufferOffset>, Color)>> = if ctx.highlight_enabled
            && let LeafKind::CodeBlock {
                language: Some(lang),
            } = &leaf.kind
        {
            extract_fenced_code_source(ctx.document, block.index, leaf).and_then(|src| {
                let (_, slot) = ctx.host.app.islands.highlight.lookup_for_owner(
                    ctx.id,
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

        // Native inline math (`$...$`) + interactive footnote chips (`[^id]`):
        // single-line inline math uses Rune's native `El::inline_image` (keeping
        // source bytes 1:1 in the text element with fractional baseline + bleed so
        // formula margins never inflate line height), while rare multi-line inline
        // math and footnote pills fall back to `InlineBox`.
        let host_font_sz = leaf_font(leaf, is_live, block_is_quote, theme, &ctx.sheet).size;
        let mut inline_anchors: Vec<(BufferOffset, f32, El)> = Vec::new();
        let mut inline_images: Vec<(Range<BufferOffset>, rune::InlineImage)> = Vec::new();
        let mut inline_replacements: Vec<(Range<BufferOffset>, f32, f32, f32, El)> = Vec::new();
        if ctx.math_enabled && is_live {
            let raw_runs: Vec<pica_editor::Run> = leaf
                .runs
                .iter()
                .map(|r| pica_editor::Run {
                    range: r.range.clone(),
                    style: r.style,
                    class: r.class,
                    link: r.link.clone(),
                })
                .collect();
            let leaf_math_size = ctx.sheet.inline_math_size(&leaf.kind);
            let leaf_math_color = ctx.sheet.block_for_leaf(&leaf.kind).color;
            for (span_idx, sp) in inline_math_spans(ctx.document.text(), &raw_runs)
                .into_iter()
                .enumerate()
            {
                if !ctx.policy.is_read_only() && range_touches_reveal(&sp.range, ctx.reveal) {
                    // Stamp a zero-width inline anchor right at the revealed `$math$` span
                    // so its micro-popover anchors directly beneath THIS token!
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
                let clickable =
                    el.cursor(Cursor::Pointer)
                        .on_press_tx(move |s: &mut WorkbenchState, tx| {
                            let k = WorkbenchState::event_key(tx).to_owned();
                            s.route(&k, |w| {
                                if let Some(at) = resolve_block_offset(w, blk_idx, rel_off) {
                                    w.select_buffer_range(at..at, false);
                                }
                            });
                            tx.focus(EDITOR_KEY, false);
                        });
                let math_key = format!(
                    "inline-math-{}-{}",
                    sp.range.start.get(),
                    sp.range.end.get()
                );
                inline_replacements.push((
                    sp.range,
                    w + 4.0,
                    h,
                    baseline,
                    row().key(math_key).px(2.0).items_center().child(clickable),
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
                let wkey_fn = ctx.window_key.to_owned();
                let doc_id_fn = ctx.id;
                if let Some((w, h, baseline, pill)) =
                    crate::definitions::footnote_chip_for_raw::<WorkbenchState>(
                        &fn_raw,
                        anchor_key,
                        Some(ctx.glossary),
                        host_font_sz,
                        theme,
                        move |s, pop, _| {
                            open_definition_popover(s, &wkey_fn, doc_id_fn, pop);
                        },
                    )
                {
                    inline_replacements.push((fn_range, w, h, baseline, pill));
                }
            }
        }

        // Collect ALL overlapping diagnostics on this leaf (exact buffer spans + localized summary).
        let leaf_diags: Vec<(
            usize,
            Range<BufferOffset>,
            pica_markdown::DiagnosticSeverity,
            &'static str,
            String,
        )> = ctx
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

        let glossary_for_leaf = (is_live
            && !leaf_revealed
            && matches!(leaf.kind, LeafKind::Paragraph)
            && (!ctx.glossary.entries.is_empty() || !ctx.glossary.term_refs.is_empty()))
        .then_some((
            ctx.glossary,
            ctx.id,
            block.index,
            ctx.key_prefix,
            ctx.window_key,
        ));

        let custom_inline_for_leaf = (is_live
            && !leaf_revealed
            && crate::custom_syntax::leaf_supports_custom_inline(&leaf.kind)
            && !ctx.compiled_custom_syntax.inline_rules().is_empty())
        .then_some((ctx.compiled_custom_syntax, ctx.protected_ranges));

        let inline_annotations = if is_live
            && !matches!(
                leaf.kind,
                LeafKind::CodeBlock { .. }
                    | LeafKind::MathBlock
                    | LeafKind::Frontmatter
                    | LeafKind::HtmlBlock
                    | LeafKind::Table
                    | LeafKind::Blank
            ) {
            let ann = collect_inline_rich_annotations(
                ctx.document.syntax(),
                ctx.document.text(),
                block.index,
                &leaf.range,
                ctx.reveal,
                ctx.policy.is_read_only(),
            );
            (!ann.is_empty()).then_some(ann)
        } else {
            None
        };

        let display = leaf_display(
            leaf,
            caret_here.then_some(ctx.caret_buffer),
            ctx.policy,
            &ctx.selection_buffer,
            ctx.find_matches,
            ctx.agent_ranges,
            &leaf_diags,
            code_highlights.as_deref(),
            inline_replacements,
            inline_images,
            inline_anchors,
            glossary_for_leaf,
            custom_inline_for_leaf,
            inline_annotations.as_ref(),
            ctx.preedit,
            theme,
            &ctx.sheet,
        );
        *caret_rendered |= display.caret_at.is_some();

        let empty_callout_title = leaf_idx == 0
            && block_callout_kind.is_some()
            && !leaf_revealed
            && display.text.trim().is_empty();

        // Check local media embeds on this single leaf via CST (supports standalone
        // `![](img.png)` empty alt, `![alt](img.png)`, reference images, `<img src="...">`,
        // AND prose paragraphs with inline images like `如下所示：\n![](img.png)`).
        let (leaf_embeds, is_standalone_media) = if ctx.note_media_enabled {
            leaf_media_embeds(ctx.document, leaf)
        } else {
            (Vec::new(), false)
        };

        let mut rendered_leaf = if !leaf_revealed
            && is_standalone_media
            && let Some(embed) = leaf_embeds.first()
        {
            // Standalone media embed: render the crisp media card directly without
            // duplicating alt text above it; interactive resize toolbar & `✎` edit source
            // live directly on the image frame.
            let slot = ctx
                .host
                .app
                .islands
                .media
                .snapshot(ctx.doc_rel, &embed.destination);
            let live_drag_w = ctx
                .state
                .window
                .image_resize_preview
                .as_ref()
                .filter(|(did, nr, _)| *did == ctx.id && *nr == embed.node_range)
                .map(|(_, _, w)| *w);
            let media_cbs = make_media_callbacks(ctx);
            let card = media_island_view_interactive(
                ctx.doc_rel,
                embed,
                slot.as_ref(),
                theme,
                ctx.avail_width,
                live_drag_w,
                &media_cbs,
            );
            let is_player = matches!(
                slot,
                Some(crate::rich_islands::MediaSlot::PlayerReady { .. })
            );
            if is_player {
                card
            } else {
                col()
                    .key(format!(
                        "{}{}",
                        ctx.key_prefix,
                        crate::document::indexed_leaf_key(block.index, leaf.index)
                    ))
                    .w_full()
                    .child(card)
            }
        } else {
            let code_copy_info = if is_live && matches!(leaf.kind, LeafKind::CodeBlock { .. }) {
                let code_body = extract_code_body_text(ctx.document, block.index, leaf);
                let copied = ctx
                    .state
                    .window
                    .copied_code_block
                    .is_some_and(|(doc_id, blk, _)| doc_id == ctx.id && blk == block.index);
                Some((ctx.id, code_body, copied))
            } else {
                None
            };
            let code_lang_picker = if is_live
                && !ctx.policy.is_read_only()
                && let LeafKind::CodeBlock { language } = &leaf.kind
                && is_fenced_code_leaf(ctx.document, block.index, leaf)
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
            let source_start_line = (!is_live)
                .then(|| ctx.document.text().offset_to_point(leaf.range.start).row as usize + 1);
            let mut base = leaf_element(
                ctx.key_prefix,
                block.index,
                block.range.start,
                leaf,
                display,
                theme,
                &ctx.sheet,
                is_live,
                leaf_revealed,
                block_is_quote,
                ctx.caret.clone(),
                &leaf_diags,
                Some(ctx.window_key),
                (ctx.id, ctx.pane_id),
                code_copy_info,
                code_lang_picker,
                source_start_line,
                ctx.typography.font_family.as_deref(),
            );
            // Instant per-formula micro-popover anchored directly beneath the active
            // `$math$` token (or `$$ ... $$` math block) under the caret — never firing
            // when editing normal prose elsewhere in a math-bearing paragraph!
            if ctx.math_enabled
                && is_live
                && leaf_revealed
                && let Some(ref mut ov) = overlays
            {
                mount_live_math_edit_previews(ctx, block.index, leaf, ov);
            }
            if !leaf_embeds.is_empty() {
                let media_cbs = make_media_callbacks(ctx);
                let mut stack = col().w_full().gap(8.0).child(base);
                for embed in &leaf_embeds {
                    let slot = ctx
                        .host
                        .app
                        .islands
                        .media
                        .snapshot(ctx.doc_rel, &embed.destination);
                    let live_drag_w = ctx
                        .state
                        .window
                        .image_resize_preview
                        .as_ref()
                        .filter(|(did, nr, _)| *did == ctx.id && *nr == embed.node_range)
                        .map(|(_, _, w)| *w);
                    stack = stack.child(media_island_view_interactive(
                        ctx.doc_rel,
                        embed,
                        slot.as_ref(),
                        theme,
                        ctx.avail_width,
                        live_drag_w,
                        &media_cbs,
                    ));
                }
                base = stack;
            }
            base
        };

        // Style the first leaf of a Live callout block as a crisp bold accent title,
        // synthesizing a default title ("Note", "Tip", "Warning", ...) when none was written.
        if leaf_idx == 0
            && let Some(kind) = &block_callout_kind
        {
            let family = CalloutFamily::from_kind(kind);
            let (accent, _) = theme.callout_colors(family);
            let badge = match family {
                CalloutFamily::Info => "ⓘ",
                CalloutFamily::Success => "✦",
                CalloutFamily::Warning => "⚠",
                CalloutFamily::Danger => "×",
            };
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
                    .font(TextStyle::new(theme.body.size, 650.0).lh(theme.body.line_height))
                    .color(accent)
                    .cursor(Cursor::Pointer)
                    .on_press_tx(move |s: &mut WorkbenchState, tx| {
                        let k = WorkbenchState::event_key(tx).to_owned();
                        s.route(&k, |w| {
                            if let Some(at) = resolve_block_offset(w, blk_idx, rel_off) {
                                w.select_buffer_range(at..at, false);
                            }
                        });
                        tx.focus(EDITOR_KEY, false);
                    })
            } else {
                rendered_leaf
            };
            let mut title_row = row()
                .w_full()
                .gap(8.0)
                .items_center()
                .child(text(badge).font(theme.heading_sm).color(accent))
                .child(el().grow(1.0).min_w(0.0).child(title_content));
            if block_callout_fold.is_some() {
                let doc_id_fold = ctx.id;
                let blk_idx_fold = block.index;
                let wkey_fold = ctx.window_key.to_owned();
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
                .on_press_tx(move |s: &mut WorkbenchState, _| {
                    if let Some(w) = s.windows.get_mut(&wkey_fold) {
                        let pair = (doc_id_fold, blk_idx_fold);
                        if !w.sub.toggled_callouts.remove(&pair) {
                            w.sub.toggled_callouts.insert(pair);
                        }
                    }
                })
                .child(
                    text(chevron)
                        .font(theme.label_sm)
                        .color(accent)
                        .a11y_hidden(),
                );
                title_row = title_row.child(toggle_btn);
            }
            rendered_leaf = title_row;
        }

        let mut leaf_node = wrap_containers(
            block.index,
            block.range.start,
            leaf,
            rendered_leaf,
            theme,
            &ctx.sheet,
            ctx.glossary,
            is_live,
            skip_outermost_container,
        );
        if !leaf_hunks_map[leaf_idx].is_empty() {
            let lh = &leaf_hunks_map[leaf_idx];
            let is_active = active_hunk_id.is_some_and(|aid| lh.iter().any(|h| h.id == aid));
            leaf_node =
                wrap_block_with_inline_review(leaf_node, lh, is_active, inline_diff_mode, theme);
        }
        block_element = block_element.child(leaf_node);
        prev_buf_end = leaf_upper;
    }

    let all_hidden_folded = is_live
        && !block.leaves.is_empty()
        && block.leaves.iter().all(|l| {
            matches!(l.kind, LeafKind::Definition | LeafKind::HtmlBlock)
                && l.runs.is_empty()
                && !(!ctx.policy.is_read_only()
                    && leaf_touches_reveal(&l.range, ctx.document.text(), ctx.reveal))
        });
    if all_hidden_folded && block_level_hunks.is_empty() {
        return el().key(root_block_key).w_full().h(0.0).no_scroll_anchor();
    }

    let mut outer_box = block
        .leaves
        .first()
        .map_or(ctx.sheet.paragraph, |l| ctx.sheet.block_for_leaf(&l.kind));
    if let Some(ref kind) = block_callout_kind {
        let family = CalloutFamily::from_kind(kind);
        let (accent, default_fill) = theme.callout_colors(family);
        let cb = ctx.sheet.callout;
        outer_box = cb;
        let fill = cb.background.unwrap_or(default_fill);
        block_element = col()
            .w_full()
            .min_w(0.0)
            .px(cb.padding_x)
            .py(cb.padding_y)
            .radius(cb.radius)
            .fill(fill)
            .border_sides([0.0, 0.0, 0.0, cb.border_left.max(3.0)], accent.alpha(0.82))
            .child(block_element);
    } else if block_is_quote {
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
        } else {
            q = q.fill(theme.sunken.alpha(if theme.dark { 0.30 } else { 0.38 }));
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
            block_element,
            &block_level_hunks,
            is_active,
            inline_diff_mode,
            theme,
        );
    }
    let is_plain_live_paragraph = is_live
        && !ctx.policy.is_read_only()
        && !all_blank_leaves
        && !ctx.sheet.paragraph_margin_bottom_explicit
        && block_callout_kind.is_none()
        && !block_is_quote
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
    if inside_expanded_details {
        block_element = col()
            .w_full()
            .min_w(0.0)
            .pl(14.0)
            .border_sides([0.0, 0.0, 0.0, 2.0], theme.rule.alpha(0.6))
            .child(block_element);
    }
    let block_root = if mt > 0.0 || mb > 0.0 || !block_level_hunks.is_empty() {
        col()
            .key(root_block_key)
            .w_full()
            .pt(mt)
            .pb(mb)
            .child(block_element)
    } else {
        block_element.key(root_block_key)
    };
    if is_blank_block {
        block_root.no_scroll_anchor()
    } else {
        block_root
    }
}

/// Resolves the single canonical top-level block index that owns an inline
/// Agent review card, skipping leading `BlankLines` so multi-block edits never
/// duplicate cards across headings, blank separators, and following paragraphs.
pub(super) fn hunk_anchor_block(
    doc: &pica_editor::DocumentSession,
    hunk: &crate::agent_inline_review::InlineHunkSnapshot,
) -> usize {
    let syntax = doc.syntax();
    let count = syntax.top_level_count();
    if count == 0 {
        return 0;
    }
    let mut idx = syntax
        .top_level_index_at(hunk.range.start)
        .unwrap_or_else(|| count.saturating_sub(1));
    while idx + 1 < count
        && syntax.top_level_kind(idx) == Some(pica_markdown::SyntaxKind::BlankLines)
        && syntax
            .top_level_range(idx)
            .is_some_and(|r| r.end < hunk.range.end)
    {
        idx += 1;
    }
    idx
}

pub(super) fn clamp_diff_preview(raw: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut truncated = false;
    for (line_idx, line) in raw.trim().lines().enumerate() {
        if line_idx >= 4 || out.chars().count() >= max_chars {
            truncated = true;
            break;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        for ch in line.chars() {
            if out.chars().count() >= max_chars {
                truncated = true;
                break;
            }
            out.push(ch);
        }
    }
    if truncated {
        out.push('…');
    }
    out
}

fn collect_clamped_hunk_ops(
    hunks: &[&crate::agent_inline_review::InlineHunkSnapshot],
    max_chars: usize,
) -> Vec<crate::agent_inline_review::DiffOp> {
    let mut before_all = String::new();
    let mut after_all = String::new();
    for h in hunks {
        if !before_all.is_empty() && !h.before_text.is_empty() {
            before_all.push(' ');
        }
        before_all.push_str(h.before_text.trim());
        if !after_all.is_empty() && !h.after_text.is_empty() {
            after_all.push(' ');
        }
        after_all.push_str(h.after_text.trim());
    }
    let before_clamped = clamp_diff_preview(&before_all, max_chars);
    let after_clamped = clamp_diff_preview(&after_all, max_chars);
    crate::agent_inline_review::diff_editorial_tokens(&before_clamped, &after_clamped)
}

pub(super) fn build_editorial_unified_diff(
    first_id: u64,
    hunks: &[&crate::agent_inline_review::InlineHunkSnapshot],
    theme: WorkbenchTheme,
) -> Option<El> {
    let ops = collect_clamped_hunk_ops(hunks, 260);
    if ops.is_empty() {
        return None;
    }
    let style = crate::diff_ui::EditorialDiffStyle::inline_review(theme);
    Some(
        col()
            .key(format!("agent-hunk-diff-{first_id}"))
            .w_full()
            .min_w(0.0)
            .px(10.0)
            .py(8.0)
            .radius(6.0)
            .fill(theme.canvas.alpha(if theme.dark { 0.72 } else { 0.88 }))
            .border(1.0, theme.rule.alpha(0.45))
            .clip_rounded(6.0)
            .child(crate::diff_ui::editorial_inline_diff_el(&ops, style)),
    )
}

pub(super) fn build_editorial_split_diff(
    first_id: u64,
    hunks: &[&crate::agent_inline_review::InlineHunkSnapshot],
    theme: WorkbenchTheme,
) -> Option<El> {
    let ops = collect_clamped_hunk_ops(hunks, 240);
    if ops.is_empty() {
        return None;
    }
    let style = crate::diff_ui::EditorialDiffStyle::inline_review(theme);
    Some(
        row()
            .key(format!("agent-hunk-split-{first_id}"))
            .w_full()
            .min_w(0.0)
            .radius(6.0)
            .fill(theme.canvas.alpha(if theme.dark { 0.78 } else { 0.92 }))
            .border(1.0, theme.rule.alpha(0.48))
            .clip_rounded(6.0)
            .items_start()
            .child(crate::diff_ui::editorial_split_diff_el(
                &ops,
                crate::i18n::tr("review.inline_before_label"),
                crate::i18n::tr("review.inline_after_label"),
                style,
                theme,
            )),
    )
}

pub(super) fn wrap_block_with_inline_review(
    block_el: El,
    hunks: &[&crate::agent_inline_review::InlineHunkSnapshot],
    is_active: bool,
    mode: crate::agent_inline_review::InlineDiffViewMode,
    theme: WorkbenchTheme,
) -> El {
    let first_id = hunks[0].id;
    let ids_keep: Vec<u64> = hunks.iter().map(|h| h.id).collect();
    let ids_revert = ids_keep.clone();
    let badge_text = if hunks.len() == 1 {
        hunks[0].client.clone()
    } else {
        crate::i18n::tr_fmt!("review.inline_edits_badge", client => hunks[0].client.clone(), count => hunks.len())
    };
    let undo_label = crate::i18n::tr("review.inline_undo");
    let keep_label = crate::i18n::tr("review.inline_keep");

    let header = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            row()
                .items_center()
                .gap(6.0)
                .child(el().size(5.0, 5.0).radius(2.5).fill(if is_active {
                    theme.accent
                } else {
                    theme.muted.alpha(0.45)
                }))
                .child(text(badge_text).font(theme.caption).color(theme.muted)),
        )
        .child(
            row()
                .items_center()
                .gap(6.0)
                .child(
                    crate::ui_kit::action_chip_tx(
                        format!("agent-hunk-revert-{first_id}"),
                        undo_label,
                        crate::ui_kit::Tone::Danger,
                        false,
                        false,
                        theme,
                        move |s: &mut WorkbenchState, _tx| {
                            let _ =
                                crate::workbench_host::inline_review_revert_hunks(s, &ids_revert);
                        },
                    )
                    .h(20.0),
                )
                .child(
                    crate::ui_kit::action_chip_tx(
                        format!("agent-hunk-keep-{first_id}"),
                        keep_label,
                        crate::ui_kit::Tone::Subtle,
                        true,
                        false,
                        theme,
                        move |s: &mut WorkbenchState, _tx| {
                            crate::workbench_host::inline_review_keep_hunks(s, &ids_keep);
                        },
                    )
                    .h(20.0),
                ),
        );

    if matches!(mode, crate::agent_inline_review::InlineDiffViewMode::Clean) {
        return col()
            .key(format!("agent-hunk-card-{first_id}"))
            .w_full()
            .gap(6.0)
            .py(4.0)
            .child(
                row()
                    .w_full()
                    .pb(4.0)
                    .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.35))
                    .child(header),
            )
            .child(block_el);
    }

    let mut card = col()
        .key(format!("agent-hunk-card-{first_id}"))
        .w_full()
        .gap(8.0)
        .px(12.0)
        .py(9.0)
        .radius(8.0)
        .fill(theme.sunken.alpha(if theme.dark { 0.58 } else { 0.65 }))
        .border(
            1.0,
            if is_active {
                theme.ink.alpha(if theme.dark { 0.22 } else { 0.16 })
            } else {
                theme.rule.alpha(0.55)
            },
        )
        .child(header);

    match mode {
        crate::agent_inline_review::InlineDiffViewMode::Inline => {
            if let Some(diff_el) = build_editorial_unified_diff(first_id, hunks, theme) {
                card = card.child(diff_el);
            }
        }
        crate::agent_inline_review::InlineDiffViewMode::Split => {
            if let Some(split_el) = build_editorial_split_diff(first_id, hunks, theme) {
                card = card.child(split_el);
            }
        }
        crate::agent_inline_review::InlineDiffViewMode::Clean => {}
    }

    card.child(block_el)
}

pub(super) fn make_media_callbacks(ctx: &BlockRenderCtx<'_>) -> MediaCallbacks<WorkbenchState> {
    let doc_id = ctx.id;
    let pane_id = ctx.pane_id;
    let doc_rev = ctx.document.revision();
    let retry_path = ctx.doc_path.cloned();
    let editable = !ctx.policy.is_read_only();
    let wkey_resize = ctx.window_key.to_owned();
    let wkey_reveal = ctx.window_key.to_owned();
    MediaCallbacks::<WorkbenchState> {
        on_toggle_play: Rc::new(|s, doc, dest, _| {
            if let Some(player) = s.app.islands.media.player(&doc, &dest) {
                player.toggle_play();
            }
        }),
        on_seek: Rc::new(|s, doc, dest, frac, done, _| {
            if let Some(player) = s.app.islands.media.player(&doc, &dest) {
                player.seek_fraction(frac, !done);
            }
        }),
        on_toggle_mute: Rc::new(|s, doc, dest, _| {
            if let Some(player) = s.app.islands.media.player(&doc, &dest) {
                player.toggle_mute();
            }
        }),
        on_volume: Rc::new(|s, doc, dest, vol, _| {
            if let Some(player) = s.app.islands.media.player(&doc, &dest) {
                player.set_volume(vol);
            }
        }),
        on_retry: Rc::new(move |s, doc, dest, _| {
            if let Some(path) = &retry_path {
                let decode_box = s
                    .windows
                    .values()
                    .next()
                    .map(|w| {
                        w.settings_panel
                            .applied_settings()
                            .typography
                            .max_line_width
                    })
                    .map_or(
                        crate::rich_islands::decode_box_for_column(
                            pica_settings::MAX_LINE_WIDTH_DEFAULT,
                        ),
                        crate::rich_islands::decode_box_for_column,
                    );
                s.app.islands.media.retry(
                    &doc,
                    &dest,
                    doc_rev,
                    &s.workspace.media_files(path),
                    decode_box,
                );
            }
        }),
        on_key: Rc::new(|s, doc, dest, ev, tx| {
            let Some(player) = s.app.islands.media.player(&doc, &dest) else {
                return false;
            };
            match handle_media_key(&player, ev) {
                crate::rich_islands::media::MediaKeyOutcome::Handled => true,
                crate::rich_islands::media::MediaKeyOutcome::Dismissed => {
                    let k = WorkbenchState::event_key(tx).to_owned();
                    if let Some(w) = s.windows.get_mut(&k) {
                        w.media_player_focus_index = None;
                    }
                    tx.focus(EDITOR_KEY, false);
                    true
                }
                crate::rich_islands::media::MediaKeyOutcome::Ignored => false,
            }
        }),
        on_resize_image: editable.then(|| {
            let cb: crate::rich_islands::media::MediaResizeCb<WorkbenchState> = Rc::new(
                move |s: &mut WorkbenchState,
                      node_range: Range<BufferOffset>,
                      spec: Option<crate::rich_islands::ImageSizeSpec>,
                      live_px: Option<f32>,
                      _tx: &mut rune::Tx| {
                    if let Some(px) = live_px {
                        if let Some(w) = s.windows.get_mut(&wkey_resize) {
                            w.image_resize_preview = Some((doc_id, node_range, px));
                        }
                        return;
                    }
                    if let Some(w) = s.windows.get_mut(&wkey_resize) {
                        w.image_resize_preview = None;
                    }
                    let _ = commit_image_width_resize(
                        s,
                        &wkey_resize,
                        doc_id,
                        pane_id,
                        node_range,
                        spec,
                    );
                },
            );
            cb
        }),
        on_reveal_source: editable.then(|| {
            let cb: crate::rich_islands::media::MediaRevealSourceCb<WorkbenchState> = Rc::new(
                move |s: &mut WorkbenchState, at: BufferOffset, tx: &mut rune::Tx| {
                    s.route(&wkey_reveal, |w| w.select_buffer_range(at..at, false));
                    tx.focus(EDITOR_KEY, false);
                },
            );
            cb
        }),
    }
}

/// Commits a Live image width resize or preset rewrite for `node_range` on `doc_id`
/// (verifying that `pane_id` is still editable) and routes unified post-commit
/// mutation notifications when the buffer actually changed.
pub(crate) fn commit_image_width_resize(
    state: &mut WorkbenchState,
    window_key: &str,
    doc_id: DocumentId,
    pane_id: pica_editor::PaneId,
    node_range: Range<BufferOffset>,
    spec: Option<crate::rich_islands::ImageSizeSpec>,
) -> bool {
    let committed = if let Some(doc) = state.workspace.document_mut(doc_id) {
        let pane_editable = doc
            .pane(pane_id)
            .is_some_and(|pane| !pane.projection().is_read_only());
        if !pane_editable {
            false
        } else {
            let end_bound = doc.text().end();
            if node_range.start <= node_range.end && node_range.end <= end_bound {
                let raw = doc.text().slice(node_range.clone()).to_string();
                if let Some(rewritten) = rewrite_image_source_width(&raw, spec)
                    && rewritten != raw
                {
                    let rev = doc.revision();
                    let edit_tx =
                        pica_buffer::Transaction::new(vec![pica_buffer::TextEdit::replace(
                            node_range, rewritten,
                        )])
                        .with_undo_policy(pica_buffer::UndoPolicy::Boundary);
                    if doc
                        .commit(
                            Some(pane_id),
                            &edit_tx,
                            Some(rev),
                            crate::state::monotonic_now_timestamp(),
                        )
                        .is_ok()
                    {
                        doc.break_undo_step();
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            } else {
                false
            }
        }
    } else {
        false
    };
    if committed {
        state.notify_document_mutated(window_key, doc_id);
    }
    committed
}

/// Builds an [`ActiveCellDisplay`] when the pane's sole selection/caret resides
/// inside one cell of `table_view`, letting the 2D table stay rendered in-place
/// while editing text directly inside `DocumentSession`.
pub(super) fn build_active_table_cell(
    ctx: &BlockRenderCtx<'_>,
    block_index: usize,
    leaf: &LeafSnapshot,
    table_view: &TableView,
) -> Option<ActiveCellDisplay> {
    if ctx.pane.selections().selections().len() != 1 {
        return None;
    }
    let primary = ctx.pane.selections().primary();
    let sel_start = primary.start();
    let sel_end = primary.end();
    let cell = table_view.cell_at(sel_start)?;
    if table_view.cell_at(sel_end) != Some(cell) {
        return None;
    }
    let cell_range = table_view.cell_range(cell.0, cell.1)?;
    let cell_font = if cell.0 == 0 {
        ctx.sheet.table_header_font
    } else {
        ctx.sheet.table_body_font
    };
    let anchor_h = cell_font.size.max(1.0);

    // Stamp zero-width anchors for revealed `$math$` spans inside this active table cell
    // so `mount_live_math_edit_previews` floats a live preview right below the formula.
    let mut pending_math_anchors: Vec<(BufferOffset, Option<El>)> = if ctx.math_enabled {
        let raw_runs: Vec<pica_editor::Run> = leaf
            .runs
            .iter()
            .map(|r| pica_editor::Run {
                range: r.range.clone(),
                style: r.style,
                class: r.class,
                link: r.link.clone(),
            })
            .collect();
        inline_math_spans(ctx.document.text(), &raw_runs)
            .into_iter()
            .enumerate()
            .filter_map(|(span_idx, sp)| {
                if sp.range.end <= cell_range.start || sp.range.start >= cell_range.end {
                    return None;
                }
                if ctx.policy.is_read_only() || !range_touches_reveal(&sp.range, ctx.reveal) {
                    return None;
                }
                let anchor_key = format!(
                    "{}math-inline-anchor-b{block_index}-l{}-s{span_idx}",
                    ctx.key_prefix, leaf.index
                );
                Some((
                    sp.range.start.max(cell_range.start),
                    Some(el().key(anchor_key).size(0.0, anchor_h).a11y_hidden()),
                ))
            })
            .collect()
    } else {
        Vec::new()
    };

    let mut content = String::new();
    let mut spans = Vec::new();
    let mut strikes = Vec::new();
    let mut baseline_offsets = Vec::new();
    let mut span_boxes = Vec::new();
    let mut inline_anchors: Vec<(usize, f32, El)> = Vec::new();
    let mut highlights = Vec::new();
    let mut caret_at = None;
    let mut fallback_after: Option<usize> = None;
    let mut fallback_before: Option<usize> = None;

    for run in &leaf.runs {
        let ov_start = run.range.start.max(cell_range.start);
        let ov_end = run.range.end.min(cell_range.end);
        if ov_start >= ov_end {
            continue;
        }
        let local_off_start = ov_start.get().saturating_sub(run.range.start.get());
        let local_off_end = ov_end.get().saturating_sub(run.range.start.get());
        let slice = run.text.get(local_off_start..local_off_end)?;
        let start = content.len();
        content.push_str(slice);
        let end = content.len();
        for (anchor_off, slot) in &mut pending_math_anchors {
            if *anchor_off >= ov_start
                && *anchor_off <= ov_end
                && let Some(anchor_el) = slot.take()
            {
                let delta = (anchor_off.get() - ov_start.get()).min(end - start);
                let mut at = start + delta;
                while at > start && !content.is_char_boundary(at) {
                    at -= 1;
                }
                inline_anchors.push((at, anchor_h, anchor_el));
            }
        }
        if end > start {
            spans.push(run_span(
                run,
                start..end,
                &leaf.kind,
                ctx.theme,
                &ctx.sheet,
                ctx.is_live,
            ));
            if let Some(off) =
                baseline_offset_for_style(run.style, cell_font.size, cell_font.line_px())
            {
                baseline_offsets.push((start..end, off));
            }
            if run.style.contains(RunStyle::STRIKETHROUGH) && !run.style.contains(RunStyle::SYNTAX)
            {
                strikes.push((start, end, Some(ctx.theme.muted)));
            }
        }
        if caret_at.is_none() {
            if ctx.caret_buffer >= ov_start && ctx.caret_buffer <= ov_end {
                let delta = (ctx.caret_buffer.get() - ov_start.get()).min(end - start);
                let mut at = start + delta;
                while at > start && !content.is_char_boundary(at) {
                    at -= 1;
                }
                caret_at = Some(at);
            } else if ctx.caret_buffer > ov_end {
                fallback_after = Some(end);
            } else if fallback_before.is_none() {
                fallback_before = Some(start);
            }
        }
        let map_buf_range = |range: &Range<BufferOffset>| -> Option<Range<usize>> {
            if range.start >= range.end {
                return None;
            }
            let s_buf = range.start.max(ov_start);
            let e_buf = range.end.min(ov_end);
            if s_buf < e_buf {
                let s = start + (s_buf.get() - ov_start.get());
                let e = start + (e_buf.get() - ov_start.get());
                if e <= end { Some(s..e) } else { None }
            } else {
                None
            }
        };
        if ctx.preedit.is_none()
            && let Some(sel) = map_buf_range(&ctx.selection_buffer)
        {
            highlights.push((sel, ctx.theme.selection));
        }
        for (match_range, is_active) in ctx.find_matches {
            if let Some(m) = map_buf_range(match_range) {
                highlights.push((
                    m,
                    if *is_active {
                        ctx.theme.find_active
                    } else {
                        ctx.theme.find_match
                    },
                ));
            }
        }
    }

    if caret_at.is_none()
        && ctx.caret_buffer >= cell_range.start
        && ctx.caret_buffer <= cell_range.end
    {
        caret_at = fallback_after.or(fallback_before).or(Some(content.len()));
    }
    if let Some(at) = caret_at
        && let Some(text_pre) = ctx.preedit
        && !text_pre.is_empty()
    {
        let pre_len = text_pre.len();
        content.insert_str(at, text_pre);
        shift_spans_and_strikes(&mut spans, &mut strikes, at, pre_len);
        shift_highlights(&mut highlights, at, pre_len);
        shift_ranged_items(&mut baseline_offsets, at, pre_len);
        shift_ranged_items(&mut span_boxes, at, pre_len);
        for (a_at, ..) in &mut inline_anchors {
            if *a_at > at {
                *a_at += pre_len;
            }
        }
        spans.push(
            Span::new(at, at + pre_len)
                .color(ctx.theme.preedit)
                .underline(ctx.theme.preedit),
        );
    }

    Some(ActiveCellDisplay {
        cell,
        text: content,
        spans,
        strikes,
        baseline_offsets,
        span_boxes,
        inline_anchors,
        caret_at,
        highlights,
        caret: ctx.caret.clone(),
        leaf_key: format!(
            "leaf-{}-{}-{}",
            cell_range.start.get(),
            cell_range.end.get(),
            leaf.index
        ),
    })
}

pub(super) fn callout_default_title(kind: &str) -> String {
    match kind.to_ascii_lowercase().as_str() {
        "note" => crate::i18n::tr("callout.note"),
        "tip" => crate::i18n::tr("callout.tip"),
        "important" => crate::i18n::tr("callout.important"),
        "warning" => crate::i18n::tr("callout.warning"),
        "caution" => crate::i18n::tr("callout.caution"),
        other => {
            let mut chars = other.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => crate::i18n::tr("callout.note"),
            }
        }
    }
}

pub(super) fn range_touches_reveal(
    range: &Range<BufferOffset>,
    reveal: &[Range<BufferOffset>],
) -> bool {
    reveal.iter().any(|sel| {
        if sel.is_empty() {
            sel.start >= range.start && sel.start <= range.end
        } else {
            sel.start < range.end && sel.end > range.start
        }
    })
}

/// Like [`range_touches_reveal`], but excludes a collapsed caret sitting
/// strictly at `leaf_range.end` when the leaf terminates with a line ending
/// (because that offset is on the next line or trailing empty line).
pub(super) fn leaf_touches_reveal(
    leaf_range: &Range<BufferOffset>,
    text: &pica_buffer::Rope,
    reveal: &[Range<BufferOffset>],
) -> bool {
    crate::document::leaf_touches_reveal(leaf_range, text, reveal)
}

/// Collects all CST `SyntaxKind::FootnoteRef` node ranges inside `leaf_range`
/// beneath top-level block `block_index`.
pub(crate) fn footnote_ref_node_ranges(
    syntax: &pica_markdown::SyntaxTree,
    text: &pica_buffer::Rope,
    block_index: usize,
    leaf_range: &Range<BufferOffset>,
) -> Vec<Range<BufferOffset>> {
    let Some(block) = syntax.top_level_block(block_index) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut stack = vec![block];
    while let Some(node) = stack.pop() {
        let range = node.range();
        if range.end <= leaf_range.start || range.start >= leaf_range.end {
            continue;
        }
        match node.kind() {
            pica_markdown::SyntaxKind::FootnoteRef => {
                if range.start >= leaf_range.start && range.end <= leaf_range.end {
                    out.push(range);
                }
            }
            pica_markdown::SyntaxKind::InlineContent => {
                let resolved = syntax.inline(text, &node);
                let mut children: Vec<_> = resolved.child_nodes().collect();
                stack.extend(children.drain(..).rev());
            }
            pica_markdown::SyntaxKind::FencedCodeBlock
            | pica_markdown::SyntaxKind::IndentedCodeBlock
            | pica_markdown::SyntaxKind::MathBlock
            | pica_markdown::SyntaxKind::HtmlBlock
            | pica_markdown::SyntaxKind::Frontmatter
            | pica_markdown::SyntaxKind::CodeSpan
            | pica_markdown::SyntaxKind::InlineMath
            | pica_markdown::SyntaxKind::InlineHtml
            | pica_markdown::SyntaxKind::Autolink => {}
            _ => {
                let mut children: Vec<_> = node.child_nodes().collect();
                stack.extend(children.drain(..).rev());
            }
        }
    }
    out.sort_by_key(|r| r.start);
    out
}

/// Groups contiguous `FOOTNOTE_REF` runs that belong to the same CST
/// `SyntaxKind::FootnoteRef` token while keeping adjacent references
/// (`[^a][^b]`) strictly separate.
pub(crate) fn group_footnote_ref_runs(
    runs: &[TextRun],
    cst_ranges: &[Range<BufferOffset>],
) -> Vec<(Range<BufferOffset>, String)> {
    let enclosing_cst = |range: &Range<BufferOffset>| -> Option<usize> {
        let idx = cst_ranges.partition_point(|n| n.end <= range.start);
        cst_ranges
            .get(idx)
            .filter(|n| range.start >= n.start && range.end <= n.end)
            .map(|_| idx)
    };
    let mut groups: Vec<(Option<usize>, Range<BufferOffset>, String)> = Vec::new();
    for r in runs {
        if !r.style.contains(RunStyle::FOOTNOTE_REF) {
            continue;
        }
        let node_id = enclosing_cst(&r.range);
        let should_merge = groups.last().is_some_and(|(last_id, last_r, last_txt)| {
            if last_r.end != r.range.start {
                return false;
            }
            match (last_id, node_id) {
                (Some(a), Some(b)) => *a == b,
                (None, None) => {
                    let trimmed = last_txt.trim();
                    let last_closed = trimmed.starts_with("[^") && trimmed.ends_with(']');
                    !last_closed && !r.text.starts_with("[^")
                }
                _ => false,
            }
        });
        if should_merge && let Some((_, last_r, last_txt)) = groups.last_mut() {
            last_r.end = r.range.end;
            last_txt.push_str(&r.text);
        } else {
            groups.push((node_id, r.range.clone(), r.text.clone()));
        }
    }
    groups
        .into_iter()
        .map(|(_, range, raw)| (range, raw))
        .collect()
}

/// Extracts a segmented [`CodeSource`] for Tree-sitter highlighting from the CST
/// `CodeBody` node and `leaf`'s projected runs so container prefixes (`> `, list
/// indents) and closing fences are excluded and scopes map back accurately.
pub(super) fn extract_fenced_code_source(
    document: &pica_editor::DocumentSession,
    block_index: usize,
    leaf: &LeafSnapshot,
) -> Option<CodeSource> {
    let block_node = document.syntax().top_level_block(block_index)?;
    let body = code_body_range_in(&block_node, &leaf.content_range)
        .or_else(|| code_body_range_in(&block_node, &leaf.range))?;
    CodeSource::from_styled_ranges(
        document.text(),
        &body,
        leaf.runs.iter().map(|r| (r.range.clone(), r.style)),
    )
}

/// Extracts container-stripped code body text for Mermaid rendering and the
/// code-block Copy button without enforcing Tree-sitter's per-line size limit.
pub(super) fn extract_code_body_text(
    document: &pica_editor::DocumentSession,
    block_index: usize,
    leaf: &LeafSnapshot,
) -> String {
    if let Some(block_node) = document.syntax().top_level_block(block_index)
        && let Some(body) = code_body_range_in(&block_node, &leaf.content_range)
            .or_else(|| code_body_range_in(&block_node, &leaf.range))
    {
        let mut content = String::new();
        for run in &leaf.runs {
            if !run.style.contains(RunStyle::CODE) || run.style.contains(RunStyle::SYNTAX) {
                continue;
            }
            let buf = run.range.start.max(body.start)..run.range.end.min(body.end);
            if buf.start < buf.end {
                content.push_str(&document.text().slice(buf));
            }
        }
        return content.trim_end_matches(['\r', '\n']).to_owned();
    }
    let mut from_runs = String::new();
    for run in &leaf.runs {
        if run.style.contains(RunStyle::CODE) && !run.style.contains(RunStyle::SYNTAX) {
            from_runs.push_str(&run.text);
        }
    }
    if !from_runs.is_empty() {
        return from_runs.trim_end_matches(['\r', '\n']).to_owned();
    }
    extract_fenced_code_body_with_start(document.text(), &leaf.content_range).0
}

/// Returns `true` when `leaf` represents a `SyntaxKind::FencedCodeBlock` (as opposed to
/// a 4-space `IndentedCodeBlock`), checking both top-level and nested container blocks.
fn is_fenced_code_leaf(
    document: &pica_editor::DocumentSession,
    block_index: usize,
    leaf: &LeafSnapshot,
) -> bool {
    let Some(block_node) = document.syntax().top_level_block(block_index) else {
        return false;
    };
    let mut stack = vec![block_node];
    while let Some(node) = stack.pop() {
        let range = node.range();
        if range.end <= leaf.content_range.start || range.start >= leaf.content_range.end {
            continue;
        }
        match node.kind() {
            pica_markdown::SyntaxKind::FencedCodeBlock => return true,
            pica_markdown::SyntaxKind::IndentedCodeBlock => return false,
            _ => {
                for child in node.child_nodes() {
                    stack.push(child);
                }
            }
        }
    }
    false
}

/// Renders one collapsible `<details>` / `<summary>` card when `safe_inline_html` is enabled.
fn render_html_details_card(
    ctx: &BlockRenderCtx<'_>,
    details: &HtmlDetailsBlock,
    expanded: bool,
) -> El {
    let theme = ctx.theme;
    let doc_id = ctx.id;
    let start_idx = details.start_block_index;
    let wkey_tog = ctx.window_key.to_owned();
    let wkey_edit = ctx.window_key.to_owned();
    let edit_offset = BufferOffset::new(details.opener_byte_range.start);
    let summary_text = if details.summary.trim().is_empty() {
        crate::i18n::tr("editor.details_default_summary")
    } else {
        details.summary.clone()
    };
    let chevron = if expanded { "▾" } else { "▸" };
    let toggle_btn = button_base(
        format!("{}html-details-toggle-{start_idx}", ctx.key_prefix),
        summary_text.clone(),
        theme,
    )
    .grow(1.0)
    .min_w(0.0)
    .items_center()
    .gap(8.0)
    .on_press_tx(move |s: &mut WorkbenchState, _| {
        if let Some(w) = s.windows.get_mut(&wkey_tog) {
            let pair = (doc_id, start_idx);
            if !w.sub.toggled_details_blocks.remove(&pair) {
                w.sub.toggled_details_blocks.insert(pair);
            }
        }
    })
    .child(
        text(chevron)
            .shrink_by(0.0)
            .font(theme.label_sm)
            .color(theme.accent)
            .a11y_hidden(),
    )
    .child(
        text(summary_text)
            .grow(1.0)
            .min_w(0.0)
            .font(
                TextStyle::new(ctx.sheet.paragraph.font.size, 600.0).lh(ctx
                    .sheet
                    .paragraph
                    .font
                    .line_px()),
            )
            .color(theme.ink)
            .wrap_anywhere(),
    );

    let mut header = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(8.0)
        .child(toggle_btn);
    if !ctx.policy.is_read_only() {
        let edit_label = crate::i18n::tr("custom_syntax.edit_block_source");
        header = header.child(
            button_base(
                format!("{}html-details-edit-{start_idx}", ctx.key_prefix),
                edit_label.clone(),
                theme,
            )
            .shrink_by(0.0)
            .px(6.0)
            .py(2.0)
            .radius(4.0)
            .on_press_tx(move |s: &mut WorkbenchState, tx| {
                use crate::state::WindowHost as _;
                let _ = s.route(&wkey_edit, |w| {
                    w.select_buffer_range(edit_offset..edit_offset, false);
                });
                tx.focus(EDITOR_KEY, false);
            })
            .child(text(edit_label).font(theme.micro).color(theme.muted)),
        );
    }

    let mut card = col()
        .key(format!("{}html-details-card-{start_idx}", ctx.key_prefix))
        .w_full()
        .min_w(0.0)
        .px(12.0)
        .py(8.0)
        .gap(8.0)
        .radius(8.0)
        .fill(theme.sunken.alpha(if theme.dark { 0.55 } else { 0.65 }))
        .border(1.0, theme.rule.alpha(0.7))
        .child(header);

    if expanded && !details.inline_body.trim().is_empty() {
        let math_ctx = ctx
            .math_enabled
            .then_some((&ctx.host.app.islands.math, ctx.scale));
        let follow_link_cb: crate::custom_syntax::FollowLinkCallback<WorkbenchState> = Rc::new(
            move |s: &mut WorkbenchState, dest: &str, tx: &mut rune::Tx| {
                use crate::state::WindowHost as _;
                s.follow_link(dest, tx);
            },
        );
        card = card.child(
            col()
                .key(format!("{}html-details-body-{start_idx}", ctx.key_prefix))
                .w_full()
                .min_w(0.0)
                .pt(2.0)
                .child(crate::custom_syntax::render_markdown_snippet::<
                    WorkbenchState,
                >(
                    &details.inline_body,
                    Some(ctx.compiled_custom_syntax),
                    ctx.sheet.paragraph.font,
                    ctx.sheet.paragraph.color,
                    theme,
                    &ctx.sheet,
                    math_ctx,
                    Some(follow_link_cb),
                )),
        );
    }
    card
}

pub(super) fn extract_fenced_code_body_with_start(
    rope: &pica_buffer::Rope,
    range: &Range<BufferOffset>,
) -> (String, BufferOffset) {
    let raw = rope.slice(range.clone()).to_string();
    let mut start_off = 0_usize;
    let mut end_off = raw.len();

    let first_line_end = raw.find('\n').map_or(raw.len(), |idx| idx + 1);
    let first_line = raw[..first_line_end].trim_end_matches(['\r', '\n']);
    if first_line.trim_start().starts_with("```") || first_line.trim_start().starts_with("~~~") {
        start_off = first_line_end;
    }

    let rest = &raw[start_off..end_off];
    let trimmed_end = rest.trim_end_matches(['\r', '\n']);
    let last_line_start = trimmed_end.rfind('\n').map_or(0, |idx| idx + 1);
    let last_line = &trimmed_end[last_line_start..];
    if !trimmed_end.is_empty()
        && (last_line.trim_start().starts_with("```") || last_line.trim_start().starts_with("~~~"))
    {
        end_off = start_off + last_line_start;
    }

    let body = raw[start_off..end_off]
        .trim_end_matches(['\r', '\n'])
        .to_owned();
    let body_start = BufferOffset::new(range.start.get().saturating_add(start_off));
    (body, body_start)
}

/// Mounts zero-lag (`<1ms`) micro-popovers ONLY for the specific `$math$` span(s)
/// (or `$$ ... $$` math block) actively touched by the caret/selection (`ctx.reveal`).
///
/// Editing normal prose in a paragraph that contains formulas never triggers a
/// popup, and each revealed `$math$` token gets its own compact micro-popover
/// anchored directly below its inline token position rather than one paragraph-wide bar.
pub(super) fn mount_live_math_edit_previews(
    ctx: &BlockRenderCtx<'_>,
    block_index: usize,
    leaf: &LeafSnapshot,
    overlays: &mut Vec<El>,
) {
    if ctx.policy.is_read_only() {
        return;
    }
    let theme = ctx.theme;

    if matches!(leaf.kind, LeafKind::MathBlock) {
        if !range_touches_reveal(&leaf.range, ctx.reveal) {
            return;
        }
        let body_owned = block_math_body_from_text_runs(&leaf.runs).unwrap_or_else(|| {
            let raw = ctx
                .document
                .text()
                .slice(leaf.content_range.clone())
                .to_string();
            raw.trim()
                .strip_prefix("$$")
                .and_then(|s| s.strip_suffix("$$"))
                .or_else(|| {
                    raw.trim()
                        .strip_prefix("\\[")
                        .and_then(|s| s.strip_suffix("\\]"))
                })
                .unwrap_or(raw.as_str())
                .trim()
                .to_owned()
        });
        let body = body_owned.as_str();
        if body.is_empty() {
            return;
        }
        let eq_label = ctx
            .math_block_numbers
            .get(&leaf.content_range.start.get())
            .or_else(|| ctx.math_block_numbers.get(&leaf.range.start.get()))
            .map(String::as_str);
        let max_card_w = ctx.avail_width.clamp(120.0, 640.0);
        let rendered = block_math_preview_immediate(
            &ctx.host.app.islands.math,
            body,
            theme,
            &ctx.sheet,
            ctx.scale,
            eq_label,
            Some((max_card_w - 2.0).max(120.0)),
        );
        let key = format!("{}math-live-preview-b{block_index}", ctx.key_prefix);
        let anchor_k = format!(
            "{}{}",
            ctx.key_prefix,
            crate::document::indexed_leaf_key(block_index, leaf.index)
        );
        let card = col()
            .key(key)
            .max_w(max_card_w)
            .fill(theme.raised)
            .radius(8.0)
            .border(1.0, theme.rule)
            .box_shadow(Shadow {
                x: 0.0,
                y: 8.0,
                blur: 22.0,
                spread: -4.0,
                color: Color::BLACK.alpha(if theme.dark { 0.38 } else { 0.14 }),
                inset: false,
            })
            .child(rendered);
        overlays.push(
            card.anchored_fit(anchor_k, rune::Side::Bottom, rune::Align::Start, 6.0)
                .anchored_margin(8.0),
        );
        return;
    }

    let raw_runs: Vec<pica_editor::Run> = leaf
        .runs
        .iter()
        .map(|r| pica_editor::Run {
            range: r.range.clone(),
            style: r.style,
            class: r.class,
            link: r.link.clone(),
        })
        .collect();
    let spans = inline_math_spans(ctx.document.text(), &raw_runs);
    if spans.is_empty() {
        return;
    }
    let math_size = ctx.sheet.inline_math_size(&leaf.kind);
    let math_color = ctx.sheet.block_for_leaf(&leaf.kind).color;

    for (span_idx, sp) in spans.into_iter().enumerate() {
        if !range_touches_reveal(&sp.range, ctx.reveal) {
            continue;
        }
        let body = ctx.document.text().slice(sp.body).to_string();
        let trimmed = body.trim();
        if trimmed.is_empty() {
            continue;
        }
        let max_pill_w = ctx.avail_width.clamp(120.0, 460.0);
        let (content, pill_min_w, pill_min_h) = if let Some((w, h, _, img_el)) =
            inline_math_box_sized_mode(
                &ctx.host.app.islands.math,
                trimmed,
                sp.display,
                math_size,
                math_color,
                ctx.scale,
                true,
            ) {
            (
                row()
                    .w(w)
                    .h(h)
                    .shrink_by(0.0)
                    .items_center()
                    .child(img_el.shrink_by(0.0)),
                (w + 16.0).min(max_pill_w),
                h + 10.0,
            )
        } else {
            (
                row()
                    .gap(4.0)
                    .items_center()
                    .child(text("LaTeX …").font(theme.mono_sm).color(theme.muted)),
                76.0,
                26.0,
            )
        };
        let key = format!(
            "{}math-live-preview-b{block_index}-l{}-s{span_idx}",
            ctx.key_prefix, leaf.index
        );
        let anchor_k = format!(
            "{}math-inline-anchor-b{block_index}-l{}-s{span_idx}",
            ctx.key_prefix, leaf.index
        );
        let pill = row()
            .key(key)
            .min_w(pill_min_w)
            .max_w(max_pill_w)
            .min_h(pill_min_h)
            .px(8.0)
            .py(5.0)
            .items_center()
            .child(content);
        overlays.push(
            crate::theme::frosted_surface(pill, theme, 6.0)
                .anchored_fit(anchor_k, rune::Side::Bottom, rune::Align::Start, 4.0)
                .anchored_margin(6.0),
        );
    }
}

/// Resolves a block-relative UTF-8 offset into the active document's live
/// [`BufferOffset`] at click time so memoized blocks never capture stale offsets.
pub(super) fn resolve_block_offset(
    window: &crate::state::WindowViewMut<'_>,
    block_index: usize,
    rel_offset: usize,
) -> Option<BufferOffset> {
    let id = window.active_document()?;
    let doc = window.workspace.document(id)?;
    let start = doc.syntax().top_level_range(block_index)?.start.get();
    let end = doc.text().end().get();
    Some(BufferOffset::new(start.saturating_add(rel_offset).min(end)))
}

/// Extracts the clean LaTeX body of a `MathBlock` leaf directly from its
/// projected [`TextRun`]s, stripping fence delimiters (`$$`, `\[`, `\]`) and
/// enclosing container prefixes (`> `, list indentation) on every line.
pub(super) fn block_math_body_from_text_runs(runs: &[TextRun]) -> Option<String> {
    let mut out = String::new();
    for run in runs
        .iter()
        .filter(|r| r.style.contains(RunStyle::MATH) && !r.style.contains(RunStyle::SYNTAX))
    {
        out.push_str(&run.text);
    }
    let trimmed = out.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// Wraps a rendered leaf in Live-mode Callout cards, Blockquote left rails,
/// Bullet/Ordered/Task list gutters, nested list continuation indents, and
/// Footnote definition labels derived strictly from `pica-editor::Container`.
#[allow(clippy::too_many_arguments)]
pub(super) fn wrap_containers(
    block_index: usize,
    block_start: BufferOffset,
    leaf: &LeafSnapshot,
    inner: El,
    theme: WorkbenchTheme,
    sheet: &DocumentStyleSheet,
    glossary: &pica_markdown::GlossaryIndex,
    is_live: bool,
    skip_outermost_container: bool,
) -> El {
    if !is_live || leaf.containers.is_empty() {
        return inner;
    }
    let leaf_lh = sheet.block_for_leaf(&leaf.kind).font.line_px();
    let bullet_top_pad = ((leaf_lh - theme.body.line_px()) * 0.5).max(1.0);
    let mut out = inner;
    for (idx, container) in leaf.containers.iter().enumerate().rev() {
        if skip_outermost_container && idx == 0 {
            continue;
        }
        match container {
            Container::ListItem {
                marker: ListMarker::Task { checked, at },
                first: true,
            } => {
                let rel_off = at.get().saturating_sub(block_start.get());
                let was_checked = *checked;
                let checkbox = row()
                    .key(format!("task-checkbox-b{block_index}-{rel_off}"))
                    .role("checkbox")
                    .checked(was_checked)
                    .preserve_focus_on_press(true)
                    .label(if was_checked {
                        "Completed task"
                    } else {
                        "Incomplete task"
                    })
                    .size(16.0, 16.0)
                    .center()
                    .radius(4.0)
                    .cursor(Cursor::Pointer)
                    .fill(if was_checked {
                        theme.accent
                    } else {
                        Color::TRANSPARENT
                    })
                    .border(
                        1.5,
                        if was_checked {
                            theme.accent
                        } else {
                            theme.muted
                        },
                    )
                    .on_press_tx(move |s: &mut WorkbenchState, tx| {
                        let k = WorkbenchState::event_key(tx).to_owned();
                        s.route(&k, |w| {
                            if let Some(box_at) = resolve_block_offset(w, block_index, rel_off) {
                                w.toggle_task_at(box_at);
                            }
                        });
                        tx.focus(EDITOR_KEY, false);
                    })
                    .child(
                        text(if was_checked { "✓" } else { "" })
                            .font(theme.caption_strong)
                            .color(theme.paper),
                    );
                let cb_top_pad = ((leaf_lh - 16.0) * 0.5).max(2.0);
                out = row()
                    .w_full()
                    .gap(8.0)
                    .items_start()
                    .child(el().pt(cb_top_pad).child(checkbox))
                    .child(el().grow(1.0).min_w(0.0).child(out));
            }
            Container::ListItem {
                marker: ListMarker::Bullet,
                first: true,
            } => {
                let depth = leaf.containers[..idx]
                    .iter()
                    .filter(|c| matches!(c, Container::ListItem { .. }))
                    .count();
                let glyph = match depth {
                    0 => "•",
                    1 => "◦",
                    _ => "▪",
                };
                out = row()
                    .w_full()
                    .gap(4.0)
                    .items_start()
                    .child(
                        row().w(20.0).justify_center().pt(bullet_top_pad).child(
                            text(glyph)
                                .font(theme.body)
                                .color(theme.muted)
                                .a11y_hidden(),
                        ),
                    )
                    .child(el().grow(1.0).min_w(0.0).child(out));
            }
            Container::ListItem {
                marker: ListMarker::Ordered { number, delimiter },
                first: true,
            } => {
                out = row()
                    .w_full()
                    .gap(6.0)
                    .items_start()
                    .child(
                        row().min_w(22.0).justify_end().pt(bullet_top_pad).child(
                            text(format!("{number}{delimiter}"))
                                .font(theme.body)
                                .color(theme.muted)
                                .a11y_hidden(),
                        ),
                    )
                    .child(el().grow(1.0).min_w(0.0).child(out));
            }
            Container::ListItem {
                marker,
                first: false,
            } => {
                let indent_px = if matches!(marker, ListMarker::Ordered { .. }) {
                    28.0
                } else {
                    24.0
                };
                out = col().w_full().min_w(0.0).pl(indent_px).child(out);
            }
            Container::Footnote { id, first: true } => {
                // `pica-editor` folds `[^id]: ` when unrevealed/Reading and reveals it
                // when editing; render a compact quiet label only while `[^id]:` is folded
                // so the badge never duplicates the revealed syntax marker.
                let marker_revealed = leaf
                    .runs
                    .first()
                    .is_some_and(|r| r.text.trim_start().starts_with("[^"));
                let content = if marker_revealed {
                    out
                } else {
                    let badge_label = glossary
                        .footnote(id)
                        .and_then(|f| f.number)
                        .map_or_else(|| format!("[{id}]"), |n| format!("{n}."));
                    row()
                        .w_full()
                        .min_w(0.0)
                        .gap(6.0)
                        .items_start()
                        .child(
                            row()
                                .key(format!("footnote-def-badge-b{block_index}-{}", leaf.index))
                                .min_w(20.0)
                                .justify_end()
                                .shrink_by(0.0)
                                .pt(bullet_top_pad)
                                .child(
                                    text(badge_label)
                                        .font(theme.caption_strong)
                                        .color(theme.accent)
                                        .a11y_hidden(),
                                ),
                        )
                        .child(col().grow(1.0).min_w(0.0).child(out))
                };
                out = col()
                    .w_full()
                    .min_w(0.0)
                    .pl(12.0)
                    .py(1.0)
                    .border_sides([0.0, 0.0, 0.0, 2.0], theme.rule.alpha(0.75))
                    .child(content);
            }
            Container::Footnote { first: false, .. } => {
                out = col()
                    .w_full()
                    .min_w(0.0)
                    .pl(12.0)
                    .border_sides([0.0, 0.0, 0.0, 2.0], theme.rule.alpha(0.45))
                    .child(out);
            }
            Container::Quote => {
                out = col()
                    .w_full()
                    .min_w(0.0)
                    .pl(16.0)
                    .border_sides([0.0, 0.0, 0.0, 3.0], theme.rule)
                    .child(out);
            }
            Container::Callout { kind, .. } => {
                let family = CalloutFamily::from_kind(kind);
                let (accent, fill) = theme.callout_colors(family);
                out = col()
                    .w_full()
                    .min_w(0.0)
                    .px(14.0)
                    .py(8.0)
                    .radius(8.0)
                    .fill(fill)
                    .border_sides([0.0, 0.0, 0.0, 3.0], accent)
                    .child(out);
            }
        }
    }
    out
}

pub(super) fn shift_spans_and_strikes(
    spans: &mut Vec<Span>,
    strikes: &mut Vec<(usize, usize, Option<Color>)>,
    at: usize,
    len: usize,
) {
    if len == 0 {
        return;
    }
    if let Ok(at_u32) = u32::try_from(at)
        && let Ok(len_u32) = u32::try_from(len)
    {
        let mut shifted = Vec::with_capacity(spans.len() + 2);
        for mut span in spans.drain(..) {
            if span.end <= at_u32 {
                shifted.push(span);
            } else if span.start >= at_u32 {
                span.start = span.start.saturating_add(len_u32);
                span.end = span.end.saturating_add(len_u32);
                shifted.push(span);
            } else {
                let mut tail = span.clone();
                span.end = at_u32;
                tail.start = at_u32.saturating_add(len_u32);
                tail.end = tail.end.saturating_add(len_u32);
                shifted.push(span);
                shifted.push(tail);
            }
        }
        *spans = shifted;
    }
    let mut shifted_strikes = Vec::with_capacity(strikes.len() + 1);
    for (s, e, color) in strikes.drain(..) {
        if e <= at {
            shifted_strikes.push((s, e, color));
        } else if s >= at {
            shifted_strikes.push((s + len, e + len, color));
        } else {
            shifted_strikes.push((s, at, color));
            shifted_strikes.push((at + len, e + len, color));
        }
    }
    *strikes = shifted_strikes;
}

/// Shifts rendered text highlight ranges (Find, Agent, diagnostic backgrounds)
/// around an inline IME preedit inserted at `at` with UTF-8 byte length `len`.
///
/// Mirrors [`shift_spans_and_strikes`]: ranges ending at or before `at` stay
/// unchanged, ranges starting at or after `at` shift right by `len`, and any
/// range straddling `at` splits cleanly around the preedit so diagnostic
/// backgrounds stay aligned with diagnostic underlines.
pub(super) fn shift_highlights(highlights: &mut Vec<(Range<usize>, Color)>, at: usize, len: usize) {
    if len == 0 || highlights.is_empty() {
        return;
    }
    let mut shifted = Vec::with_capacity(highlights.len() + 1);
    for (range, color) in highlights.drain(..) {
        if range.end <= at {
            shifted.push((range, color));
        } else if range.start >= at {
            shifted.push(((range.start + len)..(range.end + len), color));
        } else {
            shifted.push((range.start..at, color));
            shifted.push(((at + len)..(range.end + len), color));
        }
    }
    *highlights = shifted;
}
