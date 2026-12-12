//! Save feedback, CLI/IPC control-plane command execution, inline review actions, and local history.

#[allow(unused_imports)]
use super::{
    commands_nav::*, mode_dock::*, poll::*, session_recovery::*, subsystems_dispatch::*, *,
};

type CliResult = Result<serde_json::Value, (String, String)>;

fn cli_err(code: &str, msg: impl Into<String>) -> (String, String) {
    (code.to_owned(), msg.into())
}

fn opt_str<'a>(args: &'a serde_json::Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(serde_json::Value::as_str)
}

fn opt_bool(args: &serde_json::Value, key: &str) -> bool {
    args.get(key)
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
}

fn req_u64(args: &serde_json::Value, key: &str, cmd: &str) -> Result<u64, (String, String)> {
    args.get(key)
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| {
            cli_err(
                "invalid_argument",
                format!("{cmd} requires numeric `{key}`"),
            )
        })
}

fn resolve_open_doc(state: &WorkbenchState, rel: &str) -> Result<DocumentId, (String, String)> {
    let resolved = state
        .workspace
        .resolve(rel)
        .map_err(|err| cli_err("invalid_path", err.to_string()))?;
    state
        .workspace
        .find_open(&resolved)
        .ok_or_else(|| cli_err("not_open", format!("document is not open: {rel}")))
}

fn active_surface_slug(surface: &ActiveSurface) -> String {
    match surface {
        ActiveSurface::Document => "document".to_owned(),
        ActiveSurface::FolderBrowser => "folders".to_owned(),
        ActiveSurface::Pdf(p) => format!("pdf:{p}"),
        ActiveSurface::Resource(p) => format!("resource:{p}"),
        ActiveSurface::Problems => "problems".to_owned(),
        ActiveSurface::Review => "review".to_owned(),
        ActiveSurface::Artifacts => "artifacts".to_owned(),
        ActiveSurface::Settings => "settings".to_owned(),
        ActiveSurface::SyntaxStudio => "syntax_studio".to_owned(),
    }
}

const fn projection_slug(policy: pica_editor::ProjectionPolicy) -> &'static str {
    match policy {
        pica_editor::ProjectionPolicy::LiveWysiwyg => "live",
        pica_editor::ProjectionPolicy::RawSource => "raw",
        pica_editor::ProjectionPolicy::Reading => "reading",
    }
}

const fn theme_slug(theme: pica_settings::ThemeSetting) -> &'static str {
    match theme {
        pica_settings::ThemeSetting::System => "system",
        pica_settings::ThemeSetting::Light => "light",
        pica_settings::ThemeSetting::Dark => "dark",
    }
}

fn active_doc_projection(
    state: &WorkbenchState,
    window: &crate::state::WindowState,
    doc_id: DocumentId,
) -> Option<&'static str> {
    let pid = window.active_pane_id(doc_id)?;
    let pane = state.workspace.document(doc_id)?.pane(pid)?;
    Some(projection_slug(pane.projection()))
}

/// Starts a non-blocking atomic save of the active document in `window_key` via
/// [`SaveFlow`]; completion updates save-error indicators,
/// [`NotificationCenterHost`], recovery drafts, Files dirty dots, and off-thread
/// local history inside `poll_all`.
pub(crate) fn save_active_document_with_feedback(
    state: &mut WorkbenchState,
    window_key: &str,
    tx: &mut Tx,
) {
    let _ = state.route(window_key, |w| w.start_save_active(tx));
}

