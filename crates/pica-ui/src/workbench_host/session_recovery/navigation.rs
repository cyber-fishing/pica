//! View-mode projection mapping, document link navigation, scroll capture/restore, and tab switching.

#[allow(unused_imports)]
use super::super::{
    commands_nav::*, ipc_save::*, mode_dock::*, poll::*, subsystems_dispatch::*, *,
};
#[allow(unused_imports)]
use super::{attach_capture::*, dirty_guard::*, reconcile::*, restore::*};

pub(in crate::workbench_host) const fn projection_from_view_mode(
    mode: MarkdownViewMode,
) -> pica_editor::ProjectionPolicy {
    match mode {
        MarkdownViewMode::Live => pica_editor::ProjectionPolicy::LiveWysiwyg,
        MarkdownViewMode::Source => pica_editor::ProjectionPolicy::RawSource,
        MarkdownViewMode::Reading => pica_editor::ProjectionPolicy::Reading,
    }
}

pub(super) const fn view_mode_from_projection(
    policy: pica_editor::ProjectionPolicy,
) -> MarkdownViewMode {
    match policy {
        pica_editor::ProjectionPolicy::LiveWysiwyg => MarkdownViewMode::Live,
        pica_editor::ProjectionPolicy::RawSource => MarkdownViewMode::Source,
        pica_editor::ProjectionPolicy::Reading => MarkdownViewMode::Reading,
    }
}

pub(super) fn default_markdown_projection(
    state: &WorkbenchState,
    window_key: &str,
    override_mode: Option<MarkdownViewMode>,
) -> pica_editor::ProjectionPolicy {
    let mode = override_mode.unwrap_or_else(|| {
        state
            .with_window(window_key, |w| {
                w.settings_panel
                    .with_applied(|s| s.editor.default_markdown_view)
            })
            .unwrap_or_default()
    });
    projection_from_view_mode(mode)
}

/// Follows a Markdown link clicked with `Mod+Click` through `pica_workbench::links::link_action`:
/// supports external `http(s)://`/`mailto:`/`tel:` URLs, in-document `#heading` anchors,
/// `other.md#heading`, `file.pdf#page=N` (opening beside the active note), workspace resources,
/// percent-decoding, `..` path folding, `is_safe_url` screening, and localized refusal notices.
pub(crate) fn follow_document_link(
    state: &mut WorkbenchState,
    window_key: &str,
    target: &str,
    tx: &mut Tx,
) {
    use pica_workbench::links::{LinkAction, link_action};

    let current = state
        .active_doc_id(window_key)
        .and_then(|id| state.workspace.document_path(id))
        .cloned();
    match link_action(target, current.as_ref(), &state.workspace) {
        LinkAction::OpenUrl(url) => {
            let _ = tx.open_url(&url);
        }
        LinkAction::JumpToFragment(fragment) => {
            let _ = jump_active_document_to_heading(state, window_key, &fragment, tx);
        }
        LinkAction::OpenDocument { path, fragment } => {
            if let Some(fragment) = fragment {
                if open_workspace_path_for_reveal(state, window_key, path.as_str(), tx).is_ok()
                    && !jump_active_document_to_heading(state, window_key, &fragment, tx)
                    && let Some((slot, doc_id)) = state
                        .with_window(window_key, |w| {
                            let slot = w.sub.dock.active_pane;
                            let id = match w.sub.dock.panes.get(&slot)?.active_tab()? {
                                PaneTab::Document(id) => *id,
                                _ => return None,
                            };
                            Some((slot, id))
                        })
                        .flatten()
                {
                    restore_incoming_doc_scroll(state, window_key, slot, doc_id, tx);
                }
            } else {
                let _ = open_workspace_path(state, window_key, path.as_str(), false, tx);
            }
        }
        LinkAction::OpenPdf { path, page } => {
            let pdf_enabled = state
                .applied_settings(window_key)
                .plugins
                .enabled(plugin_ids::PDF_READER);
            if !pdf_enabled {
                let _ = open_workspace_path(state, window_key, path.as_str(), false, tx);
                return;
            }
            state.with_window_mut(window_key, |window| {
                if window.sub.active_surface == ActiveSurface::Document
                    && window.sub.dock.panes.len() == 1
                {
                    let active = window.sub.dock.active_pane;
                    let _ = window
                        .sub
                        .dock
                        .split_pane(active, rune_kit::DockEdge::Right);
                }
            });
            if open_workspace_path(state, window_key, path.as_str(), false, tx).is_ok()
                && let Some(page) = page
            {
                state.with_window_mut(window_key, |window| {
                    if let Some(pdf) = window.sub.pdf_tab_mut(window.sub.dock.active_pane, &path) {
                        let _ = pdf.jump_to_page_tx(page, tx);
                    }
                });
            }
        }
        LinkAction::OpenResource { path } => {
            let _ = open_workspace_path(state, window_key, path.as_str(), false, tx);
        }
        LinkAction::Refuse(reason) => {
            let reason_text = if reason.starts_with("links.") {
                crate::i18n::tr(&reason)
            } else {
                reason
            };
            let msg = crate::i18n::tr_fmt!("links.not_opened", destination => target.trim(), reason => reason_text);
            state.toast_warning(window_key, msg, tx);
        }
    }
}

