//! Save feedback, CLI/IPC control-plane command execution, inline review actions, and local history.

#[allow(unused_imports)]
use super::{
    commands_nav::*, mode_dock::*, poll::*, session_recovery::*, subsystems_dispatch::*, *,
};

/// Saves the active document in `window_key` and synchronizes save-error indicators,
/// [`NotificationCenterHost`], recovery drafts, and Files dirty dots.
pub(crate) fn save_active_document_with_feedback(
    state: &mut WorkbenchState,
    window_key: &str,
    tx: &mut Tx,
) {
    let active_doc = state
        .windows
        .get(window_key)
        .and_then(|w| w.active_document_id());
    let Some(doc_id) = active_doc else {
        return;
    };
    if !(state.isolated || cfg!(test) || rune::is_headless()) {
        let is_dirty_or_err = state
            .workspace
            .document(doc_id)
            .is_some_and(pica_editor::DocumentSession::is_dirty)
            || state.windows.get(window_key).is_some_and(|w| {
                w.sub.autosave.is_conflicted(doc_id) || w.sub.save_errors.contains_key(&doc_id)
            });
        if let Some(window) = state.windows.get_mut(window_key) {
            if !is_dirty_or_err {
                let flash_until = tx.clock() + DOC_FLASH_SECS;
                window.sub.toasts.dismiss_top_center(tx.clock(), Some(tx));
                window.sub.doc_flash = Some(DocActionFlash {
                    doc_id,
                    kind: DocFlashKind::Saved,
                    expires_at: Some(flash_until),
                });
                tx.wake_at(flash_until);
            } else {
                let _ = window.sub.save_flow.start(&mut state.workspace, doc_id);
            }
        }
        return;
    }
    let save_res = state
        .route(window_key, |w| w.save_active())
        .unwrap_or(Ok(()));
    match save_res {
        Ok(()) => {
            if let Some(rel) = state.workspace.document_path(doc_id).cloned()
                && let Some(window) = state.windows.get_mut(window_key)
            {
                window.sub.autosave.clear_conflict(doc_id);
                window.sub.autosave.clear_failure(doc_id);
                window.sub.save_errors.remove(&doc_id);
                let flash_until = tx.clock() + DOC_FLASH_SECS;
                window.sub.toasts.dismiss_top_center(tx.clock(), Some(tx));
                window.sub.doc_flash = Some(DocActionFlash {
                    doc_id,
                    kind: DocFlashKind::Saved,
                    expires_at: Some(flash_until),
                });
                tx.wake_at(flash_until);
                window.sub.hidden_conflict_docs.remove(&doc_id);
                let notice_gen = window
                    .sub
                    .notifications
                    .generation(doc_id, pica_workbench::NoticeKind::Save);
                window.sub.notifications.clear_for(
                    doc_id,
                    pica_workbench::NoticeKind::Save,
                    notice_gen,
                );
                window.sub.recovery.discard(state.workspace.root(), &rel);
                window.sub.files_panel.sync_open_documents(&state.workspace);
            }
        }
        Err(err) => {
            let err_text = err.to_string();
            let path_str = state
                .workspace
                .document_path(doc_id)
                .map(|p| p.as_str().to_owned());
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.save_errors.insert(doc_id, err_text.clone());
                window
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
                window.sub.toasts.push_error(err_text, tx.clock(), Some(tx));
            }
        }
    }
}

/// Captures the active Markdown pane's selection state into `LiveWorkspace`
/// before dispatching a live CLI control-plane command (e.g. `editor_context`).
pub(super) fn sync_live_editor_context(state: &mut WorkbenchState, window_key: &str) {
    let active_snapshot = state.windows.get(window_key).and_then(|window| {
        if window.sub.active_surface != ActiveSurface::Document {
            return None;
        }
        let doc_id = window.pane.tabs().active()?;
        let pane_id = window.active_pane_id(doc_id)?;
        let selections = state
            .workspace
            .document(doc_id)?
            .pane(pane_id)?
            .selections()
            .clone();
        Some((doc_id, selections))
    });
    if let Some((doc_id, selections)) = active_snapshot {
        let inline_count = state
            .app
            .inline_review
            .summary(&state.workspace, Some(doc_id))
            .active_doc_hunks;
        state
            .workspace
            .mcp_mut()
            .set_live_editor(doc_id, &selections, None);
        state
            .workspace
            .mcp_mut()
            .set_live_editor_inline_changes(inline_count);
    } else {
        state.workspace.mcp_mut().clear_live_editor();
    }
}

/// Broadcasts post-command live edits (`AgentChange`) and navigation effects
/// (`RevealRequest`) from `LiveWorkspace` into every Rune window:
/// - clears derived snapshot caches so editors repaint immediately,
/// - records 5-second transient Agent highlight decorations on the mutated ranges,
/// - syncs Files dirty indicators, Problems diagnostics, Review Center, and Git,
/// - navigates and scrolls to any `editor_reveal` target.
pub(crate) fn drain_live_workspace_effects(
    state: &mut WorkbenchState,
    window_key: &str,
    tx: &mut Tx,
) -> bool {
    let changes = state.workspace.mcp_mut().take_agent_changes();
    let reveal = state.workspace.mcp_mut().take_reveal();
    let mut changed = false;

    if !changes.is_empty() {
        changed = true;
        let now_clock = tx.clock();
        for change in &changes {
            state
                .app
                .inline_review
                .record_change(&mut state.workspace, change);
            for window in state.windows.values_mut() {
                window.snapshot_cache.borrow_mut().clear();
                if let Some(doc) = state.workspace.document_mut(change.document) {
                    window.sub.agent_decorations.record_change_for_doc(
                        change.document,
                        doc,
                        change,
                    );
                }
                window.sub.files_panel.sync_open_documents(&state.workspace);
                window.sub.problems.recompute_active_rows(&state.workspace);
                window
                    .sub
                    .problems
                    .notify_document_changed(Some(change.document), &state.workspace);
            }
            if let Some(err) = &change.save_error
                && let Some(window) = state.windows.get_mut(window_key)
            {
                let msg = format!("{}: {err}", change.path);
                window
                    .sub
                    .notifications
                    .show_document(pica_workbench::notices::NoticeDraft {
                        document: Some(change.document),
                        kind: pica_workbench::notices::NoticeKind::Save,
                        severity: pica_workbench::notices::NoticeSeverity::Error,
                        path: Some(change.path.as_str().to_owned()),
                        summary: crate::i18n::tr("save_state.failed"),
                        detail: msg.clone(),
                    });
                window.sub.toasts.push_error(msg, now_clock, Some(tx));
            } else if let pica_buffer::TransactionOrigin::Agent { client } = &change.origin
                && let Some(window) = state.windows.get_mut(window_key)
            {
                let actor = pica_workbench::tasks::TaskActor::Agent(
                    (!client.trim().is_empty()).then(|| client.trim().to_owned()),
                );
                let file_name = change.path.file_name().to_owned();
                let title = crate::i18n::text(
                    "tasks.agent_edit_title",
                    &[("file".to_owned(), file_name.clone())],
                    &format!("Edited {file_name}"),
                );
                let edit_count = change.edits.len().max(1);
                let detail = crate::i18n::text(
                    "tasks.agent_edit_detail",
                    &[("count".to_owned(), edit_count.to_string())],
                    &format!("{edit_count} change(s)"),
                );
                let actions = if change.in_memory_only {
                    vec![TaskActionPayload::open_review()]
                } else {
                    vec![TaskActionPayload::open_document(change.path.as_str())]
                };
                window.sub.tasks.record_completed_with_actor(
                    TaskKind::Agent,
                    TaskScope::Document(change.document),
                    actor.clone(),
                    title.clone(),
                    Completion::Succeeded,
                    detail,
                    Vec::new(),
                    actions,
                    true,
                );
                let actor_label = crate::status_chrome::task_actor_label(&actor);
                window.sub.doc_flash = None;
                window.sub.toasts.push_info(
                    format!("{actor_label} · {title}"),
                    now_clock,
                    Some(tx),
                );
            }
        }
        tx.wake_at(now_clock + 5.05);
    }

    if let Some(window) = state.windows.get_mut(window_key) {
        window.sub.review.notify_changed(state.workspace.mcp_mut());
    }

    if let Some(req) = reveal {
        changed = true;
        if open_workspace_path(state, window_key, req.path.as_str(), false, tx).is_ok() {
            state.route(window_key, |w| {
                w.select_buffer_range(req.offset..req.offset, false);
            });
            tx.focus(crate::view::EDITOR_KEY, false);
            tx.focus_window(window_key);
            crate::view::scroll_to_caret_center_always(state, window_key, tx);
        }
    }

    changed
}

