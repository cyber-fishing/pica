//! Unsaved-changes guard prompts, deferred dirty action execution, and clean document closing.

#[allow(unused_imports)]
use super::super::{
    commands_nav::*, ipc_save::*, mode_dock::*, poll::*, subsystems_dispatch::*, *,
};
#[allow(unused_imports)]
use super::{attach_capture::*, navigation::*, reconcile::*, restore::*};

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
                            .filter(|&id| state.doc_only_in_window(window_key, id))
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

    let finished = state
        .app
        .save_flow
        .wait_for_documents(&mut state.workspace, &candidates);
    for done in finished {
        if matches!(done.outcome, Ok(pica_workspace::SaveOutcome::Saved)) {
            let rel = state.workspace.document_path(done.document).cloned();
            for w in state.windows.values_mut() {
                w.sub.autosave.clear_conflict(done.document);
                w.sub.autosave.clear_failure(done.document);
                w.sub.save_errors.remove(&done.document);
                w.sub.hidden_conflict_docs.remove(&done.document);
                w.sub.missing_on_disk_docs.remove(&done.document);
                if let Some(ref rel) = rel {
                    w.sub.recovery.discard(state.workspace.root(), rel);
                }
            }
        }
    }
    let remaining = state
        .with_window_ctx(window_key, |ctx| {
            let files = &ctx.applied_settings().files;
            let composing = ctx.window.composition_doc();
            let rem = ctx.window.sub.autosave.autosave_before_prompt(
                ctx.workspace,
                files,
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
        state.with_window_ctx(window_key, |ctx| {
            ctx.prepare_modal_mount(
                crate::ui_layers::ActiveModalLayer::UnsavedPrompt,
                false,
                None,
            );
            if let Some(path) = first_path {
                ctx.window.status = Some(format!("save changes before closing: {}", path.as_str()));
            }
            ctx.window.sub.unsaved_prompt = Some(UnsavedPrompt {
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
        UnsavedPromptChoice::Cancel => {
            state.with_window_mut(window_key, |w| {
                crate::window::shortcuts::restore_surface_focus(w, tx);
            });
        }
        UnsavedPromptChoice::Save => {
            let _ = state
                .app
                .save_flow
                .wait_for_documents(&mut state.workspace, &prompt.documents);
            for doc_id in &prompt.documents {
                if !state
                    .workspace
                    .document(*doc_id)
                    .is_some_and(pica_editor::DocumentSession::is_dirty)
                {
                    continue;
                }
                match state.workspace.save_document(*doc_id) {
                    Ok(_) => {
                        let rel = state.workspace.document_path(*doc_id).cloned();
                        for w in state.windows.values_mut() {
                            w.sub.autosave.clear_conflict(*doc_id);
                            w.sub.autosave.clear_failure(*doc_id);
                            w.sub.hidden_conflict_docs.remove(doc_id);
                            w.sub.missing_on_disk_docs.remove(doc_id);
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
            let aux_window_close = matches!(prompt.action, PendingDirtyAction::CloseWindow)
                && window_key != crate::state::MAIN_WINDOW_KEY;
            for doc_id in &prompt.documents {
                if aux_window_close && !state.doc_only_in_window(window_key, *doc_id) {
                    continue;
                }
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

pub(in crate::workbench_host) fn execute_pending_dirty_action(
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
            let was_visible = visible_tab(state, window_key, slot);
            close_document_in_slot(state, window_key, slot, id, DocumentClose::User { force });
            after_close(state, window_key, slot, was_visible, tx);
            refresh_inbox_panel(state, window_key);
            return_to_launcher_if_standalone_empty(state, window_key, tx);
        }
        PendingDirtyAction::ClosePaneTab { slot, tab } => {
            if let PaneTab::Document(id) = tab {
                cleanup_untouched_quick_note_for_doc(state, window_key, id);
            }
            let was_visible = visible_tab(state, window_key, slot);
            close_tab_in_slot_unchecked(state, window_key, slot, &tab, force);
            after_close(state, window_key, slot, was_visible, tx);
            refresh_inbox_panel(state, window_key);
            return_to_launcher_if_standalone_empty(state, window_key, tx);
        }
        PendingDirtyAction::CloseManyTabs { slot, tabs } => {
            for tab in &tabs {
                if let PaneTab::Document(id) = tab {
                    cleanup_untouched_quick_note_for_doc(state, window_key, *id);
                }
            }
            let was_visible = visible_tab(state, window_key, slot);
            for tab in tabs {
                close_tab_in_slot_unchecked(state, window_key, slot, &tab, force);
            }
            after_close(state, window_key, slot, was_visible, tx);
            refresh_inbox_panel(state, window_key);
            return_to_launcher_if_standalone_empty(state, window_key, tx);
        }
        PendingDirtyAction::ClosePane(slot) => {
            close_split_pane_unchecked(state, window_key, slot, force);
            if let Some(w) = state.windows.get(window_key) {
                restore_shown_pane_scroll(w, w.sub.dock.active_pane, tx);
            }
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
                crate::window::quit_app(state, tx);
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
            let (created, pending) = match pica_workspace::reserve_quick_note(&inbox_dir) {
                Ok(created) => created,
                Err(err) => {
                    state.toast_error(window_key, err.to_string(), tx);
                    return;
                }
            };
            let note_rel = created.rel_path;

            if already_quick_note {
                let open_ids: Vec<DocumentId> =
                    state.workspace.open_documents().map(|(id, _)| id).collect();
                for old_id in open_ids {
                    close_document_cleanly(state, window_key, old_id, force);
                }
                state.app.save_flow.sync_creation(pending);
                state.with_window_mut(window_key, |w| {
                    if let WindowSessionMode::QuickNote {
                        session_placeholders,
                    } = &mut w.sub.session_mode
                    {
                        session_placeholders.insert(note_rel.clone());
                    }
                    w.sub.inbox_panel.set_active_rel(Some(note_rel.clone()));
                });
                let _ = open_document_then(
                    state,
                    window_key,
                    &note_rel,
                    true,
                    tx,
                    move |state, window_key, tx| {
                        state.route(window_key, |w| {
                            w.set_projection(pica_editor::ProjectionPolicy::LiveWysiwyg);
                        });
                        tx.focus(state.active_editor_key(window_key), false);
                    },
                );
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
                        state.app.save_flow.sync_creation(pending);
                        state.with_window_mut(window_key, |w| {
                            w.sub.inbox_panel.set_active_rel(Some(note_rel.clone()));
                        });
                        let _ = open_document_then(
                            state,
                            window_key,
                            &note_rel,
                            true,
                            tx,
                            move |state, window_key, tx| {
                                state.route(window_key, |w| {
                                    w.set_projection(pica_editor::ProjectionPolicy::LiveWysiwyg);
                                });
                                tx.focus(state.active_editor_key(window_key), false);
                            },
                        );
                        refresh_inbox_panel(state, window_key);
                        sync_window_title(state, window_key, tx);
                        crate::window::restore_normal_notebook_window(state, window_key, tx);
                    }
                    Err(err) => {
                        // The new path may have been replaced or edited since reservation.
                        state.app.save_flow.sync_creation(pending);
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
            let note = rel_path.clone();
            if let Err(err) = open_document_then(
                state,
                window_key,
                &rel_path,
                true,
                tx,
                move |state, window_key, tx| {
                    state.with_window_mut(window_key, |w| {
                        w.sub.inbox_panel.set_active_rel(Some(note));
                    });
                    tx.focus(state.active_editor_key(window_key), false);
                    sync_window_title(state, window_key, tx);
                },
            ) {
                state.toast_error(window_key, err.to_string(), tx);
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
            crate::window::quit_app(state, tx);
        }
    }
}

pub(in crate::workbench_host) fn close_document_cleanly(
    state: &mut WorkbenchState,
    window_key: &str,
    id: DocumentId,
    force: bool,
) {
    if let Some(slot) = state.with_window(window_key, |w| w.sub.dock.active_pane) {
        release_document(state, window_key, id, slot, DocumentClose::User { force });
    }
}

pub(in crate::workbench_host) fn release_document(
    state: &mut WorkbenchState,
    window_key: &str,
    id: DocumentId,
    slot: crate::dock::PaneSlotId,
    reason: DocumentClose,
) {
    let closed = (reason != DocumentClose::ReplacePreview)
        .then(|| capture_closed_tab(state, window_key, slot, &PaneTab::Document(id)))
        .flatten();
    let closed_info = state.route(window_key, |w| {
        let path = w.document_path(id).map(|p| p.as_str().to_owned());
        let ok = if reason == (DocumentClose::User { force: true }) {
            w.force_close(id);
            true
        } else {
            w.close(id).is_ok()
        };
        ok.then_some(path).flatten()
    });
    if let Some(Some(path)) = closed_info {
        if state.workspace.document(id).is_none() {
            state.app.islands.remove_document(&path);
            state.app.islands.highlight.cancel_owner(id);
            invalidate_tracked_dependents(state, id);
            if state.workspace.open_documents().next().is_none() {
                state.app.islands.release_idle_caches();
            }
        }
        state.with_window_ctx(window_key, |ctx| {
            ctx.window.sub.autosave.clear_conflict(id);
            ctx.window.sub.hidden_conflict_docs.remove(&id);
            ctx.window.sub.missing_on_disk_docs.remove(&id);
            for pane in ctx.window.sub.dock.panes.values_mut() {
                pane.close_tab(&PaneTab::Document(id));
            }
            if let Some(closed) = closed {
                ctx.window.sub.dock.closed.push(closed);
            }
            sync_active_surface_from_dock(ctx.window);
            ctx.window
                .sub
                .files_panel
                .sync_open_documents(ctx.workspace);
        });
        mark_session_dirty(state, window_key);
    }
}

fn visible_tab(
    state: &WorkbenchState,
    key: &str,
    slot: crate::dock::PaneSlotId,
) -> Option<PaneTab> {
    state
        .windows
        .get(key)?
        .sub
        .dock
        .panes
        .get(&slot)?
        .active_tab()
        .cloned()
}

/// Closing a background item must leave the current reading position alone.
/// Retire an empty split so the next command has a real destination.
fn after_close(
    state: &mut WorkbenchState,
    key: &str,
    slot: crate::dock::PaneSlotId,
    previous: Option<PaneTab>,
    tx: &mut Tx,
) {
    let now = visible_tab(state, key, slot);
    if previous == now {
        return;
    }
    if let Some(PaneTab::Document(id)) = now {
        restore_incoming_doc_scroll(state, key, slot, id, tx);
    } else if now.is_none()
        && state.windows.get(key).is_some_and(|w| {
            w.sub.dock.pane_count() > 1
                && w.sub
                    .dock
                    .panes
                    .get(&slot)
                    .is_some_and(|p| p.tab_count() == 0)
        })
    {
        close_split_pane_unchecked(state, key, slot, false);
        if let Some(w) = state.windows.get(key) {
            restore_shown_pane_scroll(w, w.sub.dock.active_pane, tx);
        }
    }
}