/// Captures the active Markdown pane's selection state into `LiveWorkspace`
/// before dispatching a live CLI control-plane command (e.g. `editor_context`).
pub(super) fn sync_live_editor_context(state: &mut WorkbenchState, window_key: &str) {
    let active_snapshot = state
        .with_window(window_key, |window| {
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
        })
        .flatten();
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
/// (`RevealRequest`) from `LiveWorkspace` into every Rune window.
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
            if let Some(err) = &change.save_error {
                let msg = format!("{}: {err}", change.path);
                state.with_window_mut(window_key, |window| {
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
                });
            } else if let pica_buffer::TransactionOrigin::Agent { client } = &change.origin {
                state.with_window_mut(window_key, |window| {
                    let attribution =
                        pica_workbench::review_engine::AgentAttribution::from_client(client);
                    let actor = attribution.to_task_actor();
                    let file_name = change.path.file_name().to_owned();
                    let title =
                        crate::i18n::tr_fmt!("tasks.agent_edit_title", file => file_name.clone());
                    let edit_count = change.edits.len().max(1);
                    let detail =
                        crate::i18n::tr_fmt!("tasks.agent_edit_detail", count => edit_count);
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
                });
            }
        }
        tx.wake_at(now_clock + 5.05);
        let changed_paths: Vec<String> =
            changes.iter().map(|c| c.path.as_str().to_owned()).collect();
        state.publish_host_event(
            "review_updated",
            serde_json::json!({
                "paths": changed_paths,
                "inline_changes": state.app.inline_review.total_count(),
                "pending_proposals": state.workspace.mcp().proposals().count(),
            }),
        );
    }

    state.with_window_ctx(window_key, |ctx| {
        ctx.window
            .sub
            .review
            .notify_changed(ctx.workspace.mcp_mut());
    });

    if let Some(req) = reveal {
        changed = true;
        if open_workspace_path_for_reveal(state, window_key, req.path.as_str(), tx).is_ok() {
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

/// Returns `true` when `command` is a strictly read-only status/inspection
/// probe that can execute from `&WorkbenchState` inside
/// `AppHandle::update_if(|s, _| { ...; false })` with **zero extra UI redraws**.
#[must_use]
pub(crate) fn is_zero_redraw_probe_command(command: &str) -> bool {
    matches!(
        command,
        "ui_status" | "daemon_status" | "ui_audit" | "ui_changes_list" | "daemon_events"
    )
}

/// Computes a redacted read-only status snapshot purely from `&WorkbenchState`
/// without mutating UI state or triggering any redraw.
#[must_use]
pub(crate) fn read_only_status_snapshot(
    state: &WorkbenchState,
    window_key: &str,
) -> serde_json::Value {
    let raw = cli_ui_status_value(state, window_key);
    pica_ipc::redact_sensitive_json(&raw)
}

/// Executes a strictly read-only probe command from `&WorkbenchState` (zero redraws).
pub(crate) fn handle_zero_redraw_probe(
    state: &WorkbenchState,
    window_key: &str,
    workspace_hint: Option<&Path>,
    command: &str,
    args: &serde_json::Value,
) -> CliResult {
    if command == "ui_changes_list" {
        verify_workspace_alignment(state, workspace_hint)?;
    }
    let result = match command {
        "ui_status" | "daemon_status" => Ok(cli_ui_status_value(state, window_key)),
        "ui_audit" => cli_ui_audit(state, window_key),
        "ui_changes_list" => cli_ui_changes_list(state, window_key),
        "daemon_events" => Ok(cli_daemon_events(state, args)),
        other => Err(cli_err(
            "unsupported_probe",
            format!("command `{other}` is not a read-only probe"),
        )),
    };
    result.map(|val| pica_ipc::redact_sensitive_json(&val))
}

fn verify_workspace_alignment(
    state: &WorkbenchState,
    workspace_hint: Option<&Path>,
) -> Result<(), (String, String)> {
    if !state.has_workspace {
        return Err(cli_err(
            "no_workspace",
            "Pica desktop has no workspace open",
        ));
    }
    if let Some(hint) = workspace_hint {
        let active_root = canonical_path_lossy(state.workspace.root());
        let requested = canonical_path_lossy(hint);
        if requested != active_root {
            return Err(cli_err(
                "workspace_mismatch",
                format!(
                    "desktop workspace is {}, requested {}",
                    active_root.display(),
                    requested.display()
                ),
            ));
        }
    }
    Ok(())
}

/// Dispatches a live CLI control-plane command against the running desktop's
/// canonical [`LiveWorkspace`] and Rune window chrome.
#[cfg_attr(not(test), allow(dead_code))]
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
) -> CliResult {
    handle_cli_command_tracked(
        state,
        window_key,
        workspace_hint,
        command,
        args,
        client,
        mode,
        tx,
    )
    .0
}

/// Like [`handle_cli_command`], returning `(result, ui_mutated)` so read-only
/// probes return `false` to `AppHandle::update_if` / `poll` and trigger zero
/// extra UI redraws.
#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_cli_command_tracked(
    state: &mut WorkbenchState,
    window_key: &str,
    workspace_hint: Option<&Path>,
    command: &str,
    args: serde_json::Value,
    client: Option<&str>,
    mode: Option<&str>,
    tx: &mut Tx,
) -> (CliResult, bool) {
    if is_zero_redraw_probe_command(command) {
        return (
            handle_zero_redraw_probe(state, window_key, workspace_hint, command, &args),
            false,
        );
    }

    // Lifecycle & workspace-agnostic control commands.
    match command {
        "daemon_stop" | "ui_quit" | "shutdown" | "stop" => {
            flush_session_now(state, window_key);
            tx.quit();
            return (
                Ok(serde_json::json!({
                    "stopped": true,
                    "pid": std::process::id(),
                    "host_mode": state.app.host_mode.as_str(),
                })),
                false,
            );
        }
        "daemon_warm" => {
            return cli_daemon_warm(state, window_key, workspace_hint, tx);
        }
        _ => {}
    }

    // Verify workspace alignment unless inspecting status/audit, reloading settings, or opening/focusing.
    if !matches!(
        command,
        "ui_status"
            | "daemon_status"
            | "daemon_events"
            | "ui_open"
            | "ui_focus"
            | "ui_audit"
            | "ui_reload_settings"
    ) && let Err(err) = verify_workspace_alignment(state, workspace_hint)
    {
        return (Err(err), false);
    }

    let (result, ui_mutated) = match command {
        "ui_open" => (
            cli_ui_open(state, window_key, workspace_hint, &args, tx),
            true,
        ),
        "ui_focus" => (cli_ui_focus(state, window_key, &args, tx), true),
        "ui_save" => (cli_ui_save(state, window_key, &args), true),
        "ui_close_tab" => (cli_ui_close_tab(state, window_key, &args), true),
        "ui_projection" => (cli_ui_projection(state, window_key, &args), true),
        "ui_reload_settings" => (cli_ui_reload_settings(state, &args, tx), true),
        "ui_changes_keep" => (cli_ui_changes_apply(state, &args, true), true),
        "ui_changes_revert" => (cli_ui_changes_apply(state, &args, false), true),
        "ui_proposal_list" => (cli_ui_proposal_list(state), false),
        "ui_proposal_show" => (cli_ui_proposal_show(state, &args), false),
        "ui_proposal_accept" => (cli_ui_proposal_accept(state, window_key, &args, tx), true),
        "ui_proposal_reject" => (cli_ui_proposal_reject(state, window_key, &args, tx), true),
        other => cli_mcp_command_tracked(state, window_key, other, args, client, mode, tx),
    };
    (
        result.map(|val| pica_ipc::redact_sensitive_json(&val)),
        ui_mutated,
    )
}

