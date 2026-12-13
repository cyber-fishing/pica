//! Restoring persisted session tabs, pane splits, cursor positions, and reload notifications.

#[allow(unused_imports)]
use super::super::{
    commands_nav::*, ipc_save::*, mode_dock::*, poll::*, subsystems_dispatch::*, *,
};
#[allow(unused_imports)]
use super::{attach_capture::*, dirty_guard::*, navigation::*, reconcile::*};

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
        window
            .snapshot_cache
            .borrow_mut()
            .remove(&(doc_id, pane_id));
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
pub(in crate::workbench_host) fn restore_session_state_skipping(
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
    let mut pane_slots = vec![None; capped.len()];
    let mut queued_gens = Vec::new();
    let now = tx.clock();

    for (pane_idx, tabs) in capped.iter().enumerate() {
        if tabs.is_empty() {
            continue;
        }
        if pane_slots.iter().any(Option::is_some) {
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
        pane_slots[pane_idx] = Some(slot);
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

    if let Some(slot) = pane_slots
        .get(session.active_pane)
        .copied()
        .flatten()
        .or_else(|| pane_slots.iter().flatten().next().copied())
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
            // Creating splits changes the focused viewport key. Resolve every
            // visible document against the final layout once all tabs exist.
            for &visible in pane_slots.iter().flatten() {
                restore_shown_pane_scroll(ctx.window, visible, tx);
            }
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

pub(in crate::workbench_host) fn report_restore_open_error(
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

pub(super) fn notify_windows_doc_reloaded(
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
