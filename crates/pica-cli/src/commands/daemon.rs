//! Persistent background workspace daemon (`pica daemon start|status|stop|serve`).
//!
//! Keeps warm [`WorkspaceSession`]s, parsed CSTs, [`WorkspaceIndex`]es, and
//! native file watchers in memory over the current-user `daemon` IPC endpoint
//! (`daemon.sock` on Unix, authenticated `127.0.0.1` loopback on Windows) so
//! consecutive `pica doc search` / `pica doc outline` / `pica doc ...` commands
//! execute without cold-scanning disk while sharing the exact `pica-mcp` pure
//! outline and structured-search engines.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use pica_ipc::{
    ClientKind, Endpoint, EventBroadcaster, HttpHandler, HttpRpcRequest, HttpServerConfig,
    IpcClient, IpcError, LocalHttpServer, Request, Response, SingleInstance, SseEvent, TokenScope,
    redact_sensitive_json, required_scope_for_command,
};
use pica_mcp::{McpServer, ParsedSearchDoc, ServerConfig, WriteMode, search_structured_in_memory};
use pica_workspace::{
    DiskState, FileChanges, WorkspaceConfig, WorkspaceIndex, WorkspacePath, WorkspaceSession,
};
use serde_json::{Value, json};

use crate::cli::{DaemonAction, DaemonArgs, ModeArg};
use crate::commands::Outcome;
pub(crate) use crate::commands::control::{
    canonical_dir, resolve_endpoint as resolve_base_endpoint,
};
use crate::error::CliError;
use crate::output::write_json_pretty;

const MAX_WARM_DOCS: usize = 512;
const MAX_WARM_BYTES: usize = 64 << 20;
const MAX_DAEMON_EVENTS: usize = 256;
const STARTUP_WAIT: Duration = Duration::from_secs(5);
const STOP_WAIT: Duration = Duration::from_secs(3);

/// Resolves the background daemon endpoint (`daemon.*` inside the private IPC dir).
pub(crate) fn resolve_daemon_endpoint(ipc_dir: Option<&Path>) -> Result<Endpoint, CliError> {
    Ok(resolve_base_endpoint(ipc_dir)?.daemon())
}

/// Sends a command to the background daemon if it is running.
pub(crate) fn send_daemon_command(
    ipc_dir: Option<&Path>,
    workspace: Option<PathBuf>,
    command: &str,
    args: Value,
    client_name: Option<&str>,
    mode: Option<ModeArg>,
) -> Result<Value, IpcError> {
    let endpoint = match resolve_daemon_endpoint(ipc_dir) {
        Ok(ep) => ep,
        Err(CliError::Ipc(err)) => return Err(err),
        Err(err) => {
            return Err(IpcError::Protocol(err.to_string()));
        }
    };
    IpcClient::command(
        &endpoint,
        workspace,
        command,
        args,
        client_name.map(str::to_owned),
        mode.map(|m| m.as_str().to_owned()),
    )
}

/// Runs `pica daemon <start|status|stop|serve>`.
///
/// # Errors
///
/// Returns IPC, workspace, process-spawn, or output errors.
pub fn run(args: &DaemonArgs, output: &mut dyn Write) -> Result<Outcome, CliError> {
    match &args.action {
        DaemonAction::Start { workspace } => run_start(args, workspace.as_deref(), output),
        DaemonAction::Status { workspace } => run_status(args, workspace.as_deref(), output),
        DaemonAction::Stop => run_stop(args, output),
        DaemonAction::Serve { workspace } => {
            run_serve(args.ipc_dir.as_deref(), workspace.as_deref())
        }
    }
}

fn probe_desktop_host_status(desktop_ep: &Endpoint, workspace: Option<PathBuf>) -> Option<Value> {
    if !desktop_ep.is_primary_running() {
        return None;
    }
    let raw = IpcClient::command(
        desktop_ep,
        workspace,
        "daemon_status",
        json!({}),
        Some("pica-cli".to_owned()),
        None,
    )
    .or_else(|_| {
        IpcClient::command(
            desktop_ep,
            None,
            "ui_status",
            json!({}),
            Some("pica-cli".to_owned()),
            None,
        )
    })
    .ok()?;
    let mut sanitized = redact_sensitive_json(&raw);
    if let Some(obj) = sanitized.as_object_mut() {
        obj.entry("running".to_owned()).or_insert(Value::Bool(true));
        obj.insert("shared_desktop_host".to_owned(), Value::Bool(true));
    }
    Some(sanitized)
}