pub(super) fn serialize_preview_status(status: &PreviewStatus) -> serde_json::Value {
    match status {
        PreviewStatus::Ready => serde_json::json!({ "state": "ready" }),
        PreviewStatus::Stale { current } => serde_json::json!({
            "state": "stale",
            "current_revision": current.map(pica_mcp::RevisionToken::get),
        }),
        PreviewStatus::FileOperation => serde_json::json!({ "state": "file_operation" }),
    }
}

pub(super) fn serialize_manifest(manifest: &ProposalManifest) -> serde_json::Value {
    serde_json::json!({
        "id": manifest.id.get(),
        "client": manifest.client,
        "kind": manifest.kind,
        "paths": manifest.paths,
        "skipped": manifest.skipped,
        "file_count": manifest.file_count,
        "edit_count": manifest.edit_count,
        "plan_hash": manifest.plan_hash,
        "status": serialize_preview_status(&manifest.status),
    })
}

pub(super) fn serialize_proposal_outcome(outcome: &ProposalOutcome) -> serde_json::Value {
    match outcome {
        ProposalOutcome::Edited {
            path,
            revision,
            save_error,
        } => serde_json::json!({
            "kind": "edited",
            "path": path.as_str(),
            "revision": revision.get(),
            "saved": save_error.is_none(),
            "save_error": save_error.as_ref().map(|e| e.message.clone()),
        }),
        ProposalOutcome::Created { path } => serde_json::json!({
            "kind": "created",
            "path": path.as_str(),
        }),
        ProposalOutcome::Exported {
            path,
            revision,
            output_path,
            bytes,
            ..
        } => serde_json::json!({
            "kind": "exported",
            "path": path.as_str(),
            "revision": revision.get(),
            "output_path": output_path.as_str(),
            "bytes": bytes,
        }),
        ProposalOutcome::Renamed {
            from,
            to,
            updates,
            retry,
            ..
        } => serde_json::json!({
            "kind": "renamed",
            "from": from.as_str(),
            "to": to.as_str(),
            "updated_files": updates.len(),
            "retry_proposal_id": retry.map(ProposalId::get),
        }),
    }
}

