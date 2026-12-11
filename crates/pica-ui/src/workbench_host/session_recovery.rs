//! Markdown link following, session persistence, disk conflict resolution, and crash recovery.

#[allow(unused_imports)]
use super::{commands_nav::*, ipc_save::*, mode_dock::*, poll::*, subsystems_dispatch::*, *};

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
        .windows
        .get(window_key)
        .and_then(|w| w.pane.tabs().active())
        .and_then(|id| state.workspace.document_path(id))
        .cloned();
    match link_action(target, current.as_ref(), &state.workspace) {
        LinkAction::OpenUrl(url) => {
            let _ = tx.open_url(&url);
        }
        LinkAction::JumpToFragment(fragment) => {
            jump_active_document_to_heading(state, window_key, &fragment, tx);
        }
        LinkAction::OpenDocument { path, fragment } => {
            if open_workspace_path(state, window_key, path.as_str(), false, tx).is_ok()
                && let Some(fragment) = fragment
            {
                jump_active_document_to_heading(state, window_key, &fragment, tx);
            }
        }
        LinkAction::OpenPdf { path, page } => {
            let pdf_enabled = state.windows.get(window_key).is_some_and(|w| {
                w.settings_panel
                    .applied_settings()
                    .plugins
                    .enabled(plugin_ids::PDF_READER)
            });
            if !pdf_enabled {
                let _ = open_workspace_path(state, window_key, path.as_str(), false, tx);
                return;
            }
            // Match GPUI's beside-pane behavior when following a PDF citation from a Markdown note.
            if let Some(window) = state.windows.get_mut(window_key)
                && window.sub.active_surface == ActiveSurface::Document
                && window.sub.dock.panes.len() == 1
            {
                let active = window.sub.dock.active_pane;
                let _ = window
                    .sub
                    .dock
                    .split_pane(active, rune_kit::DockEdge::Right);
            }
            if open_workspace_path(state, window_key, path.as_str(), false, tx).is_ok()
                && let Some(page) = page
                && let Some(window) = state.windows.get_mut(window_key)
                && let Some(pdf) = window.sub.pdf_tab_mut(window.sub.dock.active_pane, &path)
            {
                let _ = pdf.jump_to_page_tx(page, tx);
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
            let msg = crate::i18n::text(
                "links.not_opened",
                &[
                    ("destination".to_owned(), target.trim().to_owned()),
                    ("reason".to_owned(), reason_text),
                ],
                &format!("Link not opened: {}", target.trim()),
            );
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.toasts.push_warning(msg, tx.clock(), Some(tx));
            }
        }
    }
}

pub(super) fn jump_active_document_to_heading(
    state: &mut WorkbenchState,
    window_key: &str,
    fragment: &str,
    tx: &mut Tx,
) {
    let target_offset = state
        .windows
        .get(window_key)
        .and_then(|w| w.pane.tabs().active())
        .and_then(|id| state.workspace.document(id))
        .and_then(|doc| {
            let outline = pica_markdown::outline(doc.syntax(), doc.text());
            pica_workbench::links::heading_for_fragment(&outline, fragment)
                .map(|item| item.range.start)
        });
    if let Some(offset) = target_offset {
        state.route(window_key, |w| {
            w.select_buffer_range(offset..offset, false);
        });
        tx.focus(crate::view::EDITOR_KEY, false);
        tx.scroll_into_view(crate::view::EDITOR_CARET);
    } else if let Some(window) = state.windows.get_mut(window_key) {
        let msg = crate::i18n::text(
            "links.no_heading",
            &[("fragment".to_owned(), fragment.to_owned())],
            &format!("No heading #{fragment} in this document."),
        );
        window.sub.toasts.push_warning(msg, tx.clock(), Some(tx));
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
    let Some(window) = state.windows.get(window_key) else {
        return false;
    };
    if !window
        .settings_panel
        .applied_settings()
        .plugins
        .enabled(plugin_ids::NOTE_MEDIA)
    {
        return false;
    }
    let Some(id) = window.active_document_id() else {
        return false;
    };
    let Some(path) = state.workspace.document_path(id) else {
        return false;
    };
    let Some(pane_id) = window.active_pane_id(id) else {
        return false;
    };
    let Some(doc) = state.workspace.document(id) else {
        return false;
    };
    let Some(pane) = doc.pane(pane_id) else {
        return false;
    };
    let embeds = crate::rich_islands::media::detect_media_embeds(doc, pane);
    let keys = state
        .app
        .islands
        .media
        .player_element_keys(path.as_str(), &embeds);
    if keys.is_empty() {
        return false;
    }
    let Some(window) = state.windows.get_mut(window_key) else {
        return false;
    };
    let current = window.media_player_focus_index.filter(|&i| i < keys.len());
    let next = match (current, reverse) {
        (None, false) => Some(0),
        (None, true) => Some(keys.len() - 1),
        (Some(i), false) if i + 1 < keys.len() => Some(i + 1),
        (Some(i), true) if i > 0 => Some(i - 1),
        _ => None,
    };
    window.media_player_focus_index = next;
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
        return;
    };
    match tab {
        PaneTab::Document(id) => {
            window.settings_panel.set_open(false);
            window.sub.active_surface = ActiveSurface::Document;
            let _ = window.pane.activate(id);
            if let Some(p) = window.sub.dock.active() {
                window.editor_scroll_y.set(p.scroll_y.get());
                if let Some(rect) = p.scroll_rect.get() {
                    window.editor_scroll_rect = Some(rect);
                }
            }
        }
        PaneTab::Pdf(path) => {
            window.settings_panel.set_open(false);
            window.sub.active_surface = ActiveSurface::Pdf(path);
        }
        PaneTab::Resource(path) => {
            window.settings_panel.set_open(false);
            window.sub.active_surface = ActiveSurface::Resource(path);
        }
        PaneTab::Folders => {
            window.settings_panel.set_open(false);
            window.sub.active_surface = ActiveSurface::FolderBrowser;
        }
        PaneTab::Problems => {
            window.settings_panel.set_open(false);
            window.sub.active_surface = ActiveSurface::Problems;
        }
        PaneTab::Review => {
            window.settings_panel.set_open(false);
            window.sub.active_surface = ActiveSurface::Review;
        }
        PaneTab::Settings => {
            window.settings_panel.set_open(true);
            window.sub.active_surface = ActiveSurface::Settings;
        }
    }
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
    let (is_focused_slot, fallback_y) = {
        let Some(window) = state.windows.get_mut(window_key) else {
            return;
        };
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
    };
    let list_key = if is_focused_slot {
        "document-virtual-blocks".to_owned()
    } else {
        format!("pane-{}-document-virtual-blocks", slot.0)
    };
    let wkey_cb = window_key.to_owned();
    tx.read_anchor(list_key, move |s: &mut WorkbenchState, anchor, tx| {
        if let Some(w) = s.windows.get_mut(&wkey_cb) {
            w.sub.saved_doc_scroll_anchors.insert(
                (slot, outgoing_doc),
                SavedDocScroll {
                    virtual_anchor: anchor,
                    fallback_y,
                },
            );
        }
        tx.live_only();
    });
}

