//! Save outcomes, crash recovery, media import, tray actions, staged opens, and session flush polling.

#[allow(unused_imports)]
use super::super::{
    commands_nav::*, ipc_save::*, mode_dock::*, session_recovery::*, subsystems_dispatch::*, *,
};
#[allow(unused_imports)]
use super::{panels_tasks::*, system::*, workspace::*, *};

pub(super) fn handle_save_outcome(
    ctx: &mut WindowCtx<'_>,
    completed: crate::persistence::FinishedSave,
    now: f64,
    now_inst: Instant,
    tx: &mut Tx,
    toasts: &mut Vec<ToastItem>,
) {
    let doc_id = completed.document;
    let path_label = ctx
        .workspace
        .document_path(doc_id)
        .map_or_else(|| format!("document {doc_id:?}"), |p| p.as_str().to_owned());
    let newer_edits = ctx
        .workspace
        .document(doc_id)
        .is_some_and(pica_editor::DocumentSession::is_dirty);
    let g4_res =
        ctx.app
            .record_g4_save_outcome(doc_id, &path_label, &completed.outcome, newer_edits);
    use pica_workbench::state_graph::g4_runtime::G4Effect;
    if g4_res.effects.contains(&G4Effect::ClearConflictAndError) {
        ctx.window.sub.autosave.clear_conflict(doc_id);
        ctx.window.sub.autosave.clear_failure(doc_id);
        ctx.window.sub.save_errors.remove(&doc_id);
        ctx.window.sub.hidden_conflict_docs.remove(&doc_id);
    }
    if g4_res.effects.contains(&G4Effect::MarkDiskConflict) {
        ctx.window.sub.autosave.mark_conflict(doc_id);
    }
    match completed.outcome {
        Ok(pica_workspace::SaveOutcome::Saved) => {
            if completed.trigger == crate::persistence::SaveTrigger::Manual
                && ctx.window.active_document_id() == Some(doc_id)
            {
                ctx.window.status = (!newer_edits).then(|| format!("Saved {path_label}"));
            }
            if ctx.window.notice.is_some() {
                let dirty_paths: Vec<String> = ctx
                    .window
                    .pane
                    .tabs()
                    .tabs()
                    .iter()
                    .copied()
                    .filter(|&id| {
                        ctx.workspace
                            .document(id)
                            .is_some_and(pica_editor::DocumentSession::is_dirty)
                    })
                    .map(|id| {
                        ctx.workspace
                            .document_path(id)
                            .map_or_else(|| format!("{id:?}"), |p| p.as_str().to_owned())
                    })
                    .collect();
                ctx.window.notice = (!dirty_paths.is_empty()).then(|| {
                    format!(
                        "Save unsaved changes in {} before closing this window.",
                        dirty_paths.join(", ")
                    )
                });
            }
            if newer_edits {
                if ctx
                    .window
                    .sub
                    .doc_flash
                    .as_ref()
                    .is_some_and(|flash| flash.doc_id == doc_id)
                {
                    ctx.window.sub.doc_flash = None;
                }
            } else if completed.trigger == crate::persistence::SaveTrigger::Manual
                && ctx.window.active_document_id() == Some(doc_id)
            {
                let flash_until = now + DOC_FLASH_SECS;
                ctx.window.sub.toasts.dismiss_top_center(now, Some(tx));
                ctx.window.sub.doc_flash = Some(DocActionFlash {
                    doc_id,
                    kind: DocFlashKind::Saved,
                    expires_at: Some(flash_until),
                });
                tx.wake_at(flash_until);
            }
            let notice_gen = ctx
                .window
                .sub
                .notifications
                .generation(doc_id, pica_workbench::NoticeKind::Save);
            ctx.window.sub.notifications.clear_for(
                doc_id,
                pica_workbench::NoticeKind::Save,
                notice_gen,
            );
            ctx.window
                .sub
                .files_panel
                .sync_open_documents(ctx.workspace);
            if let Some(rel) = ctx.workspace.document_path(doc_id).cloned() {
                if g4_res.effects.contains(&G4Effect::ImmediateRecoveryRebase) {
                    // A previous recovery flush may already be based on the
                    // disk version we just replaced. Rebase it in this poll.
                    ctx.window.sub.recovery.request_immediate(doc_id, now_inst);
                } else if g4_res.effects.contains(&G4Effect::DiscardRecoveryDraft) {
                    ctx.window.sub.recovery.discard(ctx.workspace.root(), &rel);
                }
                if let WindowSessionMode::QuickNote {
                    session_placeholders,
                } = &mut ctx.window.sub.session_mode
                {
                    session_placeholders.remove(rel.as_str());
                    let prefer_sync = ctx.isolated || cfg!(test) || rune::is_headless();
                    ctx.window
                        .sub
                        .inbox_panel
                        .refresh(ctx.workspace.root().to_path_buf(), prefer_sync);
                }
                ctx.window.sub.local_history.record_rope_async(
                    rel.as_str(),
                    completed.text,
                    crate::local_history::HistoryReason::Saved,
                    false,
                );
                ctx.app.publish_host_event(
                    ctx.has_workspace.then(|| ctx.workspace.root()),
                    "document_saved",
                    serde_json::json!({ "path": rel.as_str() }),
                );
            }
        }
        Ok(pica_workspace::SaveOutcome::Superseded) => {}
        Err(pica_workspace::WorkspaceError::DiskChanged { .. }) => {
            ctx.window.sub.save_errors.remove(&doc_id);
            let path_str = ctx
                .workspace
                .document_path(doc_id)
                .map(|p| p.as_str().to_owned());
            ctx.window
                .sub
                .notifications
                .show_document(pica_workbench::NoticeDraft {
                    document: Some(doc_id),
                    kind: pica_workbench::NoticeKind::Conflict,
                    severity: pica_workbench::NoticeSeverity::Warning,
                    path: path_str,
                    summary: crate::i18n::tr("save_state.conflict"),
                    detail: crate::i18n::tr("save_state.conflict"),
                });
            push_simple_toast(
                toasts,
                ToastSeverity::Warning,
                crate::i18n::tr("save_state.conflict"),
            );
        }
        Err(error) => {
            let err_text = error.to_string();
            ctx.window.sub.save_errors.insert(doc_id, err_text.clone());
            let path_str = ctx
                .workspace
                .document_path(doc_id)
                .map(|p| p.as_str().to_owned());
            ctx.window
                .sub
                .notifications
                .show_document(pica_workbench::NoticeDraft {
                    document: Some(doc_id),
                    kind: pica_workbench::NoticeKind::Save,
                    severity: pica_workbench::NoticeSeverity::Error,
                    path: path_str,
                    summary: crate::i18n::tr("save_state.failed"),
                    detail: err_text.clone(),
                });
            let kind = match &error {
                pica_workspace::WorkspaceError::Io { source, .. } => source.kind(),
                _ => std::io::ErrorKind::Other,
            };
            if ctx.window.sub.autosave.should_report_failure(doc_id, kind) {
                push_simple_toast(toasts, ToastSeverity::Error, err_text);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn poll_saves_recovery_and_media_import(
    ctx: &mut WindowCtx<'_>,
    applied: &Settings,
    now: f64,
    now_inst: Instant,
    tx: &mut Tx,
    active_id: Option<DocumentId>,
    deferred: &mut PollDeferred,
) -> bool {
    let mut changed = false;
    while let Some(error) = ctx.app.save_flow.take_creation_error() {
        push_simple_toast(
            &mut deferred.toasts,
            ToastSeverity::Warning,
            crate::i18n::tr_fmt!("shell.note_sync_failed",error=>error),
        );
        changed = true;
    }
    for completed in ctx.app.save_flow.drain(ctx.workspace) {
        let doc_id = completed.document;
        match &completed.outcome {
            Ok(pica_workspace::SaveOutcome::Saved) => deferred.saved_docs.push(doc_id),
            Ok(pica_workspace::SaveOutcome::Superseded)
            | Err(pica_workspace::WorkspaceError::DiskChanged { .. }) => {
                deferred.conflicted_docs.push(doc_id);
            }
            Err(_) => {}
        }
        if completed.reviewed
            && matches!(
                completed.outcome,
                Err(pica_workspace::WorkspaceError::DiskChanged { .. })
            )
            && !ctx.window.sub.comparison.is_open()
            && ctx.window.active_document_id() == Some(doc_id)
        {
            show_disk_comparison(ctx, doc_id);
        }
        changed = true;
        handle_save_outcome(ctx, completed, now, now_inst, tx, &mut deferred.toasts);
    }

    let composing_doc = ctx.window.composition_doc();
    let due_autosave = ctx
        .window
        .sub
        .autosave
        .take_due(&applied.files, now_inst, composing_doc);
    for doc_id in due_autosave {
        if matches!(
            ctx.app.save_flow.start_autosave(ctx.workspace, doc_id),
            Ok(true)
        ) {
            ctx.app.begin_g4_save(ctx.workspace, doc_id);
        }
    }
    if let Some(deadline) = ctx
        .window
        .sub
        .autosave
        .next_deadline(&applied.files, composing_doc)
    {
        schedule_instant_wake(tx, now, now_inst, deadline);
    }
    changed |= ctx.window.sub.recovery.poll_scan();
    if let Some(issue) = ctx.window.sub.recovery.take_startup_issue() {
        ctx.window.sub.notifications.show_global(
            pica_workbench::NoticeKind::Recovery,
            pica_workbench::NoticeSeverity::Warning,
            crate::i18n::tr("status.notice_kind_recovery"),
            issue.clone(),
        );
        push_simple_toast(&mut deferred.toasts, ToastSeverity::Warning, issue);
        changed = true;
    }
    if let Some(error) = ctx.window.sub.recovery.take_failure() {
        push_simple_toast(
            &mut deferred.toasts,
            ToastSeverity::Warning,
            crate::i18n::tr_fmt!("recovery.failed", error => error),
        );
        changed = true;
    }
    if ctx.window.sub.pending_session_restore_rx.is_none()
        && ctx.window.sub.recovery.startup_report().is_some()
        && ctx.window.sub.workspace_stats.take_startup_gc()
        && ctx
            .window
            .sub
            .recovery
            .can_clean_media(ctx.workspace.root())
    {
        ctx.window.sub.workspace_stats.start_media_gc(
            pica_workspace::MANAGED_MEDIA_DIR.to_owned(),
            media_document_snapshots(ctx.workspace, true),
            pica_workspace::DEFAULT_AUTO_GC_GRACE_SECS,
            false,
        );
    }
    if ctx.has_workspace
        && ctx
            .window
            .sub
            .recovery
            .take_startup_notice_pending(ctx.workspace.root())
    {
        changed = true;
        ctx.window.sub.notifications.show_global(
            pica_workbench::NoticeKind::Recovery,
            pica_workbench::NoticeSeverity::Warning,
            crate::i18n::tr("status.notice_kind_recovery"),
            crate::i18n::tr("shell.recovery_notice"),
        );
    }
    if ctx.window.sub.recovery.flush_due(ctx.workspace, now_inst) > 0 {
        changed = true;
    }
    if let Some(deadline) = ctx.window.sub.recovery.next_deadline() {
        schedule_instant_wake(tx, now, now_inst, deadline);
    }

    let mut ready_batches = Vec::new();
    if ctx.window.composition_doc().is_none() {
        ready_batches.extend(ctx.window.sub.media_import.take_deferred());
    }
    for event in ctx.window.sub.media_import.drain() {
        changed = true;
        if let ImportEvent::Finished(batch) = event {
            if ctx.window.composition_doc() == Some(batch.document) {
                ctx.window.sub.media_import.defer_insertion(batch);
            } else {
                ready_batches.push(batch);
            }
        }
    }
    for batch in ready_batches {
        changed = true;
        let ts = crate::state::monotonic_now_timestamp();
        let target_still_active = ctx.window.active_document_id() == Some(batch.document)
            && ctx.window.active_pane_id(batch.document) == Some(batch.pane);
        let target_editable = target_still_active
            && ctx
                .workspace
                .document(batch.document)
                .and_then(|d| d.pane(batch.pane))
                .is_some_and(|p| !p.projection().is_read_only());
        if !target_editable {
            if let Some(doc) = ctx.workspace.document_mut(batch.document) {
                doc.untrack(batch.track);
            }
        } else if let Some(doc) = ctx.workspace.document_mut(batch.document) {
            match commit_imported_references(doc, batch.pane, batch.track, &batch.stored, ts) {
                Ok(true) if !deferred.mutated_docs.contains(&batch.document) => {
                    deferred.mutated_docs.push(batch.document);
                }
                Ok(_) => {}
                Err(err) => push_simple_toast(&mut deferred.toasts, ToastSeverity::Warning, err),
            }
        }
        for err in batch.errors {
            push_simple_toast(&mut deferred.toasts, ToastSeverity::Error, err);
        }
    }

    if ctx.window.sub.agent_decorations.prune_expired_in_workspace(
        ctx.workspace,
        active_id,
        now_inst,
    ) {
        changed = true;
    }
    if let Some(expiry) = ctx.window.sub.agent_decorations.next_expiry() {
        let remaining = expiry.saturating_duration_since(now_inst).as_secs_f64();
        tx.wake_at(now + remaining.max(0.01));
    }

    if let Some(flash) = ctx.window.sub.doc_flash.as_mut() {
        match flash.expires_at {
            None => {
                let until = now + DOC_FLASH_SECS;
                flash.expires_at = Some(until);
                tx.wake_at(until);
            }
            Some(until) if now >= until => {
                ctx.window.sub.doc_flash = None;
                if ctx
                    .window
                    .status
                    .as_deref()
                    .is_some_and(|s| s.starts_with("Saved "))
                {
                    ctx.window.status = None;
                }
                changed = true;
            }
            Some(until) => tx.wake_at(until),
        }
    }

    changed |= ctx.window.sub.toasts.poll(now, tx);
    for toast in std::mem::take(&mut deferred.toasts) {
        if toast.placement() == crate::status_chrome::ToastPlacement::TopCenter {
            ctx.window.sub.doc_flash = None;
        }
        ctx.window.sub.toasts.push(None, toast, now, Some(tx));
        changed = true;
    }
    changed
}

pub(super) fn poll_tray_actions(state: &mut WorkbenchState, window_key: &str, tx: &mut Tx) -> bool {
    if window_key != crate::state::MAIN_WINDOW_KEY {
        return false;
    }
    let actions = state.app.tray.drain();
    if actions.is_empty() {
        return false;
    }
    // Defense-in-depth: if any explicit menu pick arrived in the same poll
    // tick as a stray `FocusApp` from `TrayEvent::Activate`, let the explicit
    // menu action own window focus instead of double-firing focus.
    let has_explicit_action = actions
        .iter()
        .any(|action| !matches!(action, crate::tray_host::TrayAction::FocusApp));
    let mut changed = false;
    for action in actions {
        if has_explicit_action && matches!(action, crate::tray_host::TrayAction::FocusApp) {
            continue;
        }
        changed = true;
        match action {
            crate::tray_host::TrayAction::NewQuickNote => {
                start_quick_note(state, window_key, tx);
                crate::window::restore_normal_notebook_window(state, window_key, tx);
                state.ensure_primary_window_visible(tx);
            }
            crate::tray_host::TrayAction::OpenWorkspace(path) => {
                open_recent_path(state, window_key, &path, tx);
                state.ensure_primary_window_visible(tx);
            }
            crate::tray_host::TrayAction::OpenFolderDialog => {
                state.ensure_primary_window_visible(tx);
                dispatch_command_effect(state, window_key, CommandEffect::OpenFolder, tx);
            }
            crate::tray_host::TrayAction::OpenFileDialog => {
                state.ensure_primary_window_visible(tx);
                dispatch_menu_command(state, window_key, MenuCommand::OpenFile, tx);
            }
            crate::tray_host::TrayAction::OpenLauncher => {
                show_workspace_launcher(state, window_key, tx);
                state.ensure_primary_window_visible(tx);
            }
            crate::tray_host::TrayAction::FocusApp => state.ensure_primary_window_visible(tx),
            crate::tray_host::TrayAction::Quit => crate::window::request_workspace_quit(state, tx),
        }
    }
    changed
}

pub(super) fn finish_staged_open_error(
    state: &mut WorkbenchState,
    window_key: &str,
    token: Option<TaskToken>,
    msg: String,
    now: f64,
    tx: &mut Tx,
) {
    state.with_window_mut(window_key, |w| {
        if let Some(tok) = token {
            w.sub
                .tasks
                .finish(tok, Completion::Failed, msg.clone(), Vec::new(), Vec::new());
        }
        w.sub.toasts.push_error(msg, now, Some(tx));
    });
}

pub(super) fn poll_staged_opens(
    state: &mut WorkbenchState,
    window_key: &str,
    now: f64,
    tx: &mut Tx,
) -> bool {
    let staged_outcomes = state
        .with_window_mut(window_key, |w| w.sub.staged_open.drain())
        .unwrap_or_default();
    if staged_outcomes.is_empty() {
        return false;
    }
    for outcome in staged_outcomes {
        let Some((pending_restore, mut interactive, token)) =
            state.with_window_mut(window_key, |w| {
                let pending = w.sub.pending_tab_restores.remove(&outcome.generation);
                let interactive = w
                    .sub
                    .pending_open
                    .take_if(|open| open.generation == outcome.generation);
                let token = w
                    .sub
                    .staged_open_tokens
                    .remove(&outcome.generation)
                    .or_else(|| interactive.as_ref().and_then(|open| open.token));
                (pending, interactive, token)
            })
        else {
            continue;
        };
        if pending_restore.is_none() && interactive.is_none() {
            continue;
        }
        let comparison = interactive
            .as_ref()
            .and_then(|open| open.search_request.as_ref());
        let stale = comparison.is_some_and(|request| {
            !state
                .windows
                .get(window_key)
                .is_some_and(|w| request.current(w))
        });
        match if stale { Ok(None) } else { outcome.result } {
            Ok(Some(loaded)) => match state.workspace.finish_open(loaded) {
                Ok(id) => {
                    let attach_res = if let Some(pending) = pending_restore {
                        let user_switched = state
                            .with_window(window_key, |w| {
                                w.sub.restore_nav_gen != pending.user_nav_gen
                            })
                            .unwrap_or(false);
                        let make_active = !user_switched && pending.make_active;
                        let focus_slot = !user_switched && pending.is_active_pane && make_active;
                        finish_attaching_restored_markdown_doc(
                            state,
                            window_key,
                            id,
                            &pending.path,
                            pending.target_slot,
                            pending.position,
                            &pending.pane_tab_order,
                            make_active,
                            focus_slot,
                            tx,
                        )
                    } else if let Some(open) = &interactive {
                        open.attach(state, window_key, id, &outcome.path, outcome.preview, tx)
                    } else {
                        continue;
                    };
                    match attach_res {
                        Ok(()) => {
                            if let Some(after) = interactive.take().and_then(|open| open.after) {
                                after(state, window_key, tx);
                            }
                            if let Some(tok) = token {
                                state.with_window_mut(window_key, |w| {
                                    w.sub.tasks.finish(
                                        tok,
                                        Completion::Succeeded,
                                        outcome.path.file_name(),
                                        Vec::new(),
                                        Vec::new(),
                                    );
                                });
                            }
                        }
                        Err(err) => {
                            finish_staged_open_error(
                                state,
                                window_key,
                                token,
                                err.to_string(),
                                now,
                                tx,
                            );
                        }
                    }
                }
                Err(err) => {
                    finish_staged_open_error(state, window_key, token, err.to_string(), now, tx);
                }
            },
            Ok(None) => {
                if let Some(tok) = token {
                    state.with_window_mut(window_key, |w| {
                        w.sub.tasks.finish(
                            tok,
                            Completion::Cancelled,
                            crate::i18n::tr("tasks.cancelled"),
                            Vec::new(),
                            Vec::new(),
                        );
                    });
                }
            }
            Err(err) => {
                let msg = crate::i18n::tr_fmt!("documents.cannot_open", path => outcome.path.as_str(), error => err);
                finish_staged_open_error(state, window_key, token, msg, now, tx);
            }
        }
    }
    true
}

pub(super) fn poll_session_restore_and_flush(
    state: &mut WorkbenchState,
    window_key: &str,
    now: f64,
    now_flush: Instant,
    tx: &mut Tx,
) -> bool {
    let mut changed = false;
    let prepared_restore = state
        .with_window_mut(window_key, |w| {
            let outcome = w
                .sub
                .pending_session_restore_rx
                .as_ref()
                .map(std::sync::mpsc::Receiver::try_recv);
            match outcome {
                Some(Ok(prepared)) => {
                    w.sub.pending_session_restore_rx = None;
                    Some(prepared)
                }
                Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => {
                    w.sub.pending_session_restore_rx = None;
                    None
                }
                Some(Err(std::sync::mpsc::TryRecvError::Empty)) | None => None,
            }
        })
        .flatten();
    if let Some(prepared) = prepared_restore {
        changed = true;
        let has_open_tab = state
            .with_window(window_key, |w| {
                w.sub.pending_open.is_some()
                    || w.pane.tabs().active().is_some()
                    || !w.sub.pdf_tabs.is_empty()
                    || !w.sub.resource_tabs.is_empty()
            })
            .unwrap_or(false);
        if !has_open_tab {
            for loaded in prepared.loaded_markdown {
                let _ = state.workspace.finish_open(loaded);
            }
            let mut skip_paths = BTreeSet::new();
            for (failed_path, err) in prepared.failed_markdown {
                report_restore_open_error(state, window_key, &failed_path, &err, now, tx);
                skip_paths.insert(failed_path);
            }
            restore_session_state_skipping(state, window_key, &prepared.session, &skip_paths, tx);
            sync_window_title(state, window_key, tx);
            tx.instant();
        }
    }

    if state.has_workspace {
        if state
            .with_window(window_key, |w| w.sub.session_persistence.is_due(now_flush))
            .unwrap_or(false)
        {
            flush_session_async(state, window_key);
        }
        state.with_window_mut(window_key, |window| {
            if let Some(deadline) = window.sub.session_persistence.next_deadline() {
                schedule_instant_wake(tx, now, now_flush, deadline);
            }
            if tx.window_maximized() {
                window.sub.pending_frame_save = None;
            } else if window.sub.session_mode.is_workspace()
                && let Some((due, frame)) = window.sub.pending_frame_save
            {
                if due <= now_flush {
                    window.sub.pending_frame_save = None;
                    window.sub.session_persistence.set_window_frame(frame);
                } else {
                    schedule_instant_wake(tx, now, now_flush, due);
                }
            }
            if !window.sub.session_mode.is_workspace()
                && let Some((due, size)) = window.sub.pending_notebook_size_save
            {
                if due <= now_flush {
                    window.sub.pending_notebook_size_save = None;
                    window
                        .sub
                        .session_persistence
                        .set_notebook_window_size(size);
                } else {
                    schedule_instant_wake(tx, now, now_flush, due);
                }
            }
        });
    }

    sync_window_title(state, window_key, tx);
    crate::window::sync_launcher_window_size(state, window_key, tx);
    changed
}
