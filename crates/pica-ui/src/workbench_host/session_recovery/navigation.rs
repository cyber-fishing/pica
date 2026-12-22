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

pub(crate) fn default_markdown_projection(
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
                open_heading(state, window_key, path.as_str(), fragment, tx);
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
                    if window
                        .sub
                        .dock
                        .split_pane(active, rune_kit::DockEdge::Right)
                        .is_some()
                    {
                        restore_shown_pane_scroll(window, active, tx);
                    }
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

pub(in crate::workbench_host) fn open_heading(
    state: &mut WorkbenchState,
    key: &str,
    path: &str,
    fragment: String,
    tx: &mut Tx,
) {
    if let Err(err) = open_workspace_path_for_reveal(state, key, path, tx, move |state, key, tx| {
        if !jump_active_document_to_heading(state, key, &fragment, tx)
            && let Some(window) = state.windows.get(key)
            && let Some(id) = window.active_document_id()
        {
            restore_incoming_doc_scroll(state, key, window.sub.dock.active_pane, id, tx);
        }
    }) {
        state.toast_error(key, err.to_string(), tx);
    }
}

pub(in crate::workbench_host) fn jump_active_document_to_heading(
    state: &mut WorkbenchState,
    window_key: &str,
    fragment: &str,
    tx: &mut Tx,
) -> bool {
    let prefix = state.active_pane_key_prefix(window_key);
    let target = state.active_doc_id(window_key).and_then(|id| {
        let doc = state.workspace.document(id)?;
        let outline = pica_markdown::outline(doc.syntax(), doc.text());
        let offset = pica_workbench::links::heading_for_fragment(&outline, fragment)?
            .range
            .start;
        let block_count = doc.syntax().top_level_count();
        let block = doc.syntax().top_level_index_at(offset)?;
        Some((
            offset,
            crate::view::scrollable_block_key_in(&prefix, id, block, block_count),
        ))
    });
    if let Some((offset, row_key)) = target {
        state.route(window_key, |w| {
            w.select_buffer_range(offset..offset, false);
        });
        tx.focus(state.active_editor_key(window_key), false);
        // A following link opens a new canvas. Position the destination in
        // the first frame rather than animating from the previous scroll.
        tx.scroll_key_to(row_key, 24.0);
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
    let prefix = ctx.window.active_pane_key_prefix();
    let editor_key = ctx.window.active_editor_key();
    ctx.window.media_player_focus_index = next;
    if let Some(target) = next.and_then(|idx| keys.get(idx)) {
        let scoped = format!("{prefix}{target}");
        tx.focus(scoped.clone(), false);
        tx.scroll_into_view(scoped);
    } else {
        tx.focus(editor_key, false);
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
        window.set_active_surface_traced(ActiveSurface::Document);
        return;
    };
    window
        .settings_panel
        .set_open(matches!(tab, PaneTab::Settings));
    window.syntax_studio.open = matches!(tab, PaneTab::SyntaxStudio);
    let next_surface = match tab {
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
    window.set_active_surface_traced(next_surface);
}

impl WindowSubsystems {
    /// A tool can replace a document without a normal document-tab switch.
    /// Snapshot the viewport of its destination, including an inactive split.
    pub(in crate::workbench_host) fn open_tool(&mut self, tab: PaneTab) {
        let slot = self
            .dock
            .pane_containing(&tab)
            .unwrap_or(self.dock.active_pane);
        if let Some(pane) = self.dock.panes.get(&slot)
            && let Some(PaneTab::Document(id)) = pane.active_tab()
        {
            self.saved_doc_scroll_anchors.insert(
                (slot, *id),
                SavedDocScroll {
                    virtual_anchor: None,
                    fallback_y: pane.scroll_y.get(),
                },
            );
        }
        self.begin_navigation();
        self.dock.open_singleton(tab);
    }
}

/// A direct tool dismissal (Done, Escape, or its own close control) should
/// restore the same document position as a tab switch or keyboard close.
pub(crate) fn restore_after_tool(state: &WorkbenchState, key: &str, tx: &mut Tx) {
    if let Some(w) = state.windows.get(key)
        && let Some(PaneTab::Document(id)) = w.sub.dock.active_tab()
    {
        restore_incoming_doc_scroll(state, key, w.sub.dock.active_pane, *id, tx);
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
    let Some(is_focused_slot) = state.with_window_mut(window_key, |window| {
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
        is_focused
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
            // Replacing a preview may release its viewer before Rune delivers
            // this callback. Never recreate an entry for a released document.
            if let Some(saved) = w
                .sub
                .saved_doc_scroll_anchors
                .get_mut(&(slot, outgoing_doc))
            {
                saved.virtual_anchor = anchor;
            }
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

impl crate::state::WindowState {
    /// Both the old and new pane stay on screen, but they exchange focused keys.
    pub(crate) fn focus_dock_slot(
        &mut self,
        workspace: &mut crate::ipc_mcp_host::LiveWorkspace,
        save_flow: &mut crate::persistence::SaveFlow,
        slot: crate::dock::PaneSlotId,
        tx: &mut Tx,
    ) -> bool {
        let old = self.sub.dock.active_pane;
        if old == slot || !self.sub.dock.panes.contains_key(&slot) {
            return false;
        }
        let outgoing_doc = self.active_document_id();
        self.cancel_composition_in(workspace);
        if let Some(out_id) = outgoing_doc {
            let incoming_doc = self
                .sub
                .dock
                .panes
                .get(&slot)
                .and_then(|p| match p.active_tab() {
                    Some(PaneTab::Document(id)) => Some(*id),
                    _ => None,
                });
            if incoming_doc != Some(out_id)
                && workspace
                    .document(out_id)
                    .is_some_and(pica_editor::DocumentSession::is_dirty)
            {
                let files = &self.settings_panel.applied_settings().files;
                let composing = self.composition_doc();
                for id in self
                    .sub
                    .autosave
                    .eligible_on_focus_change(files, &[out_id], composing)
                {
                    let _ = save_flow.start_autosave(workspace, id);
                }
            }
        }
        self.sub.begin_navigation();
        self.sub.dock.active_pane = slot;
        self.visual_goal = None;
        self.vertical_goal = None;
        self.visual_motion_queue.cancel();
        sync_active_surface_from_dock(self);
        self.sub.sync_visibility(workspace);
        restore_shown_pane_scroll(self, old, tx);
        restore_shown_pane_scroll(self, slot, tx);
        true
    }
}

fn scroll_prefix(window: &crate::state::WindowState, slot: crate::dock::PaneSlotId) -> String {
    window.pane_key_prefix(Some(slot))
}

/// The focused editor has an unprefixed Rune key. When focus moves, both
/// scroll viewports remount under new keys, even if their tabs did not change.
pub(crate) fn restore_shown_pane_scroll(
    window: &crate::state::WindowState,
    slot: crate::dock::PaneSlotId,
    tx: &mut Tx,
) {
    if let Some(pane) = window.sub.dock.panes.get(&slot)
        && matches!(pane.active_tab(), Some(PaneTab::Document(_)))
    {
        let scroll_key = format!("{}document-scroll", scroll_prefix(window, slot));
        tx.scroll_to_instant(scroll_key, 0.0, pane.scroll_y.get());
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
    let prefix = scroll_prefix(window, slot);
    let scroll_key = format!("{prefix}document-scroll");
    if let Some(saved) = window
        .sub
        .saved_doc_scroll_anchors
        .get(&(slot, incoming_doc))
    {
        let fallback_y = saved.fallback_y.max(0.0);
        if let Some((ref row_key, rel_offset)) = saved.virtual_anchor {
            // An anchor captured on an inactive pane has a scoped key. It
            // can be restored on the focused pane or after dragging its tab.
            let row = row_key
                .find("vrow-")
                .map_or(row_key.as_str(), |i| &row_key[i..]);
            tx.scroll_key_to(format!("{prefix}{row}"), rel_offset);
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
    let Some(w) = state.windows.get(window_key) else {
        return;
    };
    let Some(dest) = w.sub.dock.panes.get(&slot) else {
        return;
    };
    if !dest.contains(tab) {
        // Direct document sessions may predate the dock strip. Never use
        // this fallback to redirect an event from an old split.
        if let PaneTab::Document(id) = tab
            && w.sub.dock.pane_count() == 1
            && w.pane.tabs().contains(*id)
        {
            state.route(window_key, |view| {
                view.window.sub.begin_navigation();
                view.window.settings_panel.set_open(false);
                view.window.sub.active_surface = ActiveSurface::Document;
                view.activate(*id);
            });
            tx.focus(state.active_editor_key(window_key), false);
        }
        return;
    }
    let outgoing_doc = match dest.active_tab() {
        Some(PaneTab::Document(id)) => Some(*id),
        _ => None,
    };
    if w.sub.dock.active_pane != slot || dest.active_tab() != Some(tab) {
        record_current_nav_place(state, window_key);
        state.route(window_key, |view| view.ime_cancel());
    }
    let incoming_doc = match tab {
        PaneTab::Document(id) => Some(*id),
        _ => None,
    };
    if let Some(out_id) = outgoing_doc
        && incoming_doc != Some(out_id)
    {
        capture_outgoing_doc_scroll(state, window_key, slot, out_id, tx);
        state.route(window_key, |w| {
            let files = &w.window.settings_panel.applied_settings().files;
            if w.workspace
                .document(out_id)
                .is_some_and(pica_editor::DocumentSession::is_dirty)
            {
                let composing = w.window.composition_doc();
                for id in
                    w.window
                        .sub
                        .autosave
                        .eligible_on_focus_change(files, &[out_id], composing)
                {
                    let _ = w.save_flow.start_autosave(w.workspace, id);
                }
            }
        });
    }
    state.with_window_ctx(window_key, |ctx| {
        ctx.window.sub.begin_navigation();
        let old = std::mem::replace(&mut ctx.window.sub.dock.active_pane, slot);
        ctx.window.vertical_goal = None;
        ctx.window.visual_goal = None;
        ctx.window.visual_motion_queue.cancel();
        if let Some(pane) = ctx.window.sub.dock.panes.get_mut(&slot)
            && let Some(handle) = pane.handle_of(tab)
        {
            pane.strip.activate(handle);
        }
        sync_active_surface_from_dock(ctx.window);
        if old != slot {
            restore_shown_pane_scroll(ctx.window, old, tx);
            if outgoing_doc == incoming_doc {
                restore_shown_pane_scroll(ctx.window, slot, tx);
            }
        }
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
    if let Some(id) = incoming_doc {
        // Sync document-specific diagnostics, table actions and media focus
        // as well as the active strip and viewport.
        state.route(window_key, |view| view.activate(id));
        tx.focus(state.active_editor_key(window_key), false);
    } else if let PaneTab::Pdf(path) = tab {
        if let Some(pdf_key) = state
            .windows
            .get(window_key)
            .and_then(|w| w.sub.pdf_tab(slot, path))
            .map(crate::pdf_viewer::PdfTabState::root_key)
        {
            tx.focus(pdf_key, false);
        }
    } else if matches!(tab, PaneTab::Resource(_)) {
        let res_key = state
            .windows
            .get(window_key)
            .map(|w| {
                format!(
                    "{}{}",
                    w.pane_key_prefix(Some(slot)),
                    crate::resource_viewer::RESOURCE_VIEWER_KEY
                )
            })
            .unwrap_or_else(|| crate::resource_viewer::RESOURCE_VIEWER_KEY.to_owned());
        tx.focus(res_key, false);
    } else if matches!(tab, PaneTab::Folders) {
        tx.focus_when_shown(crate::folders::FOLDER_BROWSER_KEY, false);
        if let Some((scroll_key, y)) = state
            .with_window_mut(window_key, |w| {
                w.sub.folder_browser.take_pending_scroll_restore()
            })
            .flatten()
        {
            tx.scroll_to_instant(scroll_key, 0.0, y);
        }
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
            close_document_in_slot(
                state,
                window_key,
                slot,
                *id,
                DocumentClose::User { force: false },
            );
        }
        PaneTab::Pdf(path) | PaneTab::Resource(path) => {
            let closed = capture_closed_tab(state, window_key, slot, tab);
            let is_pdf = matches!(tab, PaneTab::Pdf(_));
            state.with_window_mut(window_key, |w| {
                if let Some(pane) = w.sub.dock.panes.get_mut(&slot) {
                    pane.close_tab(tab);
                }
                if is_pdf {
                    w.sub.remove_pdf_tab(slot, path);
                } else {
                    w.sub.remove_resource_tab(slot, path);
                }
                if let Some(closed) = closed {
                    w.sub.dock.closed.push(closed);
                }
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
