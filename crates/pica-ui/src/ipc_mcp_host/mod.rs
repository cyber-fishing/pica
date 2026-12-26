//! Unified single-truth [`LiveWorkspace`] (one canonical `WorkspaceSession` +
//! live control-plane engine), multi-window disjoint workspace pool, and Unix
//! single-instance + CLI control-plane IPC host (`pica-ipc`).

use std::net::SocketAddr;
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use pica_ipc::{
    ClientKind, Endpoint, HttpServerConfig, IpcClient, LocalHttpServer, Request, Response,
    SingleInstance, SseEvent,
};
use pica_mcp::{McpServer, ServerConfig, WriteMode};
use pica_settings::McpWriteMode;
use pica_workspace::{WorkspaceConfig, WorkspaceError, WorkspaceSession};

/// Single canonical workspace host uniting [`WorkspaceSession`] (editor Rope,
/// lossless CST, open documents, undo history) and the live control-plane engine
/// (`McpServer` command dispatcher + proposal store) over ONE `WorkspaceSession`.
///
/// Derefs directly to [`WorkspaceSession`] so every UI/editor call site works
/// against the exact same live documents that CLI control-plane commands read
/// and mutate.
pub struct LiveWorkspace {
    server: McpServer,
}

impl LiveWorkspace {
    /// Opens a workspace root wrapped in a live-enabled control-plane server.
    pub(crate) fn open(
        root: &Path,
        config: WorkspaceConfig,
        write_mode: WriteMode,
        allow_agent_review: bool,
    ) -> Result<Self, WorkspaceError> {
        let session = WorkspaceSession::open(root, config)?;
        Ok(Self::from_session(session, write_mode, allow_agent_review))
    }

    /// Opens an unwatched placeholder workspace (for the Welcome launcher screen) without
    /// allocating an OS recursive file watcher on a temporary directory.
    pub(crate) fn open_unwatched(
        root: &Path,
        config: WorkspaceConfig,
        write_mode: WriteMode,
        allow_agent_review: bool,
    ) -> Result<Self, WorkspaceError> {
        let session = WorkspaceSession::open_unwatched(root, config)?;
        Ok(Self::from_session(session, write_mode, allow_agent_review))
    }

    /// Wraps an already-opened [`WorkspaceSession`] in a live control-plane server.
    #[must_use]
    pub(crate) fn from_session(
        session: WorkspaceSession,
        write_mode: WriteMode,
        allow_agent_review: bool,
    ) -> Self {
        let server_cfg = ServerConfig {
            mode: write_mode,
            defer_auto_apply_save: true,
            ..ServerConfig::default()
        };
        let mut server = McpServer::new(session, server_cfg);
        server.enable_live();
        server.set_agent_review(allow_agent_review);
        Self { server }
    }

    /// Read access to the underlying control-plane engine.
    #[must_use]
    pub(crate) fn mcp(&self) -> &McpServer {
        &self.server
    }

    /// Mutable access to the underlying control-plane engine (sharing the exact
    /// same `WorkspaceSession` as the Rune editor).
    #[must_use]
    pub(crate) fn mcp_mut(&mut self) -> &mut McpServer {
        &mut self.server
    }
}

impl Deref for LiveWorkspace {
    type Target = WorkspaceSession;

    fn deref(&self) -> &Self::Target {
        self.server.workspace()
    }
}

impl DerefMut for LiveWorkspace {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.server.workspace_mut()
    }
}

/// Maps `pica_settings::McpWriteMode` to `pica_mcp::WriteMode`.
#[must_use]
pub(crate) fn map_write_mode(mode: McpWriteMode) -> WriteMode {
    match mode {
        McpWriteMode::ReadOnly => WriteMode::ReadOnly,
        McpWriteMode::InlineReview => WriteMode::InlineReview,
        McpWriteMode::ReviewRequired => WriteMode::ReviewRequired,
        McpWriteMode::AutoApply => WriteMode::AutoApply,
    }
}

/// Parses an optional CLI write-mode string (`read-only`, `inline-review`, `review-required`, `auto-apply`).
#[must_use]
pub(crate) fn parse_write_mode_override(raw: &str) -> Option<WriteMode> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "read-only" | "read_only" | "ro" => Some(WriteMode::ReadOnly),
        "inline-review" | "inline_review" | "inline" => Some(WriteMode::InlineReview),
        "review-required" | "review_required" | "review" => Some(WriteMode::ReviewRequired),
        "auto-apply" | "auto_apply" | "auto" => Some(WriteMode::AutoApply),
        _ => None,
    }
}

/// Maximum concurrent IPC peer worker threads allowed per desktop instance.
const MAX_CONCURRENT_IPC_PEERS: usize = 32;