pub(super) fn canonical_path_lossy(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Dispatches a live CLI control-plane command against the running desktop's
/// canonical [`LiveWorkspace`] and Rune window chrome.
#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_cli_command(
    state: &mut WorkbenchState,
    window_key: &str,
    workspace_hint: Option<&Path>,
    command: &str,
    args: serde_json::Value,
    client: Option<&str>,
    mode: Option<&str>,
    tx: &mut Tx,
) -> Result<serde_json::Value, (String, String)> {
    // Verify workspace alignment unless inspecting status/audit, reloading settings, or opening/focusing.
    if !matches!(
        command,
        "ui_status" | "ui_open" | "ui_focus" | "ui_audit" | "ui_reload_settings"
    ) {
        if !state.has_workspace {
            return Err((
                "no_workspace".to_owned(),
                "Pica desktop has no workspace open".to_owned(),
            ));
        }
        if let Some(hint) = workspace_hint {
            let active_root = canonical_path_lossy(state.workspace.root());
            let requested = canonical_path_lossy(hint);
            if requested != active_root {
                return Err((
                    "workspace_mismatch".to_owned(),
                    format!(
                        "desktop workspace is {}, requested {}",
                        active_root.display(),
                        requested.display()
                    ),
                ));
            }
        }
    }

    match command {
        "ui_status" => {
            let active_root = state
                .has_workspace
                .then(|| state.workspace.root().display().to_string());
            let mut active_surface = "document".to_owned();
            let mut active_doc_path = None;
            let mut active_doc_dirty = false;
            let mut projection = None;
            let mut open_tabs = Vec::new();
            if let Some(window) = state.windows.get(window_key) {
                active_surface = match &window.sub.active_surface {
                    ActiveSurface::Document => "document".to_owned(),
                    ActiveSurface::FolderBrowser => "folders".to_owned(),
                    ActiveSurface::Pdf(p) => format!("pdf:{p}"),
                    ActiveSurface::Resource(p) => format!("resource:{p}"),
                    ActiveSurface::Problems => "problems".to_owned(),
                    ActiveSurface::Review => "review".to_owned(),
                    ActiveSurface::Settings => "settings".to_owned(),
                };
                if let Some(doc_id) = window.pane.tabs().active() {
                    active_doc_path = state
                        .workspace
                        .document_path(doc_id)
                        .map(|p| p.as_str().to_owned());
                    if let Some(doc) = state.workspace.document(doc_id) {
                        active_doc_dirty = doc.is_dirty();
                        if let Some(pid) = window.active_pane_id(doc_id)
                            && let Some(pane) = doc.pane(pid)
                        {
                            projection = Some(match pane.projection() {
                                pica_editor::ProjectionPolicy::LiveWysiwyg => "live",
                                pica_editor::ProjectionPolicy::RawSource => "raw",
                                pica_editor::ProjectionPolicy::Reading => "reading",
                            });
                        }
                    }
                }
                for id in window.pane.tabs().tabs() {
                    if let Some(path) = state.workspace.document_path(*id) {
                        let dirty = state
                            .workspace
                            .document(*id)
                            .is_some_and(pica_editor::DocumentSession::is_dirty);
                        open_tabs.push(serde_json::json!({
                            "path": path.as_str(),
                            "dirty": dirty,
                        }));
                    }
                }
            }
            let pending_proposals = state.workspace.mcp().proposals().count();
            let inline_changes = state.app.inline_review.total_count();
            let write_mode = match state
                .windows
                .get(window_key)
                .map(|w| w.settings_panel.applied_settings().mcp.write_mode)
                .unwrap_or_default()
            {
                pica_settings::McpWriteMode::ReadOnly => "read-only",
                pica_settings::McpWriteMode::InlineReview => "inline-review",
                pica_settings::McpWriteMode::ReviewRequired => "review-required",
                pica_settings::McpWriteMode::AutoApply => "auto-apply",
            };
            let mut commands = vec![
                "ui_status",
                "ui_audit",
                "ui_reload_settings",
                "ui_changes_list",
                "ui_changes_keep",
                "ui_changes_revert",
                "ui_open",
                "ui_focus",
                "ui_save",
                "ui_close_tab",
                "ui_projection",
                "ui_proposal_list",
                "ui_proposal_show",
                "ui_proposal_accept",
                "ui_proposal_reject",
            ];
            commands.extend(state.workspace.mcp().available_commands());
            Ok(serde_json::json!({
                "live": true,
                "has_workspace": state.has_workspace,
                "workspace": active_root,
                "active_surface": active_surface,
                "active_document": active_doc_path,
                "active_document_dirty": active_doc_dirty,
                "projection": projection,
                "open_tabs": open_tabs,
                "inline_changes": inline_changes,
                "pending_proposals": pending_proposals,
                "write_mode": write_mode,
                "commands": commands,
            }))
        }
        "ui_open" => {
            let raw_path = args
                .get("path")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| {
                    (
                        "invalid_argument".to_owned(),
                        "ui_open requires a string `path` argument".to_owned(),
                    )
                })?;
            let path = Path::new(raw_path);
            if path.is_absolute() {
                open_recent_path(state, window_key, path, tx);
            } else if state.has_workspace {
                open_workspace_path(state, window_key, raw_path, false, tx)
                    .map_err(|err| ("open_failed".to_owned(), err.to_string()))?;
            } else if let Some(hint) = workspace_hint {
                open_recent_path(state, window_key, &hint.join(path), tx);
            } else {
                return Err((
                    "no_workspace".to_owned(),
                    "relative path requires an open workspace or --workspace".to_owned(),
                ));
            }
            tx.focus_window(window_key);
            if let Some(toast_msg) = args.get("toast").and_then(serde_json::Value::as_str)
                && !toast_msg.trim().is_empty()
                && let Some(window) = state.windows.get_mut(window_key)
            {
                window
                    .sub
                    .toasts
                    .push_success(toast_msg.trim().to_owned(), tx.clock(), Some(tx));
            }
            let active_doc = state
                .windows
                .get(window_key)
                .and_then(|w| w.pane.tabs().active())
                .and_then(|id| state.workspace.document_path(id))
                .map(|p| p.as_str().to_owned());
            Ok(serde_json::json!({
                "opened": raw_path,
                "workspace": state.has_workspace.then(|| state.workspace.root().display().to_string()),
                "active_document": active_doc,
            }))
        }
        "ui_focus" => {
            if let Some(rel) = args.get("path").and_then(serde_json::Value::as_str)
                && state.has_workspace
            {
                open_workspace_path(state, window_key, rel, false, tx)
                    .map_err(|err| ("open_failed".to_owned(), err.to_string()))?;
            }
            tx.focus_window(window_key);
            Ok(serde_json::json!({ "focused": true }))
        }
        "ui_save" => {
            let save_all = args
                .get("all")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            let target_path = args.get("path").and_then(serde_json::Value::as_str);
            let doc_ids: Vec<DocumentId> = if save_all {
                state
                    .workspace
                    .open_documents()
                    .filter_map(|(id, _)| {
                        state
                            .workspace
                            .document(id)
                            .is_some_and(pica_editor::DocumentSession::is_dirty)
                            .then_some(id)
                    })
                    .collect()
            } else if let Some(rel) = target_path {
                let resolved = state
                    .workspace
                    .resolve(rel)
                    .map_err(|err| ("invalid_path".to_owned(), err.to_string()))?;
                let id = state.workspace.find_open(&resolved).ok_or_else(|| {
                    (
                        "not_open".to_owned(),
                        format!("document is not open: {rel}"),
                    )
                })?;
                vec![id]
            } else {
                let id = state
                    .windows
                    .get(window_key)
                    .and_then(|w| w.pane.tabs().active())
                    .ok_or_else(|| {
                        (
                            "no_document".to_owned(),
                            "no active document to save".to_owned(),
                        )
                    })?;
                vec![id]
            };
            let mut saved_paths = Vec::new();
            for id in doc_ids {
                state
                    .workspace
                    .save_document(id)
                    .map_err(|err| ("save_failed".to_owned(), err.to_string()))?;
                if let Some(path) = state.workspace.document_path(id) {
                    saved_paths.push(path.as_str().to_owned());
                }
            }
            for window in state.windows.values_mut() {
                window.sub.files_panel.sync_open_documents(&state.workspace);
            }
            Ok(serde_json::json!({ "saved": saved_paths }))
        }
        "ui_close_tab" => {
            let force = args
                .get("force")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            let target_id = if let Some(rel) = args.get("path").and_then(serde_json::Value::as_str)
            {
                let resolved = state
                    .workspace
                    .resolve(rel)
                    .map_err(|err| ("invalid_path".to_owned(), err.to_string()))?;
                state.workspace.find_open(&resolved).ok_or_else(|| {
                    (
                        "not_open".to_owned(),
                        format!("document is not open: {rel}"),
                    )
                })?
            } else {
                state
                    .windows
                    .get(window_key)
                    .and_then(|w| w.pane.tabs().active())
                    .ok_or_else(|| {
                        (
                            "no_document".to_owned(),
                            "no active document tab to close".to_owned(),
                        )
                    })?
            };
            let dirty = state
                .workspace
                .document(target_id)
                .is_some_and(pica_editor::DocumentSession::is_dirty);
            if dirty && !force {
                return Err((
                    "unsaved_changes".to_owned(),
                    "document has unsaved changes; pass force=true or save first".to_owned(),
                ));
            }
            close_document_cleanly(state, window_key, target_id, force);
            for window in state.windows.values_mut() {
                window.sub.files_panel.sync_open_documents(&state.workspace);
            }
            Ok(serde_json::json!({ "closed": true }))
        }
        "ui_projection" => {
            let requested = args
                .get("mode")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("toggle");
            let doc_id = state
                .windows
                .get(window_key)
                .and_then(|w| w.pane.tabs().active())
                .ok_or_else(|| ("no_document".to_owned(), "no active document".to_owned()))?;
            let pane_id = state
                .windows
                .get(window_key)
                .and_then(|w| w.active_pane_id(doc_id))
                .ok_or_else(|| {
                    (
                        "no_pane".to_owned(),
                        "active document has no pane".to_owned(),
                    )
                })?;
            let next_policy = {
                let doc = state.workspace.document_mut(doc_id).ok_or_else(|| {
                    (
                        "no_document".to_owned(),
                        "active document missing".to_owned(),
                    )
                })?;
                let pane = doc.pane_mut(pane_id).ok_or_else(|| {
                    (
                        "no_pane".to_owned(),
                        "active document has no pane".to_owned(),
                    )
                })?;
                let current = pane.projection();
                let target = match requested {
                    "live" => pica_editor::ProjectionPolicy::LiveWysiwyg,
                    "raw" | "source" => pica_editor::ProjectionPolicy::RawSource,
                    "reading" | "readonly" | "read_only" | "lock" => {
                        pica_editor::ProjectionPolicy::Reading
                    }
                    "toggle" => match current {
                        pica_editor::ProjectionPolicy::LiveWysiwyg => {
                            pica_editor::ProjectionPolicy::RawSource
                        }
                        pica_editor::ProjectionPolicy::RawSource => {
                            pica_editor::ProjectionPolicy::Reading
                        }
                        pica_editor::ProjectionPolicy::Reading => {
                            pica_editor::ProjectionPolicy::LiveWysiwyg
                        }
                    },
                    other => {
                        return Err((
                            "invalid_argument".to_owned(),
                            format!(
                                "unknown projection mode `{other}` (expected live, raw, reading, or toggle)"
                            ),
                        ));
                    }
                };
                pane.set_projection(target);
                target
            };
            if let Some(window) = state.windows.get_mut(window_key) {
                window.snapshot_cache.borrow_mut().clear();
            }
            let label = match next_policy {
                pica_editor::ProjectionPolicy::LiveWysiwyg => "live",
                pica_editor::ProjectionPolicy::RawSource => "raw",
                pica_editor::ProjectionPolicy::Reading => "reading",
            };
            Ok(serde_json::json!({ "projection": label }))
        }
        "ui_reload_settings" => {
            {
                let mut session = state.settings_session().borrow_mut();
                if session.has_disk_path() {
                    session
                        .reload_from_disk()
                        .map_err(|err| ("settings_reload_failed".to_owned(), err.to_string()))?;
                } else if let Some(raw_toml) = args
                    .get("settings_toml")
                    .and_then(serde_json::Value::as_str)
                {
                    let parsed = pica_settings::Settings::from_toml(raw_toml)
                        .map_err(|err| ("invalid_settings".to_owned(), err.to_string()))?;
                    session
                        .apply_external_settings(parsed)
                        .map_err(|err| ("settings_reload_failed".to_owned(), err.to_string()))?;
                }
            }
            let applied = state.settings_session().borrow().applied().clone();
            let sans = applied.typography.font_family.as_deref().unwrap_or("Inter");
            let mono = applied
                .typography
                .mono_font_family
                .as_deref()
                .unwrap_or("ui-monospace");
            let desired_fonts = (sans.to_owned(), mono.to_owned());
            if (state.app.last_font_families.is_some() || sans != "Inter" || mono != "ui-monospace")
                && state.app.last_font_families.as_ref() != Some(&desired_fonts)
            {
                tx.set_font_families(sans, mono);
                state.app.last_font_families = Some(desired_fonts);
            }
            for window in state.windows.values_mut() {
                window.settings_panel.sync_from_session();
                window.snapshot_cache.borrow_mut().clear();
                window.sub.last_theme_key = None;
                window.sub.theme_epoch = window.sub.theme_epoch.saturating_add(1);
                state.app.islands.sync_theme_epoch(window.sub.theme_epoch);
            }
            let theme_name = match applied.appearance.theme {
                pica_settings::ThemeSetting::System => "system",
                pica_settings::ThemeSetting::Light => "light",
                pica_settings::ThemeSetting::Dark => "dark",
            };
            Ok(serde_json::json!({
                "reloaded": true,
                "theme": theme_name,
                "accent": applied.appearance.accent.slug(),
                "font_size": applied.typography.font_size,
                "line_height": applied.typography.line_height,
                "font_family": applied.typography.font_family,
                "mono_font_family": applied.typography.mono_font_family,
                "styles_customized": !applied.styles.is_empty(),
            }))
        }
        "ui_audit" => {
            let applied = state.settings_session().borrow().applied().clone();
            let window = state.windows.get(window_key);
            let sys_dark = window.is_some_and(|w| w.last_system_dark.get());
            let dark = crate::settings::resolved_dark(applied.appearance.theme, sys_dark);
            let theme = crate::settings_host::theme_for_settings(&applied, sys_dark);
            let sheet = crate::layout_engine::DocumentStyleSheet::resolve(
                theme,
                &applied.typography,
                &applied.styles,
            );
            let mut violations = Vec::new();
            for (name, block) in [
                ("paragraph", sheet.paragraph),
                ("h1", sheet.h1),
                ("h2", sheet.h2),
                ("h3", sheet.h3),
                ("h4", sheet.h4),
                ("quote", sheet.quote),
                ("code_block", sheet.code_block),
                ("table", sheet.table),
                ("math_block", sheet.math_block),
            ] {
                if !block.font.size.is_finite() || block.font.size <= 0.0 {
                    violations.push(format!(
                        "{name}: non-positive font size {}",
                        block.font.size
                    ));
                }
                if !block.font.line_px().is_finite() || block.font.line_px() < block.font.size + 2.0
                {
                    violations.push(format!(
                        "{name}: line_px {} too tight for font size {}",
                        block.font.line_px(),
                        block.font.size
                    ));
                }
                if block.margin_top < 0.0
                    || block.margin_bottom < 0.0
                    || block.padding_x < 0.0
                    || block.padding_y < 0.0
                    || block.border_left < 0.0
                    || block.border_bottom < 0.0
                    || block.radius < 0.0
                {
                    violations.push(format!("{name}: negative box geometry metric"));
                }
            }
            if sheet.h1.font.size < sheet.h2.font.size
                || sheet.h2.font.size < sheet.h3.font.size
                || sheet.h3.font.size < sheet.h4.font.size
            {
                violations.push(format!(
                    "heading hierarchy non-monotonic: h1={} h2={} h3={} h4={}",
                    sheet.h1.font.size, sheet.h2.font.size, sheet.h3.font.size, sheet.h4.font.size
                ));
            }
            let body_lh = sheet.paragraph.font.line_px();
            for (name, inline) in [
                ("strong", sheet.strong),
                ("emphasis", sheet.emphasis),
                ("inline_code", sheet.inline_code),
                ("link", sheet.link),
                ("strikethrough", sheet.strikethrough),
            ] {
                if !inline.font_scale.is_finite() || inline.font_scale <= 0.0 {
                    violations.push(format!("{name}: invalid font_scale {}", inline.font_scale));
                }
                let r = inline.safe_radius(body_lh);
                if !r.is_finite() || r < 0.0 || r > body_lh * 0.45 + 0.01 {
                    violations.push(format!("{name}: unsafe inline radius {r}"));
                }
            }

            let mut active_surface = "document".to_owned();
            let mut active_doc_path = None;
            let mut projection = None;
            let mut doc_blocks = 0_usize;
            let mut doc_bytes = 0_usize;
            let mut doc_dirty = false;
            let mut open_tabs = 0_usize;
            let mut pane_slots = 0_usize;
            let mut viewport_width = 0.0_f32;
            let mut viewport_height = 0.0_f32;
            let mut sidebar_width = 0.0_f32;
            let mut sidebar_collapsed = false;
            let mut theme_epoch = 0_u64;
            let mut problems_count = 0_usize;
            if let Some(w) = window {
                active_surface = match &w.sub.active_surface {
                    ActiveSurface::Document => "document".to_owned(),
                    ActiveSurface::FolderBrowser => "folders".to_owned(),
                    ActiveSurface::Pdf(p) => format!("pdf:{p}"),
                    ActiveSurface::Resource(p) => format!("resource:{p}"),
                    ActiveSurface::Problems => "problems".to_owned(),
                    ActiveSurface::Review => "review".to_owned(),
                    ActiveSurface::Settings => "settings".to_owned(),
                };
                open_tabs = w.pane.tabs().tabs().len();
                pane_slots = w.sub.dock.pane_count();
                viewport_width = w.sub.viewport_width;
                viewport_height = w.editor_scroll_rect.map_or(0.0, |r| r[3]);
                sidebar_width = w.sub.sidebar_width;
                sidebar_collapsed = w.sub.sidebar_collapsed;
                theme_epoch = w.sub.theme_epoch;
                problems_count = w.sub.problems.counts().total;
                if let Some(doc_id) = w.pane.tabs().active() {
                    active_doc_path = state
                        .workspace
                        .document_path(doc_id)
                        .map(|p| p.as_str().to_owned());
                    if let Some(doc) = state.workspace.document(doc_id) {
                        doc_blocks = doc.syntax().top_level_count();
                        doc_bytes = doc.text().len();
                        doc_dirty = doc.is_dirty();
                        if let Some(pid) = w.active_pane_id(doc_id)
                            && let Some(pane) = doc.pane(pid)
                        {
                            projection = Some(match pane.projection() {
                                pica_editor::ProjectionPolicy::LiveWysiwyg => "live",
                                pica_editor::ProjectionPolicy::RawSource => "raw",
                                pica_editor::ProjectionPolicy::Reading => "reading",
                            });
                        }
                    }
                }
            }
            let theme_name = match applied.appearance.theme {
                pica_settings::ThemeSetting::System => "system",
                pica_settings::ThemeSetting::Light => "light",
                pica_settings::ThemeSetting::Dark => "dark",
            };
            Ok(serde_json::json!({
                "live": true,
                "has_workspace": state.has_workspace,
                "workspace": state.has_workspace.then(|| state.workspace.root().display().to_string()),
                "active_surface": active_surface,
                "active_document": active_doc_path,
                "projection": projection,
                "viewport": {
                    "width": viewport_width,
                    "height": viewport_height,
                    "sidebar_width": sidebar_width,
                    "sidebar_collapsed": sidebar_collapsed,
                },
                "appearance": {
                    "theme": theme_name,
                    "dark": dark,
                    "accent": applied.appearance.accent.slug(),
                },
                "typography": {
                    "font_size": applied.typography.font_size,
                    "line_height": applied.typography.line_height,
                    "paragraph_spacing": applied.typography.paragraph_spacing,
                    "leaf_spacing": applied.typography.leaf_spacing,
                    "letter_spacing": applied.typography.letter_spacing,
                    "page_margin": applied.typography.page_margin,
                    "max_line_width": applied.typography.max_line_width,
                    "font_family": applied.typography.font_family,
                    "mono_font_family": applied.typography.mono_font_family,
                },
                "stylesheet": {
                    "body_size": sheet.paragraph.font.size,
                    "body_line_px": sheet.paragraph.font.line_px(),
                    "h1_size": sheet.h1.font.size,
                    "h1_line_px": sheet.h1.font.line_px(),
                    "h2_size": sheet.h2.font.size,
                    "h2_line_px": sheet.h2.font.line_px(),
                    "h3_size": sheet.h3.font.size,
                    "h3_line_px": sheet.h3.font.line_px(),
                    "styles_customized": !applied.styles.is_empty(),
                    "invariants_ok": violations.is_empty(),
                    "invariant_violations": violations,
                },
                "document": {
                    "blocks": doc_blocks,
                    "bytes": doc_bytes,
                    "dirty": doc_dirty,
                    "open_tabs": open_tabs,
                    "pane_slots": pane_slots,
                },
                "islands": {
                    "math_epoch": state.app.islands.math.ready_epoch(),
                    "highlight_epoch": state.app.islands.highlight.ready_epoch(),
                    "theme_epoch": theme_epoch,
                    "problems_count": problems_count,
                    "inline_changes": state.app.inline_review.total_count(),
                    "pending_proposals": state.workspace.mcp().proposals().count(),
                },
            }))
        }
        "ui_changes_list" => {
            let active_doc = state
                .windows
                .get(window_key)
                .and_then(|w| w.pane.tabs().active());
            let summary = state
                .app
                .inline_review
                .summary(&state.workspace, active_doc);
            let hunks: Vec<_> = state
                .app
                .inline_review
                .all_snapshots(&state.workspace)
                .into_iter()
                .map(|h| {
                    serde_json::json!({
                        "id": h.id,
                        "path": h.path.as_str(),
                        "client": h.client,
                        "start": h.range.start.get(),
                        "end": h.range.end.get(),
                        "before": h.before_text,
                        "after": h.after_text,
                        "unsaved_in_memory": h.unsaved_in_memory,
                    })
                })
                .collect();
            let files: Vec<_> = summary
                .files
                .iter()
                .map(|(_, path, count)| {
                    serde_json::json!({
                        "path": path.as_str(),
                        "count": count,
                    })
                })
                .collect();
            Ok(serde_json::json!({
                "total_hunks": summary.total_hunks,
                "total_files": summary.total_files,
                "clients": summary.clients,
                "files": files,
                "hunks": hunks,
            }))
        }
        "ui_changes_keep" => {
            let kept = if let Some(id) = args.get("id").and_then(serde_json::Value::as_u64) {
                usize::from(inline_review_keep_hunks(state, &[id]) > 0)
            } else if let Some(rel) = args.get("path").and_then(serde_json::Value::as_str) {
                let resolved = state
                    .workspace
                    .resolve(rel)
                    .map_err(|err| ("invalid_path".to_owned(), err.to_string()))?;
                let doc_id = state.workspace.find_open(&resolved).ok_or_else(|| {
                    (
                        "not_open".to_owned(),
                        format!("document is not open: {rel}"),
                    )
                })?;
                inline_review_keep_file(state, doc_id)
            } else {
                inline_review_keep_all(state)
            };
            Ok(serde_json::json!({
                "kept": kept,
                "remaining": state.app.inline_review.total_count(),
            }))
        }
        "ui_changes_revert" => {
            let reverted = if let Some(id) = args.get("id").and_then(serde_json::Value::as_u64) {
                inline_review_revert_hunks(state, &[id])
                    .map_err(|err| ("revert_failed".to_owned(), err))?
            } else if let Some(rel) = args.get("path").and_then(serde_json::Value::as_str) {
                let resolved = state
                    .workspace
                    .resolve(rel)
                    .map_err(|err| ("invalid_path".to_owned(), err.to_string()))?;
                let doc_id = state.workspace.find_open(&resolved).ok_or_else(|| {
                    (
                        "not_open".to_owned(),
                        format!("document is not open: {rel}"),
                    )
                })?;
                inline_review_revert_file(state, doc_id)
                    .map_err(|err| ("revert_failed".to_owned(), err))?
            } else {
                inline_review_revert_all(state).map_err(|err| ("revert_failed".to_owned(), err))?
            };
            Ok(serde_json::json!({
                "reverted": reverted,
                "remaining": state.app.inline_review.total_count(),
            }))
        }
        "ui_proposal_list" => {
            let manifests = state.workspace.mcp_mut().review_manifests();
            let items: Vec<_> = manifests.iter().map(serialize_manifest).collect();
            Ok(serde_json::json!({
                "count": items.len(),
                "proposals": items,
            }))
        }
        "ui_proposal_show" => {
            let id = args
                .get("id")
                .and_then(serde_json::Value::as_u64)
                .ok_or_else(|| {
                    (
                        "invalid_argument".to_owned(),
                        "ui_proposal_show requires numeric `id`".to_owned(),
                    )
                })?;
            let cursor = args.get("cursor").and_then(serde_json::Value::as_str);
            let page = state
                .workspace
                .mcp_mut()
                .review_preview_page(ProposalId::new(id), cursor)
                .map_err(|err| ("proposal_error".to_owned(), err.to_string()))?;
            let hunks: Vec<_> = page
                .hunks
                .iter()
                .map(|h| {
                    serde_json::json!({
                        "edit_index": h.edit_index,
                        "path": h.path,
                        "start": h.start.get(),
                        "before": h.before,
                        "after": h.after,
                        "before_complete": h.before_complete,
                        "after_complete": h.after_complete,
                    })
                })
                .collect();
            Ok(serde_json::json!({
                "manifest": serialize_manifest(&page.manifest),
                "hunks": hunks,
                "next_cursor": page.next_cursor,
            }))
        }
        "ui_proposal_accept" => {
            let id = args
                .get("id")
                .and_then(serde_json::Value::as_u64)
                .ok_or_else(|| {
                    (
                        "invalid_argument".to_owned(),
                        "ui_proposal_accept requires numeric `id`".to_owned(),
                    )
                })?;
            let proposal_id = ProposalId::new(id);
            let plan_hash = match args.get("plan_hash").and_then(serde_json::Value::as_str) {
                Some(h) => h.to_owned(),
                None => state
                    .workspace
                    .mcp_mut()
                    .review_manifests()
                    .into_iter()
                    .find(|m| m.id == proposal_id)
                    .map(|m| m.plan_hash)
                    .ok_or_else(|| ("not_found".to_owned(), format!("proposal {id} not found")))?,
            };
            let outcome = state
                .workspace
                .mcp_mut()
                .accept_proposal(proposal_id, &plan_hash)
                .map_err(|err| ("proposal_error".to_owned(), err.to_string()))?;
            drain_live_workspace_effects(state, window_key, tx);
            Ok(serde_json::json!({
                "accepted": id,
                "outcome": serialize_proposal_outcome(&outcome),
            }))
        }
        "ui_proposal_reject" => {
            let id = args
                .get("id")
                .and_then(serde_json::Value::as_u64)
                .ok_or_else(|| {
                    (
                        "invalid_argument".to_owned(),
                        "ui_proposal_reject requires numeric `id`".to_owned(),
                    )
                })?;
            state
                .workspace
                .mcp_mut()
                .reject_proposal(ProposalId::new(id))
                .map_err(|err| ("proposal_error".to_owned(), err.to_string()))?;
            drain_live_workspace_effects(state, window_key, tx);
            Ok(serde_json::json!({ "rejected": id }))
        }
        other => {
            sync_live_editor_context(state, window_key);
            let mode_override = match mode {
                Some(raw) => Some(parse_write_mode_override(raw).ok_or_else(|| {
                    (
                        "invalid_mode".to_owned(),
                        format!(
                            "unknown write mode `{raw}` (expected read-only, inline-review, review-required, or auto-apply)"
                        ),
                    )
                })?),
                None => None,
            };
            let caller = client.unwrap_or("pica-cli");
            let outcome =
                state
                    .workspace
                    .mcp_mut()
                    .execute_command(caller, other, args, mode_override);
            drain_live_workspace_effects(state, window_key, tx);
            outcome.map_err(|failure| (failure.code.as_str().to_owned(), failure.message))
        }
    }
}