/// Restores the incoming document's saved scroll anchor via `Tx::scroll_key_to`
/// (exact pixel round-trip for virtualized docs) or `Tx::scroll_to_instant`.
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
    let is_focused = window.sub.dock.active_pane == slot;
    let scroll_key = if is_focused {
        "document-scroll".to_owned()
    } else {
        format!("pane-{}-document-scroll", slot.0)
    };
    if let Some(saved) = window
        .sub
        .saved_doc_scroll_anchors
        .get(&(slot, incoming_doc))
    {
        if let Some((ref row_key, rel_offset)) = saved.virtual_anchor {
            tx.scroll_key_to(row_key.clone(), rel_offset);
        } else {
            tx.scroll_to_instant(scroll_key, 0.0, saved.fallback_y.max(0.0));
        }
    } else {
        tx.scroll_to_instant(scroll_key, 0.0, 0.0);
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
        .windows
        .get(window_key)
        .and_then(|w| w.sub.dock.panes.get(&slot))
        .and_then(|p| p.active_tab())
        .and_then(|t| match t {
            PaneTab::Document(id) => Some(*id),
            _ => None,
        });
    let incoming_doc = match tab {
        PaneTab::Document(id) => Some(*id),
        _ => None,
    };
    if let Some(out_id) = outgoing_doc
        && incoming_doc != Some(out_id)
    {
        capture_outgoing_doc_scroll(state, window_key, slot, out_id, tx);
    }
    if let Some(window) = state.windows.get_mut(window_key) {
        window.sub.restore_nav_gen = window.sub.restore_nav_gen.wrapping_add(1);
        window.sub.dock.active_pane = slot;
        window.vertical_goal = None;
        window.visual_goal = None;
        window.visual_motion_queue.cancel();
        if let Some(pane) = window.sub.dock.panes.get_mut(&slot)
            && let Some(handle) = pane.handle_of(tab)
        {
            pane.strip.activate(handle);
        }
        sync_active_surface_from_dock(window);
        window
            .settings_panel
            .persist_layout(window.sub.sidebar_width, window.sub.sidebar_collapsed);
        window.sub.sync_visibility(&mut state.workspace);
    }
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
                if w.close(id).is_ok() {
                    Some((path, proj))
                } else {
                    None
                }
            });
            if let Some(Some((Some(path), projection))) = closed_info {
                state.app.islands.remove_document(&path);
                if let Some(w) = state.windows.get_mut(window_key) {
                    w.sub.dock.closed.push(crate::dock::ClosedTab {
                        pane: slot,
                        target: ClosedTabTarget::Path(path),
                        projection,
                    });
                    sync_active_surface_from_dock(w);
                }
            }
        }
        PaneTab::Pdf(path) => {
            if let Some(w) = state.windows.get_mut(window_key) {
                if let Some(pane) = w.sub.dock.panes.get_mut(&slot) {
                    pane.close_tab(tab);
                }
                w.sub.remove_pdf_tab(slot, path);
                w.sub.dock.closed.push(crate::dock::ClosedTab {
                    pane: slot,
                    target: ClosedTabTarget::Path(path.as_str().to_owned()),
                    projection: pica_editor::ProjectionPolicy::RawSource,
                });
                sync_active_surface_from_dock(w);
            }
        }
        PaneTab::Resource(path) => {
            if let Some(w) = state.windows.get_mut(window_key) {
                if let Some(pane) = w.sub.dock.panes.get_mut(&slot) {
                    pane.close_tab(tab);
                }
                let still_open = w.sub.dock.panes.values().any(|p| p.contains(tab));
                if !still_open {
                    w.sub.resource_tabs.remove(path);
                }
                w.sub.dock.closed.push(crate::dock::ClosedTab {
                    pane: slot,
                    target: ClosedTabTarget::Path(path.as_str().to_owned()),
                    projection: pica_editor::ProjectionPolicy::RawSource,
                });
                sync_active_surface_from_dock(w);
            }
        }
        PaneTab::Settings | PaneTab::Problems | PaneTab::Review | PaneTab::Folders => {
            if let Some(w) = state.windows.get_mut(window_key) {
                if matches!(tab, PaneTab::Settings) {
                    w.settings_panel.set_open(false);
                }
                w.sub.dock.close_singleton(tab);
                if w.sub.dock.active_tab().is_none() {
                    w.sub.active_surface = ActiveSurface::Document;
                } else {
                    sync_active_surface_from_dock(w);
                }
            }
        }
    }
    mark_session_dirty(state, window_key);
}

// ============================================================================
// M2: Session Persistence, External Disk Reconciliation, Crash Recovery,
//     Unsaved Changes Modal, Open Recent / Save As, Window Title & StagedOpen
// ============================================================================

#[allow(clippy::too_many_arguments)]
pub(super) fn finish_attaching_markdown_doc(
    state: &mut WorkbenchState,
    window_key: &str,
    id: DocumentId,
    resolved: &WorkspacePath,
    preview: bool,
    already_in_window: bool,
    reuse_existing_pane: bool,
    tx: &mut Tx,
) -> Result<(), WorkbenchError> {
    let abs = state.workspace.absolute(resolved);
    let default_policy = match state
        .windows
        .get(window_key)
        .map(|w| {
            w.settings_panel
                .with_applied(|s| s.editor.default_markdown_view)
        })
        .unwrap_or_default()
    {
        MarkdownViewMode::Live => pica_editor::ProjectionPolicy::LiveWysiwyg,
        MarkdownViewMode::Source => pica_editor::ProjectionPolicy::RawSource,
        MarkdownViewMode::Reading => pica_editor::ProjectionPolicy::Reading,
    };
    let target_slot = if let Some(window) = state.windows.get_mut(window_key) {
        let tab = PaneTab::Document(id);
        if reuse_existing_pane && let Some(existing_slot) = window.sub.dock.pane_containing(&tab) {
            window.sub.dock.active_pane = existing_slot;
            existing_slot
        } else {
            window.sub.dock.active_pane
        }
    } else {
        crate::dock::PaneSlotId(1)
    };
    let _ = attach_document_in_slot(
        state,
        window_key,
        target_slot,
        id,
        (!already_in_window).then_some(default_policy),
    )?;
    if let Some(window) = state.windows.get_mut(window_key) {
        window.settings_panel.set_open(false);
        window.sub.active_surface = ActiveSurface::Document;
        let evicted = window
            .sub
            .dock
            .panes
            .get_mut(&target_slot)
            .and_then(|pane| pane.open_tab(PaneTab::Document(id), preview, None));
        if let Some(PaneTab::Pdf(old_pdf)) = evicted {
            window.sub.remove_pdf_tab(target_slot, &old_pdf);
        } else if let Some(PaneTab::Document(old_doc)) = evicted {
            let evicted_pid = window
                .sub
                .dock
                .panes
                .get(&target_slot)
                .and_then(|p| p.editor_panes.get(&old_doc).copied());
            if let Some(pid) = evicted_pid {
                window.sub.mermaid_zoom.remove_pane(old_doc, pid);
            } else {
                window.sub.mermaid_zoom.remove_document(old_doc);
            }
        }
    }
    // Activate `id` inside `window.pane` as well (when already attached in `target_slot`,
    // `attach_document_in_slot` returns early, so we must explicitly switch `window.pane`
    // and cancel any stale IME / table-menu state for the previously active tab).
    let _ = state.route(window_key, |w| w.activate(id));
    if let Some(window) = state.windows.get_mut(window_key) {
        sync_active_surface_from_dock(window);
        if !window.sub.navigating_history {
            window
                .sub
                .dock
                .history
                .visit(crate::dock::NavPlace::Document {
                    path: resolved.as_str().to_owned(),
                    offset: 0,
                });
        }
        window
            .sub
            .session_persistence
            .record_recent(abs, RecentKind::File);
        window
            .sub
            .files_panel
            .follow_active(Some(resolved), &state.workspace);
        window
            .sub
            .problems
            .set_active_document(Some(id), &state.workspace);
        window
            .settings_panel
            .persist_layout(window.sub.sidebar_width, window.sub.sidebar_collapsed);
        window.sub.sync_visibility(&mut state.workspace);
    }
    mark_session_dirty(state, window_key);
    tx.focus(crate::view::EDITOR_KEY, false);
    Ok(())
}