fn cli_daemon_events(state: &WorkbenchState, args: &serde_json::Value) -> serde_json::Value {
    let since = args
        .get("since")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let events: Vec<serde_json::Value> = state
        .app
        .desktop_events
        .iter()
        .filter(|(seq, _)| *seq > since)
        .map(|(_, payload)| payload.clone())
        .collect();
    serde_json::json!({
        "events": events,
        "latest_seq": state.app.latest_event_seq,
    })
}

fn cli_daemon_warm(
    state: &mut WorkbenchState,
    window_key: &str,
    workspace_hint: Option<&Path>,
    tx: &mut Tx,
) -> (CliResult, bool) {
    let Some(target) = workspace_hint else {
        return (
            Err(cli_err(
                "invalid_argument",
                "daemon_warm requires a workspace path",
            )),
            false,
        );
    };
    let mut mutated = false;
    if !state.has_workspace {
        open_recent_path(state, window_key, target, tx);
        mutated = true;
    } else {
        let active_root = canonical_path_lossy(state.workspace.root());
        let requested = canonical_path_lossy(target);
        if requested != active_root {
            return (
                Err(cli_err(
                    "workspace_mismatch",
                    format!(
                        "desktop workspace is {}, requested {}",
                        active_root.display(),
                        requested.display()
                    ),
                )),
                false,
            );
        }
    }
    let mut status = read_only_status_snapshot(state, window_key);
    if let Some(obj) = status.as_object_mut() {
        obj.insert("warmed".to_owned(), serde_json::Value::Bool(true));
    }
    (Ok(status), mutated)
}

