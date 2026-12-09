//! Unified single-truth [`LiveWorkspace`] (one canonical `WorkspaceSession` +
//! live control-plane engine), multi-window disjoint workspace pool, and Unix
//! single-instance + CLI control-plane IPC host (`pica-ipc`).

use std::collections::BTreeMap;
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};

use pica_ipc::{ClientKind, Endpoint, IpcClient, IpcConnection, Request, Response, SingleInstance};
use pica_mcp::{McpServer, ServerConfig, WriteMode};
use pica_settings::{McpSettings, McpWriteMode};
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
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct WorkspaceRootKey(PathBuf);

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
#[must_use]
pub(crate) fn roots_overlap(a: &Path, b: &Path) -> bool {
    if a == b {
        return false;
    }
    a.starts_with(b) || b.starts_with(a)
}

/// One shared workspace instance in [`WorkspacePool`].
pub(crate) struct SharedWorkspaceHost {
    /// Canonical workspace root.
    pub root: WorkspaceRootKey,
    /// Single `McpServer` owning the canonical `WorkspaceSession` & `DocumentRegistry`.
    pub mcp: McpServer,
    /// Number of windows currently attached to this root.
    pub refcount: usize,
}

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
        McpWriteMode::ReviewRequired => WriteMode::ReviewRequired,
        McpWriteMode::AutoApply => WriteMode::AutoApply,
    }
}

/// Parses an optional CLI write-mode string (`read-only`, `review-required`, `auto-apply`).
#[must_use]
pub(crate) fn parse_write_mode_override(raw: &str) -> Option<WriteMode> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "read-only" | "read_only" | "ro" => Some(WriteMode::ReadOnly),
        "review-required" | "review_required" | "review" => Some(WriteMode::ReviewRequired),
        "auto-apply" | "auto_apply" | "auto" => Some(WriteMode::AutoApply),
        _ => None,
    }
}

/// Process-wide pool of disjoint workspace roots shared across windows.
#[derive(Default)]
pub(crate) struct WorkspacePool {
    hosts: BTreeMap<WorkspaceRootKey, SharedWorkspaceHost>,
}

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
    #[must_use]
    pub(crate) fn get(&self, key: &WorkspaceRootKey) -> Option<&SharedWorkspaceHost> {
        self.hosts.get(key)
    }
}

/// Incoming IPC event accepted by the primary desktop instance.
pub(crate) enum IpcEvent {
    /// Focus the existing desktop instance.
    Activate,
    /// Open a folder or file path in the matching window or switch workspace.
    OpenPath(PathBuf),
    /// Structured CLI control-plane command awaiting a socket response on `conn`.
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
        /// Live socket connection expecting [`Response::CommandResult`] or [`Response::Error`].
        conn: IpcConnection,
    },
}

/// Single-instance & CLI control-plane IPC listener (`pica-ipc`).
pub(crate) struct SingleInstanceHost {
    listener: Option<SingleInstance>,
}

impl Default for SingleInstanceHost {
    fn default() -> Self {
        Self::disabled()
    }
}

impl SingleInstanceHost {
    /// Disabled host (used in tests that do not bind a user socket).
    #[must_use]
    pub(crate) fn disabled() -> Self {
        Self { listener: None }
    }

    /// Acquires the user single-instance IPC socket, or returns `Err(endpoint)` if
    /// another desktop instance already holds it.
    pub(crate) fn acquire_user() -> Result<Self, Endpoint> {
        let Ok(endpoint) = Endpoint::user() else {
            return Ok(Self::disabled());
        };
        match SingleInstance::acquire(endpoint.clone()) {
            Ok(Some(listener)) => Ok(Self {
                listener: Some(listener),
            }),
            Ok(None) => Err(endpoint),
            Err(_) => Ok(Self::disabled()),
        }
    }

    /// Acquires an explicit endpoint directory (deterministic tests).
    pub(crate) fn acquire_at(dir: PathBuf) -> Result<Option<Self>, pica_ipc::IpcError> {
        let endpoint = Endpoint::new(dir);
        Ok(SingleInstance::acquire(endpoint)?.map(|listener| Self {
            listener: Some(listener),
        }))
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

    /// Polls pending non-blocking IPC connections and dispatches them into [`IpcEvent`]s.
    pub(crate) fn poll(&self) -> Vec<IpcEvent> {
        let Some(listener) = &self.listener else {
            return Vec::new();
        };
        let mut events = Vec::new();
        while let Ok(Some(pending)) = listener.try_accept_pending() {
            let Ok(mut conn) = pending.handshake() else {
                continue;
            };
            match conn.kind() {
                ClientKind::Desktop => {
                    if let Ok(Some(req)) = conn.receive() {
                        match req {
                            Request::Activate => {
                                let _ = conn.respond(&Response::Opened);
                                events.push(IpcEvent::Activate);
                            }
                            Request::Open { path } => {
                                let _ = conn.respond(&Response::Opened);
                                events.push(IpcEvent::OpenPath(path));
                            }
                            Request::Command { .. } | Request::Mcp { .. } => {
                                let _ = conn.respond(&Response::Error {
                                    code: "invalid_request".to_owned(),
                                    message:
                                        "desktop connection only accepts activate/open requests"
                                            .to_owned(),
                                });
                            }
                        }
                    }
                }
                ClientKind::Cli => {
                    let handshake_ws = conn.workspace().map(Path::to_path_buf);
                    if let Ok(Some(req)) = conn.receive() {
                        match req {
                            Request::Command {
                                workspace,
                                command,
                                args,
                                client,
                                mode,
                            } => {
                                events.push(IpcEvent::CliCommand {
                                    workspace: workspace.or(handshake_ws),
                                    command,
                                    args,
                                    client,
                                    mode,
                                    conn,
                                });
                            }
                            Request::Activate => {
                                let _ = conn.respond(&Response::Opened);
                                events.push(IpcEvent::Activate);
                            }
                            Request::Open { path } => {
                                let _ = conn.respond(&Response::Opened);
                                events.push(IpcEvent::OpenPath(path));
                            }
                            Request::Mcp { .. } => {
                                let _ = conn.respond(&Response::Error {
                                    code: "unsupported".to_owned(),
                                    message: "MCP frames are removed; use structured CLI commands"
                                        .to_owned(),
                                });
                            }
                        }
                    }
                }
                ClientKind::Mcp => {
                    let _ = conn.respond(&Response::Error {
                        code: "unsupported".to_owned(),
                        message: "MCP protocol is removed; use `pica` CLI commands".to_owned(),
                    });
                }
            }
        }
        events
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