pub(in crate::workbench_host) fn jump_active_document_to_heading(
    state: &mut WorkbenchState,
    window_key: &str,
    fragment: &str,
    tx: &mut Tx,
) -> bool {
    let target = state.active_doc_id(window_key).and_then(|id| {
        let doc = state.workspace.document(id)?;
        let outline = pica_markdown::outline(doc.syntax(), doc.text());
        let offset = pica_workbench::links::heading_for_fragment(&outline, fragment)?
            .range
            .start;
        let block_count = doc.syntax().top_level_count();
        let vrow_key = doc
            .syntax()
            .top_level_index_at(offset)
            .and_then(|blk| crate::view::virtual_row_key(id, blk, block_count));
        Some((offset, vrow_key))
    });
    if let Some((offset, vrow_key)) = target {
        state.route(window_key, |w| {
            w.select_buffer_range(offset..offset, false);
        });
        tx.focus(crate::view::EDITOR_KEY, false);
        if let Some(row_key) = vrow_key {
            tx.scroll_key_to(row_key, 24.0);
        } else {
            tx.scroll_into_view(crate::view::EDITOR_CARET);
        }
        true
    } else {
        let msg = crate::i18n::tr_fmt!("links.no_heading", fragment => fragment);
        state.toast_warning(window_key, msg, tx);
        false
    }
}

/// Cycles keyboard focus across ready embedded audio/video players (`F6` / `Shift+F6`)
/// in the active document, returning focus to the editor after the last player.
pub(crate) fn cycle_embedded_media_player(
    state: &mut WorkbenchState,
    window_key: &str,
    reverse: bool,
    tx: &mut Tx,
) -> bool {
    let Some(ctx) = state.window_ctx(window_key) else {
        return false;
    };
    if !ctx
        .applied_settings()
        .plugins
        .enabled(plugin_ids::NOTE_MEDIA)
    {
        return false;
    }
    let Some(id) = ctx.window.active_document_id() else {
        return false;
    };
    let Some(path) = ctx.workspace.document_path(id) else {
        return false;
    };
    let Some(pane_id) = ctx.window.active_pane_id(id) else {
        return false;
    };
    let Some(doc) = ctx.workspace.document(id) else {
        return false;
    };
    let Some(pane) = doc.pane(pane_id) else {
        return false;
    };
    let embeds = crate::rich_islands::media::detect_media_embeds(doc, pane);
    let keys = ctx
        .app
        .islands
        .media
        .player_element_keys(path.as_str(), &embeds);
    if keys.is_empty() {
        return false;
    }
    let current = ctx
        .window
        .media_player_focus_index
        .filter(|&i| i < keys.len());
    let next = match (current, reverse) {
        (None, false) => Some(0),
        (None, true) => Some(keys.len() - 1),
        (Some(i), false) if i + 1 < keys.len() => Some(i + 1),
        (Some(i), true) if i > 0 => Some(i - 1),
        _ => None,
    };
    ctx.window.media_player_focus_index = next;
    if let Some(target) = next.and_then(|idx| keys.get(idx)) {
        tx.focus(target.clone(), false);
        tx.scroll_into_view(target.clone());
    } else {
        tx.focus(crate::view::EDITOR_KEY, false);
        tx.scroll_into_view(crate::view::EDITOR_CARET);
    }
    true
}

/// Synchronizes `window.sub.active_surface` and `window.pane` active tab from
/// `window.sub.dock`'s active pane & active tab.
pub(crate) fn sync_active_surface_from_dock(window: &mut crate::state::WindowState) {
    let Some(tab) = window.sub.dock.active_tab().cloned() else {
        // The last resource tab can disappear without a document to activate.
        // Return to the empty editor and release the old title and actions.
        window.settings_panel.set_open(false);
        window.syntax_studio.open = false;
        window.sub.active_surface = ActiveSurface::Document;
        return;
    };
    window
        .settings_panel
        .set_open(matches!(tab, PaneTab::Settings));
    window.syntax_studio.open = matches!(tab, PaneTab::SyntaxStudio);
    window.sub.active_surface = match tab {
        PaneTab::Document(id) => {
            let _ = window.pane.activate(id);
            if let Some(p) = window.sub.dock.active() {
                window.editor_scroll_y.set(p.scroll_y.get());
                if let Some(rect) = p.scroll_rect.get() {
                    window.editor_scroll_rect = Some(rect);
                }
            }
            ActiveSurface::Document
        }
        PaneTab::Pdf(path) => ActiveSurface::Pdf(path),
        PaneTab::Resource(path) => ActiveSurface::Resource(path),
        PaneTab::Folders => ActiveSurface::FolderBrowser,
        PaneTab::Problems => ActiveSurface::Problems,
        PaneTab::Tasks => ActiveSurface::Tasks,
        PaneTab::Review => ActiveSurface::Review,
        PaneTab::Artifacts => ActiveSurface::Artifacts,
        PaneTab::Settings => ActiveSurface::Settings,
        PaneTab::SyntaxStudio => ActiveSurface::SyntaxStudio,
    };
}

