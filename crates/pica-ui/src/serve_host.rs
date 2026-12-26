//! Pure headless single-host service (`pica-desktop --serve`).
//!
//! Runs the canonical workspace engine (`WorkspaceSession` + `McpServer` +
//! `WorkspaceIndex` + warm `ParsedSearchDoc` cache), local IPC (`desktop.sock`
//! / Windows loopback TCP), and local loopback HTTP `/v1/*` + `/v1/events` SSE
//! server (`desktop.http.json`) WITHOUT ever initializing AppKit, Rune, or GPU.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use pica_ipc::{
    ClientKind, Endpoint, EventBroadcaster, HttpHandler, HttpRpcRequest, HttpServerConfig,
    IpcClient, LocalHttpServer, PendingConnection, Request, Response, SingleInstance, SseEvent,
    TokenScope, redact_sensitive_json, required_scope_for_command,
};
use pica_mcp::{WarmWorkspace, WarmWorkspaceEvent};
use serde_json::{Value, json};

use crate::ipc_mcp_host::stop_standalone_daemon_best_effort;

const MAX_SERVE_EVENTS: usize = 256;

fn canonical_dir(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

struct ServeRequest {
    workspace: Option<PathBuf>,
    command: String,
    args: Value,
    client: String,
    mode: Option<String>,
    scope: Option<TokenScope>,
    reply_tx: SyncSender<Response>,
}

struct ServeHttpHandler {
    tx: Sender<ServeRequest>,
    shutdown: Arc<AtomicBool>,
}

impl ServeHttpHandler {
    fn send_and_wait(&self, req: ServeRequest, reply_rx: &Receiver<Response>) -> Response {
        if self.tx.send(req).is_err() {
            return Response::error("shutting_down", "headless host is shutting down");
        }
        let deadline = Instant::now() + Duration::from_secs(180);
        loop {
            if self.shutdown.load(Ordering::Acquire) {
                return Response::error("shutting_down", "headless host is shutting down");
            }
            let now = Instant::now();
            if now >= deadline {
                return Response::error(
                    "timeout",
                    "headless host timed out processing HTTP request",
                );
            }
            let slice = (deadline - now).min(Duration::from_millis(25));
            match reply_rx.recv_timeout(slice) {
                Ok(resp) => return resp,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Response::error("shutting_down", "headless host disconnected");
                }
            }
        }
    }
}