/// Captures the full persistable [`SessionState`] (panes, tabs, cursor/selection,
/// Live/Source view mode, scroll offset, PDF page/zoom, resource playback hint, and
/// Files tree gitignore visibility) for `window_key`.
#[must_use]
pub(crate) fn capture_session_state(state: &WorkbenchState, window_key: &str) -> SessionState {
    let Some(window) = state.windows.get(window_key) else {
        return SessionState::default();
    };
    let active_doc = window.pane.tabs().active();
    let slots = window.sub.dock.pane_order();
    let mut panes = Vec::new();
    let mut active_pane_idx = 0_usize;

    for (slot_idx, slot) in slots.iter().enumerate() {
        if *slot == window.sub.dock.active_pane {
            active_pane_idx = slot_idx;
        }
        let Some(dock_pane) = window.sub.dock.panes.get(slot) else {
            continue;
        };
        let active_tab = dock_pane.active_tab();
        let mut tabs = Vec::new();
        let mut active_tab_idx = None;
        for (_handle, tab) in dock_pane.ordered_tabs() {
            let entry = match tab {
                PaneTab::Document(id) => state.workspace.document_path(*id).map(|path| {
                    let (anchor, head, view_mode) = state
                        .workspace
                        .document(*id)
                        .and_then(|doc| {
                            let pane_id = window.pane_id_for_slot(Some(*slot), *id)?;
                            let p = doc.pane(pane_id)?;
                            let sel = p.selections().primary();
                            let vm = match p.projection() {
                                pica_editor::ProjectionPolicy::LiveWysiwyg => {
                                    MarkdownViewMode::Live
                                }
                                pica_editor::ProjectionPolicy::RawSource => {
                                    MarkdownViewMode::Source
                                }
                                pica_editor::ProjectionPolicy::Reading => MarkdownViewMode::Reading,
                            };
                            Some((sel.anchor.get(), sel.head.get(), vm))
                        })
                        .unwrap_or((0, 0, MarkdownViewMode::Source));
                    let scroll_y =
                        if *slot == window.sub.dock.active_pane && active_doc == Some(*id) {
                            window.editor_scroll_y.get().max(dock_pane.scroll_y.get())
                        } else {
                            dock_pane.scroll_y.get()
                        };
                    make_tab_session(
                        path.as_str().to_owned(),
                        text_tab_position(anchor, head, 0, scroll_y, view_mode),
                    )
                }),
                PaneTab::Pdf(path) => window.sub.pdf_tab(*slot, path).map(|pdf| {
                    let zoom = match pdf.zoom() {
                        PdfZoomMode::FitWidth => PdfZoom::FitWidth,
                        PdfZoomMode::FitPage => PdfZoom::FitPage,
                        PdfZoomMode::Custom(scale) => PdfZoom::Scale(scale),
                    };
                    make_tab_session(
                        path.as_str().to_owned(),
                        pdf_tab_position(pdf.current_page().max(1) as u32, zoom),
                    )
                }),
                PaneTab::Resource(path) => window.sub.resource_tabs.get(path).map(|res| {
                    let pos_ms = res
                        .position()
                        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
                    make_tab_session(path.as_str().to_owned(), resource_tab_position(pos_ms))
                }),
                PaneTab::Folders | PaneTab::Problems | PaneTab::Review | PaneTab::Settings => None,
            };
            if let Some(tab_sess) = entry {
                if active_tab == Some(tab) {
                    active_tab_idx = Some(tabs.len());
                }
                tabs.push(tab_sess);
            }
        }
        if !tabs.is_empty() {
            panes.push(PaneSession {
                tabs,
                active: active_tab_idx.or(Some(0)),
            });
        }
    }

    // Fallback when documents were opened directly through `window.pane` without dock entries.
    if panes.is_empty() && !window.pane.tabs().tabs().is_empty() {
        let mut tabs = Vec::new();
        let mut active_idx = None;
        for &id in window.pane.tabs().tabs() {
            if let Some(path) = state.workspace.document_path(id) {
                let (anchor, head, view_mode) = state
                    .workspace
                    .document(id)
                    .and_then(|doc| {
                        let pane_id = window.pane.pane(id)?;
                        let p = doc.pane(pane_id)?;
                        let sel = p.selections().primary();
                        let vm = match p.projection() {
                            pica_editor::ProjectionPolicy::LiveWysiwyg => MarkdownViewMode::Live,
                            pica_editor::ProjectionPolicy::RawSource => MarkdownViewMode::Source,
                            pica_editor::ProjectionPolicy::Reading => MarkdownViewMode::Reading,
                        };
                        Some((sel.anchor.get(), sel.head.get(), vm))
                    })
                    .unwrap_or((0, 0, MarkdownViewMode::Source));
                let scroll_y = if active_doc == Some(id) {
                    window.editor_scroll_y.get()
                } else {
                    0.0
                };
                if active_doc == Some(id) {
                    active_idx = Some(tabs.len());
                }
                tabs.push(make_tab_session(
                    path.as_str().to_owned(),
                    text_tab_position(anchor, head, 0, scroll_y, view_mode),
                ));
            }
        }
        if !tabs.is_empty() {
            panes.push(PaneSession {
                tabs,
                active: active_idx.or(Some(0)),
            });
        }
    }

    let clamped_active_pane = active_pane_idx.min(panes.len().saturating_sub(1));
    build_session_state(
        panes,
        clamped_active_pane,
        window.sub.session_persistence.show_gitignored,
    )
}

/// Marks the workspace session dirty for debounced persistence.
pub(crate) fn mark_session_dirty(state: &mut WorkbenchState, window_key: &str) {
    if !state.has_workspace {
        return;
    }
    if let Some(window) = state.windows.get_mut(window_key) {
        window.sub.session_persistence.mark_dirty(Instant::now());
    }
}

/// Immediately flushes the current workspace session to disk synchronously (shutdown/tests).
pub(crate) fn flush_session_now(state: &mut WorkbenchState, window_key: &str) {
    if !state.has_workspace {
        return;
    }
    let session = capture_session_state(state, window_key);
    if let Some(window) = state.windows.get_mut(window_key) {
        let _ = window.sub.session_persistence.save_session_now(&session);
    }
}

/// Dispatches a debounced workspace session write onto the serial background I/O worker.
pub(crate) fn flush_session_async(state: &mut WorkbenchState, window_key: &str) {
    if !state.has_workspace {
        return;
    }
    let session = capture_session_state(state, window_key);
    if let Some(window) = state.windows.get_mut(window_key) {
        window.sub.session_persistence.save_session_async(session);
    }
}

/// Schedules a debounced `AppState` window-frame write (width/height) after layout resize.
pub(crate) fn schedule_window_frame_save(
    window: &mut crate::state::WindowState,
    width: f32,
    height: f32,
) {
    if !width.is_finite() || !height.is_finite() || width < 320.0 || height < 240.0 {
        return;
    }
    let rounded = [width.round(), height.round()];
    if window.last_window_size == Some(rounded) {
        return;
    }
    window.last_window_size = Some(rounded);
    let existing = window.sub.session_persistence.app_state.window;
    let rect = pica_settings::Rect {
        x: existing.map_or(0.0, |f| f.rect.x),
        y: existing.map_or(0.0, |f| f.rect.y),
        width: rounded[0],
        height: rounded[1],
    };
    let frame = WindowFrame {
        rect,
        mode: existing.map_or(pica_settings::WindowMode::Windowed, |f| f.mode),
    };
    window.sub.pending_frame_save = Some((Instant::now() + Duration::from_millis(400), frame));
}

/// Snaps a persisted source byte offset onto a valid UTF-8, CRLF (`\r\n`), and
/// UAX #29 extended grapheme cluster boundary in `text`.
///
/// Out-of-range offsets (from truncated files or malformed session files such
/// as `u64::MAX`) clamp to `text.end()` before snapping so restoration never
/// installs an illegal caret or selection endpoint.
#[must_use]
pub(crate) fn snap_restored_offset(
    text: &pica_buffer::Rope,
    raw: u64,
) -> pica_buffer::BufferOffset {
    let clamped = usize::try_from(raw).unwrap_or(usize::MAX).min(text.len());
    crate::editor_motion::snap_to_grapheme(text, pica_buffer::BufferOffset::new(clamped))
}

/// Applies a persisted [`pica_settings::TextPosition`] strictly to the pane
/// attached for `(target_slot, doc_id)`, snapping `anchor` and `head` onto
/// legal UTF-8/grapheme/CRLF boundaries and never mutating any unrelated
/// active tab.
pub(crate) fn apply_restored_text_position(
    state: &mut WorkbenchState,
    window_key: &str,
    target_slot: crate::dock::PaneSlotId,
    doc_id: DocumentId,
    pos: pica_settings::TextPosition,
) -> bool {
    let pane_id = state
        .windows
        .get(window_key)
        .and_then(|w| w.sub.dock.panes.get(&target_slot))
        .and_then(|p| p.editor_panes.get(&doc_id).copied());
    let Some(pane_id) = pane_id else {
        return false;
    };
    let Some(doc) = state.workspace.document_mut(doc_id) else {
        return false;
    };
    let anchor = snap_restored_offset(doc.text(), pos.anchor);
    let head = snap_restored_offset(doc.text(), pos.head);
    let Some(pane) = doc.pane_mut(pane_id) else {
        return false;
    };
    if let Some(mode) = pos.markdown_view {
        let policy = match mode {
            MarkdownViewMode::Live => pica_editor::ProjectionPolicy::LiveWysiwyg,
            MarkdownViewMode::Source => pica_editor::ProjectionPolicy::RawSource,
            MarkdownViewMode::Reading => pica_editor::ProjectionPolicy::Reading,
        };
        pane.set_projection(policy);
    }
    pane.set_selections(pica_buffer::SelectionSet::single(
        pica_buffer::Selection::new(anchor, head),
    ));
    if let Some(window) = state.windows.get_mut(window_key) {
        window.snapshot_cache.borrow_mut().remove(&pane_id);
        if pos.scroll_y.is_finite() && pos.scroll_y >= 0.0 {
            let is_active_in_slot = window
                .sub
                .dock
                .panes
                .get(&target_slot)
                .is_some_and(|p| p.active_tab() == Some(&PaneTab::Document(doc_id)));
            if is_active_in_slot {
                if let Some(dock_pane) = window.sub.dock.panes.get(&target_slot) {
                    dock_pane.scroll_y.set(pos.scroll_y);
                }
                if window.sub.dock.active_pane == target_slot {
                    window.editor_scroll_y.set(pos.scroll_y);
                }
            }
        }
    }
    true
}

