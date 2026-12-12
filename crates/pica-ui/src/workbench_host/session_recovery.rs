//! Markdown link following, session persistence, disk conflict resolution, and crash recovery.

#[allow(unused_imports)]
use super::{commands_nav::*, ipc_save::*, mode_dock::*, poll::*, subsystems_dispatch::*, *};

pub(super) const fn projection_from_view_mode(
    mode: MarkdownViewMode,
) -> pica_editor::ProjectionPolicy {
    match mode {
        MarkdownViewMode::Live => pica_editor::ProjectionPolicy::LiveWysiwyg,
        MarkdownViewMode::Source => pica_editor::ProjectionPolicy::RawSource,
        MarkdownViewMode::Reading => pica_editor::ProjectionPolicy::Reading,
    }
}

const fn view_mode_from_projection(policy: pica_editor::ProjectionPolicy) -> MarkdownViewMode {
    match policy {
        pica_editor::ProjectionPolicy::LiveWysiwyg => MarkdownViewMode::Live,
        pica_editor::ProjectionPolicy::RawSource => MarkdownViewMode::Source,
        pica_editor::ProjectionPolicy::Reading => MarkdownViewMode::Reading,
    }
}

fn default_markdown_projection(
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

pub(super) fn jump_active_document_to_heading(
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
fn set_slot_scroll_cells(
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
        | PaneTab::Review
        | PaneTab::Artifacts
        | PaneTab::Folders => {
            if matches!(tab, PaneTab::SyntaxStudio) {
                super::dispatch_studio_action(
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
                    w.sub.dock.close_singleton(tab);
                    if w.sub.dock.active_tab().is_none() {
                        w.sub.active_surface = ActiveSurface::Document;
                    } else {
                        sync_active_surface_from_dock(w);
                    }
                });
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
fn finalize_attached_markdown_doc(
    state: &mut WorkbenchState,
    window_key: &str,
    id: DocumentId,
    resolved: &WorkspacePath,
    abs: PathBuf,
    focused: bool,
    record_history: bool,
    mark_dirty: bool,
    tx: &mut Tx,
) {
    state.with_window_ctx(window_key, |ctx| {
        if focused {
            sync_active_surface_from_dock(ctx.window);
            if record_history && !ctx.window.sub.navigating_history {
                ctx.window
                    .sub
                    .dock
                    .history
                    .visit(crate::dock::NavPlace::Document {
                        path: resolved.as_str().to_owned(),
                        offset: 0,
                    });
            }
            ctx.window
                .sub
                .files_panel
                .follow_active(Some(resolved), ctx.workspace);
            ctx.window
                .sub
                .problems
                .set_active_document(Some(id), ctx.workspace);
        }
        ctx.window
            .sub
            .session_persistence
            .record_recent(abs, RecentKind::File);
        ctx.window.settings_panel.persist_layout(
            ctx.window.sub.sidebar_width,
            ctx.window.sub.sidebar_collapsed,
        );
        ctx.window.sub.sync_visibility(ctx.workspace);
    });
    if mark_dirty {
        mark_session_dirty(state, window_key);
    }
    if focused {
        tx.focus(crate::view::EDITOR_KEY, false);
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn finish_attaching_markdown_doc(
    state: &mut WorkbenchState,
    window_key: &str,
    id: DocumentId,
    resolved: &WorkspacePath,
    preview: bool,
    already_in_window: bool,
    reuse_existing_pane: bool,
    restore_scroll: bool,
    tx: &mut Tx,
) -> Result<(), WorkbenchError> {
    let abs = state.workspace.absolute(resolved);
    let default_policy = default_markdown_projection(state, window_key, None);
    let (target_slot, outgoing_doc) = state
        .with_window_mut(window_key, |window| {
            let tab = PaneTab::Document(id);
            let slot = if reuse_existing_pane
                && let Some(existing_slot) = window.sub.dock.pane_containing(&tab)
            {
                window.sub.dock.active_pane = existing_slot;
                existing_slot
            } else {
                window.sub.dock.active_pane
            };
            let outgoing = match window
                .sub
                .dock
                .panes
                .get(&slot)
                .and_then(|p| p.active_tab())
            {
                Some(PaneTab::Document(out_id)) => Some(*out_id),
                _ => None,
            };
            (slot, outgoing)
        })
        .unwrap_or((crate::dock::PaneSlotId(1), None));
    if let Some(out_id) = outgoing_doc
        && out_id != id
    {
        capture_outgoing_doc_scroll(state, window_key, target_slot, out_id, tx);
    }
    let _ = attach_document_in_slot(
        state,
        window_key,
        target_slot,
        id,
        (!already_in_window).then_some(default_policy),
    )?;
    state.with_window_mut(window_key, |window| {
        window.settings_panel.set_open(false);
        window.sub.active_surface = ActiveSurface::Document;
        let evicted = window
            .sub
            .dock
            .panes
            .get_mut(&target_slot)
            .and_then(|pane| pane.open_tab(PaneTab::Document(id), preview, None));
        cleanup_evicted_tab(window, target_slot, evicted);
    });
    // Explicitly switch `window.pane` even when already attached in `target_slot`.
    let _ = state.route(window_key, |w| w.activate(id));
    finalize_attached_markdown_doc(state, window_key, id, resolved, abs, true, true, true, tx);
    if outgoing_doc != Some(id) {
        if restore_scroll {
            restore_incoming_doc_scroll(state, window_key, target_slot, id, tx);
        } else if let Some(window) = state.windows.get(window_key) {
            set_slot_scroll_cells(window, target_slot, 0.0);
        }
    }
    Ok(())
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
    let default_policy = default_markdown_projection(state, window_key, position.markdown_view);

    let (slot, prev_active_doc, prev_active_slot, slot_was_empty) = state
        .with_window(window_key, |window| {
            let slot = if window.sub.dock.panes.contains_key(&target_slot) {
                target_slot
            } else {
                window.sub.dock.active_pane
            };
            let was_empty = window
                .sub
                .dock
                .panes
                .get(&slot)
                .is_some_and(|p| p.active_tab().is_none());
            (
                slot,
                window.pane.tabs().active(),
                window.sub.dock.active_pane,
                was_empty,
            )
        })
        .ok_or_else(|| WorkbenchError::Host("unknown window".to_owned()))?;
    let activate_in_slot = make_active || slot_was_empty;
    let should_focus = focus_slot && activate_in_slot;

    let _ = attach_document_in_slot(state, window_key, slot, id, Some(default_policy))?;

    let before_tab = pane_tab_order
        .iter()
        .position(|p| p == resolved)
        .and_then(|my_idx| {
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

    state.with_window_mut(window_key, |window| {
        if let Some(dock_pane) = window.sub.dock.panes.get_mut(&slot) {
            dock_pane.insert_restored_tab(
                PaneTab::Document(id),
                before_tab.as_ref(),
                activate_in_slot,
            );
        }
    });

    if should_focus {
        state.with_window_mut(window_key, |window| {
            window.sub.dock.active_pane = slot;
            window.settings_panel.set_open(false);
            window.sub.active_surface = ActiveSurface::Document;
        });
        let _ = state.route(window_key, |w| w.activate(id));
    } else {
        state.with_window_mut(window_key, |window| {
            window.sub.dock.active_pane = prev_active_slot;
            if let Some(prev_doc) = prev_active_doc
                && prev_doc != id
            {
                let _ = window.pane.activate(prev_doc);
            }
        });
    }

    let _ = apply_restored_text_position(state, window_key, slot, id, position);
    finalize_attached_markdown_doc(
        state,
        window_key,
        id,
        resolved,
        abs,
        should_focus,
        false,
        false,
        tx,
    );
    let restored_y = if position.scroll_y.is_finite() && position.scroll_y > 0.0 {
        position.scroll_y
    } else {
        0.0
    };
    if should_focus {
        if let Some(window) = state.windows.get(window_key) {
            let scroll_key = if window.sub.dock.active_pane == slot {
                "document-scroll".to_owned()
            } else {
                format!("pane-{}-document-scroll", slot.0)
            };
            tx.scroll_to_instant(scroll_key, 0.0, restored_y);
            set_slot_scroll_cells(window, slot, restored_y);
        }
    } else if restored_y > 0.0 {
        state.with_window_mut(window_key, |window| {
            window.sub.saved_doc_scroll_anchors.insert(
                (slot, id),
                SavedDocScroll {
                    virtual_anchor: None,
                    fallback_y: restored_y,
                },
            );
        });
    }
    Ok(())
}

fn capture_doc_cursor_and_mode(
    workspace: &LiveWorkspace,
    doc_id: DocumentId,
    pane_id: Option<pica_editor::PaneId>,
) -> (usize, usize, MarkdownViewMode) {
    workspace
        .document(doc_id)
        .and_then(|doc| {
            let p = doc.pane(pane_id?)?;
            let sel = p.selections().primary();
            Some((
                sel.anchor.get(),
                sel.head.get(),
                view_mode_from_projection(p.projection()),
            ))
        })
        .unwrap_or((0, 0, MarkdownViewMode::Source))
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
                    let (anchor, head, view_mode) = capture_doc_cursor_and_mode(
                        &state.workspace,
                        *id,
                        window.pane_id_for_slot(Some(*slot), *id),
                    );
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
                PaneTab::Folders
                | PaneTab::Problems
                | PaneTab::Review
                | PaneTab::Artifacts
                | PaneTab::Settings
                | PaneTab::SyntaxStudio => None,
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
                let (anchor, head, view_mode) =
                    capture_doc_cursor_and_mode(&state.workspace, id, window.pane.pane(id));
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
    state.with_window_mut(window_key, |w| {
        w.sub.session_persistence.mark_dirty(Instant::now());
    });
}

/// Immediately flushes the current workspace session to disk synchronously (shutdown/tests).
pub(crate) fn flush_session_now(state: &mut WorkbenchState, window_key: &str) {
    if !state.has_workspace {
        return;
    }
    let session = capture_session_state(state, window_key);
    state.with_window_mut(window_key, |w| {
        let _ = w.sub.session_persistence.save_session_now(&session);
    });
}

/// Dispatches a debounced workspace session write onto the serial background I/O worker.
pub(crate) fn flush_session_async(state: &mut WorkbenchState, window_key: &str) {
    if !state.has_workspace {
        return;
    }
    let session = capture_session_state(state, window_key);
    state.with_window_mut(window_key, |w| {
        w.sub.session_persistence.save_session_async(session);
    });
}

/// Schedules a debounced window-size save after layout resize, keeping Notebook
/// (Quick Note / Single-File) window sizes strictly isolated from full Workbench's
/// saved `AppState.window` frame and ignoring maximized/Launcher layouts.
pub(crate) fn schedule_window_frame_save(
    window: &mut crate::state::WindowState,
    width: f32,
    height: f32,
    maximized: bool,
) {
    if maximized || !width.is_finite() || !height.is_finite() || width < 320.0 || height < 240.0 {
        return;
    }
    let rounded = [width.round(), height.round()];
    if window.last_window_size == Some(rounded) {
        return;
    }
    match window.window_size_profile {
        crate::window::WindowSizeProfile::Launcher => {}
        crate::window::WindowSizeProfile::Notebook => {
            if rounded[0] < crate::window::NOTEBOOK_MIN_SIZE.0
                || rounded[1] < crate::window::NOTEBOOK_MIN_SIZE.1
            {
                return;
            }
            window.last_window_size = Some(rounded);
            window.sub.pending_notebook_size_save = Some((
                Instant::now() + Duration::from_millis(400),
                (rounded[0], rounded[1]),
            ));
        }
        crate::window::WindowSizeProfile::Workbench => {
            if !window.sub.session_mode.is_workspace()
                || window.settings_panel.is_open()
                || window.syntax_studio.is_open()
            {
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
            window.sub.pending_frame_save =
                Some((Instant::now() + Duration::from_millis(400), frame));
        }
    }
}

/// Snaps a persisted source byte offset onto a valid UTF-8, CRLF (`\r\n`), and
/// UAX #29 extended grapheme cluster boundary in `text`.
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
    let Some(pane_id) = state
        .with_window(window_key, |w| {
            w.sub
                .dock
                .panes
                .get(&target_slot)?
                .editor_panes
                .get(&doc_id)
                .copied()
        })
        .flatten()
    else {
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
        pane.set_projection(projection_from_view_mode(mode));
    }
    pane.set_selections(pica_buffer::SelectionSet::single(
        pica_buffer::Selection::new(anchor, head),
    ));
    state.with_window_mut(window_key, |window| {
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
    });
    true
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
    state.with_window_ctx(window_key, |ctx| {
        ctx.window.sub.session_persistence.show_gitignored = session.show_gitignored;
        ctx.window
            .sub
            .files_panel
            .restore_gitignore_visibility(session.show_gitignored, ctx.workspace);
        ctx.window
            .sub
            .folder_browser
            .set_show_gitignored(ctx.workspace, session.show_gitignored);
    });

    let capped = capped_session_tabs(session);
    let mut pane_slots = Vec::new();
    let mut queued_gens = Vec::new();
    let now = tx.clock();

    for (pane_idx, tabs) in capped.iter().enumerate() {
        if tabs.is_empty() {
            continue;
        }
        if pane_idx > 0 {
            state.with_window_mut(window_key, |window| {
                let active = window.sub.dock.active_pane;
                if let Some(new_slot) = window
                    .sub
                    .dock
                    .split_pane(active, rune_kit::DockEdge::Right)
                {
                    window.sub.dock.active_pane = new_slot;
                }
            });
        }
        let Some(slot) = state.with_window(window_key, |w| w.sub.dock.active_pane) else {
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
                                state.with_window_mut(window_key, |window| {
                                    let title = crate::i18n::tr_fmt!("documents.opening_tab", name => resolved.file_name());
                                    let tok = window.sub.tasks.begin(
                                        TaskKind::Open,
                                        TaskScope::Workspace,
                                        title,
                                    );
                                    let (gen_id, cancel) = window.sub.staged_open.start_queued(
                                        staged,
                                        false,
                                        Some(tok.id),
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
                                });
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
                                    Err(err) => report_restore_open_error(
                                        state,
                                        window_key,
                                        &resolved,
                                        &err.to_string(),
                                        now,
                                        tx,
                                    ),
                                }
                            }
                        }
                        Err(err) => report_restore_open_error(
                            state,
                            window_key,
                            &resolved,
                            &err.to_string(),
                            now,
                            tx,
                        ),
                    }
                }
                ViewPosition::Text(_) => {
                    let _ = open_workspace_path_inner(
                        state, window_key, &tab.path, false, false, false, true, tx,
                    );
                }
                ViewPosition::Pdf(pdf_pos) => {
                    if open_workspace_path_inner(
                        state, window_key, &tab.path, false, false, false, true, tx,
                    )
                    .is_ok()
                    {
                        state.with_window_mut(window_key, |window| {
                            if let Some(pdf) = window.sub.pdf_tab_mut(slot, &resolved) {
                                let mode = match pdf_pos.zoom {
                                    PdfZoom::FitWidth => PdfZoomMode::FitWidth,
                                    PdfZoom::FitPage => PdfZoomMode::FitPage,
                                    PdfZoom::Scale(s) => PdfZoomMode::custom(s),
                                };
                                pdf.set_zoom(mode, Some(tx));
                                let _ = pdf.jump_to_page_tx(pdf_pos.page.max(1) as usize, tx);
                            }
                        });
                    }
                }
                ViewPosition::Resource(res_pos) => {
                    if open_workspace_path_inner(
                        state, window_key, &tab.path, false, false, false, true, tx,
                    )
                    .is_ok()
                        && let Some(ms) = res_pos.position_ms()
                    {
                        state.with_window_mut(window_key, |window| {
                            if let Some(res) = window.sub.resource_tabs.get_mut(&resolved) {
                                res.seek_to_secs(ms as f64 / 1000.0, true);
                            }
                        });
                    }
                }
            }
        }

        // Activate `desired_active` only if it is already attached in `slot`.
        if let Some(active_path) = desired_active
            && let Ok(active_rel) = state.workspace.resolve(&active_path)
        {
            let target_tab = state
                .with_window(window_key, |w| {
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
                })
                .flatten();
            if let Some(tab) = target_tab {
                state.with_window_mut(window_key, |window| {
                    if let Some(dock_pane) = window.sub.dock.panes.get_mut(&slot)
                        && let Some(handle) = dock_pane.handle_of(&tab)
                    {
                        dock_pane.strip.activate(handle);
                    }
                });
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
        state.with_window_ctx(window_key, |ctx| {
            let active_doc_in_slot = match ctx
                .window
                .sub
                .dock
                .panes
                .get(&slot)
                .and_then(|p| p.active_tab())
            {
                Some(PaneTab::Document(id)) => Some(*id),
                _ => None,
            };
            ctx.window.sub.dock.active_pane = slot;
            if let Some(dock_pane) = ctx.window.sub.dock.panes.get(&slot) {
                ctx.window.editor_scroll_y.set(dock_pane.scroll_y.get());
            }
            if let Some(doc_id) = active_doc_in_slot {
                let _ = ctx.window.pane.activate(doc_id);
            }
            sync_active_surface_from_dock(ctx.window);
            ctx.window.settings_panel.persist_layout(
                ctx.window.sub.sidebar_width,
                ctx.window.sub.sidebar_collapsed,
            );
            ctx.window.sub.sync_visibility(ctx.workspace);
        });
    }

    if !queued_gens.is_empty() {
        state.with_window_mut(window_key, |window| {
            let baseline_nav_gen = window.sub.restore_nav_gen;
            for gen_id in queued_gens {
                if let Some(pending) = window.sub.pending_tab_restores.get_mut(&gen_id) {
                    pending.user_nav_gen = baseline_nav_gen;
                }
            }
        });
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
    let msg = crate::i18n::tr_fmt!("documents.cannot_open", path => path.as_str(), error => error);
    state.with_window_mut(window_key, |w| w.sub.toasts.push_error(msg, now, Some(tx)));
}

fn notify_windows_doc_reloaded(
    state: &mut WorkbenchState,
    doc_id: DocumentId,
    clear_failure: bool,
) {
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
    let reloaded_rel = state.workspace.document_path(doc_id).cloned();
    for window in state.windows.values_mut() {
        window.snapshot_cache.borrow_mut().clear();
        window.sub.autosave.clear_conflict(doc_id);
        if clear_failure {
            window.sub.autosave.clear_failure(doc_id);
        }
        window.sub.hidden_conflict_docs.remove(&doc_id);
        if let Some(live) = live_mermaid.as_ref() {
            window.sub.mermaid_zoom.prune_document_offsets(doc_id, live);
        }
        if state.has_workspace
            && window.sub.session_mode.is_workspace()
            && let Some(rel) = reloaded_rel.as_ref()
            && let Some(doc) = state.workspace.document(doc_id)
        {
            window
                .sub
                .sidecar
                .on_external_md_reloaded(crate::sidecar_host::SidecarDocRef {
                    doc_id,
                    doc_rel: rel.as_str(),
                    doc,
                });
        }
        window
            .sub
            .problems
            .notify_document_changed(Some(doc_id), &state.workspace);
        window.sub.files_panel.sync_open_documents(&state.workspace);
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
        if state
            .windows
            .values()
            .any(|w| w.sub.save_flow.is_saving(doc_id))
        {
            continue;
        }
        match state.workspace.reconcile_with_disk(doc_id) {
            Ok(DiskState::Unchanged) | Err(_) => {}
            Ok(DiskState::Reloaded(_)) => {
                notify_windows_doc_reloaded(state, doc_id, false);
                let msg = crate::i18n::tr_fmt!("disk.reloaded", name => rel.file_name());
                state.with_window_mut(window_key, |w| w.sub.toasts.push_info(msg, now, Some(tx)));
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
                if newly_marked {
                    let detail = crate::i18n::tr_fmt!("disk.conflict", name => rel.file_name());
                    let summary = crate::i18n::tr("save_state.conflict");
                    state.with_window_mut(window_key, |window| {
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
                    });
                }
            }
        }
    }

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
        .with_window_ctx(window_key, |ctx| {
            ctx.window
                .sub
                .recovery
                .save_backup_now(ctx.workspace, doc_id)
        })
        .unwrap_or(false);
    match state.workspace.reload_document_from_disk(doc_id) {
        Ok(_) => {
            notify_windows_doc_reloaded(state, doc_id, true);
            let msg = if backed_up {
                crate::i18n::tr("disk.loaded_disk_preserved")
            } else {
                crate::i18n::tr("disk.loaded_disk")
            };
            state.toast_info(window_key, msg, tx);
        }
        Err(err) => {
            let msg = crate::i18n::tr_fmt!("shell.load_disk_failed", error => err);
            state.toast_error(window_key, msg, tx);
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
    state.with_window_mut(window_key, |w| {
        w.sub.hidden_conflict_docs.insert(doc_id);
    });
}

/// Opens the read-only paged diff modal comparing a startup crash-recovery draft against disk.
pub(crate) fn compare_recovery_draft(state: &mut WorkbenchState, window_key: &str, rel_path: &str) {
    let Some(draft) = state
        .with_window(window_key, |w| {
            w.sub.recovery.draft_for(state.workspace.root(), rel_path)
        })
        .flatten()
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
    state.with_window_mut(window_key, |window| {
        window.sub.comparison.open(
            ComparisonKind::CrashRecovery {
                path: rel_path.to_owned(),
            },
            rel_path.to_owned(),
            &disk,
            &draft.content,
        );
    });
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
        .with_window(window_key, |w| {
            w.sub.recovery.draft_for(state.workspace.root(), rel_path)
        })
        .flatten()
    else {
        return;
    };
    let open_res = if draft.path.is_markdown() {
        open_workspace_path(state, window_key, draft.path.as_str(), false, tx)
    } else {
        open_source_text_path(state, window_key, &draft.path, false, tx)
    };
    if let Err(err) = open_res {
        let msg = crate::i18n::tr_fmt!("recovery.cannot_restore", error => err);
        state.toast_error(window_key, msg, tx);
        return;
    }

    let Some(doc_id) = state
        .workspace
        .open_documents()
        .find_map(|(id, p)| (p == &draft.path).then_some(id))
    else {
        return;
    };

    let applied = state.route(window_key, |w| {
        let pane_id = w.window.active_pane_id(doc_id);
        let Some(doc) = w.workspace.document_mut(doc_id) else {
            return false;
        };
        let end = doc.text().end();
        let rev = doc.revision();
        let edit = pica_buffer::Transaction::new(vec![pica_buffer::TextEdit::replace(
            pica_buffer::BufferOffset::ZERO..end,
            draft.content.clone(),
        )])
        .with_undo_policy(pica_buffer::UndoPolicy::Boundary);
        let ok = doc
            .commit(
                pane_id,
                &edit,
                Some(rev),
                crate::state::monotonic_now_timestamp(),
            )
            .is_ok();
        if ok {
            doc.break_undo_step();
        }
        ok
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
        state.toast_info(window_key, crate::i18n::tr("shell.restore"), tx);
    }
}

/// Opens the Discard Recovery Draft confirmation dialog for `draft`.
pub(crate) fn request_discard_recovery_draft(
    state: &mut WorkbenchState,
    window_key: &str,
    draft: RecoveryDraft,
) {
    state.with_window_mut(window_key, |w| w.sub.discard_recovery_confirm = Some(draft));
}

/// Permanently deletes the confirmed startup recovery draft.
pub(crate) fn confirm_discard_recovery_draft(
    state: &mut WorkbenchState,
    window_key: &str,
    tx: &mut Tx,
) {
    let draft = state
        .with_window_mut(window_key, |w| w.sub.discard_recovery_confirm.take())
        .flatten();
    if let Some(draft) = draft {
        let root = state.workspace.root().to_path_buf();
        for window in state.windows.values_mut() {
            window.sub.recovery.discard(&root, &draft.path);
        }
        state.toast_info(window_key, crate::i18n::tr("shell.discard"), tx);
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
            PaneTab::Document(id)
                if is_document_last_pane_if_slot_closed(state, window_key, *slot, *id) =>
            {
                vec![*id]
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
            .with_window(window_key, |w| {
                w.sub.dock.panes.get(slot).map(|pane| {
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
            })
            .flatten()
            .unwrap_or_default(),
        PendingDirtyAction::CloseWindow => {
            if window_key == crate::state::MAIN_WINDOW_KEY {
                state.workspace.open_documents().map(|(id, _)| id).collect()
            } else {
                state
                    .with_window(window_key, |w| {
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
        | PendingDirtyAction::OpenInboxNote { .. }
        | PendingDirtyAction::ShowLauncher
        | PendingDirtyAction::QuitApp => {
            state.workspace.open_documents().map(|(id, _)| id).collect()
        }
    };

    let remaining = state
        .with_window_ctx(window_key, |ctx| {
            let files = ctx.applied_settings().files;
            let composing = ctx.window.composition_doc();
            let rem = ctx.window.sub.autosave.autosave_before_prompt(
                ctx.workspace,
                &files,
                &candidates,
                composing,
            );
            for &id in &candidates {
                if !rem.contains(&id)
                    && let Some(rel) = ctx.workspace.document_path(id).cloned()
                {
                    ctx.window.sub.recovery.discard(ctx.workspace.root(), &rel);
                }
            }
            rem
        })
        .unwrap_or_default();

    if remaining.is_empty() {
        execute_pending_dirty_action(state, window_key, action, false, tx);
        true
    } else {
        let first_path = state.workspace.document_path(remaining[0]).cloned();
        state.with_window_mut(window_key, |window| {
            if let Some(path) = first_path {
                window.status = Some(format!("save changes before closing: {}", path.as_str()));
            }
            window.sub.unsaved_prompt = Some(UnsavedPrompt {
                documents: remaining,
                action,
            });
        });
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
        .with_window_mut(window_key, |w| w.sub.unsaved_prompt.take())
        .flatten()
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
                        state.toast_warning(window_key, crate::i18n::tr("save_state.conflict"), tx);
                        return;
                    }
                    Err(err) => {
                        state.toast_error(window_key, err.to_string(), tx);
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
            cleanup_untouched_quick_note_for_doc(state, window_key, id);
            let slot = state
                .with_window(window_key, |w| w.sub.dock.active_pane)
                .unwrap_or(crate::dock::PaneSlotId(1));
            close_document_in_slot(state, window_key, slot, id, force);
            refresh_inbox_panel(state, window_key);
            return_to_launcher_if_standalone_empty(state, window_key, tx);
        }
        PendingDirtyAction::ClosePaneTab { slot, tab } => {
            if let PaneTab::Document(id) = tab {
                cleanup_untouched_quick_note_for_doc(state, window_key, id);
            }
            close_tab_in_slot_unchecked(state, window_key, slot, &tab, force);
            refresh_inbox_panel(state, window_key);
            return_to_launcher_if_standalone_empty(state, window_key, tx);
        }
        PendingDirtyAction::CloseManyTabs { slot, tabs } => {
            for tab in &tabs {
                if let PaneTab::Document(id) = tab {
                    cleanup_untouched_quick_note_for_doc(state, window_key, *id);
                }
            }
            for tab in tabs {
                close_tab_in_slot_unchecked(state, window_key, slot, &tab, force);
            }
            refresh_inbox_panel(state, window_key);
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
                        .with_window(window_key, |w| w.pane.tabs().tabs().to_vec())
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
                        .with_window_mut(window_key, |w| w.sub.pending_startup_session.take())
                        .flatten()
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
                    let msg = crate::i18n::tr_fmt!("documents.cannot_open_folder", error => err);
                    state.toast_error(window_key, msg, tx);
                }
            }
        }
        PendingDirtyAction::OpenSingleFile { file } => {
            cleanup_untouched_quick_note(state, window_key);
            flush_session_async(state, window_key);
            let canonical = std::fs::canonicalize(&file).unwrap_or(file);
            let (Some(parent), Some(file_name)) = (
                canonical.parent().map(Path::to_path_buf),
                canonical
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(str::to_owned),
            ) else {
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
                Err(err) => state.toast_error(window_key, err.to_string(), tx),
            }
        }
        PendingDirtyAction::StartQuickNote => {
            let already_quick_note = state.has_workspace
                && state
                    .with_window(window_key, |w| w.sub.session_mode.is_quick_note())
                    .unwrap_or(false);
            let inbox_dir = if already_quick_note {
                state.workspace.root().to_path_buf()
            } else {
                resolve_active_inbox_dir(state, window_key)
            };
            let created = match pica_workspace::create_quick_note_file(&inbox_dir) {
                Ok(created) => created,
                Err(err) => {
                    state.toast_error(window_key, err.to_string(), tx);
                    return;
                }
            };
            let note_rel = created.rel_path;
            let note_abs = created.abs_path;

            if already_quick_note {
                let open_ids: Vec<DocumentId> =
                    state.workspace.open_documents().map(|(id, _)| id).collect();
                for old_id in open_ids {
                    close_document_cleanly(state, window_key, old_id, force);
                }
                state.with_window_mut(window_key, |w| {
                    if let WindowSessionMode::QuickNote {
                        session_placeholders,
                    } = &mut w.sub.session_mode
                    {
                        session_placeholders.insert(note_rel.clone());
                    }
                    w.sub.inbox_panel.set_active_rel(Some(note_rel.clone()));
                });
                if open_workspace_path(state, window_key, &note_rel, false, tx).is_ok() {
                    state.route(window_key, |w| {
                        w.set_projection(pica_editor::ProjectionPolicy::LiveWysiwyg);
                    });
                    tx.focus(crate::view::EDITOR_KEY, false);
                }
                refresh_inbox_panel(state, window_key);
                sync_window_title(state, window_key, tx);
                crate::window::restore_normal_notebook_window(state, window_key, tx);
            } else {
                cleanup_untouched_quick_note(state, window_key);
                flush_session_async(state, window_key);
                let mut placeholders = BTreeSet::new();
                placeholders.insert(note_rel.clone());
                let mode = WindowSessionMode::QuickNote {
                    session_placeholders: placeholders,
                };
                match state.force_switch_workspace_with_mode(&inbox_dir, mode, false, None) {
                    Ok(()) => {
                        state.with_window_mut(window_key, |w| {
                            w.sub.inbox_panel.set_active_rel(Some(note_rel.clone()));
                        });
                        if open_workspace_path(state, window_key, &note_rel, false, tx).is_ok() {
                            state.route(window_key, |w| {
                                w.set_projection(pica_editor::ProjectionPolicy::LiveWysiwyg);
                            });
                            tx.focus(crate::view::EDITOR_KEY, false);
                        }
                        refresh_inbox_panel(state, window_key);
                        sync_window_title(state, window_key, tx);
                        crate::window::restore_normal_notebook_window(state, window_key, tx);
                    }
                    Err(err) => {
                        let _ = std::fs::remove_file(&note_abs);
                        state.toast_error(window_key, err.to_string(), tx);
                    }
                }
            }
        }
        PendingDirtyAction::OpenInboxNote { rel_path } => {
            let open_ids: Vec<DocumentId> = state
                .workspace
                .open_documents()
                .filter_map(|(id, path)| (path.as_str() != rel_path).then_some(id))
                .collect();
            for old_id in open_ids {
                close_document_cleanly(state, window_key, old_id, force);
            }
            match open_workspace_path(state, window_key, &rel_path, false, tx) {
                Ok(()) => {
                    state.with_window_mut(window_key, |w| {
                        w.sub.inbox_panel.set_active_rel(Some(rel_path));
                    });
                    tx.focus(crate::view::EDITOR_KEY, false);
                    sync_window_title(state, window_key, tx);
                }
                Err(err) => state.toast_error(window_key, err.to_string(), tx),
            }
        }
        PendingDirtyAction::ShowLauncher => {
            cleanup_untouched_quick_note(state, window_key);
            flush_session_async(state, window_key);
            if let Err(err) = state.return_to_launcher() {
                state.toast_error(window_key, err.to_string(), tx);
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
        state.with_window_ctx(window_key, |ctx| {
            ctx.window
                .sub
                .saved_doc_scroll_anchors
                .retain(|&(_, doc_id), _| doc_id != id);
            ctx.window.sub.mermaid_zoom.remove_document(id);
            ctx.window.sub.autosave.clear_conflict(id);
            ctx.window.sub.hidden_conflict_docs.remove(&id);
            for pane in ctx.window.sub.dock.panes.values_mut() {
                pane.close_tab(&PaneTab::Document(id));
            }
            ctx.window.sub.dock.closed.push(crate::dock::ClosedTab {
                pane: ctx.window.sub.dock.active_pane,
                target: ClosedTabTarget::Path(path),
                projection,
            });
            sync_active_surface_from_dock(ctx.window);
            ctx.window
                .sub
                .files_panel
                .sync_open_documents(ctx.workspace);
        });
        mark_session_dirty(state, window_key);
    }
}

#[cfg(test)]
#[path = "session_recovery_tests.rs"]
mod tests;
