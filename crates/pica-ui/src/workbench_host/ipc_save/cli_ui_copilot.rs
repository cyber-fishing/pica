//! Agent Visual Co-Pilot IPC commands (`ui_targets`, `ui_spotlight`, `ui_act`) (#598 M3).
//!
//! Exposes the backend canonical UI mirror (`pica_workbench::ui_mirror`) to CLI /
//! Agent callers, drives the visual spotlight overlay (`guide` / `step` / `confirm`),
//! enforces `agent_read_only` guardrails, and logs every interaction into
//! `TransitionTrace` so 80/20 de-identified path telemetry stays authoritative.

use pica_settings::McpWriteMode;
use pica_workbench::state_graph::{SubgraphId, TransitionEntry, TransitionOutcome};
use pica_workbench::ui_mirror::{
    CANONICAL_UI_MIRROR, ControlSpec, MirrorModeMask, lookup_control_by_action,
    lookup_control_by_key,
};
use rune::Tx;

use super::{CliResult, active_surface_slug, cli_err, opt_bool, opt_str};
use crate::commands::CommandEffect;
use crate::copilot_spotlight::{CoPilotMode, CoPilotSpotlightState};
use crate::state::{RightInspectorTab, WorkbenchState};
use crate::workbench_host::{ActiveSurface, SidebarTab, WindowSessionMode};

fn resolve_target_spec(target: &str) -> Option<&'static ControlSpec> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return None;
    }
    lookup_control_by_action(trimmed).or_else(|| lookup_control_by_key(trimmed))
}

fn is_mutating_ui_action(action_id: &str) -> bool {
    matches!(
        action_id,
        "files.new_note"
            | "editor.format_document"
            | "document.save_or_compare"
            | "tab.close"
            | "workbench.open_starter_guide"
    )
}

fn evaluate_target_availability(
    state: &WorkbenchState,
    window_key: &str,
    spec: &ControlSpec,
) -> (bool, Option<&'static str>) {
    let Some(window) = state.windows.get(window_key) else {
        return (false, Some("window_unavailable"));
    };
    let is_workspace = state.has_workspace && window.sub.session_mode.is_workspace();
    let has_doc = window.active_document_id().is_some();
    let read_only = state.applied_settings(window_key).mcp.write_mode == McpWriteMode::ReadOnly;

    if read_only && is_mutating_ui_action(spec.action_id) {
        return (false, Some("agent_read_only"));
    }
    match spec.modes {
        MirrorModeMask::All => (true, None),
        MirrorModeMask::WorkspaceOnly => {
            if is_workspace {
                (true, None)
            } else {
                (false, Some("requires_workspace_mode"))
            }
        }
        MirrorModeMask::DocumentOnly => {
            if has_doc {
                (true, None)
            } else {
                (false, Some("requires_active_document"))
            }
        }
    }
}

/// Strictly read-only (`zero_redraw`) target directory probe (`pica ui targets --json`).
pub(super) fn cli_ui_targets(
    state: &WorkbenchState,
    window_key: &str,
    args: &serde_json::Value,
) -> CliResult {
    let region_filter = opt_str(args, "region")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    let window = state.windows.get(window_key);
    let window_mode = match window.map(|w| &w.sub.session_mode) {
        Some(WindowSessionMode::Workspace) => "workspace",
        Some(WindowSessionMode::SingleFile { .. }) => "single-file",
        Some(WindowSessionMode::QuickNote { .. }) => "quick-note",
        None => "launcher",
    };
    let active_surface = window
        .map(|w| active_surface_slug(&w.sub.active_surface))
        .unwrap_or_else(|| "launcher".to_owned());
    let agent_read_only =
        state.applied_settings(window_key).mcp.write_mode == McpWriteMode::ReadOnly;

    let mut targets = Vec::new();
    for spec in CANONICAL_UI_MIRROR {
        if let Some(ref want) = region_filter
            && spec.region.slug() != want.as_str()
        {
            continue;
        }
        let (enabled, unavailable_reason) = evaluate_target_availability(state, window_key, spec);
        targets.push(serde_json::json!({
            "action_id": spec.action_id,
            "key": spec.key,
            "scope": spec.scope.slug(),
            "region": spec.region.slug(),
            "business_path": spec.business_path.slug(),
            "click_depth": spec.click_depth,
            "label": spec.label_en,
            "label_zh": spec.label_zh,
            "enabled": enabled,
            "unavailable_reason": unavailable_reason,
        }));
    }

    Ok(serde_json::json!({
        "window_mode": window_mode,
        "active_surface": active_surface,
        "agent_read_only": agent_read_only,
        "total": targets.len(),
        "targets": targets,
    }))
}