pub(super) fn sync_windows_after_inline_review(state: &mut WorkbenchState, touched: &[DocumentId]) {
    let save_errors = state.app.inline_review.take_save_errors();
    for window in state.windows.values_mut() {
        window.snapshot_cache.borrow_mut().clear();
        window.sub.files_panel.sync_open_documents(&state.workspace);
        window.sub.problems.recompute_active_rows(&state.workspace);
        for &doc_id in touched {
            window
                .sub
                .problems
                .notify_document_changed(Some(doc_id), &state.workspace);
        }
        for (doc_id, err) in &save_errors {
            let path_str = state
                .workspace
                .document_path(*doc_id)
                .map(|p| p.as_str().to_owned());
            if matches!(err, pica_workspace::WorkspaceError::DiskChanged { .. }) {
                window.sub.autosave.mark_conflict(*doc_id);
            }
            window
                .sub
                .notifications
                .show_document(pica_workbench::notices::NoticeDraft {
                    document: Some(*doc_id),
                    kind: pica_workbench::notices::NoticeKind::Save,
                    severity: pica_workbench::notices::NoticeSeverity::Error,
                    path: path_str,
                    summary: crate::i18n::tr("save_state.failed"),
                    detail: err.to_string(),
                });
        }
    }
}

/// Keeps one or more inline Agent hunks by ID, persisting approved edits when a
/// document has no remaining unconfirmed hunks.
pub(crate) fn inline_review_keep_hunks(state: &mut WorkbenchState, ids: &[u64]) -> usize {
    let mut kept = 0_usize;
    let mut touched = Vec::new();
    for &id in ids {
        if let Some(doc_id) = state.app.inline_review.keep_hunk(&mut state.workspace, id) {
            kept += 1;
            if !touched.contains(&doc_id) {
                touched.push(doc_id);
            }
        }
    }
    if kept > 0 {
        sync_windows_after_inline_review(state, &touched);
    }
    kept
}

