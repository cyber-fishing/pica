//! Document save entry, live MCP effect broadcasting, JSON serializers, and host toast helpers.

use std::path::{Path, PathBuf};

use pica_buffer::TransactionOrigin;
use pica_mcp::{PreviewStatus, ProposalId, ProposalManifest, ProposalOutcome};
use pica_workbench::notices::{NoticeDraft, NoticeKind, NoticeSeverity};
use pica_workbench::plugins::ids as plugin_ids;
use pica_workbench::review_engine::AgentAttribution;
use pica_workbench::state_graph::g5_runtime::G5Event;
use pica_workbench::tasks::{Completion, Scope as TaskScope, TaskKind};
use rune::Tx;

use crate::dock::PaneTab;
use crate::state::{WindowHost as _, WorkbenchState};
use crate::status_chrome::{TaskActionPayload, ToastItem, ToastSeverity};
use crate::workbench_host::{ActiveSurface, open_workspace_path_for_reveal};

/// Starts a non-blocking atomic save of the active document in `window_key` via
/// [`crate::persistence::SaveFlow`]; completion updates save-error indicators,
/// [`crate::status_chrome::NotificationCenterHost`], recovery drafts, Files dirty dots,
/// and off-thread local history inside `poll_all`.
pub(crate) fn save_active_document_with_feedback(
    state: &mut WorkbenchState,
    window_key: &str,
    tx: &mut Tx,
) {
    let _ = state.route(window_key, |w| w.start_save_active(tx));
}

/// Captures the active Markdown pane's selection state into `LiveWorkspace`
/// before dispatching a live CLI control-plane command (e.g. `editor_context`).
pub(in crate::workbench_host) fn sync_live_editor_context(
    state: &mut WorkbenchState,
    window_key: &str,
) {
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
    drain_live_workspace_effects_with_review(state, window_key, tx, true)
}