impl HttpHandler for ServeHttpHandler {
    fn status(&self, scope: TokenScope) -> Value {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        let req = ServeRequest {
            workspace: None,
            command: "ui_status".to_owned(),
            args: json!({}),
            client: "pica-http".to_owned(),
            mode: Some("read-only".to_owned()),
            scope: Some(scope),
            reply_tx,
        };
        match self.send_and_wait(req, &reply_rx) {
            Response::CommandResult { mut data } => {
                if let Some(obj) = data.as_object_mut() {
                    obj.insert("scope".to_owned(), json!(scope.as_str()));
                }
                redact_sensitive_json(&data)
            }
            Response::Error {
                code,
                message,
                hint,
            } => json!({
                "live": false,
                "running": false,
                "error": { "code": code, "message": message, "hint": hint },
            }),
            Response::Opened | Response::Ready { .. } => json!({ "live": true, "running": true }),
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
        let req = ServeRequest {
            workspace: request.workspace,
            command: request.command,
            args: request.args,
            client: request.client.unwrap_or_else(|| "pica-http".to_owned()),
            mode: effective_mode,
            scope: Some(scope),
            reply_tx,
        };
        match self.send_and_wait(req, &reply_rx) {
            Response::CommandResult { data } => Ok(redact_sensitive_json(&data)),
            Response::Error { code, message, .. } => Err((code, message)),
            Response::Opened | Response::Ready { .. } => Ok(json!({ "opened": true })),
        }
    }
}

/// Runs the pure headless single-host daemon on `endpoint` (`desktop.*` +
/// `desktop.http.json`) until stopped via IPC/HTTP (`daemon_stop` / `ui_quit` /
/// `shutdown` / `stop`).
///
/// Never initializes Rune, AppKit, or any GPU context.
pub(crate) fn run_headless_serve(
    endpoint: Endpoint,
    initial_workspace: Option<&Path>,
) -> Result<(), String> {
    let listener = match SingleInstance::acquire(endpoint.clone()) {
        Ok(Some(listener)) => listener,
        Ok(None) => {
            // Another primary single-host (GUI, --background, or --serve) already owns
            // this endpoint; warm the requested workspace if provided and exit cleanly.
            if let Some(ws) = initial_workspace {
                let _ = IpcClient::command(
                    &endpoint,
                    Some(canonical_dir(ws)),
                    "daemon_warm",
                    json!({}),
                    Some("pica-desktop".to_owned()),
                    None,
                );
            }
            return Ok(());
        }
        Err(err) => {
            return Err(format!(
                "could not acquire single-host IPC endpoint {}: {err}",
                endpoint.directory().display()
            ));
        }
    };

    // Single-host convergence: stop any redundant standalone `pica daemon` in
    // the same IPC directory now that this single host owns `desktop.*`.
    stop_standalone_daemon_best_effort(&endpoint);

    listener
        .set_nonblocking(false)
        .map_err(|err| format!("could not configure IPC listener: {err}"))?;

    let shutdown = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::channel::<ServeRequest>();

    let http_server = LocalHttpServer::bind(
        HttpServerConfig {
            port: 0,
            discovery_path: Some(endpoint.http_info_path()),
            ..HttpServerConfig::default()
        },
        ServeHttpHandler {
            tx: tx.clone(),
            shutdown: Arc::clone(&shutdown),
        },
    )
    .map_err(|err| format!("could not start local HTTP/SSE server: {err}"))?;

    let http_port = http_server.port();
    let http_discovery = http_server.discovery_path().map(Path::to_path_buf);
    let broadcaster = http_server.broadcaster().clone();

    let mut state = ServeHostState::new(
        endpoint.directory().to_path_buf(),
        http_port,
        http_discovery,
        broadcaster,
    );
    if let Some(ws) = initial_workspace {
        let canonical = canonical_dir(ws);
        state
            .get_or_open(&canonical)
            .map_err(|(_, msg)| format!("could not open workspace {}: {msg}", ws.display()))?;
    }

    let shutdown_bg = Arc::clone(&shutdown);
    let tx_accept = tx.clone();
    let acceptor = thread::Builder::new()
        .name("pica-serve-accept".to_owned())
        .spawn(move || {
            while !shutdown_bg.load(Ordering::Acquire) {
                let pending = match listener.accept_blocking() {
                    Ok(p) => p,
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
                    .name("pica-serve-peer".to_owned())
                    .spawn(move || {
                        handle_serve_peer(pending, &tx_peer, &shutdown_peer);
                    });
            }
            drop(listener);
        })
        .map_err(|err| format!("could not spawn IPC accept thread: {err}"))?;

    // Main single-writer service loop: poll filesystem watchers periodically
    // while processing IPC & HTTP requests without any lock contention.
    loop {
        match rx.recv_timeout(Duration::from_millis(150)) {
            Ok(req) => {
                if matches!(
                    req.command.as_str(),
                    "daemon_stop" | "ui_quit" | "shutdown" | "stop"
                ) {
                    let _ = req.reply_tx.send(Response::CommandResult {
                        data: json!({
                            "stopped": true,
                            "pid": std::process::id(),
                            "host_mode": "serve",
                        }),
                    });
                    // Allow the HTTP/IPC peer thread a brief moment to flush the reply
                    // before tearing down sockets.
                    thread::sleep(Duration::from_millis(20));
                    shutdown.store(true, Ordering::Release);
                    break;
                }
                let response = state.dispatch(
                    req.workspace.as_deref(),
                    &req.command,
                    req.args,
                    &req.client,
                    req.mode.as_deref(),
                    req.scope,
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
    http_server.shutdown();
    endpoint.wake();
    let _ = acceptor.join();
    Ok(())
}

fn handle_serve_peer(
    pending: PendingConnection,
    tx: &Sender<ServeRequest>,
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
            (_, Request::Activate) => {
                let _ = conn.respond(&Response::Opened);
            }
            (_, Request::Open { path }) => {
                let target_ws = if path.is_file() {
                    path.parent().map(Path::to_path_buf)
                } else {
                    Some(path)
                };
                if let Some(ws) = target_ws {
                    let (reply_tx, reply_rx) = mpsc::sync_channel(1);
                    if tx
                        .send(ServeRequest {
                            workspace: Some(ws),
                            command: "daemon_warm".to_owned(),
                            args: json!({}),
                            client: "pica-desktop".to_owned(),
                            mode: None,
                            scope: None,
                            reply_tx,
                        })
                        .is_ok()
                    {
                        let _ = reply_rx.recv_timeout(Duration::from_secs(10));
                    }
                }
                let _ = conn.respond(&Response::Opened);
            }
            (ClientKind::Desktop, Request::Command { .. }) => {
                let _ = conn.respond(&Response::error(
                    "invalid_request",
                    "desktop connection only accepts activate/open requests",
                ));
            }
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
                let is_stop = matches!(
                    command.as_str(),
                    "daemon_stop" | "ui_quit" | "shutdown" | "stop"
                );
                let (reply_tx, reply_rx) = mpsc::sync_channel::<Response>(1);
                if tx
                    .send(ServeRequest {
                        workspace: workspace.or_else(|| handshake_ws.clone()),
                        command,
                        args,
                        client: client.unwrap_or_else(|| "pica-cli".to_owned()),
                        mode,
                        scope: None,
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
                        let _ = conn.respond(&Response::error(
                            "timeout",
                            "headless host timed out processing request",
                        ));
                        break;
                    }
                }
            }
        }
    }
}

struct ServeHostState {
    started_at: Instant,
    ipc_dir: PathBuf,
    http_port: u16,
    http_discovery: Option<PathBuf>,
    broadcaster: EventBroadcaster,
    default_workspace: Option<PathBuf>,
    workspaces: HashMap<PathBuf, WarmServeWorkspace>,
}

impl ServeHostState {
    fn new(
        ipc_dir: PathBuf,
        http_port: u16,
        http_discovery: Option<PathBuf>,
        broadcaster: EventBroadcaster,
    ) -> Self {
        Self {
            started_at: Instant::now(),
            ipc_dir,
            http_port,
            http_discovery,
            broadcaster,
            default_workspace: None,
            workspaces: HashMap::new(),
        }
    }

    fn sync_all_file_events(&mut self) {
        for warm in self.workspaces.values_mut() {
            warm.sync_file_events(&self.broadcaster);
        }
    }

    fn status_json(&self) -> Value {
        let mut ws_list: Vec<String> = self
            .workspaces
            .keys()
            .map(|p| p.display().to_string())
            .collect();
        ws_list.sort();
        let cached_documents: usize = self
            .workspaces
            .values()
            .map(|w| w.inner.cached_docs_len())
            .sum();
        let primary_ws = self
            .default_workspace
            .as_ref()
            .map(|p| p.display().to_string())
            .or_else(|| ws_list.first().cloned());
        redact_sensitive_json(&json!({
            "live": true,
            "running": true,
            "shared_desktop_host": true,
            "host_mode": "serve",
            "headless": true,
            "window_visible": false,
            "dock_icon_visible": false,
            "pid": std::process::id(),
            "uptime_secs": self.started_at.elapsed().as_secs(),
            "ipc_dir": self.ipc_dir.display().to_string(),
            "http_port": self.http_port,
            "http_discovery": self.http_discovery.as_ref().map(|p| p.display().to_string()),
            "has_workspace": primary_ws.is_some(),
            "workspace": primary_ws,
            "workspaces": ws_list,
            "cached_documents": cached_documents,
            "write_mode": "auto-apply",
            "agent_read_only": false,
            "pending_proposals": 0,
            "inline_changes": 0,
        }))
    }

    fn get_or_open(
        &mut self,
        workspace: &Path,
    ) -> Result<&mut WarmServeWorkspace, (String, String)> {
        let canonical = canonical_dir(workspace);
        if !self.workspaces.contains_key(&canonical) {
            let warm = WarmServeWorkspace::open(canonical.clone())
                .map_err(|err| ("workspace_error".to_owned(), err.to_string()))?;
            if self.default_workspace.is_none() {
                self.default_workspace = Some(canonical.clone());
            }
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
        scope: Option<TokenScope>,
    ) -> Response {
        match command {
            "ui_status" | "daemon_status" => {
                self.sync_all_file_events();
                Response::CommandResult {
                    data: self.status_json(),
                }
            }
            "daemon_warm" => {
                let Some(ws) = workspace else {
                    return Response::error(
                        "invalid_argument",
                        "daemon_warm requires a workspace path",
                    );
                };
                match self.get_or_open(ws) {
                    Ok(_) => {
                        self.sync_all_file_events();
                        let mut status = self.status_json();
                        if let Some(obj) = status.as_object_mut() {
                            obj.insert("warmed".to_owned(), Value::Bool(true));
                        }
                        Response::CommandResult { data: status }
                    }
                    Err((code, message)) => Response::error(code, message),
                }
            }
            "daemon_events" => {
                let Some(ws) = workspace
                    .map(Path::to_path_buf)
                    .or_else(|| self.default_workspace.clone())
                else {
                    return Response::CommandResult {
                        data: json!({ "events": [], "latest_seq": 0 }),
                    };
                };
                let since = args.get("since").and_then(Value::as_u64).unwrap_or(0);
                let broadcaster = self.broadcaster.clone();
                match self.get_or_open(&ws) {
                    Ok(warm) => {
                        warm.sync_file_events(&broadcaster);
                        let events: Vec<Value> = warm
                            .events
                            .iter()
                            .filter(|ev| ev.seq > since)
                            .map(|ev| ev.payload.clone())
                            .collect();
                        Response::CommandResult {
                            data: json!({ "events": events, "latest_seq": warm.latest_seq }),
                        }
                    }
                    Err((code, message)) => Response::error(code, message),
                }
            }
            _ => {
                let Some(ws) = workspace
                    .map(Path::to_path_buf)
                    .or_else(|| self.default_workspace.clone())
                else {
                    return Response::error(
                        "no_workspace",
                        "headless host command requires a workspace path",
                    );
                };
                let effective_mode = if scope == Some(TokenScope::ReadOnly) {
                    Some("read-only")
                } else {
                    mode
                };
                let broadcaster = self.broadcaster.clone();
                match self.get_or_open(&ws) {
                    Ok(warm) => {
                        warm.sync_file_events(&broadcaster);
                        warm.execute(command, args, client, effective_mode, &broadcaster)
                    }
                    Err((code, message)) => Response::error(code, message),
                }
            }
        }
    }
}

struct ServeEvent {
    seq: u64,
    payload: Value,
}

struct WarmServeWorkspace {
    inner: WarmWorkspace,
    events: VecDeque<ServeEvent>,
    latest_seq: u64,
}

impl WarmServeWorkspace {
    fn open(root: PathBuf) -> Result<Self, pica_workspace::WorkspaceError> {
        Ok(Self {
            inner: WarmWorkspace::open(root)?,
            events: VecDeque::new(),
            latest_seq: 0,
        })
    }

    fn emit_events(&mut self, events: Vec<WarmWorkspaceEvent>, broadcaster: &EventBroadcaster) {
        for ev in events {
            self.push_event(ev.name, ev.payload, broadcaster);
        }
    }

    fn push_event(&mut self, event_name: &str, extra: Value, broadcaster: &EventBroadcaster) {
        self.latest_seq = self.latest_seq.saturating_add(1);
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0_u64, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        let clean_extra = redact_sensitive_json(&extra);
        let mut payload = json!({
            "seq": self.latest_seq,
            "event": event_name,
            "source": "serve",
            "timestamp_ms": ts,
            "workspace": self.inner.root().display().to_string(),
        });
        if let (Some(obj), Some(map)) = (payload.as_object_mut(), clean_extra.as_object()) {
            obj.extend(map.iter().map(|(k, v)| (k.clone(), v.clone())));
        }
        if self.events.len() >= MAX_SERVE_EVENTS {
            self.events.pop_front();
        }
        self.events.push_back(ServeEvent {
            seq: self.latest_seq,
            payload: payload.clone(),
        });
        if let Ok(sse_ev) = SseEvent::json(event_name, &payload) {
            let _ = broadcaster.publish(sse_ev.with_id(self.latest_seq.to_string()));
        }
    }

    fn sync_file_events(&mut self, broadcaster: &EventBroadcaster) {
        let events = self.inner.sync_file_events();
        self.emit_events(events, broadcaster);
    }

    fn execute(
        &mut self,
        command: &str,
        args: Value,
        client: &str,
        mode: Option<&str>,
        broadcaster: &EventBroadcaster,
    ) -> Response {
        let (outcome, events) = self.inner.execute(command, args, client, mode);
        self.emit_events(events, broadcaster);
        match outcome {
            Ok(data) => Response::CommandResult {
                data: redact_sensitive_json(&data),
            },
            Err(failure) => tool_failure_response(failure),
        }
    }
}

fn tool_failure_response(f: pica_mcp::ToolFailure) -> Response {
    if f.code == pica_mcp::ErrorCode::VerifyFailed {
        Response::error_with_hint(f.code.as_str(), f.message.clone(), f.to_value().to_string())
    } else {
        Response::error(f.code.as_str(), f.message)
    }
}