/// Reverts one or more inline Agent hunks by ID in reverse chronological order.
pub(crate) fn inline_review_revert_hunks(
    state: &mut WorkbenchState,
    ids: &[u64],
) -> Result<usize, String> {
    let mut sorted = ids.to_vec();
    sorted.sort_unstable_by(|a, b| b.cmp(a));
    let mut reverted = 0_usize;
    let mut touched = Vec::new();
    for id in sorted {
        let ts = state.next_timestamp();
        if let Some(doc_id) = state
            .app
            .inline_review
            .revert_hunk(&mut state.workspace, id, ts)?
        {
            reverted += 1;
            if !touched.contains(&doc_id) {
                touched.push(doc_id);
            }
        }
    }
    if reverted > 0 {
        sync_windows_after_inline_review(state, &touched);
    }
    Ok(reverted)
}

/// Keeps all inline Agent hunks in `doc_id`.
pub(crate) fn inline_review_keep_file(state: &mut WorkbenchState, doc_id: DocumentId) -> usize {
    let kept = state
        .app
        .inline_review
        .keep_file(&mut state.workspace, doc_id);
    if kept > 0 {
        sync_windows_after_inline_review(state, &[doc_id]);
    }
    kept
}

/// Reverts all inline Agent hunks in `doc_id`.
pub(crate) fn inline_review_revert_file(
    state: &mut WorkbenchState,
    doc_id: DocumentId,
) -> Result<usize, String> {
    let ts = state.next_timestamp();
    let reverted = state
        .app
        .inline_review
        .revert_file(&mut state.workspace, doc_id, ts)?;
    if reverted > 0 {
        sync_windows_after_inline_review(state, &[doc_id]);
    }
    Ok(reverted)
}

