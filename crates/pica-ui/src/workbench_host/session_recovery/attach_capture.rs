//! Markdown document attachment finalization and session/window-frame capture and flushing.

#[allow(unused_imports)]
use super::super::{
    commands_nav::*, ipc_save::*, mode_dock::*, poll::*, subsystems_dispatch::*, *,
};
#[allow(unused_imports)]
use super::{dirty_guard::*, navigation::*, reconcile::*, restore::*};

// ============================================================================
// M2: Session Persistence, External Disk Reconciliation, Crash Recovery,
//     Unsaved Changes Modal, Open Recent / Save As, Window Title & StagedOpen
// ============================================================================

#[allow(clippy::too_many_arguments)]
pub(super) fn finalize_attached_markdown_doc(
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
        tx.focus(state.active_editor_key(window_key), false);
    }
}

#[allow(clippy::too_many_arguments)]
pub(in crate::workbench_host) fn finish_attaching_markdown_doc(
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
    let default_policy = if resolved.is_markdown() {
        default_markdown_projection(state, window_key, None)
    } else {
        pica_editor::ProjectionPolicy::RawSource
    };
    let (target_slot, outgoing_doc) = state
        .with_window_ctx(window_key, |ctx| {
            let window = &mut *ctx.window;
            let tab = PaneTab::Document(id);
            let slot = if reuse_existing_pane
                && let Some(existing_slot) = window.sub.dock.pane_containing(&tab)
            {
                window.focus_dock_slot(ctx.workspace, &mut ctx.app.save_flow, existing_slot, tx);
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
        (!already_in_window || !resolved.is_markdown()).then_some(default_policy),
    )?;
    state.with_window_mut(window_key, |window| {
        window.settings_panel.set_open(false);
        window.sub.active_surface = ActiveSurface::Document;
    });
    preview::open_tab(
        state,
        window_key,
        target_slot,
        PaneTab::Document(id),
        preview,
    );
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
pub(in crate::workbench_host) fn finish_attaching_restored_markdown_doc(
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
    let default_policy = if resolved.is_markdown() {
        default_markdown_projection(state, window_key, position.markdown_view)
    } else {
        pica_editor::ProjectionPolicy::RawSource
    };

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
    // An initial tab can be visible while its neighbor is still loading.
    // Keep its own fallback even when a later restore changes the active tab.
    state.with_window_mut(window_key, |window| {
        window.sub.saved_doc_scroll_anchors.insert(
            (slot, id),
            SavedDocScroll {
                virtual_anchor: None,
                fallback_y: restored_y,
            },
        );
        if activate_in_slot {
            set_slot_scroll_cells(window, slot, restored_y);
            restore_shown_pane_scroll(window, slot, tx);
        }
    });
    Ok(())
}

pub(super) fn capture_doc_cursor_and_mode(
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

pub(super) fn capture_tab(
    state: &WorkbenchState,
    window: &crate::state::WindowState,
    slot: &crate::dock::PaneSlotId,
    tab: &PaneTab,
) -> Option<pica_settings::TabSession> {
    let dock_pane = window.sub.dock.panes.get(slot)?;
    let active_tab = dock_pane.active_tab();
    match tab {
        PaneTab::Document(id) => state.workspace.document_path(*id).map(|path| {
            let (anchor, head, view_mode) = capture_doc_cursor_and_mode(
                &state.workspace,
                *id,
                window.pane_id_for_slot(Some(*slot), *id),
            );
            let scroll_y = if active_tab == Some(tab) {
                dock_pane.scroll_y.get()
            } else {
                window
                    .sub
                    .saved_doc_scroll_anchors
                    .get(&(*slot, *id))
                    .map_or(0., |pos| pos.fallback_y)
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
        PaneTab::Resource(path) => window.sub.resource_tab(*slot, path).map(|res| {
            let pos_ms = res
                .position()
                .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
            make_tab_session(path.as_str().to_owned(), resource_tab_position(pos_ms))
        }),
        PaneTab::Folders
        | PaneTab::Problems
        | PaneTab::Tasks
        | PaneTab::Review
        | PaneTab::Artifacts
        | PaneTab::Settings
        | PaneTab::SyntaxStudio => None,
    }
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

    for slot in &slots {
        let Some(dock_pane) = window.sub.dock.panes.get(slot) else {
            continue;
        };
        let active_tab = dock_pane.active_tab();
        let mut tabs = Vec::new();
        let mut active_tab_idx = None;
        for (_handle, tab) in dock_pane.ordered_tabs() {
            let entry = capture_tab(state, window, slot, tab);
            if let Some(tab_sess) = entry {
                if active_tab == Some(tab) {
                    active_tab_idx = Some(tabs.len());
                }
                tabs.push(tab_sess);
            }
        }
        if !tabs.is_empty() {
            if *slot == window.sub.dock.active_pane {
                active_pane_idx = panes.len();
            }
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
        if let Some((_, frame)) = w.sub.pending_frame_save.take() {
            w.sub.session_persistence.set_window_frame(frame);
        }
        if let Some((_, size)) = w.sub.pending_notebook_size_save.take() {
            w.sub.session_persistence.set_notebook_window_size(size);
        }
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
        if maximized {
            window.sub.pending_frame_save = None;
        }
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
