//! `pica watch`: newline-delimited JSON (or human-readable) event stream for
//! workspace file changes, active desktop document transitions, saves, and
//! Agent review state updates.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use pica_ipc::IpcClient;
use pica_workspace::{FileChanges, WorkspaceConfig, WorkspaceSession};
use serde_json::{Value, json};

use crate::cli::WatchArgs;
use crate::commands::Outcome;
use crate::commands::daemon::{resolve_base_endpoint, resolve_daemon_endpoint};
use crate::error::CliError;

#[derive(Clone, Debug, PartialEq, Eq)]
struct DesktopSnapshot {
    active_document: Option<String>,
    dirty: bool,
    pending_proposals: u64,
    inline_changes: usize,
}

/// Runs `pica watch --workspace <DIR> [--json] [--once] [--timeout <SECS>]`.
///
/// # Errors
///
/// Returns workspace-open or output write errors.
pub fn run(args: &WatchArgs, output: &mut dyn Write) -> Result<Outcome, CliError> {
    let ws = fs::canonicalize(&args.workspace).unwrap_or_else(|_| args.workspace.clone());
    let mut session = WorkspaceSession::open(&ws, WorkspaceConfig::default())?;
    let desktop_ep = resolve_base_endpoint(args.ipc.ipc_dir.as_deref()).ok();
    let daemon_ep = resolve_daemon_endpoint(args.ipc.ipc_dir.as_deref()).ok();

    let poll_interval = Duration::from_millis(args.interval_ms.clamp(20, 5_000));
    let deadline = args
        .timeout
        .map(|secs| Instant::now() + Duration::from_secs(secs));

    let mut last_desktop = desktop_ep
        .as_ref()
        .and_then(|ep| poll_desktop_snapshot(ep, &ws));
    let mut daemon_seq: u64 = daemon_ep
        .as_ref()
        .and_then(|ep| poll_daemon_latest_seq(ep, &ws))
        .unwrap_or(0);

    loop {
        let mut emitted = false;

        // 1. Poll live desktop state transitions (active doc, save, review changes).
        if let Some(ref ep) = desktop_ep
            && let Some(curr) = poll_desktop_snapshot(ep, &ws)
        {
            if let Some(prev) = &last_desktop {
                if curr.active_document != prev.active_document {
                    emit_event(
                        output,
                        args.ipc.json,
                        &make_event(
                            "active_document_changed",
                            "desktop",
                            &ws,
                            json!({
                                "previous": prev.active_document,
                                "active_document": curr.active_document,
                            }),
                        ),
                    )?;
                    emitted = true;
                }
                if prev.dirty && !curr.dirty {
                    emit_event(
                        output,
                        args.ipc.json,
                        &make_event(
                            "document_saved",
                            "desktop",
                            &ws,
                            json!({
                                "path": curr.active_document,
                            }),
                        ),
                    )?;
                    emitted = true;
                } else if !prev.dirty && curr.dirty {
                    emit_event(
                        output,
                        args.ipc.json,
                        &make_event(
                            "document_modified",
                            "desktop",
                            &ws,
                            json!({
                                "path": curr.active_document,
                            }),
                        ),
                    )?;
                    emitted = true;
                }
                if curr.pending_proposals != prev.pending_proposals
                    || curr.inline_changes != prev.inline_changes
                {
                    emit_event(
                        output,
                        args.ipc.json,
                        &make_event(
                            "review_updated",
                            "desktop",
                            &ws,
                            json!({
                                "pending_proposals": curr.pending_proposals,
                                "inline_changes": curr.inline_changes,
                            }),
                        ),
                    )?;
                    emitted = true;
                }
            }
            last_desktop = Some(curr);
        }

        // 2. Poll warm daemon events if running.
        if let Some(ref ep) = daemon_ep
            && let Ok(resp) = IpcClient::command(
                ep,
                Some(ws.clone()),
                "daemon_events",
                json!({ "since": daemon_seq }),
                Some("pica-watch".to_owned()),
                None,
            )
        {
            if let Some(latest) = resp.get("latest_seq").and_then(Value::as_u64) {
                daemon_seq = daemon_seq.max(latest);
            }
            if let Some(events) = resp.get("events").and_then(Value::as_array) {
                for ev in events {
                    emit_event(output, args.ipc.json, ev)?;
                    emitted = true;
                    if args.once {
                        return Ok(Outcome::Success);
                    }
                }
            }
        }

        // 3. Poll native filesystem watcher for disk changes inside the workspace.
        let fs_update = session.poll_file_events();
        match fs_update.changes {
            FileChanges::None => {}
            FileChanges::Rescan => {
                emit_event(
                    output,
                    args.ipc.json,
                    &make_event("workspace_rescan", "fs", &ws, json!({})),
                )?;
                emitted = true;
            }
            FileChanges::Paths(paths) => {
                let path_list: Vec<&str> = paths.iter().map(|p| p.as_str()).collect();
                emit_event(
                    output,
                    args.ipc.json,
                    &make_event("file_changed", "fs", &ws, json!({ "paths": path_list })),
                )?;
                emitted = true;
            }
        }

        if args.once && emitted {
            return Ok(Outcome::Success);
        }
        if let Some(limit) = deadline
            && Instant::now() >= limit
        {
            return Ok(Outcome::Success);
        }
        let sleep_for = match deadline {
            Some(limit) => limit
                .checked_duration_since(Instant::now())
                .map_or(Duration::ZERO, |rem| rem.min(poll_interval)),
            None => poll_interval,
        };
        if !sleep_for.is_zero() {
            thread::sleep(sleep_for);
        }
    }
}

