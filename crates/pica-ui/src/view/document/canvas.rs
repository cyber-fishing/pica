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
    document_view_inner(
        host, state, window_key, id, pane_slot, theme, scale, overlays, false,
    )
}

/// Renders a read-only Syntax Studio active-note preview using an isolated key prefix so it
/// never shares `EDITOR_CARET` or focus ownership with live split-pane document editors.
#[allow(clippy::too_many_arguments)]
pub(crate) fn document_view_for_studio_preview(
    host: &WorkbenchState,
    state: &WindowView<'_>,
    window_key: &str,
    id: DocumentId,
    theme: WorkbenchTheme,
    scale: f32,
    overlays: &mut Vec<El>,
) -> El {
    document_view_inner(
        host, state, window_key, id, None, theme, scale, overlays, true,
    )
}

#[allow(clippy::too_many_arguments)]
fn document_view_inner(
    host: &WorkbenchState,
    state: &WindowView<'_>,
    window_key: &str,
    id: DocumentId,
    pane_slot: Option<crate::dock::PaneSlotId>,
    theme: WorkbenchTheme,
    scale: f32,
    overlays: &mut Vec<El>,
    studio_preview: bool,
) -> El {
    let path = state
        .document_path(id)
        .map_or("Unknown document", |path| path.as_str());
    let is_markdown = state
        .document_path(id)
        .is_none_or(pica_workspace::WorkspacePath::is_markdown);
    let is_focused_pane =
        !studio_preview && pane_slot.is_none_or(|slot| slot == state.window.sub.dock.active_pane);
    let key_prefix = if studio_preview {
        "studio-preview-".to_owned()
    } else {
        state.window.pane_key_prefix(pane_slot)
    };
    let doc_pane = state.document_and_pane_in_slot(pane_slot, id);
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
    let (horiz_pad, outer_max_w, _avail_content_w) =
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
        .key(format!("{key_prefix}{EDITOR_KEY}"))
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
                w.focus_dock_slot(&mut state.workspace, &mut state.app.save_flow, slot, tx);
            }
            handle_editor_file_drop(state, &wk_drop, paths, tx);
        })
        .on_drag(move |s: &mut WorkbenchState, drag, tx| {
            if drag.cancelled() || matches!(drag.phase, rune::Phase::Up) {
                let key = WorkbenchState::event_key(tx).to_owned();
                crate::pointer_autoscroll::finish_drag_gesture(s, &key, tx);
            } else {
                crate::pointer_autoscroll::drag_lifecycle_for_pane(s, pane_slot, drag, tx);
            }
        })
        .on_focus_change(move |state: &mut WorkbenchState, focused, tx| {
            let key = WorkbenchState::event_key(tx).to_owned();
            let clock = tx.clock();
            state.route(&key, |w| {
                let same_pane = pane_slot.is_none_or(|s| w.window.sub.dock.active_pane == s);
                if !same_pane {
                    // Ignore stale blurs from an outgoing split pane (which would cancel the
                    // newly clicked pane's in-flight `Hit::Press`, #549) and passive focus
                    // gains on non-active panes during background restore.
                    return;
                }
                if focused {
                    w.window.editor_focused = true;
                    w.window.media_player_focus_index = None;
                    w.window
                        .input_modality
                        .sync_modifiers(tx.key_modifier_state(), tx.mods());
                    w.window.input_modality.request_os_probe();
                    w.touch_caret(clock);
                } else {
                    // Only clear focus & cancel in-flight pointer hits when blur was NOT caused
                    // by clicking directly into a sibling split pane (#549).
                    w.window.editor_focused = false;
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
                        let _ = w.save_flow.start_autosave(w.workspace, id);
                    }
                }
            });
        })
        .on_physical_input(|s: &mut WorkbenchState, event, tx| {
            let key = WorkbenchState::event_key(tx).to_owned();
            let changed = s.windows.get_mut(&key).is_some_and(|w| {
                w.input_modality.on_physical_input(
                    event,
                    tx.key_modifier_state(),
                    tx.mods(),
                    tx.clock(),
                )
            });
            let commit = changed
                && matches!(
                    event,
                    rune::PhysicalInput::Modifiers(_)
                        | rune::PhysicalInput::FocusLost
                        | rune::PhysicalInput::Key {
                            key: rune::PhysicalKeyCode::CapsLock,
                            ..
                        }
                );
            if !commit {
                tx.live_only();
            }
            commit
        })
        .on_key(|s: &mut WorkbenchState, event, tx| {
            // IME, popovers and Find take Escape before the comparison.
            input::key(s, event, tx)
                || crate::workbench_host::comparison::editor_escape(s, event, tx)
        });
    if is_focused_pane {
        editor = editor.autofocus();
    }
    // Body reading width and page side margins are controlled exclusively from
    // Settings -> Typography (`typography.page_margin` / `typography.max_line_width`, #538).
    let reading_col = col()
        .key(format!("{key_prefix}document-reading-column"))
        .w_full()
        .min_w(0.0)
        .max_w(outer_max_w)
        .px(horiz_pad)
        .pt(32.0)
        // Generous typewriter bottom breathing room so writing at the end
        // of a document glides naturally instead of pinning against the bezel.
        .pb(240.0)
        .child(body);
    let editor = editor.child(reading_col.self_center());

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
    let wk_press = wk.clone();
    scroll_viewport = scroll_viewport
        .on_any_press(move |s: &mut WorkbenchState, btn, ev, tx| {
            let inside = (0.0..=ev.w).contains(&ev.x) && (0.0..=ev.h).contains(&ev.y);
            if inside
                && btn == rune::PointerButton::Primary
                && let Some(slot) = pane_slot
                && let Some(w) = s.windows.get_mut(wk_press.as_str())
                && w.sub.dock.active_pane != slot
            {
                w.focus_dock_slot(&mut s.workspace, &mut s.app.save_flow, slot, tx);
            }
            if inside || is_focused_pane {
                crate::pointer::press::<WorkbenchState>(s, btn, ev, tx);
            } else {
                tx.live_only();
            }
        })
        .on_drag(move |s: &mut WorkbenchState, drag, tx| {
            if drag.cancelled() || matches!(drag.phase, rune::Phase::Up) {
                let key = WorkbenchState::event_key(tx).to_owned();
                crate::pointer_autoscroll::finish_drag_gesture(s, &key, tx);
            } else {
                crate::pointer_autoscroll::drag_lifecycle_for_pane(s, pane_slot, drag, tx);
            }
        });
    if is_focused_pane {
        scroll_viewport =
            scroll_viewport.on_pointer_move_local(crate::pointer::drag::<WorkbenchState>);
    }
    let scroll_viewport = scroll_viewport.child(editor);
    let mut doc_col = col()
        .key(doc_key)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .fill(theme.paper);
    if is_focused_pane && should_show_unified_review_bar(host) {
        doc_col = doc_col.child(build_inline_review_bar(host, window_key, id, theme));
    }
    if is_focused_pane && let Some(doc_path) = host.workspace.document_path(id) {
        let recent_touches = host.workspace.mcp().recent_agent_touches();
        let inline_clients = host.app.inline_review.clients_for_doc(id);
        let now_ms = state.window.sub.collision_ui.now_ms();
        if let Some(alert) = crate::agent_inline_review::evaluate_collision_alert_at(
            doc_path.as_str(),
            &recent_touches,
            &inline_clients,
            now_ms,
            pica_mcp::DEFAULT_COLLISION_WINDOW_MS,
            Some(crate::agent_inline_review::PASSIVE_COLLISION_DISPLAY_TTL_MS),
        ) && !state
            .window
            .sub
            .collision_ui
            .is_dismissed(doc_path.as_str(), &alert.fingerprint)
        {
            doc_col = doc_col.child(build_collision_alert_banner(
                window_key,
                doc_path.as_str(),
                &alert.fingerprint,
                &alert.summary,
                theme,
            ));
        }
    }
    doc_col.child(
        scroll_viewport
            .scroll_bar_styled(document_scrollbar_style(&kit, theme))
            .key(scrollbar_key)
            .grow(1.0)
            .min_h(0.0),
    )
}

/// Builds the document right-edge vertical scrollbar style (#537):
/// - Always visible whenever the document overflows the viewport (auto-hidden when it fits),
/// - Clear contrast against `theme.paper` in both dark and light themes,
/// - Interactive track clicks & thumb dragging enabled (`thumb_only = false`).
fn document_scrollbar_style(
    kit: &rune_kit::Kit,
    theme: WorkbenchTheme,
) -> rune_kit::ScrollBarStyle {
    let (thumb_alpha, hover_alpha, track_alpha) = if theme.dark {
        (0.32, 0.54, 0.06)
    } else {
        (0.28, 0.48, 0.05)
    };
    rune_kit::ScrollBarStyle::from_kit(kit)
        .always_visible()
        .width(6.0)
        .hover_width(9.0)
        .min_thumb(32.0)
        .thumb(theme.ink.alpha(thumb_alpha))
        .thumb_hover(theme.ink.alpha(hover_alpha))
        .thumb_press(theme.accent.alpha(0.78))
        .track_hover(theme.ink.alpha(track_alpha))
}
