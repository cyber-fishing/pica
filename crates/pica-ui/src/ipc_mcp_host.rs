//! Unified single-truth [`LiveWorkspace`] (one canonical `WorkspaceSession` +
//! live control-plane engine), multi-window disjoint workspace pool, and Unix
//! single-instance + CLI control-plane IPC host (`pica-ipc`).

#[cfg(test)]
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use pica_ipc::{
    ClientKind, Endpoint, HttpHandler, HttpRpcRequest, HttpServerConfig, IpcClient,
    LocalHttpServer, Request, Response, SingleInstance, SseEvent, TokenScope,
    redact_sensitive_json, required_scope_for_command,
};
use pica_mcp::{McpServer, ServerConfig, WriteMode};
#[cfg(test)]
use pica_settings::McpSettings;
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

/// Canonical identity for one open workspace root.
#[cfg(test)]
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct WorkspaceRootKey(PathBuf);

#[cfg(test)]
impl WorkspaceRootKey {
    /// Canonicalizes `path` into a stable root key.
    pub(crate) fn canonical(path: &Path) -> Result<Self, String> {
        let canonical =
            std::fs::canonicalize(path).map_err(|error| format!("{}: {error}", path.display()))?;
        Ok(Self(canonical))
    }

    /// Returns the canonical filesystem path.
    #[must_use]
    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

/// Reason opening a workspace root in an independent window was refused.
#[cfg(test)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RootOpenError {
    /// Requested root is an ancestor or descendant of an already-open workspace.
    OverlappingWorkspace {
        /// Existing open workspace root.
        existing: PathBuf,
        /// Rejected candidate root.
        candidate: PathBuf,
    },
    /// Underlying workspace open or filesystem error.
    Workspace(String),
}

#[cfg(test)]
impl std::fmt::Display for RootOpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::OverlappingWorkspace {
                existing,
                candidate,
            } => write!(
                f,
                "Cannot open {} because it overlaps open workspace {}",
                candidate.display(),
                existing.display()
            ),
            Self::Workspace(message) => f.write_str(message),
        }
    }
}

/// Checks whether two canonical directories overlap (ancestor/descendant,
/// excluding exact identity which shares one `WorkspaceSession`).
#[cfg(test)]
#[must_use]
pub(crate) fn roots_overlap(a: &Path, b: &Path) -> bool {
    if a == b {
        return false;
    }
    a.starts_with(b) || b.starts_with(a)
}

/// One shared workspace instance in [`WorkspacePool`].
#[cfg(test)]
pub(crate) struct SharedWorkspaceHost {
    /// Canonical workspace root.
    #[allow(dead_code)]
    pub root: WorkspaceRootKey,
    /// Single `McpServer` owning the canonical `WorkspaceSession` & `DocumentRegistry`.
    #[allow(dead_code)]
    pub mcp: McpServer,
    /// Number of windows currently attached to this root.
    pub refcount: usize,
}

#[cfg(test)]
impl SharedWorkspaceHost {
    /// Opens a workspace root with live control-plane capabilities enabled.
    pub(crate) fn open(root: &Path, mcp_settings: &McpSettings) -> Result<Self, WorkspaceError> {
        let key =
            WorkspaceRootKey(std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf()));
        let session = WorkspaceSession::open(key.path(), WorkspaceConfig::default())?;
        let config = ServerConfig {
            mode: map_write_mode(mcp_settings.write_mode),
            ..ServerConfig::default()
        };
        let mut mcp = McpServer::new(session, config);
        mcp.enable_live();
        mcp.set_agent_review(mcp_settings.allow_agent_review);
        Ok(Self {
            root: key,
            mcp,
            refcount: 1,
        })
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

/// Process-wide pool of disjoint workspace roots shared across windows.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct WorkspacePool {
    hosts: BTreeMap<WorkspaceRootKey, SharedWorkspaceHost>,
}

#[cfg(test)]
impl WorkspacePool {
    /// Opens or attaches to `path`, enforcing non-overlapping disjoint roots.
    pub(crate) fn attach(
        &mut self,
        path: &Path,
        mcp_settings: &McpSettings,
    ) -> Result<WorkspaceRootKey, RootOpenError> {
        let key = WorkspaceRootKey::canonical(path).map_err(RootOpenError::Workspace)?;
        if let Some(existing) = self.hosts.get_mut(&key) {
            existing.refcount = existing.refcount.saturating_add(1);
            return Ok(key);
        }
        for existing_key in self.hosts.keys() {
            if roots_overlap(existing_key.path(), key.path()) {
                return Err(RootOpenError::OverlappingWorkspace {
                    existing: existing_key.path().to_path_buf(),
                    candidate: key.path().to_path_buf(),
                });
            }
        }
        let host = SharedWorkspaceHost::open(key.path(), mcp_settings)
            .map_err(|err| RootOpenError::Workspace(err.to_string()))?;
        self.hosts.insert(key.clone(), host);
        Ok(key)
    }

