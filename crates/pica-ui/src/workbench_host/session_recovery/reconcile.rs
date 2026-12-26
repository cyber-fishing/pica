//! External disk reconciliation, conflict comparison, and crash-recovery draft handling.

#[allow(unused_imports)]
use super::super::{
    commands_nav::*, ipc_save::*, mode_dock::*, poll::*, subsystems_dispatch::*, *,
};
#[allow(unused_imports)]
use super::{attach_capture::*, dirty_guard::*, navigation::*, restore::*};

/// Reconciles every open Markdown/text document, PDF tab, and resource tab against disk
/// after explicit workspace operations (checkout / pull / discard).
pub(crate) fn reconcile_open_documents(state: &mut WorkbenchState, window_key: &str, tx: &mut Tx) {
    reconcile_open_documents_for_changes(state, window_key, None, tx);
}

/// Reconciles open documents and only the PDF/resource tabs actually touched by `changes`,
/// preventing unrelated split-pane image/media viewers from blanking on a `.md` save (#540).
pub(crate) fn reconcile_open_documents_for_changes(
    state: &mut WorkbenchState,
    window_key: &str,
    changes: Option<&pica_workspace::FileChanges>,
    tx: &mut Tx,
) {
    let docs: Vec<(DocumentId, WorkspacePath)> = state
        .workspace
        .open_documents()
        .map(|(id, path)| (id, path.clone()))
        .collect();
    let now = tx.clock();

    for (doc_id, rel) in docs {
        if state.workspace.is_saving(doc_id) || state.app.save_flow.is_saving(doc_id) {
            continue;
        }
        if changes.is_some_and(|c| !state.workspace.document_touched_by(doc_id, c)) {
            continue;
        }
        match state.workspace.reconcile_with_disk(doc_id) {
            Ok(DiskState::Unchanged) => {
                for window in state.windows.values_mut() {
                    window.sub.missing_on_disk_docs.remove(&doc_id);
                }
            }
            Err(err) => {
                let is_not_found = matches!(err, pica_workspace::WorkspaceError::NotFound { .. });
                let err_text = err.to_string();
                let mut newly_reported = false;
                for window in state.windows.values_mut() {
                    if window.sub.save_errors.get(&doc_id).map(String::as_str)
                        != Some(err_text.as_str())
                    {
                        newly_reported = true;
                        window.sub.save_errors.insert(doc_id, err_text.clone());
                    }
                    if is_not_found {
                        window.sub.missing_on_disk_docs.insert(doc_id);
                        window.sub.hidden_conflict_docs.remove(&doc_id);
                        window.sub.autosave.mark_conflict(doc_id);
                    }
                }
                if newly_reported {
                    let display_detail = if is_not_found {
                        crate::i18n::tr_fmt!("shell.disk_missing", name => rel.file_name())
                    } else {
                        err_text
                    };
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
                                detail: display_detail.clone(),
                            });
                        window
                            .sub
                            .toasts
                            .push_warning(display_detail, now, Some(tx));
                    });
                }
            }
            Ok(DiskState::Reloaded(_)) => {
                for window in state.windows.values_mut() {
                    window.sub.missing_on_disk_docs.remove(&doc_id);
                }
                notify_windows_doc_reloaded(state, doc_id, false);
                let msg = crate::i18n::tr_fmt!("disk.reloaded", name => rel.file_name());
                state.with_window_mut(window_key, |w| w.sub.toasts.push_info(msg, now, Some(tx)));
            }
            Ok(DiskState::Diverged) => {
                let mut newly_marked = false;
                for window in state.windows.values_mut() {
                    window.sub.missing_on_disk_docs.remove(&doc_id);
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
            if changes.is_none_or(|c| c.affects(path)) {
                let abs = state.workspace.absolute(path);
                let _ = pdf.reload_if_changed(&abs);
            }
        }
        for ((_, path), res) in &mut window.sub.resource_tabs {
            if changes.is_none_or(|c| c.affects(path)) {
                res.refresh();
            }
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
    load_compared_disk_version(state, window_key, doc_id, None, tx);
}

pub(in crate::workbench_host) fn load_compared_disk_version(
    state: &mut WorkbenchState,
    window_key: &str,
    doc_id: DocumentId,
    expected: Option<pica_workspace::RecoveryBase>,
    tx: &mut Tx,
) {
    let dirty = state
        .workspace
        .document(doc_id)
        .is_some_and(pica_editor::DocumentSession::is_dirty);
    if dirty {
        if state
            .windows
            .values()
            .any(|w| w.sub.recovery.backing_up(doc_id))
        {
            return;
        }
        let status = state.with_window_ctx(window_key, |ctx| {
            ctx.window
                .sub
                .recovery
                .preserve_before_reload(ctx.workspace, doc_id, expected)
        });
        match status {
            Some(Ok(true)) => {}
            Some(Err(err)) => {
                backup_failed(state, window_key, doc_id, &err, tx);
                return;
            }
            _ => return,
        }
    }
    apply_disk_version(state, window_key, doc_id, expected, dirty, tx);
}

fn backup_failed(state: &mut WorkbenchState, k: &str, id: DocumentId, error: &str, tx: &mut Tx) {
    if state.active_doc_id(k) == Some(id) {
        open_disk_comparison_for(state, k, id);
    }
    state.toast_error(
        k,
        crate::i18n::tr_fmt!("recovery.reload_blocked",error=>error),
        tx,
    );
}

pub(in crate::workbench_host) fn poll_disk_backup(
    state: &mut WorkbenchState,
    k: &str,
    tx: &mut Tx,
) -> bool {
    let Some((req, result)) = state
        .windows
        .get_mut(k)
        .and_then(|w| w.sub.recovery.poll_backup())
    else {
        return false;
    };
    if let Err(err) = result {
        backup_failed(state, k, req.document, &err, tx);
        return true;
    }
    // A different document, a new revision or a concurrent save cancels the
    // destructive part of a completed request. Keep the backup either way.
    if state.workspace.root() != req.root
        || state.active_doc_id(k) != Some(req.document)
        || state.workspace.document_path(req.document) != Some(&req.path)
        || state.workspace.is_saving(req.document)
        || state
            .workspace
            .document(req.document)
            .is_none_or(|d| d.revision() != req.revision || !d.is_dirty())
    {
        state.toast_info(k, crate::i18n::tr("recovery.reload_stale"), tx);
        return true;
    }
    apply_disk_version(state, k, req.document, req.disk, true, tx);
    true
}

fn apply_disk_version(
    state: &mut WorkbenchState,
    window_key: &str,
    doc_id: DocumentId,
    expected: Option<pica_workspace::RecoveryBase>,
    backed_up: bool,
    tx: &mut Tx,
) {
    let result = match expected {
        Some(base) => state
            .workspace
            .reload_document_from_disk_if_matches(doc_id, base),
        None => state.workspace.reload_document_from_disk(doc_id),
    };
    match result {
        Ok(_) => {
            state.app.record_g4_event(
                &state.workspace,
                doc_id,
                pica_workbench::state_graph::g4_runtime::G4Event::ReloadDisk,
            );
            notify_windows_doc_reloaded(state, doc_id, true);
            let msg = if backed_up {
                crate::i18n::tr("disk.loaded_disk_preserved")
            } else {
                crate::i18n::tr("disk.loaded_disk")
            };
            state.toast_info(window_key, msg, tx);
        }
        Err(pica_workspace::WorkspaceError::DiskChanged { .. }) => {
            open_disk_comparison_for(state, window_key, doc_id);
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
    let Some((store, draft)) = state
        .with_window(window_key, |w| {
            w.sub
                .recovery
                .draft_source(state.workspace.root(), rel_path)
        })
        .flatten()
    else {
        return;
    };
    let dirty = state
        .workspace
        .open_documents()
        .find_map(|(id, p)| (p == &draft.path).then_some(id))
        .and_then(|id| state.workspace.document(id))
        .filter(|doc| doc.is_dirty())
        .map(|doc| doc.text().clone());
    state.with_window_ctx(window_key, |ctx| {
        ctx.prepare_modal_mount(crate::ui_layers::ActiveModalLayer::Comparison, false, None);
        ctx.window.sub.comparison.open(
            ComparisonKind::CrashRecovery {
                path: rel_path.to_owned(),
            },
            draft.path.clone(),
            ctx.workspace.file_lister(),
            crate::comparison::Snapshot::Recovery {
                store,
                draft,
                dirty,
            },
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
    let Some(path) = state
        .windows
        .get(window_key)
        .and_then(|w| w.sub.recovery.draft_ref(state.workspace.root(), rel_path))
        .map(|draft| draft.path.clone())
    else {
        return;
    };
    let opened = if path.is_markdown() {
        let rel = rel_path.to_owned();
        open_document_then(
            state,
            window_key,
            rel_path,
            true,
            tx,
            move |state, key, tx| {
                apply_attached_draft(state, key, &rel, tx);
            },
        )
    } else {
        let rel = rel_path.to_owned();
        open_source_text_path(state, window_key, &path, false, tx).map(|()| {
            pending_open::after_document_open(
                state,
                window_key,
                path,
                tx,
                move |state, key, tx| {
                    apply_attached_draft(state, key, &rel, tx);
                },
            );
        })
    };
    if let Err(err) = opened {
        let msg = crate::i18n::tr_fmt!("recovery.cannot_restore", error => err);
        state.toast_error(window_key, msg, tx);
        compare_recovery_draft(state, window_key, rel_path);
    }
}

fn apply_attached_draft(state: &mut WorkbenchState, window_key: &str, rel_path: &str, tx: &mut Tx) {
    // Re-fetch after a staged load. A discard in another window may have
    // removed the draft, or the attached note may now contain newer edits.
    let Some(window) = state.windows.get(window_key) else {
        return;
    };
    let Some(doc_id) = window.active_document_id() else {
        return;
    };
    let Some(draft) = window
        .sub
        .recovery
        .draft_for(state.workspace.root(), rel_path)
    else {
        state.toast_error(window_key, crate::i18n::tr("recovery.changed"), tx);
        return;
    };
    if !draft.matches_clean_document(&state.workspace, doc_id) {
        compare_recovery_draft(state, window_key, rel_path);
        return;
    }
    let content = draft.content;
    let applied = state.route(window_key, |w| {
        let pane_id = w.window.active_pane_id(doc_id);
        let Some(doc) = w.workspace.document_mut(doc_id) else {
            return false;
        };
        let end = doc.text().end();
        let rev = doc.revision();
        let edit = pica_buffer::Transaction::new(vec![pica_buffer::TextEdit::replace(
            pica_buffer::BufferOffset::ZERO..end,
            content,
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
            window.sub.recovery.dismiss_startup_draft(&root, rel_path);
            window
                .sub
                .problems
                .notify_document_changed(Some(doc_id), &state.workspace);
            window.sub.files_panel.sync_open_documents(&state.workspace);
        }
        tx.focus(state.active_editor_key(window_key), false);
        state.toast_info(window_key, crate::i18n::tr("recovery.restored"), tx);
    } else {
        compare_recovery_draft(state, window_key, rel_path);
    }
}

/// Opens the Discard Recovery Draft confirmation dialog for `draft`.
pub(crate) fn request_discard_recovery_draft(
    state: &mut WorkbenchState,
    window_key: &str,
    draft: WorkspacePath,
) {
    state.with_window_ctx(window_key, |ctx| {
        ctx.window.sub.discard_recovery_confirm = ctx
            .window
            .sub
            .recovery
            .draft_ref(ctx.workspace.root(), draft.as_str())
            .cloned();
    });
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
        if draft.workspace != state.workspace.root()
            || !state
                .windows
                .get_mut(window_key)
                .is_some_and(|w| w.sub.recovery.discard_startup_draft(&draft))
        {
            state.toast_error(window_key, crate::i18n::tr("recovery.changed"), tx);
            return;
        }
        for window in state.windows.values_mut() {
            window.sub.recovery.forget_entry(&draft);
        }
        state.toast_info(window_key, crate::i18n::tr("recovery.discarded"), tx);
    }
}