fn cli_ui_status_value(state: &WorkbenchState, window_key: &str) -> serde_json::Value {
    let active_root = state
        .has_workspace
        .then(|| state.workspace.root().display().to_string());
    let mut active_surface = "document".to_owned();
    let mut active_doc_path = None;
    let mut active_doc_dirty = false;
    let mut projection = None;
    let mut open_tabs = Vec::new();
    if let Some(window) = state.windows.get(window_key) {
        active_surface = active_surface_slug(&window.sub.active_surface);
        if let Some(doc_id) = window.pane.tabs().active() {
            active_doc_path = state
                .workspace
                .document_path(doc_id)
                .map(|p| p.as_str().to_owned());
            if let Some(doc) = state.workspace.document(doc_id) {
                active_doc_dirty = doc.is_dirty();
                projection = active_doc_projection(state, window, doc_id);
            }
        }
        for id in window.pane.tabs().tabs() {
            if let Some(path) = state.workspace.document_path(*id) {
                let dirty = state
                    .workspace
                    .document(*id)
                    .is_some_and(pica_editor::DocumentSession::is_dirty);
                open_tabs.push(serde_json::json!({ "path": path.as_str(), "dirty": dirty }));
            }
        }
    }
    let write_mode = match state.applied_settings(window_key).mcp.write_mode {
        pica_settings::McpWriteMode::ReadOnly => "read-only",
        pica_settings::McpWriteMode::InlineReview => "inline-review",
        pica_settings::McpWriteMode::ReviewRequired => "review-required",
        pica_settings::McpWriteMode::AutoApply => "auto-apply",
    };
    let mut commands = vec![
        "ui_status",
        "daemon_status",
        "daemon_warm",
        "daemon_events",
        "daemon_stop",
        "ui_quit",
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
    let workspaces: Vec<String> = active_root.iter().cloned().collect();
    let cached_documents = state.workspace.open_documents().count();
    let http_port = state
        .app
        .single_instance
        .as_ref()
        .and_then(SingleInstanceHost::http_port);
    let http_discovery = state
        .app
        .single_instance
        .as_ref()
        .and_then(SingleInstanceHost::http_discovery_path)
        .map(|p| p.display().to_string());
    let ipc_dir = state
        .app
        .single_instance
        .as_ref()
        .and_then(SingleInstanceHost::ipc_dir)
        .map(|p| p.display().to_string());
    serde_json::json!({
        "live": true,
        "running": true,
        "shared_desktop_host": true,
        "host_mode": state.app.host_mode.as_str(),
        "window_visible": state.app.main_window_visible,
        "dock_icon_visible": state.app.dock_icon_visible,
        "keep_running_on_close": state.should_keep_running_on_close(),
        "pid": std::process::id(),
        "uptime_secs": state.app.started_at.elapsed().as_secs(),
        "ipc_dir": ipc_dir,
        "http_port": http_port,
        "http_discovery": http_discovery,
        "has_workspace": state.has_workspace,
        "workspace": active_root,
        "workspaces": workspaces,
        "cached_documents": cached_documents,
        "active_surface": active_surface,
        "active_document": active_doc_path,
        "active_document_dirty": active_doc_dirty,
        "projection": projection,
        "open_tabs": open_tabs,
        "inline_changes": state.app.inline_review.total_count(),
        "pending_proposals": state.workspace.mcp().proposals().count(),
        "write_mode": write_mode,
        "agent_read_only": write_mode == "read-only",
        "commands": commands,
    })
}

fn cli_ui_open(
    state: &mut WorkbenchState,
    window_key: &str,
    workspace_hint: Option<&Path>,
    args: &serde_json::Value,
    tx: &mut Tx,
) -> CliResult {
    let raw_path = opt_str(args, "path").ok_or_else(|| {
        cli_err(
            "invalid_argument",
            "ui_open requires a string `path` argument",
        )
    })?;
    let path = Path::new(raw_path);
    if path.is_absolute() {
        open_recent_path(state, window_key, path, tx);
    } else if state.has_workspace {
        open_workspace_path(state, window_key, raw_path, false, tx)
            .map_err(|err| cli_err("open_failed", err.to_string()))?;
    } else if let Some(hint) = workspace_hint {
        open_recent_path(state, window_key, &hint.join(path), tx);
    } else {
        return Err(cli_err(
            "no_workspace",
            "relative path requires an open workspace or --workspace",
        ));
    }
    state.ensure_primary_window_visible(tx);
    tx.focus_window(window_key);
    if let Some(toast_msg) = opt_str(args, "toast").filter(|s| !s.trim().is_empty()) {
        state.toast_success(window_key, toast_msg.trim().to_owned(), tx);
    }
    let active_doc = state
        .active_doc_id(window_key)
        .and_then(|id| state.workspace.document_path(id))
        .map(|p| p.as_str().to_owned());
    Ok(serde_json::json!({
        "opened": raw_path,
        "workspace": state.has_workspace.then(|| state.workspace.root().display().to_string()),
        "active_document": active_doc,
    }))
}

fn cli_ui_focus(
    state: &mut WorkbenchState,
    window_key: &str,
    args: &serde_json::Value,
    tx: &mut Tx,
) -> CliResult {
    if let Some(rel) = opt_str(args, "path")
        && state.has_workspace
    {
        open_workspace_path(state, window_key, rel, false, tx)
            .map_err(|err| cli_err("open_failed", err.to_string()))?;
    }
    state.ensure_primary_window_visible(tx);
    tx.focus_window(window_key);
    Ok(serde_json::json!({ "focused": true }))
}

fn cli_ui_save(
    state: &mut WorkbenchState,
    window_key: &str,
    args: &serde_json::Value,
) -> CliResult {
    let doc_ids: Vec<DocumentId> = if opt_bool(args, "all") {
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
    } else if let Some(rel) = opt_str(args, "path") {
        vec![resolve_open_doc(state, rel)?]
    } else {
        vec![
            state
                .active_doc_id(window_key)
                .ok_or_else(|| cli_err("no_document", "no active document to save"))?,
        ]
    };
    let mut saved_paths = Vec::new();
    for id in doc_ids {
        state
            .workspace
            .save_document(id)
            .map_err(|err| cli_err("save_failed", err.to_string()))?;
        if let Some(path) = state.workspace.document_path(id) {
            saved_paths.push(path.as_str().to_owned());
        }
    }
    for window in state.windows.values_mut() {
        window.sub.files_panel.sync_open_documents(&state.workspace);
    }
    if !saved_paths.is_empty() {
        state.publish_host_event(
            "document_saved",
            serde_json::json!({ "paths": saved_paths }),
        );
    }
    Ok(serde_json::json!({ "saved": saved_paths }))
}

fn cli_ui_close_tab(
    state: &mut WorkbenchState,
    window_key: &str,
    args: &serde_json::Value,
) -> CliResult {
    let force = opt_bool(args, "force");
    let target_id = if let Some(rel) = opt_str(args, "path") {
        resolve_open_doc(state, rel)?
    } else {
        state
            .active_doc_id(window_key)
            .ok_or_else(|| cli_err("no_document", "no active document tab to close"))?
    };
    let dirty = state
        .workspace
        .document(target_id)
        .is_some_and(pica_editor::DocumentSession::is_dirty);
    if dirty && !force {
        return Err(cli_err(
            "unsaved_changes",
            "document has unsaved changes; pass force=true or save first",
        ));
    }
    close_document_cleanly(state, window_key, target_id, force);
    for window in state.windows.values_mut() {
        window.sub.files_panel.sync_open_documents(&state.workspace);
    }
    Ok(serde_json::json!({ "closed": true }))
}

fn cli_ui_projection(
    state: &mut WorkbenchState,
    window_key: &str,
    args: &serde_json::Value,
) -> CliResult {
    let requested = opt_str(args, "mode").unwrap_or("toggle");
    let doc_id = state
        .active_doc_id(window_key)
        .ok_or_else(|| cli_err("no_document", "no active document"))?;
    let pane_id = state
        .with_window(window_key, |w| w.active_pane_id(doc_id))
        .flatten()
        .ok_or_else(|| cli_err("no_pane", "active document has no pane"))?;
    let next_policy = {
        let doc = state
            .workspace
            .document_mut(doc_id)
            .ok_or_else(|| cli_err("no_document", "active document missing"))?;
        let pane = doc
            .pane_mut(pane_id)
            .ok_or_else(|| cli_err("no_pane", "active document has no pane"))?;
        let target = match requested {
            "live" => pica_editor::ProjectionPolicy::LiveWysiwyg,
            "raw" | "source" => pica_editor::ProjectionPolicy::RawSource,
            "reading" | "readonly" | "read_only" | "lock" => pica_editor::ProjectionPolicy::Reading,
            "toggle" => match pane.projection() {
                pica_editor::ProjectionPolicy::LiveWysiwyg => {
                    pica_editor::ProjectionPolicy::RawSource
                }
                pica_editor::ProjectionPolicy::RawSource => pica_editor::ProjectionPolicy::Reading,
                pica_editor::ProjectionPolicy::Reading => {
                    pica_editor::ProjectionPolicy::LiveWysiwyg
                }
            },
            other => {
                return Err(cli_err(
                    "invalid_argument",
                    format!(
                        "unknown projection mode `{other}` (expected live, raw, reading, or toggle)"
                    ),
                ));
            }
        };
        pane.set_projection(target);
        target
    };
    state.with_window_mut(window_key, |w| w.snapshot_cache.borrow_mut().clear());
    Ok(serde_json::json!({ "projection": projection_slug(next_policy) }))
}

fn cli_ui_reload_settings(
    state: &mut WorkbenchState,
    args: &serde_json::Value,
    tx: &mut Tx,
) -> CliResult {
    {
        let mut session = state.settings_session().borrow_mut();
        if session.has_disk_path() {
            session
                .reload_from_disk()
                .map_err(|err| cli_err("settings_reload_failed", err.to_string()))?;
        } else if let Some(raw_toml) = opt_str(args, "settings_toml") {
            let parsed = pica_settings::Settings::from_toml(raw_toml)
                .map_err(|err| cli_err("invalid_settings", err.to_string()))?;
            session
                .apply_external_settings(parsed)
                .map_err(|err| cli_err("settings_reload_failed", err.to_string()))?;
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
        if !window.syntax_studio.is_dirty() {
            let ws_rules = window.sub.workspace_custom_syntax.clone();
            window.syntax_studio.sync_baselines(&applied, &ws_rules);
        }
        window.snapshot_cache.borrow_mut().clear();
        window.sub.last_theme_key = None;
        window.sub.theme_epoch = window.sub.theme_epoch.saturating_add(1);
        state.app.islands.sync_theme_epoch(window.sub.theme_epoch);
    }
    Ok(serde_json::json!({
        "reloaded": true,
        "theme": theme_slug(applied.appearance.theme),
        "accent": applied.appearance.accent.slug(),
        "font_size": applied.typography.font_size,
        "line_height": applied.typography.line_height,
        "font_family": applied.typography.font_family,
        "mono_font_family": applied.typography.mono_font_family,
        "styles_customized": !applied.styles.is_empty(),
    }))
}

fn cli_ui_audit(state: &WorkbenchState, window_key: &str) -> CliResult {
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
        if !block.font.line_px().is_finite() || block.font.line_px() < block.font.size + 2.0 {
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
    let (mut doc_blocks, mut doc_bytes, mut doc_dirty) = (0_usize, 0_usize, false);
    let (mut open_tabs, mut pane_slots, mut theme_epoch, mut problems_count) =
        (0_usize, 0_usize, 0_u64, 0_usize);
    let (mut viewport_width, mut viewport_height, mut sidebar_width, mut sidebar_collapsed) =
        (0.0_f32, 0.0_f32, 0.0_f32, false);
    if let Some(w) = window {
        active_surface = active_surface_slug(&w.sub.active_surface);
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
                projection = active_doc_projection(state, w, doc_id);
            }
        }
    }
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
            "theme": theme_slug(applied.appearance.theme),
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
            "agent_read_only": applied.mcp.write_mode == pica_settings::McpWriteMode::ReadOnly,
        },
    }))
}