    /// Detaches one window from `key`, releasing the workspace when the last window closes.
    #[cfg(test)]
    pub(crate) fn detach(&mut self, key: &WorkspaceRootKey) {
        let remove = if let Some(host) = self.hosts.get_mut(key) {
            host.refcount = host.refcount.saturating_sub(1);
            host.refcount == 0
        } else {
            false
        };
        if remove {
            self.hosts.remove(key);
        }
    }

    /// Read access to one workspace host.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn get(&self, key: &WorkspaceRootKey) -> Option<&SharedWorkspaceHost> {
        self.hosts.get(key)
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

#[derive(Clone)]
struct DesktopRpcBridge {
    tx: Sender<IpcEvent>,
    waker: Arc<Mutex<Option<rune::Waker>>>,
    has_queued: Arc<AtomicBool>,
    shutdown: Arc<AtomicBool>,
    app_handle: Arc<Mutex<Option<rune::AppHandle<crate::state::WorkbenchState>>>>,
}

impl DesktopRpcBridge {
    fn cloned_app_handle(&self) -> Option<rune::AppHandle<crate::state::WorkbenchState>> {
        self.app_handle.lock().ok().and_then(|slot| slot.clone())
    }

    fn probe_status(&self, scope: Option<TokenScope>) -> serde_json::Value {
        if let Some(handle) = self.cloned_app_handle() {
            let (reply_tx, reply_rx) = mpsc::sync_channel::<serde_json::Value>(1);
            handle.update_if(move |state, _tx| {
                let target_key = state.focused_or_main_window_key();
                let mut snap = crate::workbench_host::read_only_status_snapshot(state, &target_key);
                if let Some(scope) = scope
                    && let Some(obj) = snap.as_object_mut()
                {
                    obj.insert("scope".to_owned(), serde_json::json!(scope.as_str()));
                }
                let _ = reply_tx.send(redact_sensitive_json(&snap));
                // Strictly return `false`: probing live UI status triggers ZERO extra redraws.
                false
            });
            if let Some(val) = recv_with_shutdown(&reply_rx, &self.shutdown, Duration::from_secs(5))
            {
                return val;
            }
        }

        // Fallback when `AppHandle` is not yet registered (e.g. direct non-App unit tests).
        match self.dispatch_via_poll_channel(
            None,
            "ui_status".to_owned(),
            serde_json::json!({}),
            Some("pica-http".to_owned()),
            Some("read-only".to_owned()),
            Duration::from_secs(5),
        ) {
            Response::CommandResult { mut data } => {
                if let Some(scope) = scope
                    && let Some(obj) = data.as_object_mut()
                {
                    obj.insert("scope".to_owned(), serde_json::json!(scope.as_str()));
                }
                redact_sensitive_json(&data)
            }
            Response::Error { code, message } => serde_json::json!({
                "live": false,
                "error": { "code": code, "message": message },
            }),
            Response::Opened | Response::Ready { .. } => serde_json::json!({ "live": true }),
        }
    }

    fn dispatch_command(
        &self,
        workspace: Option<PathBuf>,
        command: String,
        args: serde_json::Value,
        client: Option<String>,
        mode: Option<String>,
        scope: Option<TokenScope>,
    ) -> Response {
        if let Some(actual_scope) = scope {
            let required = required_scope_for_command(&command);
            if !actual_scope.satisfies(required) {
                return Response::Error {
                    code: "forbidden".to_owned(),
                    message: format!(
                        "scope '{}' cannot invoke '{}' (requires '{}')",
                        actual_scope.as_str(),
                        command,
                        required.as_str(),
                    ),
                };
            }
        }
        let effective_mode = if scope == Some(TokenScope::ReadOnly) {
            Some("read-only".to_owned())
        } else {
            mode
        };

        if let Some(handle) = self.cloned_app_handle() {
            let (reply_tx, reply_rx) = mpsc::sync_channel::<Response>(1);
            if crate::workbench_host::is_zero_redraw_probe_command(&command) {
                handle.update_if(move |state, _tx| {
                    let target_key = state.focused_or_main_window_key();
                    let result = crate::workbench_host::handle_zero_redraw_probe(
                        state,
                        &target_key,
                        workspace.as_deref(),
                        &command,
                        &args,
                    );
                    let response = match result {
                        Ok(data) => Response::CommandResult {
                            data: redact_sensitive_json(&data),
                        },
                        Err((code, message)) => Response::Error { code, message },
                    };
                    let _ = reply_tx.send(response);
                    // Read-only probe: strictly zero view rebuilds and zero extra draws.
                    false
                });
            } else {
                handle.update_if(move |state, tx| {
                    let target_key = state.focused_or_main_window_key();
                    let (result, ui_mutated) = crate::workbench_host::handle_cli_command_tracked(
                        state,
                        &target_key,
                        workspace.as_deref(),
                        &command,
                        args,
                        client.as_deref(),
                        effective_mode.as_deref(),
                        tx,
                    );
                    let response = match result {
                        Ok(data) => Response::CommandResult {
                            data: redact_sensitive_json(&data),
                        },
                        Err((code, message)) => Response::Error { code, message },
                    };
                    let _ = reply_tx.send(response);
                    ui_mutated
                });
            }
            return recv_with_shutdown(&reply_rx, &self.shutdown, Duration::from_secs(180))
                .unwrap_or_else(|| Response::Error {
                    code: "timeout".to_owned(),
                    message: "desktop UI timed out processing control-plane request".to_owned(),
                });
        }

        self.dispatch_via_poll_channel(
            workspace,
            command,
            args,
            client,
            effective_mode,
            Duration::from_secs(180),
        )
    }