fn run_start(
    args: &DaemonArgs,
    workspace: Option<&Path>,
    output: &mut dyn Write,
) -> Result<Outcome, CliError> {
    let desktop_ep = resolve_base_endpoint(args.ipc_dir.as_deref())?;
    let endpoint = desktop_ep.daemon();
    let ws = workspace.map(canonical_dir);

    // Single-host convergence: if the primary desktop host (GUI, --background,
    // or --serve) is already running, attach to it directly instead of spawning
    // a duplicate daemon process and duplicate file watcher.
    if let Some(mut status) = probe_desktop_host_status(&desktop_ep, ws.clone()) {
        if let Some(ref ws_path) = ws
            && let Ok(warm) = IpcClient::command(
                &desktop_ep,
                Some(ws_path.clone()),
                "daemon_warm",
                json!({}),
                Some("pica-cli".to_owned()),
                None,
            )
        {
            status = redact_sensitive_json(&warm);
        }
        if let Some(obj) = status.as_object_mut() {
            obj.insert("running".to_owned(), Value::Bool(true));
            obj.insert("started".to_owned(), Value::Bool(false));
            obj.insert("already_running".to_owned(), Value::Bool(true));
            obj.insert("shared_desktop_host".to_owned(), Value::Bool(true));
        }
        if args.json {
            write_json_pretty(output, &status)?;
        } else {
            let pid = status.get("pid").and_then(Value::as_u64).unwrap_or(0);
            let mode = status
                .get("host_mode")
                .and_then(Value::as_str)
                .unwrap_or("desktop");
            writeln!(
                output,
                "daemon: already running via shared desktop host (pid {pid}, mode={mode})"
            )
            .map_err(|e| CliError::io("writing output", e))?;
        }
        return Ok(Outcome::Success);
    }

    // If standalone daemon is already running, optionally warm the requested workspace and return idempotently.
    if let Ok(mut status) = IpcClient::command(
        &endpoint,
        None,
        "daemon_status",
        json!({}),
        Some("pica-cli".to_owned()),
        None,
    ) {
        if let Some(ref ws_path) = ws
            && let Ok(warm) = IpcClient::command(
                &endpoint,
                Some(ws_path.clone()),
                "daemon_warm",
                json!({}),
                Some("pica-cli".to_owned()),
                None,
            )
        {
            status = warm;
        }
        let mut payload = redact_sensitive_json(&status);
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("started".to_owned(), Value::Bool(false));
            obj.insert("already_running".to_owned(), Value::Bool(true));
            obj.insert("shared_desktop_host".to_owned(), Value::Bool(false));
        }
        if args.json {
            write_json_pretty(output, &payload)?;
        } else {
            let pid = payload.get("pid").and_then(Value::as_u64).unwrap_or(0);
            writeln!(output, "daemon: already running (pid {pid})")
                .map_err(|e| CliError::io("writing output", e))?;
        }
        return Ok(Outcome::Success);
    }

    let exe = std::env::current_exe()
        .map_err(|err| CliError::io("locating current pica executable", err))?;
    let mut cmd = Command::new(&exe);
    cmd.arg("daemon")
        .arg("--ipc-dir")
        .arg(endpoint.directory())
        .arg("serve");
    if let Some(ref ws_path) = ws {
        cmd.arg("--workspace").arg(ws_path);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
    }

    let mut child = cmd
        .spawn()
        .map_err(|err| CliError::io("spawning background pica daemon", err))?;

    let deadline = Instant::now() + STARTUP_WAIT;
    let mut status_payload = None;
    while Instant::now() < deadline {
        if let Ok(Some(exit)) = child.try_wait() {
            return Err(CliError::Usage(format!(
                "background pica daemon exited prematurely with status {exit}"
            )));
        }
        if let Ok(status) = IpcClient::command(
            &endpoint,
            None,
            "daemon_status",
            json!({}),
            Some("pica-cli".to_owned()),
            None,
        ) {
            status_payload = Some(status);
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }

    let mut payload = status_payload.ok_or_else(|| {
        let _ = child.kill();
        CliError::Usage("timed out waiting for background pica daemon to start".to_owned())
    })?;
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("started".to_owned(), Value::Bool(true));
        obj.insert("already_running".to_owned(), Value::Bool(false));
    }

    if args.json {
        write_json_pretty(output, &payload)?;
    } else {
        let pid = payload.get("pid").and_then(Value::as_u64).unwrap_or(0);
        let docs = payload
            .get("cached_documents")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        writeln!(
            output,
            "daemon: started (pid {pid}, cached_documents={docs})"
        )
        .map_err(|e| CliError::io("writing output", e))?;
    }
    Ok(Outcome::Success)
}

