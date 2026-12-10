//! Persistent background workspace daemon (`pica daemon start|status|stop|serve`).
//!
//! Keeps warm [`WorkspaceSession`]s, parsed [`SyntaxTree`]s, [`WorkspaceIndex`]es,
//! and native file watchers in memory over the current-user `daemon` IPC endpoint
//! (`daemon.sock` on Unix, authenticated `127.0.0.1` loopback on Windows) so
//! consecutive `pica doc search` / `pica doc outline` / `pica doc ...` commands
//! execute without cold-scanning disk.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fs;
use std::io::Write;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use pica_buffer::{BufferOffset, Rope, TextSource};
use pica_editor::{FindOptions, FindState};
use pica_ipc::{ClientKind, Endpoint, IpcClient, IpcError, Request, Response, SingleInstance};
use pica_markdown::cst::{child_of_kind, link_target, text_without_prefixes};
use pica_markdown::{
    DialectFlags, OutlineItem, RedElement, RedNode, SyntaxKind, SyntaxTree, outline,
};
use pica_mcp::{McpServer, ServerConfig, WriteMode};
use pica_workspace::{
    FileChanges, WorkspaceConfig, WorkspaceIndex, WorkspacePath, WorkspaceSession,
};
use serde_json::{Value, json};

use crate::cli::{DaemonAction, DaemonArgs, ModeArg};
use crate::commands::Outcome;
use crate::error::CliError;

const MAX_WARM_DOCS: usize = 512;
const MAX_WARM_BYTES: usize = 64 << 20;
const MAX_DAEMON_EVENTS: usize = 256;
const STARTUP_WAIT: Duration = Duration::from_secs(5);
const STOP_WAIT: Duration = Duration::from_secs(3);

/// Resolves the user's base IPC directory (`--ipc-dir`, `PICA_IPC_DIR`, or `Endpoint::user()`).
pub(crate) fn resolve_base_endpoint(ipc_dir: Option<&Path>) -> Result<Endpoint, CliError> {
    if let Some(dir) = ipc_dir {
        return Ok(Endpoint::new(dir.to_path_buf()));
    }
    if let Some(env_dir) = std::env::var_os("PICA_IPC_DIR")
        && !env_dir.is_empty()
    {
        return Ok(Endpoint::new(PathBuf::from(env_dir)));
    }
    Endpoint::user().map_err(CliError::Ipc)
}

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

fn canonical_dir(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn write_json(output: &mut dyn Write, value: &Value) -> Result<(), CliError> {
    serde_json::to_writer_pretty(&mut *output, value)?;
    writeln!(output).map_err(|source| CliError::io("writing output", source))?;
    Ok(())
}

fn run_start(
    args: &DaemonArgs,
    workspace: Option<&Path>,
    output: &mut dyn Write,
) -> Result<Outcome, CliError> {
    let endpoint = resolve_daemon_endpoint(args.ipc_dir.as_deref())?;
    let ws = workspace.map(canonical_dir);

    // If daemon is already running, optionally warm the requested workspace and return idempotently.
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
        let mut payload = status;
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("started".to_owned(), Value::Bool(false));
            obj.insert("already_running".to_owned(), Value::Bool(true));
        }
        if args.json {
            write_json(output, &payload)?;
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
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NO_WINDOW);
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
        write_json(output, &payload)?;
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
    let endpoint = resolve_daemon_endpoint(args.ipc_dir.as_deref())?;
    let ws = workspace.map(canonical_dir);
    match IpcClient::command(
        &endpoint,
        ws,
        "daemon_status",
        json!({}),
        Some("pica-cli".to_owned()),
        None,
    ) {
        Ok(data) => {
            if args.json {
                write_json(output, &data)?;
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
                "ipc_dir": endpoint.directory().display().to_string(),
            });
            if args.json {
                write_json(output, &stopped)?;
            } else {
                writeln!(output, "daemon: stopped")
                    .map_err(|e| CliError::io("writing output", e))?;
            }
            Ok(Outcome::Success)
        }
    }
}