fn cli_ui_changes_list(state: &WorkbenchState, window_key: &str) -> CliResult {
    let active_doc = state.active_doc_id(window_key);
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
        .map(|(_, path, count)| serde_json::json!({ "path": path.as_str(), "count": count }))
        .collect();
    Ok(serde_json::json!({
        "total_hunks": summary.total_hunks,
        "total_files": summary.total_files,
        "clients": summary.clients,
        "files": files,
        "hunks": hunks,
    }))
}

fn cli_ui_changes_apply(
    state: &mut WorkbenchState,
    args: &serde_json::Value,
    keep: bool,
) -> CliResult {
    let count = if let Some(id) = args.get("id").and_then(serde_json::Value::as_u64) {
        if keep {
            usize::from(inline_review_keep_hunks(state, &[id]) > 0)
        } else {
            inline_review_revert_hunks(state, &[id]).map_err(|err| cli_err("revert_failed", err))?
        }
    } else if let Some(rel) = opt_str(args, "path") {
        let doc_id = resolve_open_doc(state, rel)?;
        if keep {
            inline_review_keep_file(state, doc_id)
        } else {
            inline_review_revert_file(state, doc_id).map_err(|err| cli_err("revert_failed", err))?
        }
    } else if keep {
        inline_review_keep_all(state)
    } else {
        inline_review_revert_all(state).map_err(|err| cli_err("revert_failed", err))?
    };
    let field = if keep { "kept" } else { "reverted" };
    if count > 0 {
        state.publish_host_event(
            "review_updated",
            serde_json::json!({
                "action": field,
                "count": count,
                "remaining": state.app.inline_review.total_count(),
            }),
        );
    }
    Ok(serde_json::json!({
        field: count,
        "remaining": state.app.inline_review.total_count(),
    }))
}

fn cli_ui_proposal_list(state: &mut WorkbenchState) -> CliResult {
    let manifests = state.workspace.mcp_mut().review_manifests();
    let items: Vec<_> = manifests.iter().map(serialize_manifest).collect();
    Ok(serde_json::json!({ "count": items.len(), "proposals": items }))
}