fn run_status(
    args: &DaemonArgs,
    workspace: Option<&Path>,
    output: &mut dyn Write,
) -> Result<Outcome, CliError> {
    let desktop_ep = resolve_base_endpoint(args.ipc_dir.as_deref())?;
    let endpoint = desktop_ep.daemon();
    let ws = workspace.map(canonical_dir);

    if let Some(data) = probe_desktop_host_status(&desktop_ep, ws.clone()) {
        if args.json {
            write_json_pretty(output, &data)?;
        } else {
            let pid = data.get("pid").and_then(Value::as_u64).unwrap_or(0);
            let uptime = data.get("uptime_secs").and_then(Value::as_u64).unwrap_or(0);
            let mode = data
                .get("host_mode")
                .and_then(Value::as_str)
                .unwrap_or("desktop");
            let docs = data
                .get("cached_documents")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            writeln!(
                output,
                "daemon: running via shared desktop host (pid {pid}, mode={mode}, uptime={uptime}s, cached_documents={docs})"
            )
            .map_err(|e| CliError::io("writing output", e))?;
            if let Some(workspaces) = data.get("workspaces").and_then(Value::as_array) {
                for w in workspaces {
                    if let Some(s) = w.as_str() {
                        writeln!(output, "  workspace: {s}")
                            .map_err(|e| CliError::io("writing output", e))?;
                    }
                }
            }
        }
        return Ok(Outcome::Success);
    }

    match IpcClient::command(
        &endpoint,
        ws,
        "daemon_status",
        json!({}),
        Some("pica-cli".to_owned()),
        None,
    ) {
        Ok(raw) => {
            let mut data = redact_sensitive_json(&raw);
            if let Some(obj) = data.as_object_mut() {
                obj.insert("shared_desktop_host".to_owned(), Value::Bool(false));
            }
            if args.json {
                write_json_pretty(output, &data)?;
            } else {
                let pid = data.get("pid").and_then(Value::as_u64).unwrap_or(0);
                let uptime = data.get("uptime_secs").and_then(Value::as_u64).unwrap_or(0);
                let docs = data
                    .get("cached_documents")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                writeln!(
                    output,
                    "daemon: running (pid {pid}, uptime={uptime}s, cached_documents={docs})"
                )
                .map_err(|e| CliError::io("writing output", e))?;
                if let Some(workspaces) = data.get("workspaces").and_then(Value::as_array) {
                    for w in workspaces {
                        if let Some(s) = w.as_str() {
                            writeln!(output, "  workspace: {s}")
                                .map_err(|e| CliError::io("writing output", e))?;
                        }
                    }
                }
            }
            Ok(Outcome::Success)
        }
        Err(_) => {
            let stopped = json!({
                "running": false,
                "shared_desktop_host": false,
                "ipc_dir": endpoint.directory().display().to_string(),
            });
            if args.json {
                write_json_pretty(output, &stopped)?;
            } else {
                writeln!(output, "daemon: stopped")
                    .map_err(|e| CliError::io("writing output", e))?;
            }
            Ok(Outcome::Success)
        }
    }
}

fn run_stop(args: &DaemonArgs, output: &mut dyn Write) -> Result<Outcome, CliError> {
    let desktop_ep = resolve_base_endpoint(args.ipc_dir.as_deref())?;
    let endpoint = desktop_ep.daemon();
    match IpcClient::command(
        &endpoint,
        None,
        "daemon_stop",
        json!({}),
        Some("pica-cli".to_owned()),
        None,
    ) {
        Ok(data) => {
            let deadline = Instant::now() + STOP_WAIT;
            while endpoint.is_primary_running() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(15));
            }
            let pid = data.get("pid").and_then(Value::as_u64).unwrap_or(0);
            let payload = json!({
                "stopped": true,
                "was_running": true,
                "shared_desktop_host": false,
                "pid": pid,
            });
            if args.json {
                write_json_pretty(output, &payload)?;
            } else {
                writeln!(output, "daemon: stopped (pid {pid})")
                    .map_err(|e| CliError::io("writing output", e))?;
            }
            Ok(Outcome::Success)
        }
        Err(_) => {
            // Check whether a headless (`--serve`) or windowless (`--background`)
            // single-host desktop service is running on `desktop.*`.
            if let Some(status) = probe_desktop_host_status(&desktop_ep, None) {
                let host_mode = status
                    .get("host_mode")
                    .and_then(Value::as_str)
                    .unwrap_or("desktop");
                let window_visible = status
                    .get("window_visible")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let can_stop = host_mode == "serve"
                    || (host_mode == "background" && !window_visible)
                    || !window_visible;
                if can_stop
                    && let Ok(stop_data) = IpcClient::command(
                        &desktop_ep,
                        None,
                        "daemon_stop",
                        json!({}),
                        Some("pica-cli".to_owned()),
                        None,
                    )
                {
                    let deadline = Instant::now() + STOP_WAIT;
                    while desktop_ep.is_primary_running() && Instant::now() < deadline {
                        thread::sleep(Duration::from_millis(15));
                    }
                    let pid = stop_data
                        .get("pid")
                        .and_then(Value::as_u64)
                        .or_else(|| status.get("pid").and_then(Value::as_u64))
                        .unwrap_or(0);
                    let payload = json!({
                        "stopped": true,
                        "was_running": true,
                        "shared_desktop_host": true,
                        "host_mode": host_mode,
                        "pid": pid,
                    });
                    if args.json {
                        write_json_pretty(output, &payload)?;
                    } else {
                        writeln!(
                            output,
                            "daemon: stopped shared {host_mode} host (pid {pid})"
                        )
                        .map_err(|e| CliError::io("writing output", e))?;
                    }
                    return Ok(Outcome::Success);
                }
                let pid = status.get("pid").and_then(Value::as_u64).unwrap_or(0);
                let payload = json!({
                    "stopped": false,
                    "was_running": false,
                    "desktop_host_running": true,
                    "host_mode": host_mode,
                    "pid": pid,
                });
                if args.json {
                    write_json_pretty(output, &payload)?;
                } else {
                    writeln!(
                        output,
                        "daemon: interactive desktop GUI host is active (pid {pid}); quit Pica desktop to stop it"
                    )
                    .map_err(|e| CliError::io("writing output", e))?;
                }
                return Ok(Outcome::Success);
            }

            let payload = json!({
                "stopped": false,
                "was_running": false,
            });
            if args.json {
                write_json_pretty(output, &payload)?;
            } else {
                writeln!(output, "daemon: not running")
                    .map_err(|e| CliError::io("writing output", e))?;
            }
            Ok(Outcome::Success)
        }
    }
}