/// Attaches a restored Markdown document into its saved `target_slot` at its
/// saved relative tab order and applies `position` strictly to that attached
/// pane, honoring `make_active` and `focus_slot` so background/late async
/// restores never hijack focus or overwrite another tab's view state.
#[allow(clippy::too_many_arguments)]
pub(super) fn finish_attaching_restored_markdown_doc(
    state: &mut WorkbenchState,
    window_key: &str,
    id: DocumentId,
    resolved: &WorkspacePath,
    target_slot: crate::dock::PaneSlotId,
    position: pica_settings::TextPosition,
    pane_tab_order: &[WorkspacePath],
    make_active: bool,
    focus_slot: bool,
    tx: &mut Tx,
) -> Result<(), WorkbenchError> {
    let abs = state.workspace.absolute(resolved);
    let default_policy = match position.markdown_view.unwrap_or_else(|| {
        state
            .windows
            .get(window_key)
            .map(|w| {
                w.settings_panel
                    .with_applied(|s| s.editor.default_markdown_view)
            })
            .unwrap_or_default()
    }) {
        MarkdownViewMode::Live => pica_editor::ProjectionPolicy::LiveWysiwyg,
        MarkdownViewMode::Source => pica_editor::ProjectionPolicy::RawSource,
        MarkdownViewMode::Reading => pica_editor::ProjectionPolicy::Reading,
    };

    let (slot, prev_active_doc, prev_active_slot, slot_was_empty) = {
        let Some(window) = state.windows.get(window_key) else {
            return Err(WorkbenchError::Host("unknown window".to_owned()));
        };
        let slot = if window.sub.dock.panes.contains_key(&target_slot) {
            target_slot
        } else {
            window.sub.dock.active_pane
        };
        let prev_doc = window.pane.tabs().active();
        let prev_slot = window.sub.dock.active_pane;
        let was_empty = window
            .sub
            .dock
            .panes
            .get(&slot)
            .is_some_and(|p| p.active_tab().is_none());
        (slot, prev_doc, prev_slot, was_empty)
    };
    let activate_in_slot = make_active || slot_was_empty;

    let _ = attach_document_in_slot(state, window_key, slot, id, Some(default_policy))?;

    let my_order = pane_tab_order.iter().position(|p| p == resolved);
    let before_tab = my_order.and_then(|my_idx| {
        let window = state.windows.get(window_key)?;
        let dock_pane = window.sub.dock.panes.get(&slot)?;
        dock_pane.ordered_tabs().into_iter().find_map(|(_, tab)| {
            let tab_path = match tab {
                PaneTab::Document(other_id) => state.workspace.document_path(*other_id),
                PaneTab::Pdf(p) | PaneTab::Resource(p) => Some(p),
                _ => None,
            }?;
            let other_idx = pane_tab_order.iter().position(|p| p == tab_path)?;
            (other_idx > my_idx).then(|| tab.clone())
        })
    });

    if let Some(window) = state.windows.get_mut(window_key)
        && let Some(dock_pane) = window.sub.dock.panes.get_mut(&slot)
    {
        dock_pane.insert_restored_tab(PaneTab::Document(id), before_tab.as_ref(), activate_in_slot);
    }

    if focus_slot && activate_in_slot {
        if let Some(window) = state.windows.get_mut(window_key) {
            window.sub.dock.active_pane = slot;
            window.settings_panel.set_open(false);
            window.sub.active_surface = ActiveSurface::Document;
        }
        let _ = state.route(window_key, |w| w.activate(id));
    } else if let Some(window) = state.windows.get_mut(window_key) {
        window.sub.dock.active_pane = prev_active_slot;
        if let Some(prev_doc) = prev_active_doc
            && prev_doc != id
        {
            let _ = window.pane.activate(prev_doc);
        }
    }

    let _ = apply_restored_text_position(state, window_key, slot, id, position);

    if let Some(window) = state.windows.get_mut(window_key) {
        if focus_slot && activate_in_slot {
            sync_active_surface_from_dock(window);
            window
                .sub
                .files_panel
                .follow_active(Some(resolved), &state.workspace);
            window
                .sub
                .problems
                .set_active_document(Some(id), &state.workspace);
        }
        window
            .sub
            .session_persistence
            .record_recent(abs, RecentKind::File);
        window
            .settings_panel
            .persist_layout(window.sub.sidebar_width, window.sub.sidebar_collapsed);
        window.sub.sync_visibility(&mut state.workspace);
    }
    if focus_slot && activate_in_slot {
        tx.focus(crate::view::EDITOR_KEY, false);
    }
    Ok(())
}

/// Restores a previously captured [`SessionState`] into `window_key`, enforcing
/// [`pica_workbench::session_cap::MAX_RESTORED_TABS`] and restoring cursor,
/// Live/Source mode, scroll offset, PDF page/zoom, resource playback hint, and gitignore toggle.
pub(crate) fn restore_session_state(
    state: &mut WorkbenchState,
    window_key: &str,
    session: &SessionState,
    tx: &mut Tx,
) {
    let empty_skip = BTreeSet::new();
    restore_session_state_skipping(state, window_key, session, &empty_skip, tx);
}