fn cli_ui_proposal_show(state: &mut WorkbenchState, args: &serde_json::Value) -> CliResult {
    let id = req_u64(args, "id", "ui_proposal_show")?;
    let cursor = opt_str(args, "cursor");
    let page = state
        .workspace
        .mcp_mut()
        .review_preview_page(ProposalId::new(id), cursor)
        .map_err(|err| cli_err("proposal_error", err.to_string()))?;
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

fn cli_ui_proposal_accept(
    state: &mut WorkbenchState,
    window_key: &str,
    args: &serde_json::Value,
    tx: &mut Tx,
) -> CliResult {
    let id = req_u64(args, "id", "ui_proposal_accept")?;
    let proposal_id = ProposalId::new(id);
    let plan_hash = match opt_str(args, "plan_hash") {
        Some(h) => h.to_owned(),
        None => state
            .workspace
            .mcp_mut()
            .review_manifests()
            .into_iter()
            .find(|m| m.id == proposal_id)
            .map(|m| m.plan_hash)
            .ok_or_else(|| cli_err("not_found", format!("proposal {id} not found")))?,
    };
    let outcome = state
        .workspace
        .mcp_mut()
        .accept_proposal(proposal_id, &plan_hash)
        .map_err(|err| cli_err("proposal_error", err.to_string()))?;
    drain_live_workspace_effects(state, window_key, tx);
    state.publish_host_event(
        "proposal_accepted",
        serde_json::json!({
            "proposal_id": id,
            "pending_proposals": state.workspace.mcp().proposals().count(),
        }),
    );
    Ok(serde_json::json!({
        "accepted": id,
        "outcome": serialize_proposal_outcome(&outcome),
    }))
}

fn cli_ui_proposal_reject(
    state: &mut WorkbenchState,
    window_key: &str,
    args: &serde_json::Value,
    tx: &mut Tx,
) -> CliResult {
    let id = req_u64(args, "id", "ui_proposal_reject")?;
    state
        .workspace
        .mcp_mut()
        .reject_proposal(ProposalId::new(id))
        .map_err(|err| cli_err("proposal_error", err.to_string()))?;
    drain_live_workspace_effects(state, window_key, tx);
    state.publish_host_event(
        "proposal_rejected",
        serde_json::json!({
            "proposal_id": id,
            "pending_proposals": state.workspace.mcp().proposals().count(),
        }),
    );
    Ok(serde_json::json!({ "rejected": id }))
}

fn is_mutating_mcp_command(command: &str) -> bool {
    matches!(
        command,
        "doc_apply_edits"
            | "doc_edit"
            | "doc_write"
            | "doc_edit_section"
            | "doc_create"
            | "doc_rename"
            | "doc_export"
            | "doc_update_frontmatter"
            | "doc_apply_quickfix"
            | "doc_apply_lint_fixes"
            | "doc_edit_table"
            | "workspace_apply_safe_fixes"
    )
}

fn cli_mcp_command_tracked(
    state: &mut WorkbenchState,
    window_key: &str,
    command: &str,
    args: serde_json::Value,
    client: Option<&str>,
    mode: Option<&str>,
    tx: &mut Tx,
) -> (CliResult, bool) {
    sync_live_editor_context(state, window_key);
    let mode_override = match mode {
        Some(raw) => match parse_write_mode_override(raw) {
            Some(parsed) => Some(parsed),
            None => {
                return (
                    Err(cli_err(
                        "invalid_mode",
                        format!(
                            "unknown write mode `{raw}` (expected read-only, inline-review, review-required, or auto-apply)"
                        ),
                    )),
                    false,
                );
            }
        },
        None => None,
    };
    let agent_read_only =
        state.applied_settings(window_key).mcp.write_mode == pica_settings::McpWriteMode::ReadOnly;
    if agent_read_only && is_mutating_mcp_command(command) && !opt_bool(&args, "dry_run") {
        return (
            Err(cli_err(
                "write_forbidden",
                format!(
                    "Agent Read-Only Safety Lock is enabled: mutating command `{command}` is blocked"
                ),
            )),
            false,
        );
    }
    let effective_override = if agent_read_only {
        Some(pica_mcp::WriteMode::ReadOnly)
    } else {
        mode_override
    };
    let caller = client.unwrap_or("pica-cli");
    let before_proposals = state.workspace.mcp().proposals().count();
    let outcome =
        state
            .workspace
            .mcp_mut()
            .execute_command(caller, command, args, effective_override);
    let ui_mutated = drain_live_workspace_effects(state, window_key, tx);
    let after_proposals = state.workspace.mcp().proposals().count();
    let proposals_changed = after_proposals != before_proposals;
    if proposals_changed {
        state.publish_host_event(
            "review_updated",
            serde_json::json!({
                "pending_proposals": after_proposals,
                "inline_changes": state.app.inline_review.total_count(),
            }),
        );
    }
    (
        outcome.map_err(|failure| (failure.code.as_str().to_owned(), failure.message)),
        ui_mutated || proposals_changed,
    )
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

enum InlineReviewScope<'a> {
    Hunks(&'a [u64]),
    File(DocumentId),
    All,
}

fn apply_inline_review(
    state: &mut WorkbenchState,
    scope: InlineReviewScope<'_>,
    keep: bool,
) -> Result<usize, String> {
    let (count, touched) = match scope {
        InlineReviewScope::Hunks(ids) => {
            let mut order = ids.to_vec();
            if !keep {
                order.sort_unstable_by(|a, b| b.cmp(a));
            }
            let mut count = 0_usize;
            let mut touched = Vec::new();
            for id in order {
                let doc = if keep {
                    state.app.inline_review.keep_hunk(&mut state.workspace, id)
                } else {
                    let ts = state.next_timestamp();
                    state
                        .app
                        .inline_review
                        .revert_hunk(&mut state.workspace, id, ts)?
                };
                if let Some(doc_id) = doc {
                    count += 1;
                    if !touched.contains(&doc_id) {
                        touched.push(doc_id);
                    }
                }
            }
            (count, touched)
        }
        InlineReviewScope::File(doc_id) => {
            let count = if keep {
                state
                    .app
                    .inline_review
                    .keep_file(&mut state.workspace, doc_id)
            } else {
                let ts = state.next_timestamp();
                state
                    .app
                    .inline_review
                    .revert_file(&mut state.workspace, doc_id, ts)?
            };
            (count, vec![doc_id])
        }
        InlineReviewScope::All => {
            let docs: Vec<DocumentId> = state
                .app
                .inline_review
                .summary(&state.workspace, None)
                .files
                .into_iter()
                .map(|(id, _, _)| id)
                .collect();
            let count = if keep {
                state.app.inline_review.keep_all(&mut state.workspace)
            } else {
                let ts = state.next_timestamp();
                state
                    .app
                    .inline_review
                    .revert_all(&mut state.workspace, ts)?
            };
            (count, docs)
        }
    };
    if count > 0 {
        sync_windows_after_inline_review(state, &touched);
    }
    Ok(count)
}

/// Keeps one or more inline Agent hunks by ID, persisting approved edits when a
/// document has no remaining unconfirmed hunks.
pub(crate) fn inline_review_keep_hunks(state: &mut WorkbenchState, ids: &[u64]) -> usize {
    apply_inline_review(state, InlineReviewScope::Hunks(ids), true).unwrap_or(0)
}

/// Reverts one or more inline Agent hunks by ID in reverse chronological order.
pub(crate) fn inline_review_revert_hunks(
    state: &mut WorkbenchState,
    ids: &[u64],
) -> Result<usize, String> {
    apply_inline_review(state, InlineReviewScope::Hunks(ids), false)
}

/// Keeps all inline Agent hunks in `doc_id`.
pub(crate) fn inline_review_keep_file(state: &mut WorkbenchState, doc_id: DocumentId) -> usize {
    apply_inline_review(state, InlineReviewScope::File(doc_id), true).unwrap_or(0)
}

/// Reverts all inline Agent hunks in `doc_id`.
pub(crate) fn inline_review_revert_file(
    state: &mut WorkbenchState,
    doc_id: DocumentId,
) -> Result<usize, String> {
    apply_inline_review(state, InlineReviewScope::File(doc_id), false)
}

/// Keeps all pending inline Agent hunks across the entire workspace.
pub(crate) fn inline_review_keep_all(state: &mut WorkbenchState) -> usize {
    apply_inline_review(state, InlineReviewScope::All, true).unwrap_or(0)
}

/// Reverts all pending inline Agent hunks across the entire workspace in one action.
pub(crate) fn inline_review_revert_all(state: &mut WorkbenchState) -> Result<usize, String> {
    apply_inline_review(state, InlineReviewScope::All, false)
}

/// Jumps to the next (`forward = true`) or previous pending inline Agent hunk,
/// opening its document tab when navigating across multiple edited files.
pub(crate) fn inline_review_navigate(
    state: &mut WorkbenchState,
    window_key: &str,
    forward: bool,
    tx: &mut Tx,
) -> bool {
    let active_doc = state.active_doc_id(window_key);
    let Some((hunk_id, _, path, offset)) =
        state
            .app
            .inline_review
            .navigate(&state.workspace, active_doc, forward)
    else {
        return false;
    };
    if open_workspace_path_for_reveal(state, window_key, path.as_str(), tx).is_ok() {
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
/// centers the active changed hunk in the middle of the viewport.
pub(crate) fn inline_review_set_mode_and_center(
    state: &mut WorkbenchState,
    window_key: &str,
    mode: crate::agent_inline_review::InlineDiffViewMode,
    tx: &mut Tx,
) {
    state.app.inline_review.set_view_mode(mode);
    let Some(doc_id) = state
        .with_window(window_key, |w| w.active_document_id())
        .flatten()
    else {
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
    state.with_window_mut(window_key, |window| {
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
                .set_active_section(crate::settings_sections::SettingsSection::Backup);
            window.sub.sync_panel.set_visible(true);
        } else {
            window
                .settings_panel
                .set_active_section(crate::settings_sections::SettingsSection::Plugins);
        }
        window.settings_panel.set_open(true);
        window.sub.active_surface = ActiveSurface::Settings;
        window.sub.dock.open_singleton(PaneTab::Settings);
    });
}

/// Opens Settings directly to the Usage & Workspace Statistics section and
/// kicks off a fresh background workspace scan.
pub(crate) fn open_statistics_section(state: &mut WorkbenchState, window_key: &str, _tx: &mut Tx) {
    state.app.usage_tracker.tick_activity(Instant::now(), true);
    state.with_window_ctx(window_key, |ctx| {
        ctx.window.sub.notifications.set_open(false);
        ctx.window.sub.tasks.set_open(false);
        ctx.window.sub.workspace_stats.refresh();
        let active_id = ctx.active_doc_id();
        let active_doc_name = active_id
            .and_then(|id| ctx.workspace.document_path(id))
            .map(|p| p.file_name().to_owned());
        let active_doc_stats = active_id.and_then(|id| {
            let doc = ctx.workspace.document(id)?;
            Some(
                ctx.window
                    .sub
                    .doc_word_stats
                    .get_or_compute_rope(id, doc.revision(), doc.text()),
            )
        });
        let snap = ctx.app.usage_tracker.snapshot(
            ctx.window.sub.workspace_stats.latest().cloned(),
            ctx.window.sub.workspace_stats.is_scanning(),
            ctx.window.sub.workspace_stats.is_gc_running(),
            ctx.window.sub.workspace_stats.is_collect_running(),
            ctx.window.sub.workspace_stats.is_empty_clean_running(),
            ctx.window.sub.workspace_stats.collect_progress().cloned(),
            ctx.window.settings_panel.media_collect_keep_originals(),
            active_doc_name,
            active_doc_stats,
        );
        ctx.window.settings_panel.set_usage_insights(snap);
        ctx.window
            .settings_panel
            .set_active_section(crate::settings_sections::SettingsSection::Statistics);
        ctx.window.settings_panel.set_open(true);
        ctx.window.sub.active_surface = ActiveSurface::Settings;
        ctx.window.sub.dock.open_singleton(PaneTab::Settings);
    });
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
    state.with_window_mut(window_key, |window| {
        window.sub.workspace_stats.start_media_collect(
            pica_workspace::MANAGED_MEDIA_DIR.to_owned(),
            open_docs,
            disposition,
        );
    });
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
        crate::i18n::tr_fmt!("media_vault.collect_toast_dirs_only", dirs => report.removed_empty_dirs, files => report.cleaned_originals)
    } else {
        crate::i18n::tr_fmt!("media_vault.collect_toast_done", files => report.collected_files, dedup => report.deduplicated_files, notes => report.rewritten_notes, links => report.rewritten_links)
    };
    let description = (!report.warnings.is_empty()).then(|| report.warnings.join(" · "));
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
    let Some(doc_id) = state.active_doc_id(window_key) else {
        return;
    };
    let Some(rel_path) = state
        .workspace
        .document_path(doc_id)
        .map(|p| p.as_str().to_owned())
    else {
        return;
    };
    let Some(live_rope) = state.workspace.document(doc_id).map(|d| d.text().clone()) else {
        return;
    };
    state.with_window_mut(window_key, |window| {
        let _ = window.sub.local_history.drain_updates();
        if window.sub.local_history.is_disk_backed() {
            if window.sub.local_history.snapshots(&rel_path).is_empty() {
                window
                    .sub
                    .local_history
                    .ensure_baseline_rope_async(&rel_path, live_rope.clone());
            } else {
                window.sub.local_history.request_load_async(&rel_path);
            }
        } else {
            let live_text = live_rope.to_string();
            window
                .sub
                .local_history
                .ensure_baseline(&rel_path, &live_text);
        }
        let snaps = window.sub.local_history.snapshots(&rel_path);
        let initial_id = if snaps.len() >= 2
            && snaps[0].content.len() == live_rope.len()
            && snaps[0].content == live_rope.to_string()
        {
            Some(snaps[1].id)
        } else {
            snaps.first().map(|s| s.id)
        };
        window.sub.history_ui.selected_id = initial_id;
        window.sub.history_ui.open = true;
    });
}

fn active_editable_history_target(
    state: &WorkbenchState,
    window_key: &str,
) -> Option<(DocumentId, Option<pica_editor::PaneId>, String)> {
    let (doc_id, pane_id, read_only) = state
        .with_window(window_key, |w| {
            let doc_id = w.active_document_id()?;
            let pane_id = w.active_pane_id(doc_id);
            let ro = state
                .workspace
                .document(doc_id)
                .and_then(|d| pane_id.and_then(|p| d.pane(p)))
                .is_some_and(|p| p.projection() == pica_editor::ProjectionPolicy::Reading);
            Some((doc_id, pane_id, ro))
        })
        .flatten()?;
    if read_only {
        return None;
    }
    let rel_path = state.workspace.document_path(doc_id)?.as_str().to_owned();
    Some((doc_id, pane_id, rel_path))
}

fn record_history_rope(
    window: &mut crate::state::WindowState,
    rel_path: &str,
    rope: pica_buffer::Rope,
    reason: crate::local_history::HistoryReason,
    select_new: bool,
) {
    if window.sub.local_history.is_disk_backed() {
        window
            .sub
            .local_history
            .record_rope_async(rel_path, rope, reason, select_new);
    } else if let Some(id) = window
        .sub
        .local_history
        .record(rel_path, &rope.to_string(), reason)
        && select_new
    {
        window.sub.history_ui.selected_id = Some(id);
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
            state.with_window_mut(window_key, |w| w.sub.history_ui.open = false);
            tx.focus(crate::view::EDITOR_KEY, false);
        }
        HistoryAction::Select(id) => {
            state.with_window_mut(window_key, |w| w.sub.history_ui.selected_id = Some(id));
        }
        HistoryAction::SetMode(mode) => {
            state.with_window_mut(window_key, |w| w.sub.history_ui.diff_mode = mode);
        }
        HistoryAction::SaveManualSnapshot => {
            let Some(doc_id) = state.active_doc_id(window_key) else {
                return;
            };
            let Some(rel_path) = state
                .workspace
                .document_path(doc_id)
                .map(|p| p.as_str().to_owned())
            else {
                return;
            };
            let Some(rope) = state.workspace.document(doc_id).map(|d| d.text().clone()) else {
                return;
            };
            state.with_window_mut(window_key, |w| {
                record_history_rope(w, &rel_path, rope, HistoryReason::Manual, true);
            });
        }
        HistoryAction::RestoreHunk { live_range, before } => {
            let Some((doc_id, pane_id, rel_path)) =
                active_editable_history_target(state, window_key)
            else {
                return;
            };
            if let Some(current_rope) = state.workspace.document(doc_id).map(|d| d.text().clone()) {
                state.with_window_mut(window_key, |w| {
                    record_history_rope(
                        w,
                        &rel_path,
                        current_rope,
                        HistoryReason::BeforeRestore,
                        false,
                    );
                });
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
            let Some((doc_id, pane_id, rel_path)) =
                active_editable_history_target(state, window_key)
            else {
                return;
            };
            let Some(snap_content) = state
                .with_window(window_key, |w| {
                    w.sub
                        .local_history
                        .find(&rel_path, snap_id)
                        .map(|s| s.content.clone())
                })
                .flatten()
            else {
                return;
            };
            if let Some(current_rope) = state.workspace.document(doc_id).map(|d| d.text().clone()) {
                state.with_window_mut(window_key, |w| {
                    record_history_rope(
                        w,
                        &rel_path,
                        current_rope,
                        HistoryReason::BeforeRestore,
                        false,
                    );
                });
            }
            let committed = state.workspace.document_mut(doc_id).is_some_and(|doc| {
                let end = doc.text().end().get();
                commit_restore(doc, pane_id, 0..end, &snap_content)
            });
            if committed {
                sync_windows_after_inline_review(state, &[doc_id]);
                state.notify_document_mutated(window_key, doc_id);
            }
            state.with_window_mut(window_key, |w| w.sub.history_ui.open = false);
            tx.focus(crate::view::EDITOR_KEY, false);
        }
    }
}