/// Incoming IPC event accepted by the background IPC host thread.
pub(crate) enum IpcEvent {
    /// Focus the existing desktop instance.
    Activate,
    /// Open a folder or file path in the matching window or switch workspace.
    OpenPath(PathBuf),
    /// Structured CLI control-plane command awaiting a response via `reply_tx`.
    CliCommand {
        /// Optional workspace path to verify against the open desktop workspace.
        workspace: Option<PathBuf>,
        /// Registered command name (e.g. `ui_status`, `doc_read`, `doc_edit_section`).
        command: String,
        /// Structured JSON arguments object.
        args: serde_json::Value,
        /// Caller identifier shown in Agent highlights / review history.
        client: Option<String>,
        /// Optional write-mode override (`read-only`, `review-required`, `auto-apply`).
        mode: Option<String>,
        /// One-shot channel delivering the computed [`Response`] back to the socket worker thread.
        reply_tx: SyncSender<Response>,
    },
}

struct RunningIpcWorker {
    endpoint: Endpoint,
    shutdown: Arc<AtomicBool>,
    has_queued: Arc<AtomicBool>,
    waker: Arc<Mutex<Option<rune::Waker>>>,
    app_handle: Arc<Mutex<Option<rune::AppHandle<crate::state::WorkbenchState>>>>,
    rx: Mutex<Receiver<IpcEvent>>,
    http_server: Option<LocalHttpServer>,
    acceptor: Option<JoinHandle<()>>,
}

mod batch;
mod rpc_bridge;

pub(crate) use self::batch::{CoalescedIpcQueue, PendingMutatingCmd};
use self::rpc_bridge::{DesktopHttpHandler, DesktopRpcBridge};

/// Single-instance & CLI control-plane IPC + local loopback HTTP/SSE listener (`pica-ipc`).
///
/// Runs all socket `accept`, `handshake`, `receive`, `respond`, and HTTP/SSE I/O
/// off the Rune UI main thread. Read-only probes dispatch directly through Rune's
/// `AppHandle::update_if(|s, _| { ...; false })` with zero extra UI redraws.
pub(crate) struct SingleInstanceHost {
    worker: Option<RunningIpcWorker>,
}

impl Default for SingleInstanceHost {
    fn default() -> Self {
        Self::disabled()
    }
}

impl Drop for SingleInstanceHost {
    fn drop(&mut self) {
        let Some(mut worker) = self.worker.take() else {
            return;
        };
        worker.shutdown.store(true, Ordering::Release);
        if let Some(http) = worker.http_server.take() {
            http.shutdown();
        }
        worker.endpoint.wake();
        if let Some(handle) = worker.acceptor.take() {
            let _ = handle.join();
        }
    }
}

impl SingleInstanceHost {
    /// Disabled host (used in tests that do not bind a user socket).
    #[must_use]
    pub(crate) fn disabled() -> Self {
        Self { worker: None }
    }

    fn spawn_from_listener(listener: SingleInstance) -> Self {
        let endpoint = listener.endpoint().clone();
        let _ = listener.set_nonblocking(false);
        let shutdown = Arc::new(AtomicBool::new(false));
        let has_queued = Arc::new(AtomicBool::new(false));
        let waker: Arc<Mutex<Option<rune::Waker>>> = Arc::new(Mutex::new(None));
        let app_handle: Arc<Mutex<Option<rune::AppHandle<crate::state::WorkbenchState>>>> =
            Arc::new(Mutex::new(None));
        let (tx, rx) = mpsc::channel::<IpcEvent>();

        let bridge = DesktopRpcBridge {
            tx: tx.clone(),
            waker: Arc::clone(&waker),
            has_queued: Arc::clone(&has_queued),
            shutdown: Arc::clone(&shutdown),
            app_handle: Arc::clone(&app_handle),
            coalesced: CoalescedIpcQueue::default(),
        };

        let http_server = LocalHttpServer::bind(
            HttpServerConfig {
                port: 0,
                discovery_path: Some(endpoint.http_info_path()),
                ..HttpServerConfig::default()
            },
            DesktopHttpHandler {
                bridge: bridge.clone(),
            },
        )
        .ok();

        let shutdown_bg = Arc::clone(&shutdown);
        let active_peers = Arc::new(AtomicUsize::new(0));

        let acceptor = thread::Builder::new()
            .name("pica-ipc-accept".to_owned())
            .spawn(move || {
                while !shutdown_bg.load(Ordering::Acquire) {
                    let pending = match listener.accept_blocking() {
                        Ok(p) => p,
                        Err(_) => {
                            if shutdown_bg.load(Ordering::Acquire) {
                                break;
                            }
                            thread::sleep(Duration::from_millis(20));
                            continue;
                        }
                    };
                    if shutdown_bg.load(Ordering::Acquire) {
                        break;
                    }
                    let prev = active_peers.fetch_add(1, Ordering::AcqRel);
                    if prev >= MAX_CONCURRENT_IPC_PEERS {
                        active_peers.fetch_sub(1, Ordering::AcqRel);
                        drop(pending);
                        continue;
                    }
                    let bridge_peer = bridge.clone();
                    let peers_ref = Arc::clone(&active_peers);
                    let _ = thread::Builder::new()
                        .name("pica-ipc-peer".to_owned())
                        .spawn(move || {
                            handle_ipc_peer(pending, &bridge_peer);
                            peers_ref.fetch_sub(1, Ordering::AcqRel);
                        });
                }
                // `listener` drops here, releasing `desktop.sock` & `desktop.lock` cleanly.
                drop(listener);
            })
            .ok();

        Self {
            worker: Some(RunningIpcWorker {
                endpoint,
                shutdown,
                has_queued,
                waker,
                app_handle,
                rx: Mutex::new(rx),
                http_server,
                acceptor,
            }),
        }
    }