fn run_stop(args: &DaemonArgs, output: &mut dyn Write) -> Result<Outcome, CliError> {
    let endpoint = resolve_daemon_endpoint(args.ipc_dir.as_deref())?;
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
                "pid": pid,
            });
            if args.json {
                write_json(output, &payload)?;
            } else {
                writeln!(output, "daemon: stopped (pid {pid})")
                    .map_err(|e| CliError::io("writing output", e))?;
            }
            Ok(Outcome::Success)
        }
        Err(_) => {
            let payload = json!({
                "stopped": false,
                "was_running": false,
            });
            if args.json {
                write_json(output, &payload)?;
            } else {
                writeln!(output, "daemon: not running")
                    .map_err(|e| CliError::io("writing output", e))?;
            }
            Ok(Outcome::Success)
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

    let mut state = DaemonState::new(endpoint.directory().to_path_buf());
    if let Some(ws) = initial_workspace {
        let canonical = canonical_dir(ws);
        let _ = state.get_or_open(&canonical);
    }

    let shutdown = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::channel::<DaemonRequest>();

    let shutdown_bg = Arc::clone(&shutdown);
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
                let tx_peer = tx.clone();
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

    while let Ok(req) = rx.recv() {
        if req.command == "daemon_stop" {
            let _ = req.reply_tx.send(Response::CommandResult {
                data: json!({
                    "stopped": true,
                    "pid": std::process::id(),
                }),
            });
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

    shutdown.store(true, Ordering::Release);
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
    workspaces: HashMap<PathBuf, WarmWorkspace>,
}

impl DaemonState {
    fn new(ipc_dir: PathBuf) -> Self {
        Self {
            started_at: Instant::now(),
            ipc_dir,
            workspaces: HashMap::new(),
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
        json!({
            "running": true,
            "pid": std::process::id(),
            "uptime_secs": self.started_at.elapsed().as_secs(),
            "ipc_dir": self.ipc_dir.display().to_string(),
            "workspaces": ws_list,
            "cached_documents": cached_documents,
        })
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
        match command {
            "daemon_status" => {
                for warm in self.workspaces.values_mut() {
                    warm.sync_file_events();
                }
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
                        warm.sync_file_events();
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
                        warm.sync_file_events();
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
                warm.sync_file_events();
                warm.execute(command, args, client, mode)
            }
        }
    }
}

struct DaemonEvent {
    seq: u64,
    payload: Value,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct FileStamp {
    modified: Option<SystemTime>,
    len: u64,
}

struct WarmDoc {
    rope: Rope,
    syntax: SyntaxTree,
    headings: Vec<OutlineItem>,
    sections: Vec<Range<BufferOffset>>,
    stamp: Option<FileStamp>,
}

struct WarmWorkspace {
    root: PathBuf,
    mcp: McpServer,
    index: WorkspaceIndex,
    cached_docs: BTreeMap<WorkspacePath, WarmDoc>,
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
        let full = self.root.join(path.as_str());
        let stamp = fs::metadata(&full).ok().map(|m| FileStamp {
            modified: m.modified().ok(),
            len: m.len(),
        });
        let raw = if let Some(id) = self.mcp.workspace().find_open(path)
            && let Some(doc) = self.mcp.workspace().document(id)
        {
            let rope = doc.text().clone();
            let syntax = doc.syntax().clone();
            let headings = outline(&syntax, &rope);
            let secs = compute_section_ranges(&headings, rope.end());
            let bytes = rope.len();
            if let Some(old) = self.cached_docs.remove(path) {
                self.cached_bytes = self.cached_bytes.saturating_sub(old.rope.len());
            }
            self.cached_bytes = self.cached_bytes.saturating_add(bytes);
            self.cached_docs.insert(
                path.clone(),
                WarmDoc {
                    rope,
                    syntax,
                    headings,
                    sections: secs,
                    stamp,
                },
            );
            return;
        } else {
            let Ok(raw) = fs::read_to_string(&full) else {
                if let Some(old) = self.cached_docs.remove(path) {
                    self.cached_bytes = self.cached_bytes.saturating_sub(old.rope.len());
                }
                return;
            };
            raw
        };
        let rope = Rope::from(raw.as_str());
        let syntax = SyntaxTree::parse(&rope, DialectFlags::pica());
        let headings = outline(&syntax, &rope);
        let secs = compute_section_ranges(&headings, rope.end());
        let bytes = rope.len();
        if let Some(old) = self.cached_docs.remove(path) {
            self.cached_bytes = self.cached_bytes.saturating_sub(old.rope.len());
        }
        self.cached_bytes = self.cached_bytes.saturating_add(bytes);
        self.cached_docs.insert(
            path.clone(),
            WarmDoc {
                rope,
                syntax,
                headings,
                sections: secs,
                stamp,
            },
        );
    }

    fn push_event(&mut self, event_name: &str, extra: Value) {
        self.latest_seq = self.latest_seq.saturating_add(1);
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0_u64, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        let mut obj = serde_json::Map::new();
        obj.insert("seq".to_owned(), json!(self.latest_seq));
        obj.insert("event".to_owned(), json!(event_name));
        obj.insert("source".to_owned(), json!("daemon"));
        obj.insert("timestamp_ms".to_owned(), json!(ts));
        obj.insert(
            "workspace".to_owned(),
            json!(self.root.display().to_string()),
        );
        if let Some(map) = extra.as_object() {
            for (k, v) in map {
                obj.insert(k.clone(), v.clone());
            }
        }
        if self.events.len() >= MAX_DAEMON_EVENTS {
            self.events.pop_front();
        }
        self.events.push_back(DaemonEvent {
            seq: self.latest_seq,
            payload: Value::Object(obj),
        });
    }

    fn sync_file_events(&mut self) {
        let update = self.mcp.workspace_mut().poll_file_events();
        match update.changes {
            FileChanges::None => {}
            FileChanges::Rescan => {
                let snapshot = self.mcp.workspace().snapshot();
                self.index = snapshot.index();
                self.populate_all_docs();
                self.push_event("workspace_rescan", json!({}));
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
                self.push_event("file_changed", json!({ "paths": changed_strs }));
            }
        }
    }

    fn execute(
        &mut self,
        command: &str,
        mut args: Value,
        client: &str,
        mode: Option<&str>,
    ) -> Response {
        // Hot warm-memory fast paths for search & outline (zero cold disk scan!).
        if command == "workspace_search_structured" && self.cached_docs.len() == self.index.len() {
            match self.fast_structured_search(&args) {
                Ok(data) => return Response::CommandResult { data },
                Err((code, message)) => return Response::Error { code, message },
            }
        }
        if command == "doc_outline"
            && let Some(path_str) = args.get("path").and_then(Value::as_str)
            && let Ok(rel) = self.mcp.workspace().resolve(path_str)
            && let Some(data) = self.fast_doc_outline(&rel)
        {
            return Response::CommandResult { data };
        }

        let effective_mode = mode.and_then(parse_write_mode);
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
            Ok(data) => {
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
                        );
                    }
                }
                Response::CommandResult { data }
            }
            Err(failure) => Response::Error {
                code: failure.code.as_str().to_owned(),
                message: failure.message,
            },
        }
    }

    fn fast_doc_outline(&mut self, path: &WorkspacePath) -> Option<Value> {
        // Refresh this single file if disk metadata changed (1 stat syscall, ~5us).
        let full = self.root.join(path.as_str());
        let current_stamp = fs::metadata(&full).ok().map(|m| FileStamp {
            modified: m.modified().ok(),
            len: m.len(),
        });
        let needs_refresh = self
            .cached_docs
            .get(path)
            .is_none_or(|doc| doc.stamp != current_stamp);
        if needs_refresh {
            self.refresh_cached_doc(path);
        }
        let doc = self.cached_docs.get(path)?;
        let headings: Vec<Value> = doc
            .headings
            .iter()
            .zip(&doc.sections)
            .map(|(h, sec)| {
                let start_line =
                    u64::from(doc.rope.offset_to_point(h.range.start).row).saturating_add(1);
                let end_line = if sec.end > sec.start {
                    u64::from(doc.rope.offset_to_point(sec.end.saturating_sub(1)).row)
                        .saturating_add(1)
                } else {
                    start_line
                };
                json!({
                    "level": h.level,
                    "text": h.title,
                    "slug": h.slug,
                    "range": { "start": h.range.start.get(), "end": h.range.end.get() },
                    "section_range": { "start": sec.start.get(), "end": sec.end.get() },
                    "line": start_line,
                    "end_line": end_line,
                })
            })
            .collect();
        Some(json!({
            "path": path.as_str(),
            "headings": headings,
            "cached": true,
        }))
    }

    fn fast_structured_search(&self, args: &Value) -> Result<Value, (String, String)> {
        let query = args
            .get("query")
            .and_then(Value::as_str)
            .ok_or_else(|| ("invalid_argument".to_owned(), "missing query".to_owned()))?;
        let regex = args.get("regex").and_then(Value::as_bool).unwrap_or(false);
        let case_sensitive = args
            .get("case_sensitive")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let whole_word = args
            .get("whole_word")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(30);
        if !(1..=200).contains(&limit) {
            return Err((
                "invalid_argument".to_owned(),
                "limit must be between 1 and 200".to_owned(),
            ));
        }
        let limit_usize = usize::try_from(limit).unwrap_or(200);

        let mut finder = FindState::new();
        finder
            .set_query(
                query,
                FindOptions {
                    case_sensitive,
                    whole_word,
                    regex,
                },
            )
            .map_err(|err| ("invalid_argument".to_owned(), err.to_string()))?;
        let job = finder.job();

        let mut hits = Vec::new();
        let mut truncated = false;
        let mut section_img_cache: HashMap<(String, usize, usize), Vec<Value>> = HashMap::new();

        'docs: for (path, doc) in &self.cached_docs {
            let mut stop = false;
            job.visit_matches(
                &doc.rope,
                || false,
                |range| {
                    if hits.len() >= limit_usize {
                        truncated = true;
                        stop = true;
                        return false;
                    }
                    let line_row = doc.rope.offset_to_point(range.start).row;
                    let line_range = doc
                        .rope
                        .line_range(line_row)
                        .unwrap_or_else(|| range.clone());
                    let preview = doc
                        .rope
                        .slice(line_range)
                        .trim_end_matches(['\r', '\n'])
                        .chars()
                        .take(200)
                        .collect::<String>();

                    let chain = warm_heading_chain(&doc.headings, &doc.sections, range.start);
                    let heading_path: Vec<String> = chain.iter().map(|h| h.title.clone()).collect();
                    let section_slug = chain.last().map(|h| h.slug.clone());
                    let sec_range = doc
                        .headings
                        .iter()
                        .zip(&doc.sections)
                        .rfind(|(h, s)| h.range.start <= range.start && range.start < s.end)
                        .map(|(_, s)| s.clone())
                        .unwrap_or_else(|| BufferOffset::ZERO..doc.rope.end());
                    let block_kind = doc
                        .syntax
                        .top_level_index_at(range.start)
                        .and_then(|idx| doc.syntax.top_level_block(idx))
                        .map_or("block", |b| warm_block_label(b.kind()));
                    let img_key = (
                        path.as_str().to_owned(),
                        sec_range.start.get(),
                        sec_range.end.get(),
                    );
                    let section_images = section_img_cache
                        .entry(img_key)
                        .or_insert_with(|| {
                            collect_warm_section_images(&doc.rope, &doc.syntax, &sec_range)
                        })
                        .clone();

                    hits.push(json!({
                        "path": path.as_str(),
                        "line": u64::from(line_row) + 1,
                        "range": { "start": range.start.get(), "end": range.end.get() },
                        "preview": preview,
                        "heading_path": heading_path,
                        "section_slug": section_slug,
                        "block_kind": block_kind,
                        "section_images": section_images,
                    }));
                    true
                },
            );
            if stop {
                break 'docs;
            }
        }

        let skipped: Vec<&str> = self
            .index
            .skipped
            .iter()
            .map(WorkspacePath::as_str)
            .collect();
        Ok(json!({
            "hits": hits,
            "truncated": truncated,
            "skipped": skipped,
            "cached": true,
        }))
    }
}