/// Keeps all pending inline Agent hunks across the entire workspace.
pub(crate) fn inline_review_keep_all(state: &mut WorkbenchState) -> usize {
    let docs: Vec<DocumentId> = state
        .app
        .inline_review
        .summary(&state.workspace, None)
        .files
        .into_iter()
        .map(|(id, _, _)| id)
        .collect();
    let kept = state.app.inline_review.keep_all(&mut state.workspace);
    if kept > 0 {
        sync_windows_after_inline_review(state, &docs);
    }
    kept
}

/// Reverts all pending inline Agent hunks across the entire workspace in one action.
pub(crate) fn inline_review_revert_all(state: &mut WorkbenchState) -> Result<usize, String> {
    let docs: Vec<DocumentId> = state
        .app
        .inline_review
        .summary(&state.workspace, None)
        .files
        .into_iter()
        .map(|(id, _, _)| id)
        .collect();
    let ts = state.next_timestamp();
    let reverted = state
        .app
        .inline_review
        .revert_all(&mut state.workspace, ts)?;
    if reverted > 0 {
        sync_windows_after_inline_review(state, &docs);
    }
    Ok(reverted)
}

/// Jumps to the next (`forward = true`) or previous pending inline Agent hunk,
/// opening its document tab when navigating across multiple edited files.
pub(crate) fn inline_review_navigate(
    state: &mut WorkbenchState,
    window_key: &str,
    forward: bool,
    tx: &mut Tx,
) -> bool {
    let active_doc = state
        .windows
        .get(window_key)
        .and_then(|w| w.pane.tabs().active());
    let Some((hunk_id, _, path, offset)) =
        state
            .app
            .inline_review
            .navigate(&state.workspace, active_doc, forward)
    else {
        return false;
    };
    if open_workspace_path(state, window_key, path.as_str(), false, tx).is_ok() {
        state.route(window_key, |w| {
            w.select_buffer_range(offset..offset, false);
        });
        crate::view::scroll_to_hunk_center(state, window_key, Some(hunk_id), tx);
        true
    } else {
        false
    }
}