    fn dispatch_via_poll_channel(
        &self,
        workspace: Option<PathBuf>,
        command: String,
        args: serde_json::Value,
        client: Option<String>,
        mode: Option<String>,
        timeout: Duration,
    ) -> Response {
        let (reply_tx, reply_rx) = mpsc::sync_channel::<Response>(1);
        let sent = notify_ipc_event(
            &self.tx,
            &self.waker,
            &self.has_queued,
            IpcEvent::CliCommand {
                workspace,
                command,
                args,
                client,
                mode,
                reply_tx,
            },
        );
        if !sent {
            return Response::Error {
                code: "shutting_down".to_owned(),
                message: "desktop host is shutting down".to_owned(),
            };
        }
        recv_with_shutdown(&reply_rx, &self.shutdown, timeout).unwrap_or_else(|| Response::Error {
            code: "timeout".to_owned(),
            message: "desktop UI timed out processing IPC request".to_owned(),
        })
    }
}

struct DesktopHttpHandler {
    bridge: DesktopRpcBridge,
}

impl HttpHandler for DesktopHttpHandler {
    fn status(&self, scope: TokenScope) -> serde_json::Value {
        self.bridge.probe_status(Some(scope))
    }

    fn rpc(
        &self,
        scope: TokenScope,
        request: HttpRpcRequest,
    ) -> Result<serde_json::Value, (String, String)> {
        match self.bridge.dispatch_command(
            request.workspace,
            request.command,
            request.args,
            request.client.or_else(|| Some("pica-http".to_owned())),
            request.mode,
            Some(scope),
        ) {
            Response::CommandResult { data } => Ok(redact_sensitive_json(&data)),
            Response::Error { code, message } => Err((code, message)),
            Response::Opened | Response::Ready { .. } => Ok(serde_json::json!({ "opened": true })),
        }
    }
}

fn recv_with_shutdown<T>(
    rx: &mpsc::Receiver<T>,
    shutdown: &AtomicBool,
    timeout: Duration,
) -> Option<T> {
    let deadline = Instant::now() + timeout;
    loop {
        if shutdown.load(Ordering::Acquire) {
            return None;
        }
        let now = Instant::now();
        if now >= deadline {
            return None;
        }
        let slice = (deadline - now).min(Duration::from_millis(25));
        match rx.recv_timeout(slice) {
            Ok(val) => return Some(val),
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => return None,
        }
    }
}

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
                let _ = conn.respond(&Response::Error {
                    code: "invalid_request".to_owned(),
                    message: "desktop connection only accepts activate/open requests".to_owned(),
                });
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
mod tests {
    use super::*;

    #[test]
    fn workspace_pool_shares_same_root_allows_disjoint_and_rejects_overlap() {
        let dir = tempfile::tempdir().expect("tempdir");
        let a = dir.path().join("alpha");
        let child = a.join("nested");
        let b = dir.path().join("beta");
        std::fs::create_dir_all(&child).expect("mkdir");
        std::fs::create_dir_all(&b).expect("mkdir");

        let mut pool = WorkspacePool::default();
        let mcp = McpSettings::default();
        let ka = pool.attach(&a, &mcp).expect("open alpha");
        assert_eq!(pool.get(&ka).expect("host").refcount, 1);

        let ka2 = pool.attach(&a, &mcp).expect("reattach alpha");
        assert_eq!(ka, ka2);
        assert_eq!(pool.get(&ka).expect("host").refcount, 2);

        let overlap = pool.attach(&child, &mcp);
        assert!(matches!(
            overlap,
            Err(RootOpenError::OverlappingWorkspace { .. })
        ));

        let kb = pool.attach(&b, &mcp).expect("open beta");
        assert_ne!(ka, kb);

        pool.detach(&ka);
        assert!(pool.get(&ka).is_some());
        pool.detach(&ka);
        assert!(pool.get(&ka).is_none());
    }
}