fn poll_desktop_snapshot(endpoint: &pica_ipc::Endpoint, ws: &Path) -> Option<DesktopSnapshot> {
    let status = IpcClient::command(
        endpoint,
        None,
        "ui_status",
        json!({}),
        Some("pica-watch".to_owned()),
        None,
    )
    .ok()?;
    let live_ws = status.get("workspace").and_then(Value::as_str)?;
    let live_canon = fs::canonicalize(live_ws).unwrap_or_else(|_| PathBuf::from(live_ws));
    if live_canon != ws {
        return None;
    }
    let active_document = status
        .get("active_document")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let dirty = status
        .get("active_document_dirty")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let pending_proposals = status
        .get("pending_proposals")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let inline_changes = IpcClient::command(
        endpoint,
        Some(ws.to_path_buf()),
        "ui_changes_list",
        json!({}),
        Some("pica-watch".to_owned()),
        None,
    )
    .ok()
    .and_then(|v| {
        v.get("total_hunks")
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok())
            .or_else(|| v.get("files").and_then(Value::as_array).map(Vec::len))
    })
    .unwrap_or(0);

    Some(DesktopSnapshot {
        active_document,
        dirty,
        pending_proposals,
        inline_changes,
    })
}

fn poll_daemon_latest_seq(endpoint: &pica_ipc::Endpoint, ws: &Path) -> Option<u64> {
    let resp = IpcClient::command(
        endpoint,
        Some(ws.to_path_buf()),
        "daemon_events",
        json!({ "since": u64::MAX }),
        Some("pica-watch".to_owned()),
        None,
    )
    .ok()?;
    resp.get("latest_seq").and_then(Value::as_u64)
}

fn make_event(event: &str, source: &str, workspace: &Path, extra: Value) -> Value {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0_u64, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
    let mut obj = serde_json::Map::new();
    obj.insert("event".to_owned(), json!(event));
    obj.insert("source".to_owned(), json!(source));
    obj.insert("timestamp_ms".to_owned(), json!(ts));
    obj.insert(
        "workspace".to_owned(),
        json!(workspace.display().to_string()),
    );
    if let Some(map) = extra.as_object() {
        for (k, v) in map {
            obj.insert(k.clone(), v.clone());
        }
    }
    Value::Object(obj)
}

fn emit_event(output: &mut dyn Write, as_json: bool, event: &Value) -> Result<(), CliError> {
    if as_json {
        let line = serde_json::to_string(event)?;
        writeln!(output, "{line}").map_err(|e| CliError::io("writing watch event", e))?;
    } else {
        let kind = event
            .get("event")
            .and_then(Value::as_str)
            .unwrap_or("event");
        let source = event.get("source").and_then(Value::as_str).unwrap_or("-");
        if let Some(paths) = event.get("paths").and_then(Value::as_array) {
            let joined = paths
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ");
            writeln!(output, "[{source}] {kind}: {joined}")
                .map_err(|e| CliError::io("writing watch event", e))?;
        } else if let Some(path) = event
            .get("path")
            .or_else(|| event.get("active_document"))
            .and_then(Value::as_str)
        {
            writeln!(output, "[{source}] {kind}: {path}")
                .map_err(|e| CliError::io("writing watch event", e))?;
        } else {
            writeln!(output, "[{source}] {kind}")
                .map_err(|e| CliError::io("writing watch event", e))?;
        }
    }
    output
        .flush()
        .map_err(|e| CliError::io("flushing watch output", e))?;
    Ok(())
}