struct DaemonHttpHandler {
    tx: mpsc::Sender<DaemonRequest>,
    shutdown: Arc<AtomicBool>,
}

impl DaemonHttpHandler {
    fn send_and_wait(&self, req: DaemonRequest, reply_rx: &mpsc::Receiver<Response>) -> Response {
        if self.tx.send(req).is_err() {
            return Response::Error {
                code: "shutting_down".to_owned(),
                message: "daemon is shutting down".to_owned(),
            };
        }
        let deadline = Instant::now() + Duration::from_secs(180);
        loop {
            if self.shutdown.load(Ordering::Acquire) {
                return Response::Error {
                    code: "shutting_down".to_owned(),
                    message: "daemon is shutting down".to_owned(),
                };
            }
            let now = Instant::now();
            if now >= deadline {
                return Response::Error {
                    code: "timeout".to_owned(),
                    message: "daemon timed out processing HTTP request".to_owned(),
                };
            }
            let slice = (deadline - now).min(Duration::from_millis(25));
            match reply_rx.recv_timeout(slice) {
                Ok(resp) => return resp,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Response::Error {
                        code: "shutting_down".to_owned(),
                        message: "daemon disconnected".to_owned(),
                    };
                }
            }
        }
    }
}

impl HttpHandler for DaemonHttpHandler {
    fn status(&self, scope: TokenScope) -> Value {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        let req = DaemonRequest {
            workspace: None,
            command: "daemon_status".to_owned(),
            args: json!({}),
            client: "pica-http".to_owned(),
            mode: Some("read-only".to_owned()),
            reply_tx,
        };
        match self.send_and_wait(req, &reply_rx) {
            Response::CommandResult { mut data } => {
                if let Some(obj) = data.as_object_mut() {
                    obj.insert("scope".to_owned(), json!(scope.as_str()));
                }
                redact_sensitive_json(&data)
            }
            Response::Error { code, message } => json!({
                "running": false,
                "error": { "code": code, "message": message },
            }),
            Response::Opened | Response::Ready { .. } => json!({ "running": true }),
        }
    }

    fn rpc(&self, scope: TokenScope, request: HttpRpcRequest) -> Result<Value, (String, String)> {
        let required = required_scope_for_command(&request.command);
        if !scope.satisfies(required) {
            return Err((
                "forbidden".to_owned(),
                format!(
                    "scope '{}' cannot invoke '{}' (requires '{}')",
                    scope.as_str(),
                    request.command,
                    required.as_str(),
                ),
            ));
        }
        let effective_mode = if scope == TokenScope::ReadOnly {
            Some("read-only".to_owned())
        } else {
            request.mode
        };
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        let req = DaemonRequest {
            workspace: request.workspace,
            command: request.command,
            args: request.args,
            client: request.client.unwrap_or_else(|| "pica-http".to_owned()),
            mode: effective_mode,
            reply_tx,
        };
        match self.send_and_wait(req, &reply_rx) {
            Response::CommandResult { data } => Ok(redact_sensitive_json(&data)),
            Response::Error { code, message } => Err((code, message)),
            Response::Opened | Response::Ready { .. } => Ok(json!({ "opened": true })),
        }
    }
}

struct DaemonRequest {
    workspace: Option<PathBuf>,
    command: String,
    args: Value,
    client: String,
    mode: Option<String>,
    reply_tx: SyncSender<Response>,
}

