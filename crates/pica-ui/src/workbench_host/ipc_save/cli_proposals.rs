//! Proposal review CLI handlers (`ui_proposal_*`) and MCP command dispatch with `G5` safety gates.

use pica_mcp::{ProposalId, WriteMode};
use pica_workbench::state_graph::g5_runtime::G5Event;
use rune::Tx;

use super::save_effects::{
    drain_live_workspace_effects, serialize_manifest, serialize_proposal_outcome,
    sync_live_editor_context,
};
use super::{CliResult, cli_err, opt_bool, opt_str, req_u64};
use crate::ipc_mcp_host::parse_write_mode_override;
use crate::state::WorkbenchState;

pub(super) fn cli_ui_proposal_list(state: &mut WorkbenchState) -> CliResult {
    let manifests = state.workspace.mcp_mut().review_manifests();
    let items: Vec<_> = manifests.iter().map(serialize_manifest).collect();
    Ok(serde_json::json!({ "count": items.len(), "proposals": items }))
}

pub(super) fn cli_ui_proposal_show(
    state: &mut WorkbenchState,
    args: &serde_json::Value,
) -> CliResult {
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

pub(super) fn cli_ui_proposal_accept(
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
    let pending = state.workspace.mcp().proposals().count();
    if pending == 0 {
        let _ = state.app.step_g5(G5Event::ApproveProposal, "user");
    }
    state.publish_host_event(
        "proposal_accepted",
        serde_json::json!({
            "proposal_id": id,
            "pending_proposals": pending,
        }),
    );
    Ok(serde_json::json!({
        "accepted": id,
        "outcome": serialize_proposal_outcome(&outcome),
    }))
}

pub(super) fn cli_ui_proposal_reject(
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
    let pending = state.workspace.mcp().proposals().count();
    if pending == 0 {
        let _ = state.app.step_g5(G5Event::RejectProposal, "user");
    }
    state.publish_host_event(
        "proposal_rejected",
        serde_json::json!({
            "proposal_id": id,
            "pending_proposals": pending,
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
            | "doc_format"
            | "doc_edit_table"
            | "workspace_apply_safe_fixes"
    )
}

fn command_needs_live_editor_context(command: &str, args: &serde_json::Value) -> bool {
    if matches!(command, "editor_get_context" | "doc_context") {
        return true;
    }
    if command == "pica_batch" {
        return args
            .get("operations")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|ops| {
                ops.iter().any(|op| {
                    op.get("command")
                        .and_then(serde_json::Value::as_str)
                        .is_some_and(|c| matches!(c, "editor_get_context" | "doc_context"))
                })
            });
    }
    false
}

pub(super) fn cli_mcp_command_tracked(
    state: &mut WorkbenchState,
    window_key: &str,
    command: &str,
    args: serde_json::Value,
    client: Option<&str>,
    mode: Option<&str>,
    tx: &mut Tx,
) -> (CliResult, bool) {
    // Only capture full outline & nearby media when the caller actually requests
    // editor context, avoiding O(doc) outline scans and sync image disk I/O on
    // every Agent edit command (#599 L4).
    if command_needs_live_editor_context(command, &args) {
        sync_live_editor_context(state, window_key);
    }
    if command == "pica_guide" {
        let target = args
            .get("command")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        let res = state
            .workspace
            .mcp()
            .command_guide(target.as_deref())
            .map_err(|failure| (failure.code.as_str().to_owned(), failure.message));
        return (res, false);
    }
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
    let write_mode = state.applied_settings(window_key).mcp.write_mode;
    let has_inline = state.app.inline_review.total_count() > 0;
    let has_proposals = state.workspace.mcp().proposals().count() > 0;
    state
        .app
        .sync_g5_write_mode(write_mode, has_inline, has_proposals);
    let agent_read_only = write_mode == pica_settings::McpWriteMode::ReadOnly;
    if agent_read_only && is_mutating_mcp_command(command) && !opt_bool(&args, "dry_run") {
        let actor = format!("agent:{}", client.unwrap_or("pica-cli"));
        let _ = state.app.step_g5(G5Event::AgentInlineEdit, &actor);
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
        Some(WriteMode::ReadOnly)
    } else {
        mode_override
    };
    let caller = client.unwrap_or("pica-cli");
    let before_proposals = state.workspace.mcp().proposals().count();
    let before_cow = state.workspace.mcp().cow_branch_count();
    let outcome = if command == "pica_batch" {
        let dry_run = opt_bool(&args, "dry_run");
        let atomic = args
            .get("atomic")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(true);
        let ops_val = args
            .get("operations")
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        let operations: Vec<pica_mcp::BatchOperation> = match serde_json::from_value(ops_val) {
            Ok(ops) => ops,
            Err(err) => {
                return (
                    Err(cli_err(
                        "invalid_argument",
                        format!("invalid pica_batch operations: {err}"),
                    )),
                    false,
                );
            }
        };
        if agent_read_only
            && !dry_run
            && operations
                .iter()
                .any(|op| is_mutating_mcp_command(&op.command))
        {
            let actor = format!("agent:{caller}");
            let _ = state.app.step_g5(G5Event::AgentInlineEdit, &actor);
            return (
                Err(cli_err(
                    "write_forbidden",
                    "Agent Read-Only Safety Lock is enabled: mutating pica_batch is blocked",
                )),
                false,
            );
        }
        state.workspace.mcp_mut().execute_batch(
            caller,
            operations,
            dry_run,
            atomic,
            effective_override,
        )
    } else {
        state
            .workspace
            .mcp_mut()
            .execute_command(caller, command, args, effective_override)
    };
    let ui_mutated = drain_live_workspace_effects(state, window_key, tx);
    let after_proposals = state.workspace.mcp().proposals().count();
    let after_cow = state.workspace.mcp().cow_branch_count();
    let proposals_changed = after_proposals != before_proposals;
    let cow_changed = after_cow != before_cow || command.starts_with("cow_");
    if proposals_changed {
        state
            .app
            .inline_review
            .sync_proposal_tracks(&mut state.workspace);
    }
    if after_proposals > before_proposals {
        let _ = state
            .app
            .step_g5(G5Event::AgentQueueProposal, &format!("agent:{caller}"));
    }
    if proposals_changed || cow_changed {
        state.publish_host_event(
            "review_updated",
            serde_json::json!({
                "pending_proposals": after_proposals,
                "inline_changes": state.app.inline_review.total_count(),
                "inline_conflicts": state.app.inline_review.total_conflicts(),
                "cow_branches": after_cow,
            }),
        );
    }
    (
        outcome.map_err(|failure| {
            let code = failure.code.as_str().to_owned();
            let msg = if failure.code == pica_mcp::ErrorCode::VerifyFailed {
                failure.to_value().to_string()
            } else {
                failure.message
            };
            (code, msg)
        }),
        ui_mutated || proposals_changed || cow_changed,
    )
}