/// Switches the inline diff presentation mode (`Inline` / `Split` / `Clean`) and
/// centers the active changed hunk in the middle of the viewport so the user never
/// loses their place when toggling comparison layouts.
pub(crate) fn inline_review_set_mode_and_center(
    state: &mut WorkbenchState,
    window_key: &str,
    mode: crate::agent_inline_review::InlineDiffViewMode,
    tx: &mut Tx,
) {
    state.app.inline_review.set_view_mode(mode);
    let active_doc = state
        .windows
        .get(window_key)
        .and_then(|w| w.active_document_id());
    let Some(doc_id) = active_doc else {
        return;
    };
    if let Some((hunk_id, range)) = state
        .app
        .inline_review
        .active_hunk_in_doc(&state.workspace, doc_id)
    {
        state.route(window_key, |w| {
            let caret_in_hunk = w
                .workspace
                .document(doc_id)
                .and_then(|d| w.window.active_pane_id(doc_id).and_then(|pid| d.pane(pid)))
                .is_some_and(|p| {
                    let head = p.selections().primary().head;
                    head >= range.start && head <= range.end
                });
            if !caret_in_hunk {
                w.select_buffer_range(range.start..range.start, false);
            }
        });
        crate::view::scroll_to_hunk_center(state, window_key, Some(hunk_id), tx);
    }
}

/// Opens Settings directly to the Backup & Sync section (or Official Plugins
/// if the `backup_sync` official plugin is currently disabled).
pub(crate) fn open_backup_section(state: &mut WorkbenchState, window_key: &str, _tx: &mut Tx) {
    let Some(window) = state.windows.get_mut(window_key) else {
        return;
    };
    window.sub.notifications.set_open(false);
    window.sub.tasks.set_open(false);
    let enabled = window
        .settings_panel
        .draft()
        .plugins
        .enabled(plugin_ids::BACKUP_SYNC);
    if enabled {
        window
            .settings_panel
            .set_active_section(Some(crate::settings_sections::SettingsSection::Backup));
        window.sub.sync_panel.set_visible(true);
    } else {
        window
            .settings_panel
            .set_active_section(Some(crate::settings_sections::SettingsSection::Plugins));
    }
    window.settings_panel.set_open(true);
    window.sub.active_surface = ActiveSurface::Settings;
    window
        .sub
        .dock
        .open_singleton(crate::dock::PaneTab::Settings);
}

/// Opens Settings directly to the Usage & Workspace Statistics section and
/// kicks off a fresh background workspace scan.
pub(crate) fn open_statistics_section(state: &mut WorkbenchState, window_key: &str, _tx: &mut Tx) {
    state.app.usage_tracker.tick_activity(Instant::now(), true);
    let Some(window) = state.windows.get_mut(window_key) else {
        return;
    };
    window.sub.notifications.set_open(false);
    window.sub.tasks.set_open(false);
    window.sub.workspace_stats.refresh();
    let active_id = window.pane.tabs().active();
    let active_doc_name = active_id
        .and_then(|id| state.workspace.document_path(id))
        .map(|p| p.file_name().to_owned());
    let active_doc_stats = active_id.and_then(|id| {
        let doc = state.workspace.document(id)?;
        Some(
            window
                .sub
                .doc_word_stats
                .get_or_compute_rope(id, doc.revision(), doc.text()),
        )
    });
    let snap = state.app.usage_tracker.snapshot(
        window.sub.workspace_stats.latest().cloned(),
        window.sub.workspace_stats.is_scanning(),
        window.sub.workspace_stats.is_gc_running(),
        window.sub.workspace_stats.is_collect_running(),
        window.sub.workspace_stats.is_empty_clean_running(),
        window.sub.workspace_stats.collect_progress().cloned(),
        window.settings_panel.media_collect_keep_originals(),
        active_doc_name,
        active_doc_stats,
    );
    window.settings_panel.set_usage_insights(snap);
    window
        .settings_panel
        .set_active_section(Some(crate::settings_sections::SettingsSection::Statistics));
    window.settings_panel.set_open(true);
    window.sub.active_surface = ActiveSurface::Settings;
    window
        .sub
        .dock
        .open_singleton(crate::dock::PaneTab::Settings);
}

/// Starts off-thread scattered-media consolidation into `.pica-assets/{images,audio,video}/`,
/// snapshotting open editor buffers so their rewrites apply through undoable transactions.
pub(crate) fn start_media_collection(
    state: &mut WorkbenchState,
    window_key: &str,
    disposition: pica_workspace::CollectDisposition,
) {
    let open_docs: Vec<(WorkspacePath, String)> = state
        .workspace
        .open_documents()
        .filter_map(|(id, path)| {
            let doc = state.workspace.document(id)?;
            Some((path.clone(), doc.text().to_string()))
        })
        .collect();
    if let Some(window) = state.windows.get_mut(window_key) {
        window.sub.workspace_stats.start_media_collect(
            pica_workspace::MANAGED_MEDIA_DIR.to_owned(),
            open_docs,
            disposition,
        );
    }
}

