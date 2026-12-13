//! Main document canvas assembly and incremental CST metadata reuse checks.

#[allow(unused_imports)]
use super::super::{blocks::*, chrome_tabs::*, launcher::*, leaves::*, *};
#[allow(unused_imports)]
use super::{chrome::*, popovers::*, semantic::*, virtualized::*};

/// Returns `true` when incremental CST diff guarantees that none of the
/// position-bearing metadata cached in [`CachedDocMetadata`] — footnotes,
/// glossary blocks/term refs, display math block numbers, custom blocks, or
/// protected inline ranges — could have changed or shifted between
/// `prev_syntax` and `new_syntax`, letting safe leaf typing reuse metadata in
/// `O(1)` without rescanning the document.
pub(in crate::view) fn can_reuse_doc_meta(
    prev_syntax: &pica_markdown::SyntaxTree,
    new_syntax: &pica_markdown::SyntaxTree,
    new_text: &pica_buffer::Rope,
    meta: &crate::state::CachedDocMetadata,
) -> bool {
    use pica_markdown::SyntaxKind;

    if prev_syntax.reference_epoch() != new_syntax.reference_epoch() {
        return false;
    }
    if !meta.glossary.footnotes.is_empty()
        || !meta.glossary.blocks.is_empty()
        || !meta.glossary.term_refs.is_empty()
        || !meta.math_block_numbers.is_empty()
        || !meta.custom_blocks.is_empty()
        || !meta.protected_ranges.is_empty()
    {
        return false;
    }
    let Some(change) = new_syntax.changed_blocks_since(prev_syntax.id()) else {
        return false;
    };
    // A paste, replace-all or history jump can invalidate most blocks.
    // Proving reuse with a tree seek per block then costs more than the
    // normal marker scans. Keep this check local, including on long lines.
    if change.old.len() > 64 || change.new.len() > 64 {
        return false;
    }
    // Multi-block <details> carries both block indexes and source spans.
    // An edit before or inside the last disclosure can shift its boundaries.
    if meta
        .html_details_blocks
        .last()
        .is_some_and(|last| change.old.start <= last.end_block_index)
    {
        return false;
    }
    let has_custom_block_rules = !meta.compiled_custom_syntax.block_rules().is_empty();
    let has_custom_inline_rules = !meta.compiled_custom_syntax.inline_rules().is_empty();
    let is_safe_leaf = |kind: Option<SyntaxKind>| {
        matches!(
            kind,
            Some(
                SyntaxKind::Paragraph
                    | SyntaxKind::BlankLines
                    | SyntaxKind::Heading
                    | SyntaxKind::ThematicBreak
                    | SyntaxKind::FencedCodeBlock
                    | SyntaxKind::IndentedCodeBlock
                    | SyntaxKind::Table
            )
        )
    };
    for idx in change.old {
        if !is_safe_leaf(prev_syntax.top_level_kind(idx)) {
            return false;
        }
    }
    let mut inspected = 0;
    for idx in change.new {
        let kind = new_syntax.top_level_kind(idx);
        if !is_safe_leaf(kind) {
            return false;
        }
        if has_custom_inline_rules
            && matches!(
                kind,
                Some(SyntaxKind::FencedCodeBlock | SyntaxKind::IndentedCodeBlock)
            )
        {
            return false;
        }
        if matches!(
            kind,
            Some(SyntaxKind::Paragraph | SyntaxKind::Heading | SyntaxKind::Table)
        ) && let Some(range) = new_syntax.top_level_range(idx)
        {
            inspected += range.end.bytes_since(range.start);
            if inspected > 128 * 1024 {
                return false;
            }
            let raw = new_text.slice(range);
            if kind == Some(SyntaxKind::Paragraph) && raw.contains("*[") {
                return false;
            }
            if raw.contains("[[") {
                return false;
            }
            if has_custom_block_rules
                && matches!(kind, Some(SyntaxKind::Paragraph | SyntaxKind::Heading))
                && raw.contains(":::")
            {
                return false;
            }
            if has_custom_inline_rules
                && raw
                    .bytes()
                    .any(|b| matches!(b, b'`' | b'$' | b'<' | b'\\' | b'@' | b':' | b'.'))
            {
                return false;
            }
        }
    }
    true
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn document_view(
    host: &WorkbenchState,
    state: &WindowView<'_>,
    window_key: &str,
    id: DocumentId,
    pane_slot: Option<crate::dock::PaneSlotId>,
    theme: WorkbenchTheme,
    scale: f32,
    overlays: &mut Vec<El>,
) -> El {
    let path = state
        .document_path(id)
        .map_or("Unknown document", |path| path.as_str());
    let is_markdown = state
        .document_path(id)
        .is_none_or(pica_workspace::WorkspacePath::is_markdown);
    let is_focused_pane = pane_slot.is_none_or(|slot| slot == state.window.sub.dock.active_pane);
    let key_prefix = match pane_slot {
        Some(slot) if !is_focused_pane => format!("{}-", slot.key()),
        _ => String::new(),
    };
    let doc_pane = state.document_and_pane_in_slot(pane_slot, id);
    let studio_preview = state.window.syntax_studio.is_open();
    let projection = if studio_preview && is_markdown {
        ProjectionPolicy::Reading
    } else if is_markdown {
        doc_pane
            .map(|(_, pane, _)| pane.projection())
            .or_else(|| state.projection())
            .unwrap_or(ProjectionPolicy::RawSource)
    } else {
        ProjectionPolicy::RawSource
    };
    let block_count = doc_pane.map_or(0, |(doc, _, _)| doc.syntax().top_level_count());
    let is_virtualized = block_count > VIRTUALIZE_BLOCK_THRESHOLD;

    let body = if let Some((document, pane, pane_id)) = doc_pane {
        let rev = document.revision().get();
        // An inactive split retains its insertion point, but exposing its
        // delimiters or painting an edit box there suggests two input targets.
        let reveal = if is_focused_pane {
            crate::document::effective_reveal_ranges(
                pane,
                projection,
                state.window.pointer_reveal_frozen.as_deref(),
            )
        } else {
            Vec::new()
        };
        let caret_buffer = pane
            .marked_range()
            .as_ref()
            .map_or(pane.selections().primary().head, |range| range.start);
        let pointer_gesture_active = is_focused_pane
            && (state.window.pointer_pressing || state.window.pointer_anchor.is_some());
        {
            let mut cache_map = state.window.snapshot_cache.borrow_mut();
            let effective_oversized_caret = if pointer_gesture_active {
                cache_map
                    .get(&(id, pane_id))
                    .filter(|c| c.id == id && c.revision == rev && c.policy == projection)
                    .map_or(Some(caret_buffer), |c| c.oversized_caret)
            } else {
                Some(caret_buffer)
            };
            let cache_hit = cache_map.get(&(id, pane_id)).is_some_and(|c| {
                c.id == id
                    && c.revision == rev
                    && c.policy == projection
                    && c.reveal == reveal
                    && (is_virtualized
                        || (c.snapshot.is_some()
                            && (!c.has_oversized
                                || c.oversized_caret == effective_oversized_caret)))
            });
            if !cache_hit {
                let prev_entry = cache_map.get(&(id, pane_id));
                // Body edits may invalidate math or glossary positions while
                // leaving the opening block and its parsed summary untouched.
                let frontmatter = prev_entry
                    .filter(|old| {
                        old.frontmatter.get().is_some()
                            && (old.syntax.id() == document.syntax().id()
                                || document
                                    .syntax()
                                    .changed_blocks_since(old.syntax.id())
                                    .is_some_and(|delta| {
                                        delta.old.start > 0 && delta.new.start > 0
                                    }))
                    })
                    .map(|old| old.frontmatter.clone())
                    .unwrap_or_default();
                let prev_viewport = prev_entry
                    .filter(|c| c.id == id && c.policy == projection)
                    .map(|c| c.viewport.clone());
                let prev_doc_meta = prev_entry.filter(|c| c.id == id).and_then(|c| {
                    let meta = c.doc_meta.borrow().clone()?;
                    if c.revision == rev
                        || can_reuse_doc_meta(&c.syntax, document.syntax(), document.text(), &meta)
                    {
                        Some(meta)
                    } else {
                        None
                    }
                });
                let viewport = ViewportProjection::new(
                    document.text(),
                    document.syntax(),
                    projection,
                    &reveal,
                    prev_viewport.as_ref(),
                );
                let primary_caret = effective_oversized_caret.unwrap_or(caret_buffer);
                let (snap, blocks_rebuilt) = if is_virtualized {
                    (None, 0)
                } else if let Some(prev) = prev_entry
                    && prev.id == id
                    && prev.revision == rev
                    && prev.policy == projection
                    && let Some(prev_snap) = prev.snapshot.as_ref()
                    && prev_snap.block_count == block_count
                {
                    let (updated, count) = crate::document::update_snapshot_for_reveal(
                        document,
                        &viewport,
                        prev_snap,
                        &prev.reveal,
                        &reveal,
                        primary_caret,
                    );
                    (Some(updated), count)
                } else {
                    let full = crate::document::snapshot_with_viewport(
                        document,
                        &viewport,
                        projection,
                        primary_caret,
                    );
                    let count = full.blocks.len();
                    (Some(full), count)
                };
                if !is_virtualized {
                    state
                        .window
                        .snapshot_rebuild_count
                        .set(state.window.snapshot_rebuild_count.get().saturating_add(1));
                    state.window.snapshot_blocks_rebuilt.set(
                        state
                            .window
                            .snapshot_blocks_rebuilt
                            .get()
                            .saturating_add(blocks_rebuilt as u64),
                    );
                }
                let mut rendered_oversized = std::collections::HashMap::new();
                let mut has_oversized = false;
                if let Some(ref s) = snap {
                    for blk in &s.blocks {
                        if blk.oversized_bytes.is_some() {
                            has_oversized = true;
                            rendered_oversized.insert(blk.index, std::sync::Arc::new(blk.clone()));
                        }
                    }
                }
                cache_map.insert(
                    (id, pane_id),
                    CachedSnapshot {
                        id,
                        revision: rev,
                        syntax: document.syntax().clone(),
                        policy: projection,
                        reveal,
                        has_oversized,
                        oversized_caret: effective_oversized_caret,
                        snapshot: snap,
                        viewport,
                        block_cache: std::cell::RefCell::new(std::collections::HashMap::new()),
                        rendered_oversized: std::cell::RefCell::new(rendered_oversized),
                        doc_meta: std::cell::RefCell::new(prev_doc_meta),
                        frontmatter,
                    },
                );
            }
        }
        if is_virtualized {
            virtualized_document(
                host,
                state,
                window_key,
                id,
                pane_slot,
                pane_id,
                is_focused_pane,
                &key_prefix,
                projection,
                theme,
                scale,
                overlays,
            )
        } else {
            let cache_map = state.window.snapshot_cache.borrow();
            let cached = cache_map
                .get(&(id, pane_id))
                .unwrap_or_else(|| unreachable!("populated"));
            let snap = cached
                .snapshot
                .as_ref()
                .unwrap_or_else(|| unreachable!("non-virtual snapshot populated"));
            semantic_document(
                host,
                state,
                window_key,
                id,
                pane_slot,
                is_focused_pane,
                &key_prefix,
                snap,
                &cached.reveal,
                theme,
                scale,
                overlays,
            )
        }
    } else {
        text("This document session is unavailable. Reopen the file and try again.")
            .font(theme.ui)
            .color(theme.error)
            .wrap_anywhere()
    };

    let main_w = crate::workbench_chrome::estimated_pane_width(state.window, pane_slot);
    let typography = crate::settings_host::applied_typography(state);
    let (horiz_pad, outer_max_w, avail_content_w) =
        compute_page_column_geometry(main_w, &typography);

    if studio_preview {
        return col()
            .key("studio-note-scroll")
            .w_full()
            .min_w(0.)
            .grow(1.)
            .min_h(0.)
            .scroll(ScrollSpec::default())
            .items_center()
            .child(
                col()
                    .w_full()
                    .min_w(0.)
                    .max_w(720.)
                    .px(28.)
                    .py(14.)
                    .child(body),
            );
    }
    let wk = WinKey::new(window_key);
    let wk_drop = wk.clone();
    let editor_cursor = if is_focused_pane && state.window.mod_hovering_link {
        Cursor::Pointer
    } else {
        Cursor::Text
    };
    let mut editor = col()
        .key(if is_focused_pane {
            EDITOR_KEY.to_owned()
        } else {
            format!("{key_prefix}{EDITOR_KEY}")
        })
        .role("textbox")
        .label(format!(
            "Edit {path}. Keyboard editing; pointer clicks place the caret, dragging selects."
        ))
        .focusable(true)
        .w_full()
        .min_h(260.0)
        .fill(theme.paper)
        .cursor(editor_cursor)
        .focus_ring(0.0, 0.0, Color::TRANSPARENT)
        .on_drop_files(move |state: &mut WorkbenchState, paths, tx| {
            let target_read_only = state.windows.get(wk_drop.as_str()).is_some_and(|w| {
                w.pane_id_for_slot(pane_slot, id)
                    .and_then(|pid| state.workspace.document(id)?.pane(pid))
                    .is_some_and(|pane| pane.projection().is_read_only())
            });
            if target_read_only {
                return;
            }
            if let Some(slot) = pane_slot
                && let Some(w) = state.windows.get_mut(wk_drop.as_str())
                && w.sub.dock.active_pane != slot
            {
                w.focus_dock_slot(slot, tx);
            }
            handle_editor_file_drop(state, &wk_drop, paths, tx);
        });
    if is_focused_pane {
        editor = editor
            .autofocus()
            .on_focus_change(|state: &mut WorkbenchState, focused, tx| {
                let key = WorkbenchState::event_key(tx).to_owned();
                let clock = tx.clock();
                state.route(&key, |w| {
                    w.window.editor_focused = focused;
                    if focused {
                        w.window.media_player_focus_index = None;
                        w.touch_caret(clock);
                    } else {
                        w.window.cancel_pending_pointer_hits();
                        w.ime_cancel();
                        let files = &w.window.settings_panel.applied_settings().files;
                        let dirty_docs: Vec<DocumentId> = w
                            .workspace
                            .open_documents()
                            .filter_map(|(id, _)| {
                                w.workspace
                                    .document(id)
                                    .is_some_and(pica_editor::DocumentSession::is_dirty)
                                    .then_some(id)
                            })
                            .collect();
                        let composing = w.window.composition_doc();
                        let eligible = w.window.sub.autosave.eligible_on_focus_change(
                            files,
                            &dirty_docs,
                            composing,
                        );
                        for id in eligible {
                            let _ = w.window.sub.save_flow.start(w.workspace, id);
                        }
                    }
                });
            })
            .on_drag(crate::pointer::drag_lifecycle::<WorkbenchState>)
            .on_key(|s: &mut WorkbenchState, event, tx| {
                // IME, popovers and Find take Escape before the comparison.
                input::key(s, event, tx)
                    || crate::workbench_host::comparison::editor_escape(s, event, tx)
            });
    }
    let editor = if main_w >= 580.0 {
        let reading_col = col()
            .w_full()
            .min_w(0.0)
            .max_w(avail_content_w)
            .pt(32.0)
            // Generous typewriter bottom breathing room so writing at the end
            // of a document glides naturally instead of pinning against the bezel.
            .pb(240.0)
            .child(body);
        let build_margin_handle = |side_key: &'static str, sign: f32| -> El {
            let wk_drag = wk.clone();
            let key = format!("{key_prefix}document-margin-drag-{side_key}");
            el().key(key)
                .no_scroll_anchor()
                .role("separator")
                .label(crate::i18n::tr("settings.page_margin"))
                .preserve_focus_on_press(true)
                .w(6.0)
                .shrink_by(0.0)
                .cursor(Cursor::ResizeEw)
                .hover(theme.accent.alpha(0.26))
                .on_drag(move |s: &mut WorkbenchState, drag, tx| {
                    let Some(w) = s.windows.get_mut(wk_drag.as_str()) else {
                        return;
                    };
                    match drag.phase {
                        rune::Phase::Down if drag.clicks >= 2 => {
                            w.settings_panel.set_page_column_geometry(
                                pica_settings::PAGE_MARGIN_DEFAULT,
                                pica_settings::MAX_LINE_WIDTH_DEFAULT,
                                true,
                            );
                            tx.instant();
                        }
                        rune::Phase::Down => {
                            let cur = &w.settings_panel.applied_settings().typography;
                            let (_, _, cur_avail) = compute_page_column_geometry(main_w, cur);
                            drag.data = cur_avail;
                        }
                        rune::Phase::Move => {
                            let target_avail = (drag.data + sign * drag.dx * 2.0).clamp(
                                pica_settings::MAX_LINE_WIDTH_MIN,
                                (main_w - pica_settings::PAGE_MARGIN_MIN * 2.0)
                                    .max(pica_settings::MAX_LINE_WIDTH_MIN),
                            );
                            let implied_margin = ((main_w - target_avail) * 0.5).clamp(
                                pica_settings::PAGE_MARGIN_MIN,
                                pica_settings::PAGE_MARGIN_MAX,
                            );
                            w.settings_panel.set_page_column_geometry(
                                implied_margin,
                                target_avail,
                                false,
                            );
                            tx.instant();
                        }
                        rune::Phase::Up => {
                            let target_avail = if drag.cancelled() {
                                drag.data
                            } else {
                                (drag.data + sign * drag.dx * 2.0).clamp(
                                    pica_settings::MAX_LINE_WIDTH_MIN,
                                    (main_w - pica_settings::PAGE_MARGIN_MIN * 2.0)
                                        .max(pica_settings::MAX_LINE_WIDTH_MIN),
                                )
                            };
                            let implied_margin = ((main_w - target_avail) * 0.5).clamp(
                                pica_settings::PAGE_MARGIN_MIN,
                                pica_settings::PAGE_MARGIN_MAX,
                            );
                            w.settings_panel.set_page_column_geometry(
                                implied_margin,
                                target_avail,
                                true,
                            );
                            tx.instant();
                        }
                    }
                })
        };
        let outer_gutter = (horiz_pad - 6.0).max(0.0);
        editor.child(
            row()
                .w_full()
                .min_w(0.0)
                .px(outer_gutter)
                .justify_center()
                .items_stretch()
                .child(build_margin_handle("left", -1.0))
                .child(reading_col)
                .child(build_margin_handle("right", 1.0)),
        )
    } else {
        let reading_col = col()
            .w_full()
            .max_w(outer_max_w)
            .px(horiz_pad)
            .pt(32.0)
            .pb(240.0)
            .child(body);
        editor.child(reading_col.self_center())
    };

    // Keep the dock's per-pane offset current even while only one pane is
    // visible. Splits and tab switches capture it before the next layout.
    let scroll_pane = state
        .window
        .sub
        .dock
        .panes
        .get(&pane_slot.unwrap_or(state.window.sub.dock.active_pane));
    let scroll_y_cell = scroll_pane.map_or_else(
        || state.window.editor_scroll_y.clone(),
        |p| p.scroll_y.clone(),
    );
    let scroll_rect_cell = scroll_pane.map(|p| p.scroll_rect.clone());
    let active_scroll_cell = is_focused_pane.then(|| state.window.editor_scroll_y.clone());
    let scroll_tick_cell = state.window.scroll_tick.clone();
    let doc_key = format!("{key_prefix}document");
    let scroll_key = format!("{key_prefix}document-scroll");
    let scrollbar_key = format!("{key_prefix}document-scrollbar");
    let kit = theme.kit();
    let mut scroll_viewport = col()
        .key(scroll_key.clone())
        .role("region")
        .label(format!("Document: {path}"))
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .fill(theme.paper)
        .scroll(ScrollSpec::default())
        .scroll_anchor()
        .scroll_margin(64.0)
        .scroll_edge_fade(18.0)
        .on_scroll_offset(move |pos| {
            let prev = scroll_y_cell.get();
            if (prev - pos.offset[1]).abs() > 0.5 {
                scroll_tick_cell.set(scroll_tick_cell.get().wrapping_add(1));
            }
            scroll_y_cell.set(pos.offset[1]);
            if let Some(ref active_cell) = active_scroll_cell {
                active_cell.set(pos.offset[1]);
            }
        })
        .on_layout_tx(wk.on_action_tx(move |s, k, rect: [f32; 4], tx| {
            if let Some(ref cell) = scroll_rect_cell {
                cell.set(Some(rect));
            }
            if is_focused_pane {
                s.with_window_mut(k, |w| w.editor_scroll_rect = Some(rect));
            }
            // `view()` never reads `editor_scroll_rect` (only pointer/keyboard handlers do),
            // so layout changes during live sidebar dragging need zero `view()` commits.
            tx.live_only();
        }));
    if is_focused_pane {
        scroll_viewport = scroll_viewport
            .on_any_press(crate::pointer::press::<WorkbenchState>)
            .on_pointer_move_local(crate::pointer::drag::<WorkbenchState>);
    } else if let Some(slot) = pane_slot {
        let wk_press = wk.clone();
        scroll_viewport =
            scroll_viewport.on_any_press(move |s: &mut WorkbenchState, btn, ev, tx| {
                let inside = (0.0..=ev.w).contains(&ev.x) && (0.0..=ev.h).contains(&ev.y);
                if inside
                    && btn == rune::PointerButton::Primary
                    && let Some(w) = s.windows.get_mut(wk_press.as_str())
                    && w.sub.dock.active_pane != slot
                {
                    w.focus_dock_slot(slot, tx);
                }
                crate::pointer::press::<WorkbenchState>(s, btn, ev, tx);
            });
    }
    let scroll_viewport = scroll_viewport.child(editor);
    let mut doc_col = col()
        .key(doc_key)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .fill(theme.paper);
    if is_focused_pane && !host.app.inline_review.is_empty() {
        doc_col = doc_col.child(build_inline_review_bar(host, window_key, id, theme));
    }
    if is_focused_pane && let Some(doc_path) = host.workspace.document_path(id) {
        let recent_touches = host.workspace.mcp().recent_agent_touches();
        let inline_clients = host.app.inline_review.clients_for_doc(id);
        if let Some(collision) = crate::agent_inline_review::collision_alert_for_doc(
            doc_path.as_str(),
            &recent_touches,
            &inline_clients,
        ) {
            doc_col = doc_col.child(build_collision_alert_banner(&collision, theme));
        }
    }
    doc_col.child(
        scroll_viewport
            .scroll_bar_styled(rune_kit::ScrollBarStyle::scroll_view(&kit))
            .key(scrollbar_key)
            .grow(1.0)
            .min_h(0.0),
    )
}