fn parse_write_mode(raw: &str) -> Option<WriteMode> {
    match raw {
        "read-only" | "read_only" => Some(WriteMode::ReadOnly),
        "inline-review" | "inline_review" => Some(WriteMode::InlineReview),
        "review-required" | "review_required" => Some(WriteMode::ReviewRequired),
        "auto-apply" | "auto_apply" => Some(WriteMode::AutoApply),
        _ => None,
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

fn compute_section_ranges(
    items: &[OutlineItem],
    document_end: BufferOffset,
) -> Vec<Range<BufferOffset>> {
    let mut ends = vec![document_end; items.len()];
    let mut open: Vec<(usize, u8)> = Vec::new();
    for (idx, item) in items.iter().enumerate() {
        while let Some(&(top, level)) = open.last() {
            if level < item.level {
                break;
            }
            if let Some(end) = ends.get_mut(top) {
                *end = item.range.start;
            }
            open.pop();
        }
        open.push((idx, item.level));
    }
    items
        .iter()
        .zip(ends)
        .map(|(item, end)| item.range.start..end)
        .collect()
}

fn warm_heading_chain<'a>(
    items: &'a [OutlineItem],
    secs: &[Range<BufferOffset>],
    offset: BufferOffset,
) -> Vec<&'a OutlineItem> {
    let mut chain: Vec<&OutlineItem> = Vec::new();
    for (item, sec) in items.iter().zip(secs) {
        if item.range.start <= offset && offset < sec.end {
            while let Some(last) = chain.last() {
                if last.level >= item.level {
                    chain.pop();
                } else {
                    break;
                }
            }
            chain.push(item);
        }
    }
    chain
}