pub(super) fn media_collect_completion_toast(
    report: &pica_workspace::MediaCollectReport,
) -> ToastItem {
    if report.collected_files == 0
        && report.removed_empty_dirs == 0
        && report.cleaned_originals == 0
    {
        return ToastItem {
            severity: ToastSeverity::Info,
            title: crate::i18n::tr("media_vault.collect_toast_none"),
            description: None,
            action: None,
            duration_secs: None,
        };
    }
    let msg = if report.collected_files == 0 {
        crate::i18n::text(
            "media_vault.collect_toast_dirs_only",
            &[
                ("dirs".to_owned(), report.removed_empty_dirs.to_string()),
                ("files".to_owned(), report.cleaned_originals.to_string()),
            ],
            &format!(
                "Cleaned {} legacy media folders ({} leftover files moved to Trash).",
                report.removed_empty_dirs, report.cleaned_originals,
            ),
        )
    } else {
        crate::i18n::text(
            "media_vault.collect_toast_done",
            &[
                ("files".to_owned(), report.collected_files.to_string()),
                ("dedup".to_owned(), report.deduplicated_files.to_string()),
                ("notes".to_owned(), report.rewritten_notes.to_string()),
                ("links".to_owned(), report.rewritten_links.to_string()),
            ],
            &format!(
                "Consolidated {} media files ({} deduplicated) and rewrote {} links across {} notes.",
                report.collected_files,
                report.deduplicated_files,
                report.rewritten_links,
                report.rewritten_notes,
            ),
        )
    };
    let description = if report.warnings.is_empty() {
        None
    } else {
        Some(report.warnings.join(" · "))
    };
    ToastItem {
        severity: if report.warnings.is_empty() {
            ToastSeverity::Success
        } else {
            ToastSeverity::Warning
        },
        title: msg,
        description,
        action: None,
        duration_secs: None,
    }
}

/// Opens the Local History Timeline & Three-View Editorial Diff modal for the active document.
pub(crate) fn open_local_history_dialog(
    state: &mut WorkbenchState,
    window_key: &str,
    _tx: &mut Tx,
) {
    let Some(doc_id) = state
        .windows
        .get(window_key)
        .and_then(|w| w.pane.tabs().active())
    else {
        return;
    };
    let Some(rel_path) = state
        .workspace
        .document_path(doc_id)
        .map(|p| p.as_str().to_owned())
    else {
        return;
    };
    let Some(live_text) = state
        .workspace
        .document(doc_id)
        .map(|d| d.text().to_string())
    else {
        return;
    };
    if let Some(window) = state.windows.get_mut(window_key) {
        window
            .sub
            .local_history
            .ensure_baseline(&rel_path, &live_text);
        let snaps = window.sub.local_history.snapshots(&rel_path);
        // When the newest snapshot matches the current buffer and an older
        // version exists, pre-select the previous snapshot so the writer
        // immediately sees the diff instead of an empty "no changes" stage.
        let initial_id = if snaps.len() >= 2 && snaps[0].content == live_text {
            Some(snaps[1].id)
        } else {
            snaps.first().map(|s| s.id)
        };
        window.sub.history_ui.selected_id = initial_id;
        window.sub.history_ui.open = true;
    }
}

/// Handles user actions inside the Local History Timeline modal.
pub(crate) fn handle_history_action(
    state: &mut WorkbenchState,
    window_key: &str,
    action: crate::local_history::HistoryAction,
    tx: &mut Tx,
) {
    use crate::local_history::{HistoryAction, HistoryReason, commit_restore};

    match action {
        HistoryAction::Close => {
            if let Some(w) = state.windows.get_mut(window_key) {
                w.sub.history_ui.open = false;
            }
            tx.focus(crate::view::EDITOR_KEY, false);
        }
        HistoryAction::Select(id) => {
            if let Some(w) = state.windows.get_mut(window_key) {
                w.sub.history_ui.selected_id = Some(id);
            }
        }
        HistoryAction::SetMode(mode) => {
            if let Some(w) = state.windows.get_mut(window_key) {
                w.sub.history_ui.diff_mode = mode;
            }
        }
        HistoryAction::SaveManualSnapshot => {
            let Some(doc_id) = state
                .windows
                .get(window_key)
                .and_then(|w| w.pane.tabs().active())
            else {
                return;
            };
            let Some(rel_path) = state
                .workspace
                .document_path(doc_id)
                .map(|p| p.as_str().to_owned())
            else {
                return;
            };
            let Some(content) = state
                .workspace
                .document(doc_id)
                .map(|d| d.text().to_string())
            else {
                return;
            };
            if let Some(w) = state.windows.get_mut(window_key)
                && let Some(id) =
                    w.sub
                        .local_history
                        .record(&rel_path, &content, HistoryReason::Manual)
            {
                w.sub.history_ui.selected_id = Some(id);
            }
        }
        HistoryAction::RestoreHunk { live_range, before } => {
            let Some((doc_id, pane_id, read_only)) = state.windows.get(window_key).and_then(|w| {
                let doc_id = w.active_document_id()?;
                let pane_id = w.active_pane_id(doc_id);
                let ro = state
                    .workspace
                    .document(doc_id)
                    .and_then(|d| pane_id.and_then(|p| d.pane(p)))
                    .is_some_and(|p| p.projection() == pica_editor::ProjectionPolicy::Reading);
                Some((doc_id, pane_id, ro))
            }) else {
                return;
            };
            if read_only {
                return;
            }
            if let (Some(rel_path), Some(current_text)) = (
                state
                    .workspace
                    .document_path(doc_id)
                    .map(|p| p.as_str().to_owned()),
                state
                    .workspace
                    .document(doc_id)
                    .map(|d| d.text().to_string()),
            ) && let Some(w) = state.windows.get_mut(window_key)
            {
                let _ = w.sub.local_history.record(
                    &rel_path,
                    &current_text,
                    HistoryReason::BeforeRestore,
                );
            }
            let committed = state
                .workspace
                .document_mut(doc_id)
                .is_some_and(|doc| commit_restore(doc, pane_id, live_range, &before));
            if committed {
                sync_windows_after_inline_review(state, &[doc_id]);
                state.notify_document_mutated(window_key, doc_id);
            }
        }
        HistoryAction::RestoreFull(snap_id) => {
            let Some((doc_id, pane_id, read_only)) = state.windows.get(window_key).and_then(|w| {
                let doc_id = w.active_document_id()?;
                let pane_id = w.active_pane_id(doc_id);
                let ro = state
                    .workspace
                    .document(doc_id)
                    .and_then(|d| pane_id.and_then(|p| d.pane(p)))
                    .is_some_and(|p| p.projection() == pica_editor::ProjectionPolicy::Reading);
                Some((doc_id, pane_id, ro))
            }) else {
                return;
            };
            if read_only {
                return;
            }
            let Some(rel_path) = state
                .workspace
                .document_path(doc_id)
                .map(|p| p.as_str().to_owned())
            else {
                return;
            };
            let Some(snap_content) = state
                .windows
                .get(window_key)
                .and_then(|w| w.sub.local_history.find(&rel_path, snap_id))
                .map(|s| s.content.clone())
            else {
                return;
            };
            if let Some(current_text) = state
                .workspace
                .document(doc_id)
                .map(|d| d.text().to_string())
                && let Some(w) = state.windows.get_mut(window_key)
            {
                let _ = w.sub.local_history.record(
                    &rel_path,
                    &current_text,
                    HistoryReason::BeforeRestore,
                );
            }
            let committed = state.workspace.document_mut(doc_id).is_some_and(|doc| {
                let end = doc.text().end().get();
                commit_restore(doc, pane_id, 0..end, &snap_content)
            });
            if committed {
                sync_windows_after_inline_review(state, &[doc_id]);
                state.notify_document_mutated(window_key, doc_id);
            }
            if let Some(w) = state.windows.get_mut(window_key) {
                w.sub.history_ui.open = false;
            }
            tx.focus(crate::view::EDITOR_KEY, false);
        }
    }
}