    /// Acquires the user single-instance IPC socket (and local HTTP/SSE host),
    /// or returns `Err(endpoint)` if another primary host already holds it.
    pub(crate) fn acquire_user() -> Result<Self, Endpoint> {
        let Ok(endpoint) = Endpoint::user() else {
            return Ok(Self::disabled());
        };
        Self::acquire_endpoint(endpoint)
    }

    /// Acquires an explicit `endpoint` (used by `--ipc-dir` and deterministic tests),
    /// or returns `Err(endpoint)` if another live host already holds it.
    pub(crate) fn acquire_endpoint(endpoint: Endpoint) -> Result<Self, Endpoint> {
        match SingleInstance::acquire(endpoint.clone()) {
            Ok(Some(listener)) => {
                // Single-host convergence: if an idle standalone `pica daemon`
                // holds `daemon.*` in the same IPC dir, gracefully retire it so
                // there is never a duplicate watcher or warm cache.
                stop_standalone_daemon_best_effort(&endpoint);
                Ok(Self::spawn_from_listener(listener))
            }
            Ok(None) => Err(endpoint),
            Err(_) => Ok(Self::disabled()),
        }
    }

    /// Acquires an explicit endpoint directory (deterministic tests).
    #[cfg(test)]
    pub(crate) fn acquire_at(dir: PathBuf) -> Result<Option<Self>, pica_ipc::IpcError> {
        let endpoint = Endpoint::new(dir);
        Ok(SingleInstance::acquire(endpoint)?.map(Self::spawn_from_listener))
    }

    /// Installs Rune's [`rune::Waker`] so incoming CLI/secondary-launch connections
    /// wake the UI loop immediately even when all windows are idle.
    pub(crate) fn install_waker(&self, waker: rune::Waker) {
        let Some(worker) = &self.worker else {
            return;
        };
        let wake_now = worker.has_queued.load(Ordering::Acquire);
        if let Ok(mut slot) = worker.waker.lock() {
            *slot = Some(waker.clone());
        }
        if wake_now {
            waker();
        }
    }

    /// Returns the shared `AppHandle` slot so `window::app` can install the
    /// handle immediately after `App::new` (before moving `WorkbenchState` into `init`).
    pub(crate) fn app_handle_slot(
        &self,
    ) -> Option<Arc<Mutex<Option<rune::AppHandle<crate::state::WorkbenchState>>>>> {
        self.worker.as_ref().map(|w| Arc::clone(&w.app_handle))
    }

    /// Clones the bound HTTP server's scoped tokens (for deterministic regression tests).
    #[cfg(test)]
    #[must_use]
    pub(crate) fn http_tokens(&self) -> Option<pica_ipc::ScopedTokens> {
        self.worker
            .as_ref()
            .and_then(|w| w.http_server.as_ref().map(|s| s.tokens().clone()))
    }

    /// Bound loopback HTTP/SSE address (`127.0.0.1:<port>`), if running.
    #[cfg_attr(not(test), allow(dead_code))]
    #[must_use]
    pub(crate) fn http_addr(&self) -> Option<SocketAddr> {
        self.worker
            .as_ref()
            .and_then(|w| w.http_server.as_ref().map(LocalHttpServer::addr))
    }

    /// Bound loopback HTTP/SSE port, if running.
    #[must_use]
    pub(crate) fn http_port(&self) -> Option<u16> {
        self.worker
            .as_ref()
            .and_then(|w| w.http_server.as_ref().map(LocalHttpServer::port))
    }