fn warm_block_label(kind: SyntaxKind) -> &'static str {
    match kind {
        SyntaxKind::Heading => "heading",
        SyntaxKind::Paragraph => "paragraph",
        SyntaxKind::List | SyntaxKind::ListItem => "list",
        SyntaxKind::Table => "table",
        SyntaxKind::FencedCodeBlock | SyntaxKind::IndentedCodeBlock => "code_block",
        SyntaxKind::BlockQuote => "quote",
        SyntaxKind::Callout => "callout",
        SyntaxKind::MathBlock => "math_block",
        SyntaxKind::FootnoteDefinition => "footnote",
        SyntaxKind::Frontmatter => "frontmatter",
        SyntaxKind::HtmlBlock => "html_block",
        SyntaxKind::ThematicBreak => "thematic_break",
        SyntaxKind::LinkReferenceDefinition => "link_definition",
        SyntaxKind::BlankLines => "blank",
        _ => "block",
    }
}

fn collect_warm_section_images(
    text: &Rope,
    syntax: &SyntaxTree,
    range: &Range<BufferOffset>,
) -> Vec<Value> {
    let mut out = Vec::new();
    for block in syntax.root().child_nodes() {
        let br = block.range();
        if br.end <= range.start || br.start >= range.end {
            continue;
        }
        walk_warm_images(text, syntax, &block, range, &mut out);
    }
    out
}