fn record_copilot_trace(
    state: &mut WorkbenchState,
    window_key: &str,
    action: String,
    outcome: TransitionOutcome,
) {
    state.with_window_mut(window_key, |w| {
        let from_node = active_surface_slug(&w.sub.active_surface);
        w.graph_trace.record(TransitionEntry {
            subgraph: SubgraphId::G2OverlayFocus,
            actor: "agent:copilot".to_owned(),
            from_node: from_node.clone(),
            action,
            to_node: from_node,
            outcome,
            effects: Vec::new(),
        });
    });
}

/// Activates (or clears) the visual Co-Pilot spotlight callout (`pica ui spotlight`).
pub(super) fn cli_ui_spotlight(
    state: &mut WorkbenchState,
    window_key: &str,
    args: &serde_json::Value,
    tx: &mut Tx,
) -> CliResult {
    if opt_bool(args, "clear") {
        state.with_window_mut(window_key, |w| {
            w.sub.copilot_spotlight = None;
        });
        tx.instant();
        return Ok(serde_json::json!({ "spotlight_active": false }));
    }
    let raw_target = opt_str(args, "target").ok_or_else(|| {
        cli_err(
            "invalid_argument",
            "ui_spotlight requires a string `target` (action_id or key)",
        )
    })?;
    let Some(spec) = resolve_target_spec(raw_target) else {
        return Err(cli_err(
            "unknown_target",
            format!("no mirrored UI control matches `{raw_target}`"),
        ));
    };
    let mode = opt_str(args, "mode")
        .and_then(CoPilotMode::parse)
        .unwrap_or(CoPilotMode::Guide);
    let message = opt_str(args, "message")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            if state.app.locale.tag().starts_with("zh") {
                spec.label_zh.to_owned()
            } else {
                spec.label_en.to_owned()
            }
        });
    let duration_secs = args
        .get("duration_ms")
        .and_then(serde_json::Value::as_u64)
        .map(|ms| (ms.clamp(250, 30_000) as f64) / 1000.0);
    let now = tx.clock();
    let label = if state.app.locale.tag().starts_with("zh") {
        spec.label_zh.to_owned()
    } else {
        spec.label_en.to_owned()
    };

    state.with_window_mut(window_key, |w| {
        w.sub.copilot_spotlight = Some(CoPilotSpotlightState {
            target_key: spec.key.to_owned(),
            action_id: spec.action_id.to_owned(),
            label: label.clone(),
            message: message.clone(),
            mode,
            pending_action: (mode == CoPilotMode::Confirm).then(|| spec.action_id.to_owned()),
            started_at: now,
            expires_at: duration_secs.map(|d| now + d),
        });
    });
    record_copilot_trace(
        state,
        window_key,
        spec.action_id.to_owned(),
        TransitionOutcome::Allowed,
    );
    tx.instant();
    Ok(serde_json::json!({
        "spotlight_active": true,
        "action_id": spec.action_id,
        "key": spec.key,
        "region": spec.region.slug(),
        "mode": mode.as_str(),
        "message": message,
    }))
}