/// Like [`restore_session_state`], skipping any paths that already failed
/// off-thread preloading so failed files are neither re-queued nor silently
/// applied onto another open tab.
pub(super) fn restore_session_state_skipping(
    state: &mut WorkbenchState,
    window_key: &str,
    session: &SessionState,
    skip_paths: &BTreeSet<WorkspacePath>,
    tx: &mut Tx,
) {
    if let Some(window) = state.windows.get_mut(window_key) {
        window.sub.session_persistence.show_gitignored = session.show_gitignored;
        window
            .sub
            .files_panel
            .restore_gitignore_visibility(session.show_gitignored, &state.workspace);
        window
            .sub
            .folder_browser
            .set_show_gitignored(&state.workspace, session.show_gitignored);
    }

    let capped = capped_session_tabs(session);
    let mut pane_slots = Vec::new();
    let mut queued_gens = Vec::new();
    let now = tx.clock();

    for (pane_idx, tabs) in capped.iter().enumerate() {
        if tabs.is_empty() {
            continue;
        }
        if pane_idx > 0
            && let Some(window) = state.windows.get_mut(window_key)
        {
            let active = window.sub.dock.active_pane;
            if let Some(new_slot) = window
                .sub
                .dock
                .split_pane(active, rune_kit::DockEdge::Right)
            {
                window.sub.dock.active_pane = new_slot;
            }
        }
        let Some(slot) = state
            .windows
            .get(window_key)
            .map(|w| w.sub.dock.active_pane)
        else {
            continue;
        };
        pane_slots.push(slot);
        let is_active_pane = pane_idx == session.active_pane;

        let desired_active = session
            .panes
            .get(pane_idx)
            .and_then(|p| p.active)
            .and_then(|idx| session.panes.get(pane_idx)?.tabs.get(idx))
            .map(|t| t.path.clone());
        let pane_tab_order: Vec<WorkspacePath> = tabs
            .iter()
            .filter_map(|t| state.workspace.resolve(&t.path).ok())
            .collect();

        for tab in tabs {
            let Ok(resolved) = state.workspace.resolve(&tab.path) else {
                continue;
            };
            if skip_paths.contains(&resolved) {
                continue;
            }
            let make_active = desired_active.as_deref() == Some(tab.path.as_str());
            match tab.view {
                ViewPosition::Text(pos) if resolved.is_markdown() => {
                    match state.workspace.begin_open(&resolved) {
                        Ok(OpenStart::Ready(id)) => {
                            let _ = finish_attaching_restored_markdown_doc(
                                state,
                                window_key,
                                id,
                                &resolved,
                                slot,
                                pos,
                                &pane_tab_order,
                                make_active,
                                is_active_pane && make_active,
                                tx,
                            );
                        }
                        Ok(OpenStart::Load(staged)) => {
                            if staged.byte_len() >= STAGED_OPEN_THRESHOLD_BYTES {
                                if let Some(window) = state.windows.get_mut(window_key) {
                                    let title = crate::i18n::text(
                                        "documents.opening_tab",
                                        &[("name".to_owned(), resolved.file_name().to_owned())],
                                        &format!("Opening {}…", resolved.file_name()),
                                    );
                                    let tok = window.sub.tasks.begin(
                                        TaskKind::Open,
                                        TaskScope::Workspace,
                                        title,
                                    );
                                    let task_id = tok.id;
                                    let (gen_id, cancel) = window.sub.staged_open.start_queued(
                                        staged,
                                        false,
                                        Some(task_id),
                                    );
                                    let running_tok = window
                                        .sub
                                        .tasks
                                        .enter(
                                            tok,
                                            TaskPhase::Running,
                                            TaskProgress::Indeterminate,
                                            Some(Box::new(move || {
                                                cancel.store(
                                                    true,
                                                    std::sync::atomic::Ordering::Relaxed,
                                                );
                                            })),
                                        )
                                        .unwrap_or(tok);
                                    window.sub.staged_open_tokens.insert(gen_id, running_tok);
                                    window.sub.pending_tab_restores.insert(
                                        gen_id,
                                        PendingTabRestore {
                                            target_slot: slot,
                                            path: resolved,
                                            position: pos,
                                            make_active,
                                            is_active_pane,
                                            pane_tab_order: pane_tab_order.clone(),
                                            user_nav_gen: window.sub.restore_nav_gen,
                                        },
                                    );
                                    queued_gens.push(gen_id);
                                }
                            } else {
                                match staged
                                    .load()
                                    .and_then(|loaded| state.workspace.finish_open(loaded))
                                {
                                    Ok(id) => {
                                        let _ = finish_attaching_restored_markdown_doc(
                                            state,
                                            window_key,
                                            id,
                                            &resolved,
                                            slot,
                                            pos,
                                            &pane_tab_order,
                                            make_active,
                                            is_active_pane && make_active,
                                            tx,
                                        );
                                    }
                                    Err(err) => {
                                        report_restore_open_error(
                                            state,
                                            window_key,
                                            &resolved,
                                            &err.to_string(),
                                            now,
                                            tx,
                                        );
                                    }
                                }
                            }
                        }
                        Err(err) => {
                            report_restore_open_error(
                                state,
                                window_key,
                                &resolved,
                                &err.to_string(),
                                now,
                                tx,
                            );
                        }
                    }
                }
                ViewPosition::Text(_) => {
                    let _ = open_workspace_path_inner(
                        state, window_key, &tab.path, false, false, false, tx,
                    );
                }
                ViewPosition::Pdf(pdf_pos) => {
                    if open_workspace_path_inner(
                        state, window_key, &tab.path, false, false, false, tx,
                    )
                    .is_ok()
                        && let Some(window) = state.windows.get_mut(window_key)
                        && let Some(pdf) = window.sub.pdf_tab_mut(slot, &resolved)
                    {
                        let mode = match pdf_pos.zoom {
                            PdfZoom::FitWidth => PdfZoomMode::FitWidth,
                            PdfZoom::FitPage => PdfZoomMode::FitPage,
                            PdfZoom::Scale(s) => PdfZoomMode::custom(s),
                        };
                        pdf.set_zoom(mode, Some(tx));
                        let _ = pdf.jump_to_page_tx(pdf_pos.page.max(1) as usize, tx);
                    }
                }
                ViewPosition::Resource(res_pos) => {
                    if open_workspace_path_inner(
                        state, window_key, &tab.path, false, false, false, tx,
                    )
                    .is_ok()
                        && let Some(ms) = res_pos.position_ms()
                        && let Some(window) = state.windows.get_mut(window_key)
                        && let Some(res) = window.sub.resource_tabs.get_mut(&resolved)
                    {
                        res.seek_to_secs(ms as f64 / 1000.0, true);
                    }
                }
            }
        }

        // Activate `desired_active` only if it is already attached in `slot`;
        // pending async large tabs will activate themselves upon completion.
        if let Some(active_path) = desired_active
            && let Ok(active_rel) = state.workspace.resolve(&active_path)
        {
            let target_tab = state.windows.get(window_key).and_then(|w| {
                let dock_pane = w.sub.dock.panes.get(&slot)?;
                dock_pane.ordered_tabs().into_iter().find_map(|(_, tab)| {
                    let matches = match tab {
                        PaneTab::Document(id) => {
                            state.workspace.document_path(*id) == Some(&active_rel)
                        }
                        PaneTab::Pdf(p) | PaneTab::Resource(p) => p == &active_rel,
                        _ => false,
                    };
                    matches.then(|| tab.clone())
                })
            });
            if let Some(tab) = target_tab {
                if let Some(window) = state.windows.get_mut(window_key)
                    && let Some(dock_pane) = window.sub.dock.panes.get_mut(&slot)
                    && let Some(handle) = dock_pane.handle_of(&tab)
                {
                    dock_pane.strip.activate(handle);
                }
                if let PaneTab::Document(id) = tab
                    && is_active_pane
                {
                    let _ = state.route(window_key, |w| w.activate(id));
                }
            }
        }
    }

    if let Some(&slot) = pane_slots
        .get(session.active_pane)
        .or_else(|| pane_slots.first())
    {
        let active_doc_in_slot = state.windows.get(window_key).and_then(|w| {
            match w.sub.dock.panes.get(&slot)?.active_tab() {
                Some(PaneTab::Document(id)) => Some(*id),
                _ => None,
            }
        });
        if let Some(window) = state.windows.get_mut(window_key) {
            window.sub.dock.active_pane = slot;
            if let Some(dock_pane) = window.sub.dock.panes.get(&slot) {
                window.editor_scroll_y.set(dock_pane.scroll_y.get());
            }
            if let Some(doc_id) = active_doc_in_slot {
                let _ = window.pane.activate(doc_id);
            }
            sync_active_surface_from_dock(window);
            window
                .settings_panel
                .persist_layout(window.sub.sidebar_width, window.sub.sidebar_collapsed);
            window.sub.sync_visibility(&mut state.workspace);
        }
    }

    if !queued_gens.is_empty()
        && let Some(window) = state.windows.get_mut(window_key)
    {
        let baseline_nav_gen = window.sub.restore_nav_gen;
        for gen_id in queued_gens {
            if let Some(pending) = window.sub.pending_tab_restores.get_mut(&gen_id) {
                pending.user_nav_gen = baseline_nav_gen;
            }
        }
    }
}

pub(super) fn report_restore_open_error(
    state: &mut WorkbenchState,
    window_key: &str,
    path: &WorkspacePath,
    error: &str,
    now: f64,
    tx: &mut Tx,
) {
    let msg = crate::i18n::text(
        "documents.cannot_open",
        &[
            ("path".to_owned(), path.as_str().to_owned()),
            ("error".to_owned(), error.to_owned()),
        ],
        &format!("Cannot open {}: {error}", path.as_str()),
    );
    if let Some(window) = state.windows.get_mut(window_key) {
        window.sub.toasts.push_error(msg, now, Some(tx));
    }
}