/// Like [`drain_live_workspace_effects`], but lets human-approved staged
/// proposals opt out of spawning a second inline review hunk for an edit
/// the user just accepted.
pub(in crate::workbench_host::ipc_save) fn drain_live_workspace_effects_with_review(
    state: &mut WorkbenchState,
    window_key: &str,
    tx: &mut Tx,
    record_inline_review: bool,
) -> bool {
    let changes = state.workspace.mcp_mut().take_agent_changes();
    let merge_conflicts = state.workspace.mcp_mut().take_merge_conflicts();
    let reveal = state.workspace.mcp_mut().take_reveal();
    let mut changed = false;

    if !merge_conflicts.is_empty() {
        changed = true;
        tx.instant();
        state
            .app
            .inline_review
            .record_conflicts(&mut state.workspace, &merge_conflicts);
        let count = merge_conflicts.len();
        let now_clock = tx.clock();
        state.with_window_mut(window_key, |window| {
            window.sub.toasts.push(
                Some("agent-cow-conflicts".to_owned()),
                ToastItem {
                    severity: ToastSeverity::Warning,
                    title: crate::i18n::tr_fmt!("review.conflicts_badge", count => count),
                    description: None,
                    action: None,
                    duration_secs: None,
                },
                now_clock,
                Some(tx),
            );
        });
    }

    if !changes.is_empty() {
        changed = true;
        tx.instant();
        let now_clock = tx.clock();
        let mut unique_touched_docs: Vec<pica_workspace::DocumentId> = Vec::new();
        for change in &changes {
            if !unique_touched_docs.contains(&change.document) {
                unique_touched_docs.push(change.document);
            }
            if record_inline_review {
                state
                    .app
                    .inline_review
                    .record_change(&mut state.workspace, change);
            }
            for window in state.windows.values_mut() {
                if let Some(doc) = state.workspace.document_mut(change.document) {
                    window.sub.agent_decorations.record_change_for_doc(
                        change.document,
                        doc,
                        change,
                    );
                }
            }
            if !change.in_memory_only && !change.saved && change.save_error.is_none() {
                // Desktop `AutoApply` defers disk fsync to the non-blocking SaveFlow worker
                // so agent bursts never stall the UI thread (#599 L4).
                let _ = state
                    .app
                    .save_flow
                    .start_autosave(&mut state.workspace, change.document);
            }
            if let Some(err) = &change.save_error {
                let msg = format!("{}: {err}", change.path);
                state.with_window_mut(window_key, |window| {
                    window.sub.notifications.show_document(NoticeDraft {
                        document: Some(change.document),
                        kind: NoticeKind::Save,
                        severity: NoticeSeverity::Error,
                        path: Some(change.path.as_str().to_owned()),
                        summary: crate::i18n::tr("save_state.failed"),
                        detail: msg.clone(),
                    });
                    window.sub.toasts.push_error(msg, now_clock, Some(tx));
                });
            } else if let TransactionOrigin::Agent { client } = &change.origin {
                let g5_ev = if change.in_memory_only {
                    G5Event::AgentInlineEdit
                } else {
                    G5Event::AgentAutoApply
                };
                let _ = state.app.step_g5(g5_ev, &format!("agent:{client}"));
                state.with_window_mut(window_key, |window| {
                    let attribution = AgentAttribution::from_client(client);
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
                    window.sub.toasts.push_info(
                        format!("{actor_label} · {title}"),
                        now_clock,
                        Some(tx),
                    );
                });
            }
        }
        for window in state.windows.values_mut() {
            window.sub.files_panel.sync_open_documents(&state.workspace);
            for &doc_id in &unique_touched_docs {
                window
                    .sub
                    .problems
                    .notify_document_changed(Some(doc_id), &state.workspace);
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

    state
        .app
        .inline_review
        .sync_proposal_tracks(&mut state.workspace);
    state.with_window_ctx(window_key, |ctx| {
        ctx.window
            .sub
            .review
            .notify_changed(ctx.workspace.mcp_mut());
    });

    if let Some(req) = reveal {
        changed = true;
        let offset = req.offset;
        let _ = open_workspace_path_for_reveal(
            state,
            window_key,
            req.path.as_str(),
            tx,
            move |state, window_key, tx| {
                state.route(window_key, |w| {
                    w.select_buffer_range(offset..offset, false);
                });
                tx.focus(state.active_editor_key(window_key), false);
                tx.focus_window(window_key);
                crate::view::scroll_to_caret_center_always(state, window_key, tx);
            },
        );
    }

    changed
}

pub(in crate::workbench_host) fn serialize_preview_status(
    status: &PreviewStatus,
) -> serde_json::Value {
    match status {
        PreviewStatus::Ready => serde_json::json!({ "state": "ready" }),
        PreviewStatus::Stale { current } => serde_json::json!({
            "state": "stale",
            "current_revision": current.map(pica_mcp::RevisionToken::get),
        }),
        PreviewStatus::FileOperation => serde_json::json!({ "state": "file_operation" }),
    }
}

pub(in crate::workbench_host) fn serialize_manifest(
    manifest: &ProposalManifest,
) -> serde_json::Value {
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

pub(in crate::workbench_host) fn serialize_proposal_outcome(
    outcome: &ProposalOutcome,
) -> serde_json::Value {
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

pub(in crate::workbench_host) fn canonical_path_lossy(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Opens Settings directly to the Backup & Sync section (or Official Plugins
/// if the `backup_sync` official plugin is currently disabled).
pub(crate) fn open_backup_section(state: &mut WorkbenchState, window_key: &str, _tx: &mut Tx) {
    state.with_window_ctx(window_key, |ctx| {
        ctx.window.sub.notifications.set_open(false);
        ctx.window.sub.tasks.set_page_visible(false);
        let enabled = ctx
            .window
            .settings_panel
            .draft()
            .plugins
            .enabled(plugin_ids::BACKUP_SYNC);
        if enabled {
            ctx.window
                .settings_panel
                .set_active_section(crate::settings_sections::SettingsSection::Backup);
            ctx.window.sub.sync_panel.set_visible(true);
        } else {
            ctx.window
                .settings_panel
                .set_active_section(crate::settings_sections::SettingsSection::Plugins);
        }
        ctx.enter_singleton_surface(ActiveSurface::Settings, PaneTab::Settings, true);
    });
}

pub(in crate::workbench_host) fn media_collect_completion_toast(
    report: &pica_workspace::MediaCollectReport,
) -> ToastItem {
    if report.collected_files == 0
        && report.removed_empty_dirs == 0
        && report.cleaned_originals == 0
        && report.warnings.is_empty()
    {
        return ToastItem {
            severity: ToastSeverity::Info,
            title: crate::i18n::tr("media_vault.collect_toast_none"),
            description: None,
            action: None,
            duration_secs: None,
        };
    }
    let msg = if !report.warnings.is_empty() {
        crate::i18n::tr_fmt!("media_vault.collect_toast_partial", files => report.collected_files, count => report.warnings.len())
    } else if report.collected_files == 0 {
        crate::i18n::tr_fmt!("media_vault.collect_toast_dirs_only", dirs => report.removed_empty_dirs)
    } else {
        crate::i18n::tr_fmt!("media_vault.collect_toast_done", files => report.collected_files, dedup => report.deduplicated_files, notes => report.rewritten_notes, links => report.rewritten_links)
    };
    let description = report.warnings.first().cloned();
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