/// Executes or guides a canonical mirrored UI control (`pica ui act`).
pub(super) fn cli_ui_act(
    state: &mut WorkbenchState,
    window_key: &str,
    args: &serde_json::Value,
    tx: &mut Tx,
) -> CliResult {
    let raw_target = opt_str(args, "target").ok_or_else(|| {
        cli_err(
            "invalid_argument",
            "ui_act requires a string `target` (action_id or key)",
        )
    })?;
    let Some(spec) = resolve_target_spec(raw_target) else {
        return Err(cli_err(
            "unknown_target",
            format!("no mirrored UI control matches `{raw_target}`"),
        ));
    };
    let read_only = state.applied_settings(window_key).mcp.write_mode == McpWriteMode::ReadOnly;
    if read_only && is_mutating_ui_action(spec.action_id) {
        record_copilot_trace(
            state,
            window_key,
            spec.action_id.to_owned(),
            TransitionOutcome::Denied("agent_read_only".to_owned()),
        );
        return Err(cli_err(
            "read_only",
            format!(
                "action `{}` is blocked while Agent Read-Only safety lock is enabled",
                spec.action_id
            ),
        ));
    }

    let mode = opt_str(args, "mode")
        .and_then(CoPilotMode::parse)
        .unwrap_or(CoPilotMode::Step);
    let visual = opt_bool(args, "visual") || mode != CoPilotMode::Step;

    if visual {
        let mut spot_args = args.clone();
        if let Some(obj) = spot_args.as_object_mut() {
            obj.insert("mode".to_owned(), serde_json::json!(mode.as_str()));
        }
        let _ = cli_ui_spotlight(state, window_key, &spot_args, tx)?;
    }

    match mode {
        CoPilotMode::Guide => Ok(serde_json::json!({
            "action_id": spec.action_id,
            "key": spec.key,
            "mode": "guide",
            "visual": true,
            "executed": false,
            "awaiting_user": true,
        })),
        CoPilotMode::Confirm => Ok(serde_json::json!({
            "action_id": spec.action_id,
            "key": spec.key,
            "mode": "confirm",
            "visual": true,
            "executed": false,
            "awaiting_confirmation": true,
        })),
        CoPilotMode::Step => {
            execute_mirrored_action(state, window_key, spec.action_id, tx)?;
            record_copilot_trace(
                state,
                window_key,
                spec.action_id.to_owned(),
                TransitionOutcome::Allowed,
            );
            tx.instant();
            Ok(serde_json::json!({
                "action_id": spec.action_id,
                "key": spec.key,
                "mode": "step",
                "visual": visual,
                "executed": true,
                "active_surface": state
                    .windows
                    .get(window_key)
                    .map(|w| active_surface_slug(&w.sub.active_surface))
                    .unwrap_or_else(|| "launcher".to_owned()),
            }))
        }
    }
}

/// Executes a previously queued `Confirm`-mode Co-Pilot action when the user clicks "Allow & Run".
pub(crate) fn execute_confirmed_copilot_action(
    state: &mut WorkbenchState,
    window_key: &str,
    action_id: &str,
    tx: &mut Tx,
) -> CliResult {
    state.with_window_mut(window_key, |w| {
        w.sub.copilot_spotlight = None;
    });
    execute_mirrored_action(state, window_key, action_id, tx)?;
    record_copilot_trace(
        state,
        window_key,
        action_id.to_owned(),
        TransitionOutcome::Allowed,
    );
    tx.instant();
    Ok(serde_json::json!({ "executed": true, "action_id": action_id }))
}

