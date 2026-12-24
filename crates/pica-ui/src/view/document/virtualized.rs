//! `El::virtual_rows` virtualized document body for large (> 64 blocks) documents.

#[allow(unused_imports)]
use super::super::{blocks::*, chrome_tabs::*, launcher::*, leaves::*, *};
#[allow(unused_imports)]
use super::{canvas::*, chrome::*, margin_rail::*, popovers::*, semantic::*};

/// Virtualized projection via `El::virtual_rows` for large documents (> 64 top-level blocks).
/// Uses the exact same `render_semantic_block` pipeline as `semantic_document` so large
/// documents retain every highlight, container, rich island, and diagnostic while staying O(visible).
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub(in crate::view) fn virtualized_document(
    host: &WorkbenchState,
    state: &WindowView<'_>,
    window_key: &str,
    id: DocumentId,
    pane_slot: Option<crate::dock::PaneSlotId>,
    pane_id: pica_editor::PaneId,
    is_focused_pane: bool,
    key_prefix: &str,
    policy: ProjectionPolicy,
    theme: WorkbenchTheme,
    scale: f32,
    overlays: &mut Vec<El>,
) -> El {
    let Some((document, pane, _)) = state.document_and_pane_in_slot(pane_slot, id) else {
        return text("Document unavailable").color(theme.error);
    };
    let block_count = document.syntax().top_level_count();
    let revision = document.revision().get();
    let is_live = policy.is_rendered();

    // Build shared document-level metadata ONCE per frame instead of once per virtual row.
    let trailing_empty_line = crate::document::has_trailing_empty_line(document.text(), policy);
    let (shared_meta, needs_trailing_caret, caret_on_trailing) = {
        let cache = state.window.snapshot_cache.borrow();
        let cached = cache
            .get(&(id, pane_id))
            .unwrap_or_else(|| unreachable!("populated"));
        let shared = Rc::new(SharedDocMeta::build(
            host,
            state,
            id,
            pane_slot,
            document,
            pane,
            policy,
            &cached.reveal,
        ));
        let caret_past_blocks = if policy.is_read_only() {
            false
        } else if block_count == 0 {
            true
        } else {
            let last_range = document.syntax().top_level_range(block_count - 1);
            match last_range {
                Some(r) => {
                    shared.caret_buffer > r.end
                        || (shared.caret_buffer == r.end
                            && (r.end < document.text().end() || trailing_empty_line))
                }
                None => true,
            }
        };
        let trailing = (!policy.is_read_only() && block_count == 0)
            || trailing_empty_line
            || caret_past_blocks;
        (shared, trailing, caret_past_blocks)
    };

    let wk = WinKey::new(window_key);
    let wk_build = wk.clone();
    let pfx_key = key_prefix.to_owned();
    let pfx_build = key_prefix.to_owned();
    let doc_key_id = document_key(id);

    // Mount open TableMenu popup in top-level overlays for virtualized documents.
    let can_display_table_menu = host.is_workspace_session(window_key);
    let allow_table_popover =
        crate::ui_layers::resolve_active_popover(host, state.window, window_key)
            == Some(crate::ui_layers::ActivePopoverLayer::TableMenu);
    if is_live
        && is_focused_pane
        && shared_meta.table_ops_enabled
        && allow_table_popover
        && state.window.sub.table_menu.open
        && let Some(range) = &state.window.sub.table_menu.table_range
        && let Some(table_view) = TableView::at(document.syntax(), range.start)
    {
        let block_idx = document.syntax().top_level_index_at(range.start);
        let cache = state.window.snapshot_cache.borrow();
        let runs: Vec<pica_editor::Run> = block_idx
            .and_then(|idx| {
                cache
                    .get(&(id, pane_id))
                    .and_then(|c| block_snapshot_projected(document, &c.viewport, idx))
            })
            .and_then(|b| {
                b.leaves
                    .into_iter()
                    .find(|l| matches!(l.kind, LeafKind::Table))
            })
            .map(|l| l.to_editor_runs())
            .unwrap_or_default();
        let model = TableModel::from_table(
            document.text(),
            document.syntax(),
            &table_view,
            &runs,
            document.revision(),
            key_prefix,
        );
        let pres_ctx = if can_display_table_menu {
            state
                .window
                .sub
                .sidecar
                .for_document(id)
                .and_then(|s| s.table_for_range(&model.range))
                .map(|lk| TablePresentationContext {
                    table_key: lk.table_key,
                    presentation: lk.presentation,
                    live_resize: state
                        .window
                        .sub
                        .table_resize_preview
                        .as_ref()
                        .filter(|(tk, _, _)| tk == lk.table_key)
                        .map(|(_, c, w)| (*c, *w)),
                    can_persist: true,
                })
        } else {
            None
        };
        let cbs = make_table_callbacks(&wk, id, pane_id, document.revision());
        mount_active_table_menu_overlay(
            &model,
            &state.window.sub.table_menu,
            shared_meta.table_ops_enabled,
            pres_ctx,
            theme,
            &cbs,
            overlays,
        );
    }

    let total_rows = block_count + usize::from(needs_trailing_caret);
    let mut stack = col()
        .key(format!("{key_prefix}document-virtual-stack"))
        .motion(rune::Spring::NONE)
        .instant_changes()
        .w_full();
    if let Some(model) = &shared_meta.frontmatter {
        let card = build_frontmatter_card(
            state.window,
            (id, pane_id),
            document.revision(),
            model,
            key_prefix,
            is_focused_pane && !policy.is_read_only(),
            theme,
        );
        stack = stack.child(pad_for_margin_rail(
            format!("{key_prefix}rail-pad-frontmatter"),
            shared_meta.page_rail,
            col()
                .key(format!("{key_prefix}document-frontmatter-card"))
                .motion(rune::Spring::NONE)
                .instant_changes()
                .no_scroll_anchor()
                .w_full()
                .pb(shared_meta.typography.paragraph_spacing.max(0.0))
                .child(card),
            true,
        ));
    }

    let caret_buffer = pane
        .marked_range()
        .as_ref()
        .map_or(pane.selections().primary().head, |range| range.start);
    let caret_block_idx = if caret_on_trailing {
        Some(block_count)
    } else {
        document.syntax().top_level_index_at(caret_buffer)
    };
    if is_focused_pane
        && is_live
        && !policy.is_read_only()
        && shared_meta.math_enabled
        && let Some(blk_idx) = caret_block_idx
        && blk_idx < block_count
    {
        let cache = state.window.snapshot_cache.borrow();
        let blk_and_reveal = cache.get(&(id, pane_id)).and_then(|c| {
            let b = block_snapshot_projected(document, &c.viewport, blk_idx)?;
            Some((b, c.reveal.clone()))
        });
        drop(cache);
        if let Some((blk, cur_reveal)) = blk_and_reveal {
            let ctx = BlockRenderCtx::from_shared(
                host,
                state,
                &wk,
                id,
                pane_id,
                document,
                pane,
                is_focused_pane,
                key_prefix,
                policy,
                &cur_reveal,
                theme,
                scale,
                &shared_meta,
            );
            for leaf in &blk.leaves {
                if range_touches_reveal(&leaf.range, &cur_reveal) {
                    mount_live_math_edit_previews(&ctx, blk_idx, leaf, overlays);
                }
            }
        }
    }
    let wk_vis = wk.clone();
    let shared_meta_vis = shared_meta.sheet;
    let shared_for_build = Rc::clone(&shared_meta);
    let media_enabled = shared_meta.note_media_enabled;
    let math_prefetch_enabled = is_live && shared_meta.math_enabled;

    let wk_est = wk.clone();
    let est_avail_w = shared_meta.avail_width;
    let est_sheet = shared_meta.sheet;
    let est_width_bucket = (est_avail_w / 16.0).round() as i32;
    let height_stamp = crate::state::HeightEnvStamp {
        width_bucket: est_width_bucket,
        theme_epoch: shared_meta.theme_epoch,
        policy,
        inline_review_gen: shared_meta.inline_review_gen,
        proposal_sig: shared_meta.proposal_sig,
        diff_mode_tag: shared_meta.diff_mode_tag,
    };
    let topology_epoch = state.window.virtual_height_table.borrow_mut().sync_syntax(
        id,
        pane_id,
        height_stamp,
        document.syntax(),
        document.text(),
    );
    let height_table_est = std::rc::Rc::clone(&state.window.virtual_height_table);
    let height_table_row = std::rc::Rc::clone(&state.window.virtual_height_table);
    let height_table_key = std::rc::Rc::clone(&state.window.virtual_height_table);
    // Incrementally sync measured heights across Enter/Backspace via SyntaxTree lineage;
    // intra-block typing/wrapping keeps `topology_epoch` unchanged and avoids offscreen
    // rescans, while structural inserts/merges shift surviving measured heights cleanly.
    let media_dims_epoch = if is_live && media_enabled {
        host.app.islands.media.dimensions_epoch()
    } else {
        0
    };
    let est_version = (
        id,
        est_width_bucket,
        shared_meta.theme_epoch,
        policy,
        topology_epoch,
        media_dims_epoch,
        shared_meta.collapsed_sections.sig,
        shared_meta.inline_review_gen,
        shared_meta.proposal_sig,
        shared_meta.agent_sig,
        shared_meta.diff_mode_tag,
    );
    let per_row = block_count <= super::heights::PER_ROW_LIMIT;
    let source_font = theme.source;
    let est_h = if per_row {
        est_sheet.virtual_row_height_estimate()
    } else {
        super::heights::sampled_height(document, est_avail_w, policy, &est_sheet, source_font)
    };

    let rows = col()
        .key(format!("{key_prefix}document-virtual-blocks"))
        .w_full()
        .growth(rune::GrowthSpec {
            spring: rune::Spring::NONE,
            ..rune::GrowthSpec::default()
        })
        .motion(rune::Spring::NONE)
        .instant_changes()
        .whole_rows()
        // Calibrated with measured `VirtualHeightTable` feedback: 0.6-viewport
        // overscan + 0.3-viewport edge threshold keeps continuous wheel scrolling
        // silky while cutting mounted virtual block count roughly in half.
        // Mount the bounded overscan window in one commit so instant jumps
        // (session restore, tab reopen) settle immediately with zero post-jump
        // overscan anchor drift.
        .virtual_overscan(0.6, 0.3)
        .virtual_fill(rune::VirtualFill::Eager)
        // Bump keys version only on structural block inserts/deletes (`topology_epoch`)
        // so Rune drops stale shifted neighbor heights and immediately adopts the
        // incrementally shifted measured heights from `VirtualHeightTable`.
        .virtual_rows_version((id, key_prefix, topology_epoch));
    let rows = if per_row {
        let shared_for_known = Rc::clone(&shared_meta);
        let shared_for_est = Rc::clone(&shared_meta);
        let rows = if policy.is_read_only() {
            let wk_known = wk.clone();
            rows.virtual_row_heights_version(est_version)
                .virtual_row_heights(move |s: &WorkbenchState, index: usize| {
                    if index >= block_count {
                        return None;
                    }
                    if shared_for_known.collapsed_sections.is_block_hidden(index) {
                        return Some(0.0);
                    }
                    let wv = s.view(Some(&wk_known))?;
                    let (doc, _, _) = wv.document_and_pane_in_slot(pane_slot, id)?;
                    // Bypass exact bare-text heights whenever an inline hunk, conflict, or
                    // staged proposal card attaches to this block (#599 G4).
                    let has_review_card = shared_for_known
                        .inline_hunks
                        .iter()
                        .any(|h| range_anchor_block(doc, &h.range) == index)
                        || shared_for_known
                            .inline_conflicts
                            .iter()
                            .any(|c| range_anchor_block(doc, &c.range) == index)
                        || shared_for_known
                            .inline_proposals
                            .iter()
                            .any(|p| range_anchor_block(doc, &p.range) == index);
                    if has_review_card {
                        return None;
                    }
                    super::heights::known_exact_height(doc, index, policy, &shared_for_known.sheet)
                })
        } else {
            rows
        };
        rows.virtual_row_estimates_version(est_version)
            .virtual_row_estimates(move |s: &WorkbenchState, index: usize| {
                if index >= block_count {
                    return Some(est_sheet.paragraph.font.line_px() + 12.0);
                }
                if shared_for_est.collapsed_sections.is_block_hidden(index) {
                    return Some(0.0);
                }
                if let Some(measured) =
                    height_table_est
                        .borrow()
                        .get(id, pane_id, height_stamp, index)
                {
                    return Some(measured);
                }
                let wv = s.view(Some(&wk_est))?;
                let (doc, _, _) = wv.document_and_pane_in_slot(pane_slot, id)?;
                let media_info = (is_live && media_enabled)
                    .then(|| {
                        s.workspace
                            .document_path(id)
                            .map(|p| (&s.app.islands.media, p.as_str()))
                    })
                    .flatten();
                super::heights::row_height(
                    doc,
                    index,
                    est_avail_w,
                    policy,
                    &est_sheet,
                    source_font,
                    media_info,
                )
            })
    } else {
        rows
    };
    stack.child(
        rows.on_visible_rows(move |s: &mut WorkbenchState, range| {
            // Only the next poll needs this range. Rebuilding the current frame
            // here would lay out the same rows twice before any media arrives.
            if let Some(w) = s.windows.get_mut(wk_vis.as_str())
                && w.sub.media_viewports.observe(id, pane_id, range.clone())
                && media_enabled
                && let Some(wake) = &w.sub.waker
            {
                wake();
            }
            if let Some(w) = s.windows.get_mut(wk_vis.as_str()) {
                let target_slot = pane_slot.unwrap_or(w.sub.dock.active_pane);
                if let Some(dp) = w.sub.dock.panes.get_mut(&target_slot) {
                    dp.last_visible_row_range = Some(range.clone());
                }
                if is_focused_pane
                    && let Some(cb) = caret_block_idx
                    && !range.contains(&cb)
                {
                    w.caret_onscreen.set(false);
                }
            }
            if math_prefetch_enabled && let Some(w) = s.windows.get_mut(wk_vis.as_str()) {
                let prev_start = w.sub.last_visible_row_start;
                w.sub.last_visible_row_start = range.start;
                let bucket = range.start / 8;
                let prefetch_key = (id, revision, bucket);
                if w.sub.last_math_prefetch != Some(prefetch_key) {
                    w.sub.last_math_prefetch = Some(prefetch_key);
                    if let Some(doc) = s.workspace.document(id) {
                        let total = doc.syntax().top_level_count();
                        let scrolling_up = range.start < prev_start;
                        let ahead_range = if scrolling_up {
                            range.start.saturating_sub(64).min(total)..range.end.min(total)
                        } else {
                            range.start.min(total)..range.end.saturating_add(64).min(total)
                        };
                        if ahead_range.start < ahead_range.end {
                            s.app.islands.math.schedule_cst_prefetch(
                                doc.text().clone(),
                                doc.syntax().clone(),
                                ahead_range,
                                theme,
                                shared_meta_vis,
                                scale,
                                crate::rich_islands::MathPriority::Prefetch,
                                crate::rich_islands::MAX_VIEWPORT_PREFETCH_KEYS,
                                scrolling_up,
                            );
                        }
                    }
                }
            }
            false
        })
        .virtual_rows(
            total_rows,
            est_h,
            move |_: &WorkbenchState, index: usize| {
                if index >= block_count {
                    Cow::Owned(format!("{pfx_key}vrow-{doc_key_id}-trailing"))
                } else {
                    let sid = height_table_key.borrow().stable_id(id, index);
                    Cow::Owned(format!("{pfx_key}vrow-{doc_key_id}-s{sid}"))
                }
            },
            move |s: &WorkbenchState, index: usize| {
                let Some(wv) = s.view(Some(&wk_build)) else {
                    return col().w_full();
                };
                if index == block_count {
                    let caret = if caret_on_trailing {
                        CaretDisplay::from_window(is_focused_pane, wv.window, theme)
                    } else {
                        CaretDisplay::Hidden
                    };
                    let source_line_number = (!is_live).then(|| {
                        wv.document_and_pane_in_slot(pane_slot, id)
                            .map_or(1, |(doc, _, _)| {
                                doc.text().offset_to_point(doc.text().end()).row as usize + 1
                            })
                    });
                    let active_pid = wv
                        .document_and_pane_in_slot(pane_slot, id)
                        .map(|(_, _, pid)| pid);
                    return pad_for_margin_rail(
                        format!("{pfx_build}rail-pad-trailing"),
                        shared_for_build.page_rail,
                        col()
                            .w_full()
                            .motion(rune::Spring::NONE)
                            .instant_changes()
                            .no_scroll_anchor()
                            .child(trailing_caret_element(
                                &pfx_build,
                                if is_focused_pane && caret_on_trailing {
                                    active_pid.and_then(|pid| wv.composition_display_for(id, pid))
                                } else {
                                    None
                                },
                                caret,
                                policy,
                                theme,
                                &shared_for_build.sheet,
                                source_line_number,
                            )),
                        true,
                    );
                }
                let Some((doc, pane, pid)) = wv.document_and_pane_in_slot(pane_slot, id) else {
                    return col().w_full();
                };
                let cache = wv.window.snapshot_cache.borrow();
                let Some(cached) = cache
                    .get(&(id, pid))
                    .filter(|c| c.id == id && c.revision == revision)
                else {
                    return col().w_full();
                };
                let Some(top_range) = doc.syntax().top_level_range(index) else {
                    return col().w_full();
                };
                let prev_buf_end = if index == 0 {
                    BufferOffset::ZERO
                } else {
                    doc.syntax()
                        .top_level_range(index - 1)
                        .map_or(BufferOffset::ZERO, |r| r.end)
                };
                let is_final_block = index + 1 == block_count && !trailing_empty_line;
                let caret_in_block = caret_block_idx == Some(index)
                    || (!caret_on_trailing
                        && shared_for_build.caret_buffer >= prev_buf_end
                        && (shared_for_build.caret_buffer < top_range.end
                            || (is_final_block && shared_for_build.caret_buffer == top_range.end)));
                let is_oversized = top_range.end.get().saturating_sub(top_range.start.get())
                    > crate::document::OVERSIZED_BLOCK_BYTES;
                let pointer_gesture_active = is_focused_pane
                    && (wv.window.pointer_pressing || wv.window.pointer_anchor.is_some());
                let build_row = || {
                    let block = {
                        let cached_hit = if is_oversized {
                            if pointer_gesture_active {
                                cached.rendered_oversized.borrow().get(&index).cloned()
                            } else {
                                None
                            }
                        } else {
                            cached.block_cache.borrow().get(&index).cloned()
                        };
                        if let Some(hit) = cached_hit {
                            hit
                        } else {
                            let Some(projected) = block_snapshot_projected_for_caret(
                                doc,
                                &cached.viewport,
                                index,
                                caret_in_block.then_some(shared_for_build.caret_buffer),
                            ) else {
                                return col().w_full();
                            };
                            let arc = std::sync::Arc::new(projected);
                            if is_oversized {
                                cached
                                    .rendered_oversized
                                    .borrow_mut()
                                    .insert(index, std::sync::Arc::clone(&arc));
                            } else {
                                cached.insert_block(index, std::sync::Arc::clone(&arc));
                            }
                            arc
                        }
                    };
                    let ctx = BlockRenderCtx::from_shared(
                        s,
                        &wv,
                        &wk_build,
                        id,
                        pane_id,
                        doc,
                        pane,
                        is_focused_pane,
                        &pfx_build,
                        policy,
                        &cached.reveal,
                        theme,
                        scale,
                        &shared_for_build,
                    );
                    let mut dummy_caret = false;
                    // Keep a dedicated outer wrapper so `El::virtual_rows` stamps `vrow-*`
                    // onto the wrapper without overwriting the inner `block-*` element key
                    // when `mt == 0.0 && mb == 0.0` (e.g. Source mode or collapsed blanks).
                    // Skip blank-line separators as scroll anchors so edits collapsing
                    // blank runs above the viewport keep the first visible non-blank block
                    // pinned to its relative viewport offset.
                    let is_blank_block = doc.syntax().top_level_kind(index)
                        == Some(pica_markdown::SyntaxKind::BlankLines);
                    let mut row_wrapper =
                        col().w_full().motion(rune::Spring::NONE).instant_changes();
                    if per_row {
                        let tbl = std::rc::Rc::clone(&height_table_row);
                        row_wrapper = row_wrapper.on_layout_any(move |rect, tx| {
                            tbl.borrow_mut()
                                .record(id, pid, height_stamp, index, rect[3]);
                            tx.live_only();
                        });
                    }
                    let row_wrapper = row_wrapper.child(render_semantic_block(
                        &ctx,
                        &block,
                        prev_buf_end,
                        &mut dummy_caret,
                        None,
                    ));
                    if is_blank_block {
                        row_wrapper.no_scroll_anchor()
                    } else {
                        row_wrapper
                    }
                };

                let stable_id = wv.window.virtual_height_table.borrow().stable_id(id, index);
                let memo_el = memoized_block_row(
                    s,
                    wv.window,
                    doc,
                    id,
                    index,
                    &top_range,
                    policy,
                    &cached.reveal,
                    &shared_for_build,
                    scale,
                    is_oversized,
                    caret_in_block,
                    || format!("{pfx_build}mblk-{}-s{stable_id}", document_key(id)),
                    |_| build_row(),
                );
                wrap_block_with_margin_rail(
                    &wk_build,
                    &pfx_build,
                    doc,
                    index,
                    stable_id,
                    &top_range,
                    policy,
                    &shared_for_build,
                    theme,
                    caret_in_block,
                    memo_el,
                )
            },
        ),
    )
}