/// Runs the foreground daemon loop on `endpoint.daemon()`.
///
/// Exported as `pub(crate)` so tests can also drive an in-process daemon on a
/// background thread when desired.
pub(crate) fn run_serve(
    ipc_dir: Option<&Path>,
    initial_workspace: Option<&Path>,
) -> Result<Outcome, CliError> {
    let endpoint = resolve_daemon_endpoint(ipc_dir)?;
    let Some(listener) = SingleInstance::acquire(endpoint.clone())? else {
        // Another daemon already owns this endpoint.
        return Ok(Outcome::Success);
    };
    listener.set_nonblocking(false)?;

    let shutdown = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::channel::<DaemonRequest>();

    let http_server = LocalHttpServer::bind(
        HttpServerConfig {
            port: 0,
            discovery_path: Some(endpoint.http_info_path()),
            ..HttpServerConfig::default()
        },
        DaemonHttpHandler {
            tx: tx.clone(),
            shutdown: Arc::clone(&shutdown),
        },
    )
    .ok();
    let http_port = http_server.as_ref().map(LocalHttpServer::port);
    let http_discovery = http_server
        .as_ref()
        .and_then(LocalHttpServer::discovery_path)
        .map(Path::to_path_buf);
    let broadcaster = http_server
        .as_ref()
        .map(|s| s.broadcaster().clone())
        .unwrap_or_default();

    let mut state = DaemonState::new(
        endpoint.directory().to_path_buf(),
        http_port,
        http_discovery,
        broadcaster,
    );
    if let Some(ws) = initial_workspace {
        let canonical = canonical_dir(ws);
        let _ = state.get_or_open(&canonical);
    }

    let shutdown_bg = Arc::clone(&shutdown);
    let tx_accept = tx.clone();
    let acceptor = thread::Builder::new()
        .name("pica-daemon-accept".to_owned())
        .spawn(move || {
            while !shutdown_bg.load(Ordering::Acquire) {
                let pending = match listener.accept_blocking() {
                    Ok(pending) => pending,
                    Err(_) => {
                        if shutdown_bg.load(Ordering::Acquire) {
                            break;
                        }
                        thread::sleep(Duration::from_millis(15));
                        continue;
                    }
                };
                if shutdown_bg.load(Ordering::Acquire) {
                    break;
                }
                let tx_peer = tx_accept.clone();
                let shutdown_peer = Arc::clone(&shutdown_bg);
                let _ = thread::Builder::new()
                    .name("pica-daemon-peer".to_owned())
                    .spawn(move || {
                        handle_daemon_peer(pending, &tx_peer, &shutdown_peer);
                    });
            }
            drop(listener);
        })
        .map_err(|err| CliError::io("spawning daemon acceptor thread", err))?;

    loop {
        match rx.recv_timeout(Duration::from_millis(150)) {
            Ok(req) => {
                if matches!(req.command.as_str(), "daemon_stop" | "shutdown" | "stop") {
                    let _ = req.reply_tx.send(Response::CommandResult {
                        data: json!({
                            "stopped": true,
                            "pid": std::process::id(),
                        }),
                    });
                    thread::sleep(Duration::from_millis(20));
                    shutdown.store(true, Ordering::Release);
                    endpoint.wake();
                    break;
                }
                let response = state.dispatch(
                    req.workspace.as_deref(),
                    &req.command,
                    req.args,
                    &req.client,
                    req.mode.as_deref(),
                );
                let _ = req.reply_tx.send(response);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                state.sync_all_file_events();
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    shutdown.store(true, Ordering::Release);
    if let Some(http) = http_server {
        http.shutdown();
    }
    endpoint.wake();
    let _ = acceptor.join();
    Ok(Outcome::Success)
}

fn handle_daemon_peer(
    pending: pica_ipc::PendingConnection,
    tx: &mpsc::Sender<DaemonRequest>,
    shutdown: &Arc<AtomicBool>,
) {
    let Ok(mut conn) = pending.handshake() else {
        return;
    };
    let kind = conn.kind();
    let handshake_ws = conn.workspace().map(Path::to_path_buf);

    while !shutdown.load(Ordering::Acquire) {
        let Ok(Some(req)) = conn.receive() else {
            break;
        };
        match (kind, req) {
            (
                ClientKind::Cli,
                Request::Command {
                    workspace,
                    command,
                    args,
                    client,
                    mode,
                },
            ) => {
                let is_stop = command == "daemon_stop";
                let (reply_tx, reply_rx) = mpsc::sync_channel::<Response>(1);
                if tx
                    .send(DaemonRequest {
                        workspace: workspace.or_else(|| handshake_ws.clone()),
                        command,
                        args,
                        client: client.unwrap_or_else(|| "pica-cli".to_owned()),
                        mode,
                        reply_tx,
                    })
                    .is_err()
                {
                    break;
                }
                match reply_rx.recv_timeout(Duration::from_secs(180)) {
                    Ok(response) => {
                        if conn.respond(&response).is_err() || is_stop {
                            break;
                        }
                    }
                    Err(_) => {
                        let _ = conn.respond(&Response::Error {
                            code: "timeout".to_owned(),
                            message: "daemon timed out processing request".to_owned(),
                        });
                        break;
                    }
                }
            }
            _ => {
                let _ = conn.respond(&Response::Error {
                    code: "invalid_request".to_owned(),
                    message: "daemon only accepts CLI control-plane commands".to_owned(),
                });
            }
        }
    }
}

struct DaemonState {
    started_at: Instant,
    ipc_dir: PathBuf,
    http_port: Option<u16>,
    http_discovery: Option<PathBuf>,
    broadcaster: EventBroadcaster,
    workspaces: HashMap<PathBuf, WarmWorkspace>,
}

impl DaemonState {
    fn new(
        ipc_dir: PathBuf,
        http_port: Option<u16>,
        http_discovery: Option<PathBuf>,
        broadcaster: EventBroadcaster,
    ) -> Self {
        Self {
            started_at: Instant::now(),
            ipc_dir,
            http_port,
            http_discovery,
            broadcaster,
            workspaces: HashMap::new(),
        }
    }

    fn sync_all_file_events(&mut self) {
        let broadcaster = self.broadcaster.clone();
        for warm in self.workspaces.values_mut() {
            warm.sync_file_events(&broadcaster);
        }
    }

    fn status_json(&self) -> Value {
        let mut ws_list: Vec<String> = self
            .workspaces
            .keys()
            .map(|p| p.display().to_string())
            .collect();
        ws_list.sort();
        let cached_documents: usize = self.workspaces.values().map(|w| w.cached_docs.len()).sum();
        redact_sensitive_json(&json!({
            "running": true,
            "shared_desktop_host": false,
            "host_mode": "daemon",
            "pid": std::process::id(),
            "uptime_secs": self.started_at.elapsed().as_secs(),
            "ipc_dir": self.ipc_dir.display().to_string(),
            "http_port": self.http_port,
            "http_discovery": self.http_discovery.as_ref().map(|p| p.display().to_string()),
            "workspaces": ws_list,
            "cached_documents": cached_documents,
        }))
    }

    fn get_or_open(&mut self, workspace: &Path) -> Result<&mut WarmWorkspace, (String, String)> {
        let canonical = canonical_dir(workspace);
        if !self.workspaces.contains_key(&canonical) {
            let warm = WarmWorkspace::open(canonical.clone())
                .map_err(|err| ("workspace_error".to_owned(), err.to_string()))?;
            self.workspaces.insert(canonical.clone(), warm);
        }
        self.workspaces.get_mut(&canonical).ok_or_else(|| {
            (
                "internal".to_owned(),
                "workspace missing after open".to_owned(),
            )
        })
    }

    fn dispatch(
        &mut self,
        workspace: Option<&Path>,
        command: &str,
        args: Value,
        client: &str,
        mode: Option<&str>,
    ) -> Response {
        let broadcaster = self.broadcaster.clone();
        match command {
            "daemon_status" => {
                self.sync_all_file_events();
                Response::CommandResult {
                    data: self.status_json(),
                }
            }
            "daemon_warm" => {
                let Some(ws) = workspace else {
                    return Response::Error {
                        code: "invalid_argument".to_owned(),
                        message: "daemon_warm requires a workspace path".to_owned(),
                    };
                };
                match self.get_or_open(ws) {
                    Ok(warm) => {
                        warm.sync_file_events(&broadcaster);
                        let mut status = self.status_json();
                        if let Some(obj) = status.as_object_mut() {
                            obj.insert("warmed".to_owned(), Value::Bool(true));
                        }
                        Response::CommandResult { data: status }
                    }
                    Err((code, message)) => Response::Error { code, message },
                }
            }
            "daemon_events" => {
                let Some(ws) = workspace else {
                    return Response::Error {
                        code: "invalid_argument".to_owned(),
                        message: "daemon_events requires a workspace path".to_owned(),
                    };
                };
                let since = args.get("since").and_then(Value::as_u64).unwrap_or(0);
                match self.get_or_open(ws) {
                    Ok(warm) => {
                        warm.sync_file_events(&broadcaster);
                        let events: Vec<Value> = warm
                            .events
                            .iter()
                            .filter(|ev| ev.seq > since)
                            .map(|ev| ev.payload.clone())
                            .collect();
                        Response::CommandResult {
                            data: json!({
                                "events": events,
                                "latest_seq": warm.latest_seq,
                            }),
                        }
                    }
                    Err((code, message)) => Response::Error { code, message },
                }
            }
            _ => {
                let Some(ws) = workspace else {
                    return Response::Error {
                        code: "no_workspace".to_owned(),
                        message: "daemon command requires a workspace path".to_owned(),
                    };
                };
                let warm = match self.get_or_open(ws) {
                    Ok(w) => w,
                    Err((code, message)) => return Response::Error { code, message },
                };
                warm.sync_file_events(&broadcaster);
                warm.execute(command, args, client, mode, &broadcaster)
            }
        }
    }
}

struct DaemonEvent {
    seq: u64,
    payload: Value,
}

struct WarmWorkspace {
    root: PathBuf,
    mcp: McpServer,
    index: WorkspaceIndex,
    cached_docs: BTreeMap<WorkspacePath, ParsedSearchDoc>,
    cached_bytes: usize,
    events: VecDeque<DaemonEvent>,
    latest_seq: u64,
}

impl WarmWorkspace {
    fn open(root: PathBuf) -> Result<Self, pica_workspace::WorkspaceError> {
        let session = WorkspaceSession::open(&root, WorkspaceConfig::default())?;
        let index = session.workspace_index();
        let mcp = McpServer::new(
            session,
            ServerConfig {
                mode: WriteMode::AutoApply,
                max_cached_documents: MAX_WARM_DOCS,
                ..ServerConfig::default()
            },
        );
        let mut warm = Self {
            root,
            mcp,
            index,
            cached_docs: BTreeMap::new(),
            cached_bytes: 0,
            events: VecDeque::new(),
            latest_seq: 0,
        };
        warm.populate_all_docs();
        Ok(warm)
    }

    fn populate_all_docs(&mut self) {
        self.cached_docs.clear();
        self.cached_bytes = 0;
        let paths: Vec<WorkspacePath> = self.index.documents().map(|d| d.path().clone()).collect();
        for path in paths {
            if self.cached_docs.len() >= MAX_WARM_DOCS || self.cached_bytes >= MAX_WARM_BYTES {
                break;
            }
            self.refresh_cached_doc(&path);
        }
    }

    fn refresh_cached_doc(&mut self, path: &WorkspacePath) {
        let existing = self.mcp.workspace().find_open(path);
        let opened = match self.mcp.workspace_mut().open_document(path) {
            Ok(id) => match self.mcp.workspace_mut().reconcile_with_disk(id) {
                Ok(DiskState::Unchanged | DiskState::Diverged) => Some(id),
                Ok(DiskState::Reloaded(fresh)) => Some(fresh),
                Err(_) => {
                    let _ = self.mcp.workspace_mut().close_document(id);
                    None
                }
            },
            Err(_) => {
                if let Some(id) = existing {
                    let _ = self.mcp.workspace_mut().close_document(id);
                }
                None
            }
        };
        let Some(doc) = opened.and_then(|id| self.mcp.workspace().document(id)) else {
            if let Some(old) = self.cached_docs.remove(path) {
                self.cached_bytes = self.cached_bytes.saturating_sub(old.rope.len());
            }
            return;
        };
        let parsed = ParsedSearchDoc::from_parts(doc.text().clone(), doc.syntax().clone());
        let bytes = parsed.rope.len();
        if let Some(old) = self.cached_docs.remove(path) {
            self.cached_bytes = self.cached_bytes.saturating_sub(old.rope.len());
        }
        self.cached_bytes = self.cached_bytes.saturating_add(bytes);
        self.cached_docs.insert(path.clone(), parsed);
    }

    fn push_event(&mut self, event_name: &str, extra: Value, broadcaster: &EventBroadcaster) {
        self.latest_seq = self.latest_seq.saturating_add(1);
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0_u64, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        let clean_extra = redact_sensitive_json(&extra);
        let mut obj = serde_json::Map::new();
        obj.insert("seq".to_owned(), json!(self.latest_seq));
        obj.insert("event".to_owned(), json!(event_name));
        obj.insert("source".to_owned(), json!("daemon"));
        obj.insert("timestamp_ms".to_owned(), json!(ts));
        obj.insert(
            "workspace".to_owned(),
            json!(self.root.display().to_string()),
        );
        if let Some(map) = clean_extra.as_object() {
            for (k, v) in map {
                obj.insert(k.clone(), v.clone());
            }
        }
        let payload = Value::Object(obj);
        if self.events.len() >= MAX_DAEMON_EVENTS {
            self.events.pop_front();
        }
        self.events.push_back(DaemonEvent {
            seq: self.latest_seq,
            payload: payload.clone(),
        });
        if let Ok(sse_ev) = SseEvent::json(event_name, &payload) {
            let _ = broadcaster.publish(sse_ev.with_id(self.latest_seq.to_string()));
        }
    }

    fn sync_file_events(&mut self, broadcaster: &EventBroadcaster) {
        let update = self.mcp.workspace_mut().poll_file_events();
        match update.changes {
            FileChanges::None => {}
            FileChanges::Rescan => {
                let snapshot = self.mcp.workspace().snapshot();
                self.index = snapshot.index();
                self.populate_all_docs();
                self.push_event("workspace_rescan", json!({}), broadcaster);
            }
            FileChanges::Paths(paths) => {
                let changes = FileChanges::Paths(paths.clone());
                let snapshot = self.mcp.workspace().snapshot();
                self.index.apply_changes(&snapshot, &changes);
                let mut changed_strs = Vec::new();
                for p in &paths {
                    changed_strs.push(p.as_str().to_owned());
                    if p.is_markdown() {
                        self.refresh_cached_doc(p);
                    }
                }
                self.push_event(
                    "file_changed",
                    json!({ "paths": changed_strs }),
                    broadcaster,
                );
            }
        }
    }

    fn execute(
        &mut self,
        command: &str,
        mut args: Value,
        client: &str,
        mode: Option<&str>,
        broadcaster: &EventBroadcaster,
    ) -> Response {
        // Hot warm-memory fast path for structured search delegating directly to
        // `pica-mcp`'s shared pure search & enrichment implementation.
        if command == "workspace_search_structured" && self.cached_docs.len() == self.index.len() {
            return match search_structured_in_memory(
                &self.root,
                &self.cached_docs,
                &self.index.skipped,
                &args,
            ) {
                Ok(mut data) => {
                    if let Some(obj) = data.as_object_mut() {
                        obj.insert("cached".to_owned(), Value::Bool(true));
                    }
                    Response::CommandResult { data }
                }
                Err(failure) => Response::Error {
                    code: failure.code.as_str().to_owned(),
                    message: failure.message,
                },
            };
        }

        let effective_mode = mode.and_then(WriteMode::parse);
        let is_dry_run = args
            .get("dry_run")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        // If a one-shot write omitted expected_revision (null), resolve current revision.
        if let Some(obj) = args.as_object_mut()
            && obj.get("expected_revision").is_some_and(Value::is_null)
            && let Some(path) = obj.get("path").and_then(Value::as_str).map(str::to_owned)
            && let Ok(read) = self.mcp.execute_command(
                client,
                "doc_read",
                json!({ "path": path }),
                effective_mode,
            )
            && let Some(rev) = read.get("revision").and_then(Value::as_u64)
        {
            obj.insert("expected_revision".to_owned(), json!(rev));
        }

        let affected_path = args
            .get("path")
            .or_else(|| args.get("from_path"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let rename_to = args
            .get("to_path")
            .and_then(Value::as_str)
            .map(str::to_owned);

        match self
            .mcp
            .execute_command(client, command, args, effective_mode)
        {
            Ok(mut data) => {
                if command == "doc_outline"
                    && let Some(ref p) = affected_path
                    && let Ok(rel) = self.mcp.workspace().resolve(p)
                    && self.cached_docs.contains_key(&rel)
                    && let Some(obj) = data.as_object_mut()
                {
                    obj.insert("cached".to_owned(), Value::Bool(true));
                }
                if !is_dry_run && is_write_command(command) {
                    if command == "doc_rename" {
                        let snapshot = self.mcp.workspace().snapshot();
                        self.index = snapshot.index();
                        self.populate_all_docs();
                        self.push_event(
                            "document_renamed",
                            json!({
                                "from": affected_path,
                                "to": rename_to,
                                "client": client,
                            }),
                            broadcaster,
                        );
                    } else if let Some(ref p) = affected_path
                        && let Ok(rel) = self.mcp.workspace().resolve(p)
                    {
                        let mut set = std::collections::BTreeSet::new();
                        set.insert(rel.clone());
                        let snapshot = self.mcp.workspace().snapshot();
                        self.index
                            .apply_changes(&snapshot, &FileChanges::Paths(set));
                        self.refresh_cached_doc(&rel);
                        self.push_event(
                            "document_saved",
                            json!({
                                "path": rel.as_str(),
                                "command": command,
                                "client": client,
                            }),
                            broadcaster,
                        );
                    }
                }
                Response::CommandResult {
                    data: redact_sensitive_json(&data),
                }
            }
            Err(failure) => Response::Error {
                code: failure.code.as_str().to_owned(),
                message: failure.message,
            },
        }
    }
}

fn is_write_command(command: &str) -> bool {
    matches!(
        command,
        "doc_create"
            | "doc_edit_section"
            | "doc_apply_edits"
            | "doc_update_frontmatter"
            | "doc_apply_lint_fixes"
            | "doc_apply_quickfix"
            | "doc_edit_table"
            | "doc_rename"
            | "workspace_apply_safe_fixes"
    )
}