/// Captures the outgoing document's exact virtual scroll anchor via Rune's
/// `Tx::read_anchor` (plus fallback `scroll_y` for non-virtualized docs)
/// right before a tab switch unmounts it.
pub(crate) fn capture_outgoing_doc_scroll(
    state: &mut WorkbenchState,
    window_key: &str,
    slot: crate::dock::PaneSlotId,
    outgoing_doc: DocumentId,
    tx: &mut Tx,
) {
    let Some((is_focused_slot, fallback_y)) = state.with_window_mut(window_key, |window| {
        let is_focused = window.sub.dock.active_pane == slot;
        let fallback_y = window
            .sub
            .dock
            .panes
            .get(&slot)
            .map_or_else(|| window.editor_scroll_y.get(), |p| p.scroll_y.get());
        window
            .sub
            .saved_doc_scroll_anchors
            .entry((slot, outgoing_doc))
            .and_modify(|s| s.fallback_y = fallback_y)
            .or_insert(SavedDocScroll {
                virtual_anchor: None,
                fallback_y,
            });
        (is_focused, fallback_y)
    }) else {
        return;
    };
    let list_key = if is_focused_slot {
        "document-virtual-blocks".to_owned()
    } else {
        format!("pane-{}-document-virtual-blocks", slot.0)
    };
    let wkey_cb = window_key.to_owned();
    tx.read_anchor(list_key, move |s: &mut WorkbenchState, anchor, tx| {
        s.with_window_mut(&wkey_cb, |w| {
            w.sub.saved_doc_scroll_anchors.insert(
                (slot, outgoing_doc),
                SavedDocScroll {
                    virtual_anchor: anchor,
                    fallback_y,
                },
            );
        });
        tx.live_only();
    });
}

/// Sets cached `scroll_y` cells for `slot` (and `window.editor_scroll_y` when
/// `slot` is the focused pane) to `y`.
pub(super) fn set_slot_scroll_cells(
    window: &crate::state::WindowState,
    slot: crate::dock::PaneSlotId,
    y: f32,
) {
    let clamped = if y.is_finite() { y.max(0.0) } else { 0.0 };
    if let Some(dock_pane) = window.sub.dock.panes.get(&slot) {
        dock_pane.scroll_y.set(clamped);
    }
    if window.sub.dock.active_pane == slot {
        window.editor_scroll_y.set(clamped);
    }
}

/// Restores the incoming document's saved scroll anchor via `Tx::scroll_key_to`
/// (exact pixel round-trip for virtualized docs) or `Tx::scroll_to_instant`.
/// When no saved anchor exists for `(slot, incoming_doc)` (such as a newly opened
/// file), resets both Rune's scroll viewport and cached `scroll_y` cells to `0.0`.
pub(crate) fn restore_incoming_doc_scroll(
    state: &WorkbenchState,
    window_key: &str,
    slot: crate::dock::PaneSlotId,
    incoming_doc: DocumentId,
    tx: &mut Tx,
) {
    let Some(window) = state.windows.get(window_key) else {
        return;
    };
    let scroll_key = if window.sub.dock.active_pane == slot {
        "document-scroll".to_owned()
    } else {
        format!("pane-{}-document-scroll", slot.0)
    };
    if let Some(saved) = window
        .sub
        .saved_doc_scroll_anchors
        .get(&(slot, incoming_doc))
    {
        let fallback_y = saved.fallback_y.max(0.0);
        if let Some((ref row_key, rel_offset)) = saved.virtual_anchor {
            tx.scroll_key_to(row_key.clone(), rel_offset);
        } else {
            tx.scroll_to_instant(scroll_key, 0.0, fallback_y);
        }
        set_slot_scroll_cells(window, slot, fallback_y);
    } else {
        tx.scroll_to_instant(scroll_key, 0.0, 0.0);
        set_slot_scroll_cells(window, slot, 0.0);
    }
}