fn walk_warm_images(
    text: &Rope,
    syntax: &SyntaxTree,
    node: &RedNode,
    clip: &Range<BufferOffset>,
    out: &mut Vec<Value>,
) {
    let nr = node.range();
    if nr.end <= clip.start || nr.start >= clip.end {
        return;
    }
    let effective = if node.kind() == SyntaxKind::InlineContent {
        syntax.inline(text, node)
    } else {
        node.clone()
    };
    match effective.kind() {
        SyntaxKind::Image => {
            if let Some(target) = link_target(text, syntax, &effective)
                && !target.destination.is_empty()
            {
                let alt = child_of_kind(&effective, SyntaxKind::LinkText)
                    .map(|lt| {
                        let s = text_without_prefixes(text, &lt);
                        s.strip_prefix('[')
                            .and_then(|x| x.strip_suffix(']'))
                            .unwrap_or(&s)
                            .trim()
                            .to_owned()
                    })
                    .unwrap_or_default();
                out.push(json!({
                    "kind": "image",
                    "alt": alt,
                    "src": target.destination,
                    "range": {
                        "start": effective.range().start.get(),
                        "end": effective.range().end.get(),
                    },
                }));
            }
            return;
        }
        SyntaxKind::FencedCodeBlock
        | SyntaxKind::IndentedCodeBlock
        | SyntaxKind::CodeSpan
        | SyntaxKind::MathBlock
        | SyntaxKind::InlineMath => return,
        _ => {}
    }
    for child in effective.children() {
        if let RedElement::Node(child_node) = child {
            walk_warm_images(text, syntax, &child_node, clip, out);
        }
    }
}