/// Reconciles every open Markdown/text document, PDF tab, and resource tab against disk
/// after filesystem watcher events or Git operations (checkout / pull / discard).
pub(crate) fn reconcile_open_documents(state: &mut WorkbenchState, window_key: &str, tx: &mut Tx) {
    let docs: Vec<(DocumentId, WorkspacePath)> = state
        .workspace
        .open_documents()
        .map(|(id, path)| (id, path.clone()))
        .collect();
    let now = tx.clock();

    for (doc_id, rel) in docs {
        let saving = state
            .windows
            .values()
            .any(|w| w.sub.save_flow.is_saving(doc_id));
        if saving {
            continue;
        }
        match state.workspace.reconcile_with_disk(doc_id) {
            Ok(DiskState::Unchanged) => {}
            Ok(DiskState::Reloaded(_)) => {
                if let Some(doc) = state.workspace.document(doc_id) {
                    state
                        .app
                        .islands
                        .highlight
                        .advance_owner_revision(doc_id, doc.revision());
                }
                let live_mermaid = state
                    .windows
                    .values()
                    .any(|w| w.sub.mermaid_zoom.has_document(doc_id))
                    .then(|| {
                        state.workspace.document(doc_id).map(|doc| {
                            crate::rich_islands::mermaid::collect_mermaid_block_offsets(
                                doc.syntax(),
                                doc.text(),
                            )
                        })
                    })
                    .flatten();
                for window in state.windows.values_mut() {
                    window.snapshot_cache.borrow_mut().clear();
                    window.sub.autosave.clear_conflict(doc_id);
                    window.sub.hidden_conflict_docs.remove(&doc_id);
                    if let Some(live) = live_mermaid.as_ref() {
                        window.sub.mermaid_zoom.prune_document_offsets(doc_id, live);
                    }
                    window
                        .sub
                        .problems
                        .notify_document_changed(Some(doc_id), &state.workspace);
                    window.sub.files_panel.sync_open_documents(&state.workspace);
                }
                let msg = crate::i18n::text(
                    "disk.reloaded",
                    &[("name".to_owned(), rel.file_name().to_owned())],
                    &format!("{} reloaded from disk.", rel.file_name()),
                );
                if let Some(window) = state.windows.get_mut(window_key) {
                    window.sub.toasts.push_info(msg, now, Some(tx));
                }
            }
            Ok(DiskState::Diverged) => {
                let mut newly_marked = false;
                for window in state.windows.values_mut() {
                    if !window.sub.autosave.is_conflicted(doc_id) {
                        newly_marked = true;
                    }
                    window.sub.autosave.mark_conflict(doc_id);
                    if newly_marked {
                        window.sub.hidden_conflict_docs.remove(&doc_id);
                    }
                }
                if newly_marked && let Some(window) = state.windows.get_mut(window_key) {
                    let detail = crate::i18n::text(
                        "disk.conflict",
                        &[("name".to_owned(), rel.file_name().to_owned())],
                        &format!(
                            "{} changed on disk while you have unsaved edits.",
                            rel.file_name()
                        ),
                    );
                    let summary = crate::i18n::tr("save_state.conflict");
                    window
                        .sub
                        .notifications
                        .show_document(pica_workbench::NoticeDraft {
                            document: Some(doc_id),
                            kind: pica_workbench::NoticeKind::Conflict,
                            severity: pica_workbench::NoticeSeverity::Warning,
                            path: Some(rel.as_str().to_owned()),
                            summary: summary.clone(),
                            detail: detail.clone(),
                        });
                    window.sub.toasts.push_warning(detail, now, Some(tx));
                }
            }
            Err(_) => {}
        }
    }

    // Reconcile open PDF and Resource tabs if their underlying files changed on disk.
    for window in state.windows.values_mut() {
        for ((_, path), pdf) in &mut window.sub.pdf_tabs {
            let abs = state.workspace.absolute(path);
            let _ = pdf.reload_if_changed(&abs);
        }
        for res in window.sub.resource_tabs.values_mut() {
            res.refresh();
        }
    }
}

/// Replaces a conflicted document with the version on disk after first preserving the
/// user's unsaved edits as a crash-recovery backup draft.
pub(crate) fn load_disk_for_conflict(
    state: &mut WorkbenchState,
    window_key: &str,
    doc_id: DocumentId,
    tx: &mut Tx,
) {
    let backed_up = state
        .windows
        .get_mut(window_key)
        .is_some_and(|w| w.sub.recovery.save_backup_now(&state.workspace, doc_id));
    match state.workspace.reload_document_from_disk(doc_id) {
        Ok(_) => {
            if let Some(doc) = state.workspace.document(doc_id) {
                state
                    .app
                    .islands
                    .highlight
                    .advance_owner_revision(doc_id, doc.revision());
            }
            let live_mermaid = state
                .windows
                .values()
                .any(|w| w.sub.mermaid_zoom.has_document(doc_id))
                .then(|| {
                    state.workspace.document(doc_id).map(|doc| {
                        crate::rich_islands::mermaid::collect_mermaid_block_offsets(
                            doc.syntax(),
                            doc.text(),
                        )
                    })
                })
                .flatten();
            for window in state.windows.values_mut() {
                window.snapshot_cache.borrow_mut().clear();
                window.sub.autosave.clear_conflict(doc_id);
                window.sub.autosave.clear_failure(doc_id);
                window.sub.hidden_conflict_docs.remove(&doc_id);
                if let Some(live) = live_mermaid.as_ref() {
                    window.sub.mermaid_zoom.prune_document_offsets(doc_id, live);
                }
                window
                    .sub
                    .problems
                    .notify_document_changed(Some(doc_id), &state.workspace);
                window.sub.files_panel.sync_open_documents(&state.workspace);
            }
            let msg = if backed_up {
                crate::i18n::tr("disk.loaded_disk_preserved")
            } else {
                crate::i18n::tr("disk.loaded_disk")
            };
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.toasts.push_info(msg, tx.clock(), Some(tx));
            }
        }
        Err(err) => {
            let msg = crate::i18n::text(
                "shell.load_disk_failed",
                &[("error".to_owned(), err.to_string())],
                &format!("Cannot load the disk version: {err}"),
            );
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.toasts.push_error(msg, tx.clock(), Some(tx));
            }
        }
    }
}

/// Hides the top Disk Conflict banner for `doc_id` in `window_key` (the location bar
/// still keeps the Compare pill accessible).
pub(crate) fn hide_conflict_banner(
    state: &mut WorkbenchState,
    window_key: &str,
    doc_id: DocumentId,
) {
    if let Some(window) = state.windows.get_mut(window_key) {
        window.sub.hidden_conflict_docs.insert(doc_id);
    }
}

/// Opens the read-only paged diff modal comparing a startup crash-recovery draft against disk.
pub(crate) fn compare_recovery_draft(state: &mut WorkbenchState, window_key: &str, rel_path: &str) {
    let Some(draft) = state
        .windows
        .get(window_key)
        .and_then(|w| w.sub.recovery.draft_for(state.workspace.root(), rel_path))
    else {
        return;
    };
    let disk = state
        .workspace
        .file_lister()
        .comparison_bytes(&draft.path)
        .ok()
        .and_then(|(bytes, _)| String::from_utf8(bytes).ok())
        .unwrap_or_default();
    if let Some(window) = state.windows.get_mut(window_key) {
        window.sub.comparison.open(
            ComparisonKind::CrashRecovery {
                path: rel_path.to_owned(),
            },
            rel_path.to_owned(),
            &disk,
            &draft.content,
        );
    }
}

/// Restores a startup crash-recovery draft into an undoable dirty buffer without
/// writing to disk, marking it `restored_unedited` so autosave will not overwrite disk.
pub(crate) fn restore_recovery_draft(
    state: &mut WorkbenchState,
    window_key: &str,
    rel_path: &str,
    tx: &mut Tx,
) {
    let Some(draft) = state
        .windows
        .get(window_key)
        .and_then(|w| w.sub.recovery.draft_for(state.workspace.root(), rel_path))
    else {
        return;
    };
    let open_res = if draft.path.is_markdown() {
        open_workspace_path(state, window_key, draft.path.as_str(), false, tx)
    } else {
        open_source_text_path(state, window_key, &draft.path, false, tx)
    };
    if let Err(err) = open_res {
        let msg = crate::i18n::text(
            "recovery.cannot_restore",
            &[("error".to_owned(), err.to_string())],
            &format!("Cannot restore draft: {err}"),
        );
        if let Some(window) = state.windows.get_mut(window_key) {
            window.sub.toasts.push_error(msg, tx.clock(), Some(tx));
        }
        return;
    }

    let doc_id = state
        .workspace
        .open_documents()
        .find_map(|(id, p)| (p == &draft.path).then_some(id));
    let Some(doc_id) = doc_id else {
        return;
    };

    let applied = state.route(window_key, |w| {
        let pane_id = w.window.active_pane_id(doc_id);
        if let Some(doc) = w.workspace.document_mut(doc_id) {
            let end = doc.text().end();
            let rev = doc.revision();
            let edit = pica_buffer::Transaction::new(vec![pica_buffer::TextEdit::replace(
                pica_buffer::BufferOffset::ZERO..end,
                draft.content.clone(),
            )])
            .with_undo_policy(pica_buffer::UndoPolicy::Boundary);
            let ts = crate::state::monotonic_now_timestamp();
            let ok = doc.commit(pane_id, &edit, Some(rev), ts).is_ok();
            if ok {
                doc.break_undo_step();
            }
            ok
        } else {
            false
        }
    });
    if applied == Some(true) {
        let root = state.workspace.root().to_path_buf();
        for window in state.windows.values_mut() {
            window.snapshot_cache.borrow_mut().clear();
            window.sub.autosave.mark_restored_draft(doc_id);
            window
                .sub
                .recovery
                .dismiss_startup_draft(&root, draft.path.as_str());
            window
                .sub
                .problems
                .notify_document_changed(Some(doc_id), &state.workspace);
            window.sub.files_panel.sync_open_documents(&state.workspace);
        }
        if let Some(window) = state.windows.get_mut(window_key) {
            window
                .sub
                .toasts
                .push_info(crate::i18n::tr("shell.restore"), tx.clock(), Some(tx));
        }
    }
}

