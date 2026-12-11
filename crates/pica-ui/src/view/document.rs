//! Document canvas, inline review bar, projection toggle, and virtualized/memoized block stacks.

#[allow(unused_imports)]
use super::{blocks::*, chrome_tabs::*, launcher::*, leaves::*, *};

/// Returns `true` when incremental CST diff guarantees that none of the
/// position-bearing metadata cached in [`CachedDocMetadata`] — footnotes,
/// glossary blocks/term refs, display math block numbers, custom blocks, or
/// protected inline ranges — could have changed or shifted between
/// `prev_syntax` and `new_syntax`, letting safe leaf typing reuse metadata in
/// `O(1)` without rescanning the document.
pub(super) fn can_reuse_doc_meta(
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
                    | SyntaxKind::HtmlBlock
                    | SyntaxKind::Table
            )
        )
    };
    for idx in change.old {
        if !is_safe_leaf(prev_syntax.top_level_kind(idx)) {
            return false;
        }
    }
    for idx in change.new {
        let kind = new_syntax.top_level_kind(idx);
        if !is_safe_leaf(kind) {
            return false;
        }
        if has_custom_inline_rules
            && matches!(
                kind,
                Some(
                    SyntaxKind::FencedCodeBlock
                        | SyntaxKind::IndentedCodeBlock
                        | SyntaxKind::HtmlBlock
                )
            )
        {
            return false;
        }
        if matches!(
            kind,
            Some(SyntaxKind::Paragraph | SyntaxKind::Heading | SyntaxKind::Table)
        ) && let Some(range) = new_syntax.top_level_range(idx)
        {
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
    let projection = if is_markdown {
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
        let frozen_reveal = is_focused_pane
            .then_some(state.window.pointer_reveal_frozen.as_deref())
            .flatten();
        let reveal = crate::document::effective_reveal_ranges(pane, projection, frozen_reveal);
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
                    .get(&pane_id)
                    .filter(|c| c.id == id && c.revision == rev && c.policy == projection)
                    .map_or(Some(caret_buffer), |c| c.oversized_caret)
            } else {
                Some(caret_buffer)
            };
            let cache_hit = cache_map.get(&pane_id).is_some_and(|c| {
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
                let prev_entry = cache_map.get(&pane_id);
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
                    pane_id,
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
                .get(&pane_id)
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

    let sidebar_w = if state.window.sub.sidebar_collapsed && !state.window.search_open {
        0.0
    } else {
        state.window.sub.sidebar_width
    };
    let inspector_w = right_inspector_width(state.window);
    let total_main_w =
        (state.window.sub.viewport_width - 42.0 - sidebar_w - inspector_w).max(240.0);
    let main_w = state.window.sub.dock.slot_width(pane_slot, total_main_w);
    let typography = crate::settings_host::applied_typography(state);
    let (horiz_pad, outer_max_w, avail_content_w) =
        compute_page_column_geometry(main_w, &typography);

    let drop_key = window_key.to_owned();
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
            let target_read_only = state.windows.get(&drop_key).is_some_and(|w| {
                w.pane_id_for_slot(pane_slot, id)
                    .and_then(|pid| state.workspace.document(id)?.pane(pid))
                    .is_some_and(|pane| pane.projection().is_read_only())
            });
            if target_read_only {
                return;
            }
            if let Some(slot) = pane_slot
                && let Some(w) = state.windows.get_mut(&drop_key)
                && w.sub.dock.active_pane != slot
            {
                w.sub.dock.active_pane = slot;
                crate::workbench_host::sync_active_surface_from_dock(w);
            }
            handle_editor_file_drop(state, &drop_key, paths, tx);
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
                        let files = w.window.settings_panel.applied_settings().files;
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
                            &files,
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
            .on_key(input::key::<WorkbenchState>);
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
            let wkey_drag = window_key.to_owned();
            let key = format!("{key_prefix}document-margin-drag-{side_key}");
            el().key(key)
                .role("separator")
                .label(crate::i18n::tr("settings.page_margin"))
                .preserve_focus_on_press(true)
                .w(6.0)
                .shrink_by(0.0)
                .cursor(Cursor::ResizeEw)
                .hover(theme.accent.alpha(0.26))
                .on_drag(move |s: &mut WorkbenchState, drag, tx| {
                    let Some(w) = s.windows.get_mut(&wkey_drag) else {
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
                            let cur = w.settings_panel.applied_settings().typography;
                            let (_, _, cur_avail) = compute_page_column_geometry(main_w, &cur);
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

    let scroll_layout_key = window_key.to_owned();
    let scroll_y_cell = pane_slot
        .and_then(|slot| state.window.sub.dock.panes.get(&slot))
        .map_or_else(
            || state.window.editor_scroll_y.clone(),
            |p| p.scroll_y.clone(),
        );
    let scroll_rect_cell = pane_slot
        .and_then(|slot| state.window.sub.dock.panes.get(&slot))
        .map(|p| p.scroll_rect.clone());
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
        .on_layout_tx(move |s: &mut WorkbenchState, rect, tx| {
            if let Some(ref cell) = scroll_rect_cell {
                cell.set(Some(rect));
            }
            if is_focused_pane && let Some(w) = s.windows.get_mut(&scroll_layout_key) {
                w.editor_scroll_rect = Some(rect);
            }
            // `view()` never reads `editor_scroll_rect` (only pointer/keyboard handlers do),
            // so layout changes during live sidebar dragging need zero `view()` commits.
            tx.live_only();
        });
    if is_focused_pane {
        scroll_viewport = scroll_viewport
            .on_any_press(crate::pointer::press::<WorkbenchState>)
            .on_pointer_move_local(crate::pointer::drag::<WorkbenchState>);
    } else if let Some(slot) = pane_slot {
        let press_wkey = window_key.to_owned();
        scroll_viewport =
            scroll_viewport.on_any_press(move |s: &mut WorkbenchState, btn, ev, tx| {
                let inside = (0.0..=ev.w).contains(&ev.x) && (0.0..=ev.h).contains(&ev.y);
                if inside
                    && btn == rune::PointerButton::Primary
                    && let Some(w) = s.windows.get_mut(&press_wkey)
                    && w.sub.dock.active_pane != slot
                {
                    w.sub.dock.active_pane = slot;
                    crate::workbench_host::sync_active_surface_from_dock(w);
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
    doc_col.child(
        scroll_viewport
            .scroll_bar_styled(rune_kit::ScrollBarStyle::scroll_view(&kit))
            .key(scrollbar_key)
            .grow(1.0)
            .min_h(0.0),
    )
}

pub(super) fn build_inline_review_bar(
    host: &WorkbenchState,
    window_key: &str,
    active_doc: DocumentId,
    theme: WorkbenchTheme,
) -> El {
    let summary = host
        .app
        .inline_review
        .summary(&host.workspace, Some(active_doc));
    let client_label = if summary.clients.is_empty() {
        "Agent".to_owned()
    } else if summary.clients.len() == 1 {
        summary.clients[0].clone()
    } else {
        format!("{} +{}", summary.clients[0], summary.clients.len() - 1)
    };
    let summary_text = if summary.total_files <= 1 {
        crate::i18n::text(
            "review.inline_summary_one_file",
            &[
                ("client".to_owned(), client_label),
                ("count".to_owned(), summary.total_hunks.to_string()),
            ],
            &format!("{} changes", summary.total_hunks),
        )
    } else {
        crate::i18n::text(
            "review.inline_summary_multi_file",
            &[
                ("client".to_owned(), client_label),
                ("files".to_owned(), summary.total_files.to_string()),
                ("count".to_owned(), summary.total_hunks.to_string()),
            ],
            &format!(
                "{} files · {} changes",
                summary.total_files, summary.total_hunks
            ),
        )
    };

    let mut left = row()
        .items_center()
        .gap(8.0)
        .child(el().size(6.0, 6.0).radius(3.0).fill(theme.accent))
        .child(
            text(summary_text)
                .font(TextStyle::new(12.0, 540.0).lh(16.0))
                .color(theme.ink),
        );
    if summary.total_files > 1 && summary.active_doc_hunks > 0 {
        let this_file = crate::i18n::text(
            "review.inline_this_file",
            &[("count".to_owned(), summary.active_doc_hunks.to_string())],
            &format!("This file: {}", summary.active_doc_hunks),
        );
        left = left.child(
            row()
                .h(20.0)
                .px(7.0)
                .center()
                .radius(4.0)
                .fill(theme.accent.alpha(if theme.dark { 0.16 } else { 0.12 }))
                .child(
                    text(this_file)
                        .font(TextStyle::new(11.0, 500.0).lh(14.0))
                        .color(theme.accent),
                ),
        );
    }

    let prev_wkey = window_key.to_owned();
    let next_wkey = window_key.to_owned();
    let active_mode = host.app.inline_review.view_mode();
    let mut mode_switcher = row()
        .key("agent-inline-mode-group")
        .role("radiogroup")
        .label("Diff view mode")
        .items_center()
        .padding(2.0)
        .gap(2.0)
        .radius(5.0)
        .fill(theme.canvas);
    for (mode, slug, label_key) in [
        (
            crate::agent_inline_review::InlineDiffViewMode::Inline,
            "inline",
            "review.inline_mode_inline",
        ),
        (
            crate::agent_inline_review::InlineDiffViewMode::Split,
            "split",
            "review.inline_mode_split",
        ),
        (
            crate::agent_inline_review::InlineDiffViewMode::Clean,
            "clean",
            "review.inline_mode_clean",
        ),
    ] {
        let selected = active_mode == mode;
        let label = crate::i18n::tr(label_key);
        let mode_wkey = window_key.to_owned();
        mode_switcher = mode_switcher.child(
            row()
                .key(format!("agent-inline-mode-{slug}"))
                .role("radio")
                .label(label.clone())
                .checked(selected)
                .focusable(true)
                .preserve_focus_on_press(true)
                .h(20.0)
                .px(7.0)
                .center()
                .radius(4.0)
                .cursor(Cursor::Pointer)
                .fill(if selected {
                    theme.raised
                } else {
                    Color::TRANSPARENT
                })
                .hover(if selected { theme.raised } else { theme.hover })
                .on_press_tx(move |s: &mut WorkbenchState, tx| {
                    crate::workbench_host::inline_review_set_mode_and_center(
                        s, &mode_wkey, mode, tx,
                    );
                })
                .child(
                    text(label)
                        .font(TextStyle::new(11.0, if selected { 540.0 } else { 440.0 }).lh(14.0))
                        .color(if selected { theme.ink } else { theme.muted })
                        .a11y_hidden(),
                ),
        );
    }

    let mut actions = row()
        .items_center()
        .flex_wrap()
        .gap(6.0)
        .child(mode_switcher)
        .child(
            row()
                .key("agent-inline-prev")
                .role("button")
                .label(crate::i18n::tr("review.inline_prev"))
                .focusable(true)
                .preserve_focus_on_press(true)
                .size(24.0, 22.0)
                .center()
                .radius(4.0)
                .cursor(Cursor::Pointer)
                .fill(theme.hover)
                .hover(theme.active_tab)
                .on_press_tx(move |s: &mut WorkbenchState, tx| {
                    crate::workbench_host::inline_review_navigate(s, &prev_wkey, false, tx);
                })
                .child(
                    text("↑")
                        .font(TextStyle::new(12.0, 520.0).lh(14.0))
                        .color(theme.ink)
                        .a11y_hidden(),
                ),
        )
        .child(
            row()
                .key("agent-inline-next")
                .role("button")
                .label(crate::i18n::tr("review.inline_next"))
                .focusable(true)
                .preserve_focus_on_press(true)
                .size(24.0, 22.0)
                .center()
                .radius(4.0)
                .cursor(Cursor::Pointer)
                .fill(theme.hover)
                .hover(theme.active_tab)
                .on_press_tx(move |s: &mut WorkbenchState, tx| {
                    crate::workbench_host::inline_review_navigate(s, &next_wkey, true, tx);
                })
                .child(
                    text("↓")
                        .font(TextStyle::new(12.0, 520.0).lh(14.0))
                        .color(theme.ink)
                        .a11y_hidden(),
                ),
        );

    if summary.total_files > 1 && summary.active_doc_hunks > 0 {
        let keep_file_label = crate::i18n::tr("review.inline_keep_file");
        actions = actions.child(
            row()
                .key("agent-inline-keep-file")
                .role("button")
                .label(keep_file_label.clone())
                .focusable(true)
                .preserve_focus_on_press(true)
                .h(22.0)
                .px(9.0)
                .center()
                .radius(4.0)
                .cursor(Cursor::Pointer)
                .fill(theme.hover)
                .hover(theme.active_tab)
                .on_press_tx(move |s: &mut WorkbenchState, _tx| {
                    crate::workbench_host::inline_review_keep_file(s, active_doc);
                })
                .child(
                    text(keep_file_label)
                        .font(TextStyle::new(11.5, 500.0).lh(14.0))
                        .color(theme.ink)
                        .a11y_hidden(),
                ),
        );
    }

    let revert_all_label = crate::i18n::tr("review.inline_revert_all");
    let keep_all_label = crate::i18n::tr("review.inline_keep_all");
    actions = actions
        .child(
            row()
                .key("agent-inline-revert-all")
                .role("button")
                .label(revert_all_label.clone())
                .focusable(true)
                .preserve_focus_on_press(true)
                .h(22.0)
                .px(10.0)
                .center()
                .radius(4.0)
                .cursor(Cursor::Pointer)
                .fill(theme.error.alpha(if theme.dark { 0.16 } else { 0.10 }))
                .hover(theme.error.alpha(if theme.dark { 0.24 } else { 0.16 }))
                .on_press_tx(move |s: &mut WorkbenchState, _tx| {
                    let _ = crate::workbench_host::inline_review_revert_all(s);
                })
                .child(
                    text(revert_all_label)
                        .font(TextStyle::new(11.5, 520.0).lh(14.0))
                        .color(theme.error)
                        .a11y_hidden(),
                ),
        )
        .child(
            row()
                .key("agent-inline-keep-all")
                .role("button")
                .label(keep_all_label.clone())
                .focusable(true)
                .preserve_focus_on_press(true)
                .h(22.0)
                .px(10.0)
                .center()
                .radius(4.0)
                .cursor(Cursor::Pointer)
                .fill(theme.accent)
                .hover(theme.accent.alpha(0.88))
                .on_press_tx(move |s: &mut WorkbenchState, _tx| {
                    crate::workbench_host::inline_review_keep_all(s);
                })
                .child(
                    text(keep_all_label)
                        .font(TextStyle::new(11.5, 560.0).lh(14.0))
                        .color(theme.kit().c.text_contrast)
                        .a11y_hidden(),
                ),
        );

    row()
        .key("agent-inline-review-bar")
        .role("region")
        .label("Agent changes review")
        .preserve_focus_on_press(true)
        .w_full()
        .min_h(36.0)
        .px(16.0)
        .py(6.0)
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(8.0)
        .fill(theme.accent.alpha(if theme.dark { 0.09 } else { 0.06 }))
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.accent.alpha(0.24))
        .child(left)
        .child(actions)
}

pub(crate) fn projection_control(
    window_key: &str,
    pane_slot: Option<crate::dock::PaneSlotId>,
    key_prefix: &str,
    projection: ProjectionPolicy,
    theme: WorkbenchTheme,
) -> El {
    row()
        .key(format!("{key_prefix}projection-control"))
        .preserve_focus_on_press(true)
        .role("group")
        .label("Document projection")
        .padding(2.0)
        .gap(2.0)
        .radius(6.5)
        .fill(theme.canvas)
        .child(projection_button(
            window_key,
            pane_slot,
            format!("{key_prefix}projection-raw"),
            crate::i18n::tr("settings.markdown_view_source"),
            ProjectionPolicy::RawSource,
            projection,
            theme,
        ))
        .child(projection_button(
            window_key,
            pane_slot,
            format!("{key_prefix}projection-live"),
            crate::i18n::tr("settings.markdown_view_live"),
            ProjectionPolicy::LiveWysiwyg,
            projection,
            theme,
        ))
        .child(projection_button(
            window_key,
            pane_slot,
            format!("{key_prefix}projection-reading"),
            crate::i18n::tr("settings.markdown_view_reading"),
            ProjectionPolicy::Reading,
            projection,
            theme,
        ))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn projection_button(
    window_key: &str,
    pane_slot: Option<crate::dock::PaneSlotId>,
    key: String,
    label: String,
    policy: ProjectionPolicy,
    current: ProjectionPolicy,
    theme: WorkbenchTheme,
) -> El {
    let active = policy == current;
    let is_reading = policy.is_read_only();
    let wkey = window_key.to_owned();
    let mut btn = row()
        .key(key)
        .role("button")
        .label(if active {
            format!("{label}, selected")
        } else {
            format!("Show {label}")
        })
        .checked(active)
        .focusable(true)
        .preserve_focus_on_press(true)
        .h(22.0)
        .px(if is_reading { 7.5 } else { 8.0 })
        .gap(3.5)
        .center()
        .radius(5.0)
        .cursor(Cursor::Pointer)
        .fill(if active {
            if is_reading {
                theme.accent.alpha(if theme.dark { 0.18 } else { 0.12 })
            } else {
                theme.raised
            }
        } else {
            Color::TRANSPARENT
        })
        .hover(if active {
            if is_reading {
                theme.accent.alpha(if theme.dark { 0.22 } else { 0.16 })
            } else {
                theme.raised
            }
        } else {
            theme.hover
        })
        .focus_ring(1.5, 1.0, focus_color(theme))
        .on_press_tx(move |state: &mut WorkbenchState, tx| {
            let key = WorkbenchState::event_key(tx).to_owned();
            if let Some(slot) = pane_slot
                && let Some(w) = state.windows.get_mut(&wkey)
                && w.sub.dock.active_pane != slot
            {
                w.sub.dock.active_pane = slot;
                crate::workbench_host::sync_active_surface_from_dock(w);
            }
            state.route(&key, |state| {
                state.set_projection(policy);
            });
            crate::workbench_host::mark_session_dirty(state, &key);
        });
    if is_reading {
        btn = btn.child(
            rune::icon(&rune_kit::glyphs::EYE, 11.5)
                .color(if active { theme.accent } else { theme.muted })
                .a11y_hidden(),
        );
    }
    btn = btn.child(
        text(label)
            .font(if active {
                TextStyle::new(12.0, 520.0).lh(16.0)
            } else {
                TextStyle::new(12.0, 420.0).lh(16.0)
            })
            .color(if active {
                if is_reading { theme.accent } else { theme.ink }
            } else {
                theme.muted
            })
            .a11y_hidden(),
    );
    if active {
        btn = btn.box_shadow(Shadow {
            x: 0.0,
            y: 1.0,
            blur: 2.0,
            spread: 0.0,
            color: Color::BLACK.alpha(if theme.dark { 0.28 } else { 0.08 }),
            inset: false,
        });
    }
    btn
}

pub(super) fn build_frontmatter_card(
    document: &pica_editor::DocumentSession,
    theme: WorkbenchTheme,
) -> Option<El> {
    frontmatter_island_view::<WorkbenchState>(
        document,
        theme,
        move |s, draft, tx| {
            let k = WorkbenchState::event_key(tx).to_owned();
            let clock = tx.clock();
            s.route(&k, |w| {
                if w.is_read_only() {
                    return;
                }
                if let Some(doc_id) = w.active_document()
                    && let Some(pane_id) = w.window.active_pane_id(doc_id)
                    && let Some(doc) = w.workspace.document_mut(doc_id)
                {
                    match set_frontmatter_draft(doc, Some(pane_id), draft) {
                        Ok(true) => w.note_document_mutated(doc_id),
                        Ok(false) => {}
                        Err(err) => {
                            let msg = err.user_message();
                            w.window.status = Some(msg.clone());
                            w.window.sub.toasts.push_error(msg, clock, Some(tx));
                        }
                    }
                }
            });
        },
        move |s, tx| {
            let k = WorkbenchState::event_key(tx).to_owned();
            s.route(&k, |w| {
                w.select_buffer_range(BufferOffset::ZERO..BufferOffset::ZERO, false);
            });
            tx.focus(EDITOR_KEY, false);
        },
    )
}

pub(super) fn toggle_definition_popover(
    slot: &mut Option<crate::definitions::DefinitionPopover>,
    popover: crate::definitions::DefinitionPopover,
) {
    if slot
        .as_ref()
        .is_some_and(|existing| existing.anchor_key == popover.anchor_key)
    {
        *slot = None;
    } else {
        *slot = Some(popover);
    }
}

/// Opens or closes `popover` for `doc_id`, resolving its live `def_offset` and
/// definition metadata against the document's current revision so memoized blocks
/// never jump to stale offsets after earlier edits.
pub(super) fn open_definition_popover(
    state: &mut WorkbenchState,
    window_key: &str,
    doc_id: DocumentId,
    mut popover: crate::definitions::DefinitionPopover,
) {
    let is_closing = state
        .windows
        .get(window_key)
        .and_then(|w| w.sub.definition_popover.as_ref())
        .is_some_and(|existing| existing.anchor_key == popover.anchor_key);
    if is_closing {
        if let Some(w) = state.windows.get_mut(window_key) {
            w.sub.definition_popover = None;
        }
        return;
    }
    if let Some(doc) = state.workspace.document(doc_id)
        && let Some(w) = state.windows.get(window_key)
    {
        let rev = doc.revision().get();
        let ws_glossary_epoch = w.sub.glossary_epoch as usize;
        let cached_glossary = w.active_pane_id(doc_id).and_then(|pid| {
            let map = w.snapshot_cache.borrow();
            let entry = map
                .get(&pid)
                .filter(|c| c.id == doc_id && c.revision == rev)?;
            entry
                .doc_meta
                .borrow()
                .as_ref()
                .filter(|m| m.ws_glossary_len == ws_glossary_epoch)
                .map(|m| std::rc::Rc::clone(&m.glossary))
        });
        let fresh_glossary;
        let glossary: &pica_markdown::GlossaryIndex = if let Some(ref cached) = cached_glossary {
            cached.as_ref()
        } else {
            fresh_glossary = pica_markdown::GlossaryIndex::extract(
                doc.syntax(),
                doc.text(),
                &w.sub.workspace_glossary,
            );
            &fresh_glossary
        };
        match &mut popover.kind {
            crate::definitions::DefinitionPopoverKind::Footnote {
                id,
                number,
                body,
                def_offset,
            } => {
                if let Some(def) = glossary.footnote(id) {
                    *number = def.number;
                    *body = def.body_markdown.clone();
                    *def_offset = Some(def.range.start);
                } else {
                    *number = None;
                    body.clear();
                    *def_offset = None;
                }
            }
            crate::definitions::DefinitionPopoverKind::GlossaryTerm {
                term,
                aliases,
                tags,
                definition,
                body,
                mastered,
                source,
                def_offset,
                vault_path,
            } => {
                if let Some((_, entry)) = glossary.lookup(term) {
                    *aliases = entry.aliases.clone();
                    *tags = entry.tags.clone();
                    *definition = entry.definition.clone();
                    *body = entry.body.clone();
                    *mastered = entry.mastered;
                    *source = entry.source;
                    *def_offset = entry.def_range.as_ref().map(|r| r.start);
                    *vault_path = entry.vault_path.clone();
                } else {
                    *def_offset = None;
                }
            }
        }
    }
    if let Some(w) = state.windows.get_mut(window_key) {
        toggle_definition_popover(&mut w.sub.definition_popover, popover);
    }
}

pub(super) fn make_table_callbacks(
    window_key: &str,
    doc_id: DocumentId,
) -> TableCallbacks<WorkbenchState> {
    let wkey_t1 = window_key.to_owned();
    let wkey_t2 = window_key.to_owned();
    let wkey_t3 = window_key.to_owned();
    let wkey_t4 = window_key.to_owned();
    let wkey_def = window_key.to_owned();
    TableCallbacks::<WorkbenchState> {
        on_cell_click: Rc::new(move |s, table_range, r, c, tx| {
            let k = WorkbenchState::event_key(tx).to_owned();
            let clock = tx.clock();
            s.route(&k, |w| {
                if w.is_read_only() {
                    return;
                }
                w.touch_caret(clock);
                if let Some(doc_id) = w.active_document()
                    && let Some(pane_id) = w.window.active_pane_id(doc_id)
                    && let Some(doc) = w.workspace.document_mut(doc_id)
                {
                    let before_rev = doc.revision();
                    if matches!(
                        enter_table_cell(doc, pane_id, table_range.start, r, c),
                        Ok(true)
                    ) {
                        let changed = w
                            .workspace
                            .document(doc_id)
                            .is_some_and(|d| d.revision() != before_rev);
                        if changed {
                            w.note_document_mutated(doc_id);
                        } else {
                            w.sync_table_menu(doc_id);
                        }
                    }
                }
            });
            tx.focus(EDITOR_KEY, false);
        }),
        on_toggle_menu: Rc::new(move |s, range, cell, _| {
            let _ = s.route(&wkey_t1, |w| {
                if w.is_read_only() {
                    w.window.sub.table_menu.close();
                    return;
                }
                w.window.sub.table_menu.toggle_for(range, cell);
            });
        }),
        on_close_menu: Rc::new(move |s, _| {
            if let Some(w) = s.windows.get_mut(&wkey_t2) {
                w.sub.table_menu.close();
            }
        }),
        on_hover_op: Rc::new(move |s, op, tx| {
            let mut is_ro = false;
            let _ = s.route(&wkey_t3, |w| {
                if w.is_read_only() {
                    w.window.sub.table_menu.close();
                    is_ro = true;
                }
            });
            if is_ro {
                return;
            }
            if let Some(w) = s.windows.get_mut(&wkey_t3) {
                if w.sub.table_menu.hovered_op == op {
                    tx.live_only();
                    return;
                }
                w.sub.table_menu.hovered_op = op;
            }
        }),
        on_apply_op: Rc::new(move |s, range, op, tx| {
            if let Some(w) = s.windows.get_mut(&wkey_t4) {
                w.sub.table_menu.close();
            }
            let k = WorkbenchState::event_key(tx).to_owned();
            s.route(&k, |w| {
                if w.is_read_only() {
                    return;
                }
                if let Some(doc_id) = w.active_document()
                    && let Some(pane_id) = w.window.active_pane_id(doc_id)
                    && let Some(doc) = w.workspace.document_mut(doc_id)
                    && apply_table_op_at(doc, pane_id, range.start, &op).is_ok()
                {
                    w.note_document_mutated(doc_id);
                }
            });
        }),
        on_open_definition: Some(Rc::new(move |s, pop, _| {
            open_definition_popover(s, &wkey_def, doc_id, pop);
        })),
    }
}

pub(super) fn trailing_caret_element(
    key_prefix: &str,
    preedit: Option<&str>,
    caret: CaretDisplay,
    policy: ProjectionPolicy,
    theme: WorkbenchTheme,
    sheet: &DocumentStyleSheet,
    source_line_number: Option<usize>,
) -> El {
    let font = if policy.is_rendered() {
        sheet.paragraph.font
    } else {
        theme.source
    };
    let text_color = if policy.is_rendered() {
        sheet.paragraph.color
    } else {
        theme.ink
    };
    let spans = preedit
        .filter(|text| !text.is_empty())
        .map(|text| {
            vec![
                Span::new(0, text.len())
                    .color(theme.preedit)
                    .underline(theme.preedit),
            ]
        })
        .unwrap_or_default();
    let has_caret = matches!(caret, CaretDisplay::Visible { .. });
    let mut el = text(preedit.unwrap_or(""))
        .key(format!("{key_prefix}{TRAILING_CARET_KEY}"))
        .font(font)
        .color(text_color)
        .w_full()
        .min_h(font.line_px())
        .wrap_anywhere()
        .spans(spans);
    if let CaretDisplay::Visible {
        blink_on,
        live_fill,
        onscreen,
        ..
    } = caret
    {
        let (slot, bar) = caret_slot(theme, font, blink_on, &live_fill, onscreen);
        el = el.inline(0, slot, bar);
    }
    if let Some(line_num) = source_line_number {
        let gutter_color = if has_caret {
            theme.ink.alpha(0.82)
        } else {
            theme.muted.alpha(0.62)
        };
        let gutter = build_line_numbers_column(
            format!("{key_prefix}source-line-gutter-trailing"),
            &[line_num.to_string()],
            font,
            gutter_color,
            theme.rule.alpha(0.42),
            Color::TRANSPARENT,
            40.0,
            0.0,
        );
        return row()
            .w_full()
            .min_w(0.0)
            .gap(12.0)
            .child(gutter)
            .child(col().grow(1.0).min_w(0.0).child(el));
    }
    el
}

/// Virtualized projection via `El::virtual_rows` for large documents (> 64 top-level blocks).
/// Uses the exact same `render_semantic_block` pipeline as `semantic_document` so large
/// documents retain every highlight, container, rich island, and diagnostic while staying O(visible).
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub(super) fn virtualized_document(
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
            .get(&pane_id)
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

    let est_h = shared_meta.sheet.virtual_row_height_estimate();
    let wkey_build = window_key.to_owned();
    let pfx_key = key_prefix.to_owned();
    let pfx_build = key_prefix.to_owned();
    let doc_key_id = document_key(id);

    // Mount open TableMenu popup in top-level overlays for virtualized documents.
    if is_live
        && shared_meta.table_ops_enabled
        && state.window.sub.table_menu.open
        && let Some(range) = &state.window.sub.table_menu.table_range
        && let Some(table_view) = TableView::at(document.syntax(), range.start)
    {
        let block_idx = document.syntax().top_level_index_at(range.start);
        let cache = state.window.snapshot_cache.borrow();
        let runs: Vec<pica_editor::Run> = block_idx
            .and_then(|idx| {
                cache
                    .get(&pane_id)
                    .and_then(|c| block_snapshot_projected(document, &c.viewport, idx))
            })
            .and_then(|b| {
                b.leaves
                    .into_iter()
                    .find(|l| matches!(l.kind, LeafKind::Table))
            })
            .map(|l| {
                l.runs
                    .into_iter()
                    .map(|r| pica_editor::Run {
                        range: r.range,
                        style: r.style,
                        class: r.class,
                        link: r.link,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let model =
            TableModel::from_table(document.text(), &table_view, &runs, document.revision());
        let cbs = make_table_callbacks(window_key, id);
        mount_active_table_menu_overlay(
            &model,
            &state.window.sub.table_menu,
            theme,
            &cbs,
            overlays,
        );
    }

    let total_rows = block_count + usize::from(needs_trailing_caret);
    let mut stack = col()
        .key(format!("{key_prefix}document-virtual-stack"))
        .w_full();
    if shared_meta.frontmatter_card_shown
        && let Some(card) = build_frontmatter_card(document, theme)
    {
        stack = stack.child(
            col()
                .key(format!("{key_prefix}document-frontmatter-card"))
                .w_full()
                .pb(shared_meta.typography.paragraph_spacing.max(0.0))
                .child(card),
        );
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
        let blk_and_reveal = cache.get(&pane_id).and_then(|c| {
            let b = block_snapshot_projected(document, &c.viewport, blk_idx)?;
            Some((b, c.reveal.clone()))
        });
        drop(cache);
        if let Some((blk, cur_reveal)) = blk_and_reveal {
            let ctx = BlockRenderCtx::from_shared(
                host,
                state,
                window_key,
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
    let wkey_vis = window_key.to_owned();
    let shared_meta_vis = shared_meta.sheet;
    let shared_for_build = Rc::clone(&shared_meta);
    let math_prefetch_enabled = is_live && shared_meta.math_enabled;

    let wkey_est = window_key.to_owned();
    let est_avail_w = shared_meta.avail_width;
    let est_sheet = shared_meta.sheet;
    let est_width_bucket = (est_avail_w / 16.0).round() as i32;
    let height_stamp = crate::state::HeightEnvStamp {
        block_count,
        width_bucket: est_width_bucket,
        theme_epoch: shared_meta.theme_epoch,
        policy,
    };
    let height_table_est = std::rc::Rc::clone(&state.window.virtual_height_table);
    let height_table_row = std::rc::Rc::clone(&state.window.virtual_height_table);
    // Key height estimates on structural block count + layout width/theme rather than
    // every text revision so typing inside one paragraph never recomputes O(N) off-screen
    // row estimates; visible rows record their measured rendered heights via `on_layout_any`.
    let est_version = (
        id,
        block_count,
        est_width_bucket,
        shared_meta.theme_epoch,
        policy,
    );
    let rows_version = (id, block_count, needs_trailing_caret);

    stack.child(
        col()
            .key(format!("{key_prefix}document-virtual-blocks"))
            .w_full()
            .growth(rune::GrowthSpec::default())
            .whole_rows()
            // Calibrated with measured `VirtualHeightTable` feedback: 0.6-viewport
            // overscan + 0.3-viewport edge threshold keeps continuous wheel scrolling
            // silky while cutting mounted virtual block count roughly in half.
            .virtual_overscan(0.6, 0.3)
            .virtual_rows_version(rows_version)
            .virtual_row_estimates_version(est_version)
            .virtual_row_estimates(move |s: &WorkbenchState, index: usize| {
                if index >= block_count {
                    return Some(est_sheet.paragraph.font.line_px() + 12.0);
                }
                if let Some(measured) = height_table_est.borrow().get(id, height_stamp, index) {
                    return Some(measured);
                }
                let wv = s.view(Some(&wkey_est))?;
                let (doc, _, _) = wv.document_and_pane_in_slot(pane_slot, id)?;
                Some(estimate_virtual_block_height(
                    doc,
                    index,
                    est_avail_w,
                    policy,
                    &est_sheet,
                ))
            })
            .on_visible_rows(move |s: &mut WorkbenchState, range| {
                if is_focused_pane && let Some(w) = s.windows.get_mut(&wkey_vis) {
                    w.sub.last_visible_row_range = Some(range.clone());
                    if let Some(cb) = caret_block_idx
                        && !range.contains(&cb)
                    {
                        w.caret_onscreen.set(false);
                    }
                }
                if math_prefetch_enabled && let Some(w) = s.windows.get_mut(&wkey_vis) {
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
                    if index == block_count {
                        Cow::Owned(format!("{pfx_key}document-trailing-caret-row"))
                    } else {
                        Cow::Owned(format!("{pfx_key}vrow-{doc_key_id}-{index}"))
                    }
                },
                move |s: &WorkbenchState, index: usize| {
                    let Some(wv) = s.view(Some(&wkey_build)) else {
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
                        return trailing_caret_element(
                            &pfx_build,
                            if is_focused_pane && caret_on_trailing {
                                wv.composition_text()
                            } else {
                                None
                            },
                            caret,
                            policy,
                            theme,
                            &shared_for_build.sheet,
                            source_line_number,
                        );
                    }
                    let Some((doc, pane, pid)) = wv.document_and_pane_in_slot(pane_slot, id) else {
                        return col().w_full();
                    };
                    let cache = wv.window.snapshot_cache.borrow();
                    let Some(cached) = cache
                        .get(&pid)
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
                                || (is_final_block
                                    && shared_for_build.caret_buffer == top_range.end)));
                    let revealed_in_block = range_touches_reveal(&top_range, &cached.reveal);
                    let selected_in_block = !shared_for_build.selection_buffer.is_empty()
                        && shared_for_build.selection_buffer.start < top_range.end
                        && shared_for_build.selection_buffer.end > top_range.start;
                    let table_menu_in_block = wv
                        .window
                        .sub
                        .table_menu
                        .table_range
                        .as_ref()
                        .is_some_and(|r| r.start < top_range.end && r.end > top_range.start);
                    let may_have_media = shared_for_build.note_media_enabled
                        && crate::rich_islands::media::slice_may_contain_media(
                            doc.text(),
                            &top_range,
                        );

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
                            &wkey_build,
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
                        let tbl = std::rc::Rc::clone(&height_table_row);
                        let row_wrapper = col()
                            .w_full()
                            .on_layout_any(move |rect, tx| {
                                tbl.borrow_mut().record(id, height_stamp, index, rect[3]);
                                tx.live_only();
                            })
                            .child(render_semantic_block(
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

                    let is_glossary_block =
                        shared_for_build.glossary.glossary_block_at(index).is_some();
                    let is_custom_block = shared_for_build
                        .custom_blocks
                        .iter()
                        .any(|cb| index >= cb.start_block_index && index <= cb.end_block_index);
                    if is_oversized
                        || caret_in_block
                        || revealed_in_block
                        || selected_in_block
                        || table_menu_in_block
                        || may_have_media
                        || is_glossary_block
                        || is_custom_block
                    {
                        return build_row();
                    }

                    let block_raw = doc.text().slice(top_range.clone());
                    let block_bytes = block_raw.as_bytes();
                    let block_hash = fast_hash_bytes(block_bytes);
                    let kind = doc.syntax().top_level_kind(index);
                    let has_math = shared_for_build.math_enabled
                        && (matches!(kind, Some(pica_markdown::SyntaxKind::MathBlock))
                            || block_bytes.contains(&b'$')
                            || block_bytes.windows(2).any(|w| w == b"\\(" || w == b"\\["));
                    let is_callout_toggled =
                        matches!(
                            kind,
                            Some(
                                pica_markdown::SyntaxKind::Callout
                                    | pica_markdown::SyntaxKind::BlockQuote
                            )
                        ) && wv.window.sub.toggled_callouts.contains(&(id, index));
                    let is_code_block = matches!(
                        kind,
                        Some(
                            pica_markdown::SyntaxKind::FencedCodeBlock
                                | pica_markdown::SyntaxKind::IndentedCodeBlock
                        )
                    );
                    let is_container_kind = matches!(
                        kind,
                        Some(
                            pica_markdown::SyntaxKind::BlockQuote
                                | pica_markdown::SyntaxKind::Callout
                                | pica_markdown::SyntaxKind::List
                                | pica_markdown::SyntaxKind::FootnoteDefinition
                        )
                    );
                    let has_nested_fence = is_container_kind
                        && (block_raw.contains("```") || block_raw.contains("~~~"));
                    let has_code = (shared_for_build.highlight_enabled
                        || shared_for_build.mermaid_enabled)
                        && (is_code_block || has_nested_fence);
                    let is_table = matches!(kind, Some(pica_markdown::SyntaxKind::Table))
                        || (is_container_kind && block_bytes.contains(&b'|'));
                    let diag_count = wv
                        .window
                        .sub
                        .problems
                        .active_rows()
                        .iter()
                        .filter(|r| {
                            r.diagnostic.span.start < top_range.end
                                && r.diagnostic.span.end > top_range.start
                        })
                        .count();
                    let has_find_overlap = shared_for_build
                        .find_matches
                        .iter()
                        .any(|(r, _)| r.start < top_range.end && r.end > top_range.start);
                    let has_agent_overlap = shared_for_build
                        .agent_ranges
                        .iter()
                        .any(|r| r.start < top_range.end && r.end > top_range.start)
                        || shared_for_build.inline_hunks.iter().any(|h| {
                            if h.range.is_empty() {
                                h.range.start >= top_range.start && h.range.start <= top_range.end
                            } else {
                                h.range.start < top_range.end && h.range.end > top_range.start
                            }
                        });
                    // Only blocks whose callbacks or overlays capture absolute buffer
                    // offsets depend on `top_range.start`; ordinary paragraphs, headings,
                    // inline/block math, quotes, callouts, and lists resolve offsets at
                    // click time and remain 100% cache-hit across edits in earlier blocks.
                    let offset_dep = (is_table
                        || is_code_block
                        || diag_count > 0
                        || has_find_overlap
                        || has_agent_overlap)
                        .then_some(top_range.start.get());
                    let is_copied_code = (is_code_block || has_nested_fence)
                        && wv
                            .window
                            .copied_code_block
                            .is_some_and(|(doc_id, blk, _)| doc_id == id && blk == index);
                    let is_read_only = policy.is_read_only();
                    let (prev_is_first, prev_mb) =
                        shared_for_build.sheet.preceding_block_margin_bottom(
                            doc.syntax(),
                            doc.text(),
                            index,
                            policy,
                            shared_for_build.frontmatter_card_shown,
                            shared_for_build.typography.paragraph_spacing.max(0.0),
                        );
                    let width_bucket = (shared_for_build.avail_width / 16.0).round() as i32;
                    let memo_id = format!("{pfx_build}mblk-{}-{index}", document_key(id));
                    let memo_ver = (
                        offset_dep,
                        block_hash,
                        doc.syntax().reference_epoch(),
                        (
                            is_live,
                            is_read_only,
                            shared_for_build.table_ops_enabled,
                            is_copied_code,
                            is_callout_toggled,
                        ),
                        shared_for_build.theme_epoch,
                        has_math.then_some((
                            shared_for_build.math_epoch,
                            shared_for_build.math_num_sig,
                        )),
                        has_code.then_some((
                            shared_for_build.highlight_epoch,
                            shared_for_build.mermaid_epoch,
                        )),
                        (
                            shared_for_build.glossary_sig,
                            shared_for_build.custom_syntax_sig,
                        ),
                        diag_count,
                        has_find_overlap.then_some(shared_for_build.find_sig),
                        has_agent_overlap.then_some((
                            shared_for_build.agent_sig,
                            shared_for_build.inline_review_gen,
                        )),
                        (
                            scale.to_bits(),
                            width_bucket,
                            prev_is_first,
                            prev_mb.to_bits(),
                        ),
                    );
                    memo(&memo_id, memo_ver, build_row)
                },
            ),
    )
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub(super) fn semantic_document(
    host: &WorkbenchState,
    state: &WindowView<'_>,
    window_key: &str,
    id: DocumentId,
    pane_slot: Option<crate::dock::PaneSlotId>,
    is_focused_pane: bool,
    key_prefix: &str,
    snapshot: &DocumentSnapshot,
    reveal: &[Range<BufferOffset>],
    theme: WorkbenchTheme,
    scale: f32,
    overlays: &mut Vec<El>,
) -> El {
    let Some((document, pane, pane_id)) = state.document_and_pane_in_slot(pane_slot, id) else {
        return text("Document unavailable").color(theme.error);
    };
    let shared = SharedDocMeta::build(
        host,
        state,
        id,
        pane_slot,
        document,
        pane,
        snapshot.policy,
        reveal,
    );
    let ctx = BlockRenderCtx::from_shared(
        host,
        state,
        window_key,
        id,
        pane_id,
        document,
        pane,
        is_focused_pane,
        key_prefix,
        snapshot.policy,
        reveal,
        theme,
        scale,
        &shared,
    );

    let mut caret_rendered = false;
    let mut prev_buf_end = BufferOffset::ZERO;
    let mut blocks = col().w_full();

    if ctx.frontmatter_card_shown
        && let Some(card) = build_frontmatter_card(document, theme)
    {
        blocks = blocks.child(
            col()
                .key(format!("{key_prefix}document-frontmatter-card"))
                .w_full()
                .pb(shared.typography.paragraph_spacing.max(0.0))
                .child(card),
        );
    }

    let doc_end = document.text().end();
    let is_live = snapshot.policy.is_rendered();
    let trailing_empty_line =
        crate::document::has_trailing_empty_line(document.text(), snapshot.policy);
    for block in &snapshot.blocks {
        let block_upper = block
            .leaves
            .last()
            .map_or(block.range.end, |l| l.range.end.max(block.range.end));
        let is_final_block = block_upper == doc_end && !trailing_empty_line;
        let caret_in_block = !caret_rendered
            && shared.caret_buffer >= prev_buf_end
            && (shared.caret_buffer < block_upper
                || (is_final_block && shared.caret_buffer == block_upper));
        let revealed_in_block = range_touches_reveal(&block.range, reveal);
        let selected_in_block = !shared.selection_buffer.is_empty()
            && shared.selection_buffer.start < block.range.end
            && shared.selection_buffer.end > block.range.start;
        let table_menu_in_block = state
            .window
            .sub
            .table_menu
            .table_range
            .as_ref()
            .is_some_and(|r| r.start < block.range.end && r.end > block.range.start);
        let may_have_media = shared.note_media_enabled
            && crate::rich_islands::media::slice_may_contain_media(document.text(), &block.range);
        let is_glossary_block = shared.glossary.glossary_block_at(block.index).is_some();
        let is_custom_block = shared
            .custom_blocks
            .iter()
            .any(|cb| block.index >= cb.start_block_index && block.index <= cb.end_block_index);

        let block_el = if block.oversized_bytes.is_some()
            || caret_in_block
            || revealed_in_block
            || selected_in_block
            || table_menu_in_block
            || may_have_media
            || is_glossary_block
            || is_custom_block
        {
            render_semantic_block(
                &ctx,
                block,
                prev_buf_end,
                &mut caret_rendered,
                if is_focused_pane {
                    Some(overlays)
                } else {
                    None
                },
            )
        } else {
            let block_raw = document.text().slice(block.range.clone());
            let block_bytes = block_raw.as_bytes();
            let block_hash = fast_hash_bytes(block_bytes);
            let kind = document.syntax().top_level_kind(block.index);
            let has_math = shared.math_enabled
                && (matches!(kind, Some(pica_markdown::SyntaxKind::MathBlock))
                    || block_bytes.contains(&b'$')
                    || block_bytes.windows(2).any(|w| w == b"\\(" || w == b"\\["));
            let is_callout_toggled = matches!(
                kind,
                Some(pica_markdown::SyntaxKind::Callout | pica_markdown::SyntaxKind::BlockQuote)
            ) && state
                .window
                .sub
                .toggled_callouts
                .contains(&(id, block.index));
            let is_code_block = matches!(
                kind,
                Some(
                    pica_markdown::SyntaxKind::FencedCodeBlock
                        | pica_markdown::SyntaxKind::IndentedCodeBlock
                )
            );
            let is_container_kind = matches!(
                kind,
                Some(
                    pica_markdown::SyntaxKind::BlockQuote
                        | pica_markdown::SyntaxKind::Callout
                        | pica_markdown::SyntaxKind::List
                        | pica_markdown::SyntaxKind::FootnoteDefinition
                )
            );
            let has_nested_fence =
                is_container_kind && (block_raw.contains("```") || block_raw.contains("~~~"));
            let has_code = (shared.highlight_enabled || shared.mermaid_enabled)
                && (is_code_block || has_nested_fence);
            let is_table = matches!(kind, Some(pica_markdown::SyntaxKind::Table))
                || (is_container_kind && block_bytes.contains(&b'|'));
            let diag_count = ctx
                .active_diags
                .iter()
                .filter(|r| {
                    r.diagnostic.span.start < block.range.end
                        && r.diagnostic.span.end > block.range.start
                })
                .count();
            let has_find_overlap = shared
                .find_matches
                .iter()
                .any(|(r, _)| r.start < block.range.end && r.end > block.range.start);
            let has_agent_overlap = shared
                .agent_ranges
                .iter()
                .any(|r| r.start < block.range.end && r.end > block.range.start)
                || shared.inline_hunks.iter().any(|h| {
                    if h.range.is_empty() {
                        h.range.start >= block.range.start && h.range.start <= block.range.end
                    } else {
                        h.range.start < block.range.end && h.range.end > block.range.start
                    }
                });
            let offset_dep = (is_table
                || is_code_block
                || diag_count > 0
                || has_find_overlap
                || has_agent_overlap)
                .then_some(block.range.start.get());
            let is_copied_code = (is_code_block || has_nested_fence)
                && state
                    .window
                    .copied_code_block
                    .is_some_and(|(doc_id, blk, _)| doc_id == id && blk == block.index);
            let is_read_only = snapshot.policy.is_read_only();
            let (prev_is_first, prev_mb) = shared.sheet.preceding_block_margin_bottom(
                document.syntax(),
                document.text(),
                block.index,
                snapshot.policy,
                shared.frontmatter_card_shown,
                shared.typography.paragraph_spacing.max(0.0),
            );
            let width_bucket = (shared.avail_width / 16.0).round() as i32;
            let memo_id = format!("{key_prefix}{}", block_key(id, block.index));
            let memo_ver = (
                offset_dep,
                block_hash,
                document.syntax().reference_epoch(),
                (
                    is_live,
                    is_read_only,
                    shared.table_ops_enabled,
                    is_copied_code,
                    is_callout_toggled,
                ),
                shared.theme_epoch,
                has_math.then_some((shared.math_epoch, shared.math_num_sig)),
                has_code.then_some((shared.highlight_epoch, shared.mermaid_epoch)),
                (shared.glossary_sig, shared.custom_syntax_sig),
                diag_count,
                has_find_overlap.then_some(shared.find_sig),
                has_agent_overlap.then_some((shared.agent_sig, shared.inline_review_gen)),
                (
                    scale.to_bits(),
                    width_bucket,
                    prev_is_first,
                    prev_mb.to_bits(),
                ),
            );
            let cur_prev = prev_buf_end;
            memo(&memo_id, memo_ver, || {
                let mut dummy_caret = false;
                render_semantic_block(&ctx, block, cur_prev, &mut dummy_caret, None)
            })
        };
        prev_buf_end = block_upper;
        blocks = blocks.child(block_el);
    }

    if (!snapshot.policy.is_read_only() && !caret_rendered) || trailing_empty_line {
        let trailing_caret = if !caret_rendered {
            ctx.caret.clone()
        } else {
            CaretDisplay::Hidden
        };
        let trailing_preedit = (!caret_rendered).then_some(ctx.preedit).flatten();
        let source_line_number =
            (!is_live).then(|| document.text().offset_to_point(doc_end).row as usize + 1);
        blocks = blocks.child(trailing_caret_element(
            key_prefix,
            trailing_preedit,
            trailing_caret,
            snapshot.policy,
            theme,
            &ctx.sheet,
            source_line_number,
        ));
    }
    blocks
}