/// Activates a specific `PaneTab` inside `slot` and focuses that split pane.
pub(crate) fn activate_pane_tab(
    state: &mut WorkbenchState,
    window_key: &str,
    slot: crate::dock::PaneSlotId,
    tab: &PaneTab,
    tx: &mut Tx,
) {
    let outgoing_doc = state
        .with_window(window_key, |w| {
            match w.sub.dock.panes.get(&slot)?.active_tab()? {
                PaneTab::Document(id) => Some(*id),
                _ => None,
            }
        })
        .flatten();
    let incoming_doc = match tab {
        PaneTab::Document(id) => Some(*id),
        _ => None,
    };
    if let Some(out_id) = outgoing_doc
        && incoming_doc != Some(out_id)
    {
        capture_outgoing_doc_scroll(state, window_key, slot, out_id, tx);
    }
    state.with_window_ctx(window_key, |ctx| {
        ctx.window.sub.restore_nav_gen = ctx.window.sub.restore_nav_gen.wrapping_add(1);
        ctx.window.sub.dock.active_pane = slot;
        ctx.window.vertical_goal = None;
        ctx.window.visual_goal = None;
        ctx.window.visual_motion_queue.cancel();
        if let Some(pane) = ctx.window.sub.dock.panes.get_mut(&slot)
            && let Some(handle) = pane.handle_of(tab)
        {
            pane.strip.activate(handle);
        }
        sync_active_surface_from_dock(ctx.window);
        ctx.window.settings_panel.persist_layout(
            ctx.window.sub.sidebar_width,
            ctx.window.sub.sidebar_collapsed,
        );
        ctx.window.sub.sync_visibility(ctx.workspace);
    });
    if let Some(in_id) = incoming_doc
        && outgoing_doc != Some(in_id)
    {
        restore_incoming_doc_scroll(state, window_key, slot, in_id, tx);
    }
    if matches!(tab, PaneTab::Document(_)) {
        tx.focus(crate::view::EDITOR_KEY, false);
    }
}

/// Closes a specific `PaneTab` inside `slot` (with dirty protection for documents).
pub(crate) fn close_pane_tab(
    state: &mut WorkbenchState,
    window_key: &str,
    slot: crate::dock::PaneSlotId,
    tab: &PaneTab,
) {
    match tab {
        PaneTab::Document(id) => {
            let id = *id;
            let closed_info = state.route(window_key, |w| {
                let path = w.document_path(id).map(|p| p.as_str().to_owned());
                let proj = w
                    .projection()
                    .unwrap_or(pica_editor::ProjectionPolicy::RawSource);
                w.close(id).ok().map(|_| (path, proj))
            });
            if let Some(Some((Some(path), projection))) = closed_info {
                state.app.islands.remove_document(&path);
                state.with_window_mut(window_key, |w| {
                    w.sub.saved_doc_scroll_anchors.remove(&(slot, id));
                    w.sub.dock.closed.push(crate::dock::ClosedTab {
                        pane: slot,
                        target: ClosedTabTarget::Path(path),
                        projection,
                    });
                    sync_active_surface_from_dock(w);
                });
            }
        }
        PaneTab::Pdf(path) | PaneTab::Resource(path) => {
            let is_pdf = matches!(tab, PaneTab::Pdf(_));
            state.with_window_mut(window_key, |w| {
                if let Some(pane) = w.sub.dock.panes.get_mut(&slot) {
                    pane.close_tab(tab);
                }
                if is_pdf {
                    w.sub.remove_pdf_tab(slot, path);
                } else if !w.sub.dock.panes.values().any(|p| p.contains(tab)) {
                    w.sub.resource_tabs.remove(path);
                }
                w.sub.dock.closed.push(crate::dock::ClosedTab {
                    pane: slot,
                    target: ClosedTabTarget::Path(path.as_str().to_owned()),
                    projection: pica_editor::ProjectionPolicy::RawSource,
                });
                sync_active_surface_from_dock(w);
            });
        }
        PaneTab::Settings
        | PaneTab::SyntaxStudio
        | PaneTab::Problems
        | PaneTab::Tasks
        | PaneTab::Review
        | PaneTab::Artifacts
        | PaneTab::Folders => {
            if matches!(tab, PaneTab::SyntaxStudio) {
                super::super::dispatch_studio_action(
                    state,
                    window_key,
                    crate::syntax_studio::StudioHostAction::Close,
                    None,
                );
            } else {
                state.with_window_mut(window_key, |w| {
                    if matches!(tab, PaneTab::Settings) {
                        w.settings_panel.set_open(false);
                    }
                    if matches!(tab, PaneTab::Tasks) {
                        w.sub.tasks.set_open(false);
                    }
                    w.sub.dock.close_singleton(tab);
                    sync_active_surface_from_dock(w);
                });
            }
        }
    }
    mark_session_dirty(state, window_key);
}