    /// Path to the `0600` HTTP/SSE discovery JSON file, if running.
    #[must_use]
    pub(crate) fn http_discovery_path(&self) -> Option<&Path> {
        self.worker.as_ref().and_then(|w| {
            w.http_server
                .as_ref()
                .and_then(LocalHttpServer::discovery_path)
        })
    }

    /// Directory owning this host's IPC socket and HTTP discovery record.
    #[must_use]
    pub(crate) fn ipc_dir(&self) -> Option<&Path> {
        self.worker.as_ref().map(|w| w.endpoint.directory())
    }

    /// Publishes one SSE event to all live `/v1/events` subscribers.
    pub(crate) fn publish_sse_event(&self, event: SseEvent) -> usize {
        self.worker
            .as_ref()
            .and_then(|w| w.http_server.as_ref())
            .map_or(0, |http| http.publish_event(event))
    }

    /// Forwards a secondary CLI launch to the running primary desktop instance.
    pub(crate) fn forward_launch(endpoint: &Endpoint, path: Option<PathBuf>) -> bool {
        let Ok(mut client) = IpcClient::connect(endpoint, ClientKind::Desktop) else {
            return false;
        };
        let req = match path {
            Some(path) => Request::Open { path },
            None => Request::Activate,
        };
        client.request(&req).is_ok()
    }

    /// Drains already-received [`IpcEvent`]s without performing any socket I/O on the UI thread.
    pub(crate) fn poll(&self) -> Vec<IpcEvent> {
        let Some(worker) = &self.worker else {
            return Vec::new();
        };
        worker.has_queued.store(false, Ordering::Release);
        let Ok(rx) = worker.rx.lock() else {
            return Vec::new();
        };
        let mut events = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            events.push(ev);
        }
        events
    }
}

/// Best-effort handoff that stops a redundant standalone `pica daemon` in the
/// same IPC directory when the primary `desktop` single host takes ownership.
pub(crate) fn stop_standalone_daemon_best_effort(desktop_endpoint: &Endpoint) {
    let daemon_ep = desktop_endpoint.daemon();
    if !daemon_ep.is_primary_running() {
        return;
    }
    let _ = IpcClient::command(
        &daemon_ep,
        None,
        "daemon_stop",
        serde_json::json!({}),
        Some("pica-desktop".to_owned()),
        None,
    );
}

fn notify_ipc_event(
    tx: &Sender<IpcEvent>,
    waker: &Mutex<Option<rune::Waker>>,
    has_queued: &AtomicBool,
    event: IpcEvent,
) -> bool {
    if tx.send(event).is_err() {
        return false;
    }
    has_queued.store(true, Ordering::Release);
    if let Ok(guard) = waker.lock()
        && let Some(ref w) = *guard
    {
        w();
    }
    true
}

fn handle_ipc_peer(pending: pica_ipc::PendingConnection, bridge: &DesktopRpcBridge) {
    let Ok(mut conn) = pending.handshake() else {
        return;
    };
    let kind = conn.kind();
    let handshake_ws = conn.workspace().map(Path::to_path_buf);

    while !bridge.shutdown.load(Ordering::Acquire) {
        let Ok(Some(req)) = conn.receive() else {
            break;
        };
        match (kind, req) {
            (_, Request::Activate) => {
                let _ = conn.respond(&Response::Opened);
                if let Some(handle) = bridge.cloned_app_handle() {
                    handle.update_if(|state, tx| {
                        state.ensure_primary_window_visible(tx);
                        true
                    });
                } else if !notify_ipc_event(
                    &bridge.tx,
                    &bridge.waker,
                    &bridge.has_queued,
                    IpcEvent::Activate,
                ) {
                    break;
                }
            }
            (_, Request::Open { path }) => {
                let _ = conn.respond(&Response::Opened);
                if let Some(handle) = bridge.cloned_app_handle() {
                    handle.update_if(move |state, tx| {
                        let target_key = state.focused_or_main_window_key();
                        crate::workbench_host::open_recent_path(state, &target_key, &path, tx);
                        state.focus_or_show_window(&target_key, tx);
                        true
                    });
                } else if !notify_ipc_event(
                    &bridge.tx,
                    &bridge.waker,
                    &bridge.has_queued,
                    IpcEvent::OpenPath(path),
                ) {
                    break;
                }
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
                let is_quit = matches!(
                    command.as_str(),
                    "daemon_stop" | "ui_quit" | "shutdown" | "stop"
                );
                let response = bridge.dispatch_command(
                    workspace.or_else(|| handshake_ws.clone()),
                    command,
                    args,
                    client,
                    mode,
                    None,
                );
                if conn.respond(&response).is_err() || is_quit {
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