/// Opens the Discard Recovery Draft confirmation dialog for `draft`.
pub(crate) fn request_discard_recovery_draft(
    state: &mut WorkbenchState,
    window_key: &str,
    draft: RecoveryDraft,
) {
    if let Some(window) = state.windows.get_mut(window_key) {
        window.sub.discard_recovery_confirm = Some(draft);
    }
}

/// Permanently deletes the confirmed startup recovery draft.
pub(crate) fn confirm_discard_recovery_draft(
    state: &mut WorkbenchState,
    window_key: &str,
    tx: &mut Tx,
) {
    let draft = state
        .windows
        .get_mut(window_key)
        .and_then(|w| w.sub.discard_recovery_confirm.take());
    if let Some(draft) = draft {
        let root = state.workspace.root().to_path_buf();
        for window in state.windows.values_mut() {
            window.sub.recovery.discard(&root, &draft.path);
        }
        if let Some(window) = state.windows.get_mut(window_key) {
            window
                .sub
                .toasts
                .push_info(crate::i18n::tr("shell.discard"), tx.clock(), Some(tx));
        }
    }
}

/// Runs `autosave_before_prompt` for all candidate dirty documents affected by `action`.
/// If no dirty documents remain, executes `action` immediately and returns `true`;
/// otherwise opens the 3-button Save / Don't Save / Cancel modal and returns `false`.
pub(crate) fn request_dirty_guarded_action(
    state: &mut WorkbenchState,
    window_key: &str,
    action: PendingDirtyAction,
    tx: &mut Tx,
) -> bool {
    let candidates: Vec<DocumentId> = match &action {
        PendingDirtyAction::CloseDocument(id) => {
            let is_last = state
                .workspace
                .document(*id)
                .is_none_or(|doc| doc.pane_ids().count() <= 1);
            if is_last { vec![*id] } else { Vec::new() }
        }
        PendingDirtyAction::ClosePaneTab { slot, tab } => match tab {
            PaneTab::Document(id) => {
                if is_document_last_pane_if_slot_closed(state, window_key, *slot, *id) {
                    vec![*id]
                } else {
                    Vec::new()
                }
            }
            _ => Vec::new(),
        },
        PendingDirtyAction::CloseManyTabs { slot, tabs } => {
            let mut docs = Vec::new();
            for tab in tabs {
                if let PaneTab::Document(id) = tab
                    && is_document_last_pane_if_slot_closed(state, window_key, *slot, *id)
                    && !docs.contains(id)
                {
                    docs.push(*id);
                }
            }
            docs
        }
        PendingDirtyAction::ClosePane(slot) => state
            .windows
            .get(window_key)
            .and_then(|w| w.sub.dock.panes.get(slot))
            .map(|pane| {
                pane.all_tabs()
                    .into_iter()
                    .filter_map(|tab| match tab {
                        PaneTab::Document(id)
                            if is_document_last_pane_if_slot_closed(
                                state, window_key, *slot, id,
                            ) =>
                        {
                            Some(id)
                        }
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default(),
        PendingDirtyAction::CloseWindow => {
            if window_key == crate::state::MAIN_WINDOW_KEY {
                state.workspace.open_documents().map(|(id, _)| id).collect()
            } else {
                state
                    .windows
                    .get(window_key)
                    .map(|w| {
                        w.pane
                            .tabs()
                            .tabs()
                            .iter()
                            .copied()
                            .filter(|&id| {
                                state
                                    .workspace
                                    .document(id)
                                    .is_none_or(|doc| doc.pane_ids().count() <= 1)
                            })
                            .collect()
                    })
                    .unwrap_or_default()
            }
        }
        PendingDirtyAction::SwitchWorkspace { .. }
        | PendingDirtyAction::OpenSingleFile { .. }
        | PendingDirtyAction::StartQuickNote
        | PendingDirtyAction::ShowLauncher
        | PendingDirtyAction::QuitApp => {
            state.workspace.open_documents().map(|(id, _)| id).collect()
        }
    };

    let remaining = if let Some(window) = state.windows.get_mut(window_key) {
        let files = window.settings_panel.applied_settings().files;
        let composing = window.composition_doc();
        let rem = window.sub.autosave.autosave_before_prompt(
            &mut state.workspace,
            &files,
            &candidates,
            composing,
        );
        // Clean up recovery drafts for any docs that autosave_before_prompt just saved.
        for &id in &candidates {
            if !rem.contains(&id)
                && let Some(rel) = state.workspace.document_path(id).cloned()
            {
                window.sub.recovery.discard(state.workspace.root(), &rel);
            }
        }
        rem
    } else {
        Vec::new()
    };

    if remaining.is_empty() {
        execute_pending_dirty_action(state, window_key, action, false, tx);
        true
    } else {
        let first_dirty = remaining[0];
        let first_path = state.workspace.document_path(first_dirty).cloned();
        if let Some(window) = state.windows.get_mut(window_key) {
            if let Some(path) = first_path {
                window.status = Some(format!("save changes before closing: {}", path.as_str()));
            }
            window.sub.unsaved_prompt = Some(UnsavedPrompt {
                documents: remaining,
                action,
            });
        }
        false
    }
}

/// Applies the user's Save / Don't Save / Cancel decision from the Unsaved Changes modal.
pub(crate) fn resolve_unsaved_prompt(
    state: &mut WorkbenchState,
    window_key: &str,
    choice: UnsavedPromptChoice,
    tx: &mut Tx,
) {
    let Some(prompt) = state
        .windows
        .get_mut(window_key)
        .and_then(|w| w.sub.unsaved_prompt.take())
    else {
        return;
    };
    match choice {
        UnsavedPromptChoice::Cancel => {}
        UnsavedPromptChoice::Save => {
            for doc_id in &prompt.documents {
                match state.workspace.save_document(*doc_id) {
                    Ok(_) => {
                        let rel = state.workspace.document_path(*doc_id).cloned();
                        for w in state.windows.values_mut() {
                            w.sub.autosave.clear_conflict(*doc_id);
                            w.sub.autosave.clear_failure(*doc_id);
                            w.sub.hidden_conflict_docs.remove(doc_id);
                            if let Some(ref rel) = rel {
                                w.sub.recovery.discard(state.workspace.root(), rel);
                            }
                        }
                    }
                    Err(pica_workspace::WorkspaceError::DiskChanged { .. }) => {
                        for w in state.windows.values_mut() {
                            w.sub.autosave.mark_conflict(*doc_id);
                            w.sub.hidden_conflict_docs.remove(doc_id);
                        }
                        if let Some(w) = state.windows.get_mut(window_key) {
                            w.sub.toasts.push_warning(
                                crate::i18n::tr("save_state.conflict"),
                                tx.clock(),
                                Some(tx),
                            );
                        }
                        return;
                    }
                    Err(err) => {
                        if let Some(w) = state.windows.get_mut(window_key) {
                            w.sub
                                .toasts
                                .push_error(err.to_string(), tx.clock(), Some(tx));
                        }
                        return;
                    }
                }
            }
            execute_pending_dirty_action(state, window_key, prompt.action, false, tx);
        }
        UnsavedPromptChoice::DontSave => {
            let root = state.workspace.root().to_path_buf();
            for doc_id in &prompt.documents {
                if let Some(rel) = state.workspace.document_path(*doc_id).cloned() {
                    for w in state.windows.values_mut() {
                        w.sub.recovery.discard(&root, &rel);
                    }
                }
            }
            execute_pending_dirty_action(state, window_key, prompt.action, true, tx);
        }
    }
}

pub(super) fn execute_pending_dirty_action(
    state: &mut WorkbenchState,
    window_key: &str,
    action: PendingDirtyAction,
    force: bool,
    tx: &mut Tx,
) {
    match action {
        PendingDirtyAction::CloseDocument(id) => {
            let is_standalone = state
                .windows
                .get(window_key)
                .is_some_and(|w| !w.sub.session_mode.is_workspace());
            if is_standalone {
                cleanup_untouched_quick_note(state, window_key);
            }
            let slot = state
                .windows
                .get(window_key)
                .map(|w| w.sub.dock.active_pane)
                .unwrap_or(crate::dock::PaneSlotId(1));
            close_document_in_slot(state, window_key, slot, id, force);
            return_to_launcher_if_standalone_empty(state, window_key, tx);
        }
        PendingDirtyAction::ClosePaneTab { slot, tab } => {
            let is_standalone = state
                .windows
                .get(window_key)
                .is_some_and(|w| !w.sub.session_mode.is_workspace());
            if is_standalone {
                cleanup_untouched_quick_note(state, window_key);
            }
            close_tab_in_slot_unchecked(state, window_key, slot, &tab, force);
            return_to_launcher_if_standalone_empty(state, window_key, tx);
        }
        PendingDirtyAction::CloseManyTabs { slot, tabs } => {
            let is_standalone = state
                .windows
                .get(window_key)
                .is_some_and(|w| !w.sub.session_mode.is_workspace());
            if is_standalone {
                cleanup_untouched_quick_note(state, window_key);
            }
            for tab in tabs {
                close_tab_in_slot_unchecked(state, window_key, slot, &tab, force);
            }
            return_to_launcher_if_standalone_empty(state, window_key, tx);
        }
        PendingDirtyAction::ClosePane(slot) => {
            close_split_pane_unchecked(state, window_key, slot, force);
        }
        PendingDirtyAction::CloseWindow => {
            cleanup_untouched_quick_note(state, window_key);
            flush_session_now(state, window_key);
            if force {
                let ids: Vec<DocumentId> = if window_key == crate::state::MAIN_WINDOW_KEY {
                    state.workspace.open_documents().map(|(id, _)| id).collect()
                } else {
                    state
                        .windows
                        .get(window_key)
                        .map(|w| w.pane.tabs().tabs().to_vec())
                        .unwrap_or_default()
                };
                for id in ids {
                    let _ = state.route(window_key, |w| w.force_close(id));
                }
            }
            if window_key == crate::state::MAIN_WINDOW_KEY {
                tx.quit();
            } else {
                tx.close_window();
            }
        }
        PendingDirtyAction::SwitchWorkspace { folder, open_file } => {
            cleanup_untouched_quick_note(state, window_key);
            flush_session_async(state, window_key);
            let switch_res = if force {
                state.force_switch_workspace(&folder)
            } else {
                state.switch_workspace(&folder)
            };
            match switch_res {
                Ok(()) => {
                    if let Some(rel) = open_file {
                        let _ = open_workspace_path_interactive(state, window_key, &rel, false, tx);
                    } else if let Some(pending) = state
                        .windows
                        .get_mut(window_key)
                        .and_then(|w| w.sub.pending_startup_session.take())
                    {
                        if !state.isolated && !rune::is_headless() {
                            start_async_session_restore(state, window_key, pending, tx);
                        } else {
                            restore_session_state(state, window_key, &pending, tx);
                        }
                    }
                    schedule_empty_stage_recent_notes(state, window_key);
                    sync_window_title(state, window_key, tx);
                    crate::window::sync_launcher_window_size(state, window_key, tx);
                }
                Err(err) => {
                    let msg = crate::i18n::text(
                        "documents.cannot_open_folder",
                        &[("error".to_owned(), err.to_string())],
                        &format!("Cannot open the folder: {err}"),
                    );
                    if let Some(w) = state.windows.get_mut(window_key) {
                        w.sub.toasts.push_error(msg, tx.clock(), Some(tx));
                    }
                }
            }
        }
        PendingDirtyAction::OpenSingleFile { file } => {
            cleanup_untouched_quick_note(state, window_key);
            flush_session_async(state, window_key);
            let canonical = std::fs::canonicalize(&file).unwrap_or(file);
            let Some(parent) = canonical.parent().map(Path::to_path_buf) else {
                return;
            };
            let Some(file_name) = canonical
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::to_owned)
            else {
                return;
            };
            let mode = WindowSessionMode::SingleFile {
                file_rel: file_name.clone(),
            };
            match state.force_switch_workspace_with_mode(&parent, mode, false, Some(canonical)) {
                Ok(()) => {
                    let _ =
                        open_workspace_path_interactive(state, window_key, &file_name, false, tx);
                    sync_window_title(state, window_key, tx);
                    crate::window::sync_launcher_window_size(state, window_key, tx);
                }
                Err(err) => {
                    if let Some(w) = state.windows.get_mut(window_key) {
                        w.sub
                            .toasts
                            .push_error(err.to_string(), tx.clock(), Some(tx));
                    }
                }
            }
        }
        PendingDirtyAction::StartQuickNote => {
            cleanup_untouched_quick_note(state, window_key);
            flush_session_async(state, window_key);
            let inbox_dir = resolve_active_inbox_dir(state, window_key);
            if let Err(err) = std::fs::create_dir_all(&inbox_dir) {
                if let Some(w) = state.windows.get_mut(window_key) {
                    w.sub
                        .toasts
                        .push_error(err.to_string(), tx.clock(), Some(tx));
                }
                return;
            }
            let note_rel = pica_workspace::next_quick_note_filename(&inbox_dir);
            let note_abs = inbox_dir.join(&note_rel);
            if let Err(err) = std::fs::write(&note_abs, "") {
                if let Some(w) = state.windows.get_mut(window_key) {
                    w.sub
                        .toasts
                        .push_error(err.to_string(), tx.clock(), Some(tx));
                }
                return;
            }
            let mode = WindowSessionMode::QuickNote {
                note_rel: note_rel.clone(),
                touched: false,
            };
            match state.force_switch_workspace_with_mode(&inbox_dir, mode, false, None) {
                Ok(()) => {
                    if open_workspace_path(state, window_key, &note_rel, false, tx).is_ok() {
                        state.route(window_key, |w| {
                            w.set_projection(pica_editor::ProjectionPolicy::LiveWysiwyg);
                        });
                        tx.focus(crate::view::EDITOR_KEY, false);
                    }
                    sync_window_title(state, window_key, tx);
                    crate::window::sync_launcher_window_size(state, window_key, tx);
                }
                Err(err) => {
                    let _ = std::fs::remove_file(&note_abs);
                    if let Some(w) = state.windows.get_mut(window_key) {
                        w.sub
                            .toasts
                            .push_error(err.to_string(), tx.clock(), Some(tx));
                    }
                }
            }
        }
        PendingDirtyAction::ShowLauncher => {
            cleanup_untouched_quick_note(state, window_key);
            flush_session_async(state, window_key);
            if let Err(err) = state.return_to_launcher()
                && let Some(w) = state.windows.get_mut(window_key)
            {
                w.sub
                    .toasts
                    .push_error(err.to_string(), tx.clock(), Some(tx));
            } else {
                sync_window_title(state, window_key, tx);
                crate::window::sync_launcher_window_size(state, window_key, tx);
            }
        }
        PendingDirtyAction::QuitApp => {
            cleanup_untouched_quick_note(state, crate::state::MAIN_WINDOW_KEY);
            flush_session_now(state, crate::state::MAIN_WINDOW_KEY);
            tx.quit();
        }
    }
}

pub(super) fn close_document_cleanly(
    state: &mut WorkbenchState,
    window_key: &str,
    id: DocumentId,
    force: bool,
) {
    let closed_info = state.route(window_key, |w| {
        let path = w.document_path(id).map(|p| p.as_str().to_owned());
        let proj = w
            .projection()
            .unwrap_or(pica_editor::ProjectionPolicy::RawSource);
        let ok = if force {
            w.force_close(id);
            true
        } else {
            w.close(id).is_ok()
        };
        ok.then_some((path, proj))
    });
    if let Some(Some((Some(path), projection))) = closed_info {
        if state.workspace.document(id).is_none() {
            state.app.islands.remove_document(&path);
            state.app.islands.highlight.cancel_owner(id);
            state
                .app
                .inline_review
                .clear_document(&mut state.workspace, id);
            if state.workspace.open_documents().next().is_none() {
                state.app.islands.release_idle_caches();
            }
        }
        if let Some(w) = state.windows.get_mut(window_key) {
            w.sub.mermaid_zoom.remove_document(id);
            w.sub.autosave.clear_conflict(id);
            w.sub.hidden_conflict_docs.remove(&id);
            for pane in w.sub.dock.panes.values_mut() {
                pane.close_tab(&PaneTab::Document(id));
            }
            w.sub.dock.closed.push(crate::dock::ClosedTab {
                pane: w.sub.dock.active_pane,
                target: ClosedTabTarget::Path(path),
                projection,
            });
            sync_active_surface_from_dock(w);
            w.sub.files_panel.sync_open_documents(&state.workspace);
        }
        mark_session_dirty(state, window_key);
    }
}

#[cfg(test)]
#[path = "session_recovery_tests.rs"]
mod tests;