fn execute_mirrored_action(
    state: &mut WorkbenchState,
    window_key: &str,
    action_id: &str,
    tx: &mut Tx,
) -> Result<(), (String, String)> {
    match action_id {
        "workbench.toggle_sidebar" => {
            crate::workbench_host::dispatch_command_effect(
                state,
                window_key,
                CommandEffect::ToggleSidebar,
                tx,
            );
        }
        "workbench.show_command_palette" => {
            crate::window::open_command_palette(state, window_key, tx);
        }
        "search.quick_open" | "search.quick_open_fulltext" => {
            crate::workbench_host::dispatch_command_effect(
                state,
                window_key,
                CommandEffect::QuickOpen,
                tx,
            );
            if action_id == "search.quick_open_fulltext" {
                state.with_window_mut(window_key, |w| {
                    w.sub
                        .quick_open
                        .set_tab(crate::quick_open::QuickOpenTab::FullText);
                });
            }
        }
        "sidebar.files" => {
            state.with_window_mut(window_key, |w| {
                w.sub.sidebar_collapsed = false;
                w.sub.sidebar_tab = SidebarTab::Files;
            });
        }
        "sidebar.search" => {
            state.open_workspace_search(window_key, tx);
        }
        "sidebar.publish" => {
            crate::workbench_host::dispatch_command_effect(
                state,
                window_key,
                CommandEffect::OpenPublish,
                tx,
            );
        }
        "workbench.open_artifacts" => {
            crate::workbench_host::dispatch_command_effect(
                state,
                window_key,
                CommandEffect::OpenArtifacts,
                tx,
            );
        }
        "workbench.open_syntax_studio" => {
            crate::workbench_host::dispatch_command_effect(
                state,
                window_key,
                CommandEffect::OpenSyntaxStudio,
                tx,
            );
        }
        "workbench.open_settings" => {
            crate::workbench_host::dispatch_command_effect(
                state,
                window_key,
                CommandEffect::Settings,
                tx,
            );
        }
        "workbench.open_problems" => {
            crate::workbench_host::dispatch_command_effect(
                state,
                window_key,
                CommandEffect::OpenProblems,
                tx,
            );
        }
        "workbench.open_review" => {
            crate::workbench_host::dispatch_command_effect(
                state,
                window_key,
                CommandEffect::OpenReview,
                tx,
            );
        }
        "workbench.open_tasks" => {
            crate::workbench_host::dispatch_status_action(
                state,
                window_key,
                crate::status_chrome::StatusAction::ToggleTaskCenter,
                tx,
            );
        }
        "workbench.open_starter_guide" => {
            crate::workbench_host::dispatch_command_effect(
                state,
                window_key,
                CommandEffect::OpenStarterGuide,
                tx,
            );
        }
        "files.new_note" => {
            crate::workbench_host::dispatch_command_effect(
                state,
                window_key,
                CommandEffect::NewNote,
                tx,
            );
        }
        "inspector.toggle" => {
            state.with_window_mut(window_key, |w| {
                w.outline_inspector_open = !w.outline_inspector_open;
            });
        }
        "inspector.tab_actions" => {
            state.with_window_mut(window_key, |w| {
                w.outline_inspector_open = true;
                w.right_inspector_tab = RightInspectorTab::Actions;
            });
        }
        "inspector.tab_outline" => {
            state.with_window_mut(window_key, |w| {
                w.outline_inspector_open = true;
                w.right_inspector_tab = RightInspectorTab::Outline;
            });
        }
        "inspector.tab_comments" | "inspector.comments" => {
            crate::workbench_host::toggle_comments_inspector(state, window_key, tx);
        }
        "editor.toggle_heading_fold" => {
            crate::workbench_host::dispatch_command_effect(
                state,
                window_key,
                CommandEffect::ToggleSectionFold,
                tx,
            );
        }
        "editor.local_history" => {
            crate::workbench_host::dispatch_command_effect(
                state,
                window_key,
                CommandEffect::LocalHistory,
                tx,
            );
        }
        "editor.focus" => {
            state.with_window_mut(window_key, |w| {
                w.sub.active_surface = ActiveSurface::Document;
            });
            tx.focus(crate::view::EDITOR_KEY, false);
        }
        other => {
            return Err(cli_err(
                "unsupported_ui_action",
                format!(
                    "UI action `{other}` can be spotlighted in guide mode but does not expose direct remote invocation"
                ),
            ));
        }
    }
    Ok(())
}
