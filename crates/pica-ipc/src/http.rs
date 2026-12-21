//! Pure-stdlib local `127.0.0.1` HTTP/1.1 `/v1/*` + `/v1/events` SSE server
//! with constant-time scoped bearer token authentication and automatic secret
//! redaction.

use std::fmt;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::deadline::DeadlineReader;
use crate::loopback::{generate_auth_token, write_private_json_atomic};
use crate::protocol::PROTOCOL_VERSION;
use crate::redaction::{
    REDACTED_PLACEHOLDER, Redacted, constant_time_str_eq, redact_sensitive_json,
};
use crate::sse::{EventBroadcaster, SseEvent};
use crate::transport::{
    FRAME_TIMEOUT, IpcError, MAX_HANDSHAKE_BYTES, MAX_MESSAGE_BYTES, prepare_private_directory,
};

const HTTP_DISCOVERY_VERSION: u32 = 1;
const MAX_HTTP_HEADER_BYTES: usize = 16 << 10;
const DEFAULT_MAX_HTTP_BODY_BYTES: usize = 4 << 20;
const DEFAULT_MAX_CONNECTIONS: usize = 64;

/// Authorization scope attached to a local HTTP/SSE bearer token.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenScope {
    /// Full local owner/administrative privileges.
    Owner,
    /// Agent privileges (reads and workspace/document commands; no owner-only admin endpoints).
    Agent,
    /// Strictly read-only privileges (`/v1/health`, `/v1/status`, `/v1/events`, read-only RPCs).
    ReadOnly,
}

impl TokenScope {
    /// Canonical snake_case scope label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Agent => "agent",
            Self::ReadOnly => "read_only",
        }
    }

    /// Returns `true` if `self` satisfies `required` privilege level.
    #[must_use]
    pub const fn satisfies(self, required: Self) -> bool {
        matches!(
            (self, required),
            (Self::Owner, _)
                | (Self::Agent, Self::Agent | Self::ReadOnly)
                | (Self::ReadOnly, Self::ReadOnly)
        )
    }
}

/// Classifies the minimum [`TokenScope`] required to execute a control-plane
/// command over `POST /v1/rpc`.
///
/// Uses a default-deny policy for `ReadOnly`: only explicitly read-only query
/// commands are permitted under [`TokenScope::ReadOnly`]; owner/lifecycle
/// operations require [`TokenScope::Owner`]; all other (mutating/unknown)
/// commands require at least [`TokenScope::Agent`].
#[must_use]
pub fn required_scope_for_command(command: &str) -> TokenScope {
    if matches!(
        command,
        "ui_status"
            | "ui_audit"
            | "ui_proposal_list"
            | "ui_proposal_show"
            | "ui_changes_list"
            | "editor_get_context"
            | "daemon_status"
            | "daemon_events"
            | "doc_read"
            | "doc_read_multimodal"
            | "doc_outline"
            | "doc_frontmatter"
            | "doc_diagnostics"
            | "doc_ast"
            | "doc_backlinks"
            | "doc_context"
            | "doc_metadata_suggest"
            | "workspace_list"
            | "workspace_search"
            | "workspace_search_structured"
            | "workspace_diagnostics"
            | "workspace_tags"
            | "proposal_list"
            | "proposal_get"
            | "pica_guide"
    ) || matches!(command, "cow_status" | "cow_read")
        || command.starts_with("read_")
        || command.starts_with("get_")
        || command.starts_with("list_")
    {
        return TokenScope::ReadOnly;
    }
    if matches!(
        command,
        "daemon_stop"
            | "ui_quit"
            | "ui_reload_settings"
            | "ui_proposal_accept"
            | "ui_proposal_reject"
            | "shutdown"
            | "stop"
    ) || command.starts_with("admin_")
        || command.starts_with("settings_")
    {
        return TokenScope::Owner;
    }

    TokenScope::Agent
}

/// Set of three distinct scoped tokens issued for a local HTTP/SSE host.
///
/// Custom [`fmt::Debug`] always emits `"[redacted]"` for every token.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScopedTokens {
    /// Owner/admin token.
    pub owner: Redacted<String>,
    /// Agent token.
    pub agent: Redacted<String>,
    /// Read-only observer token.
    pub read_only: Redacted<String>,
}

impl fmt::Debug for ScopedTokens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ScopedTokens")
            .field("owner", &REDACTED_PLACEHOLDER)
            .field("agent", &REDACTED_PLACEHOLDER)
            .field("read_only", &REDACTED_PLACEHOLDER)
            .finish()
    }
}

impl ScopedTokens {
    /// Generates three fresh, independent 256-bit random tokens.
    pub fn generate() -> Result<Self, IpcError> {
        let owner = generate_auth_token()?;
        let mut agent = generate_auth_token()?;
        while constant_time_str_eq(&agent, &owner) {
            agent = generate_auth_token()?;
        }
        let mut read_only = generate_auth_token()?;
        while constant_time_str_eq(&read_only, &owner) || constant_time_str_eq(&read_only, &agent) {
            read_only = generate_auth_token()?;
        }
        Ok(Self {
            owner: Redacted::new(owner),
            agent: Redacted::new(agent),
            read_only: Redacted::new(read_only),
        })
    }

    /// Verifies `candidate` in constant time across all three scopes without
    /// short-circuiting.
    #[must_use]
    pub fn verify(&self, candidate: &str) -> Option<TokenScope> {
        if candidate.is_empty() {
            return None;
        }
        let is_owner = constant_time_str_eq(candidate, self.owner.expose());
        let is_agent = constant_time_str_eq(candidate, self.agent.expose());
        let is_read_only = constant_time_str_eq(candidate, self.read_only.expose());
        if is_owner {
            Some(TokenScope::Owner)
        } else if is_agent {
            Some(TokenScope::Agent)
        } else if is_read_only {
            Some(TokenScope::ReadOnly)
        } else {
            None
        }
    }

    /// Borrows the raw token string for `scope`.
    #[must_use]
    pub fn token_for(&self, scope: TokenScope) -> &str {
        match scope {
            TokenScope::Owner => self.owner.expose(),
            TokenScope::Agent => self.agent.expose(),
            TokenScope::ReadOnly => self.read_only.expose(),
        }
    }
}

/// Discovery JSON persisted to a `0600`-permission file (`<name>.http.json`).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HttpDiscoveryRecord {
    /// Discovery schema version.
    pub version: u32,
    /// Strictly `"127.0.0.1"`.
    pub host: String,
    /// Bound loopback TCP port.
    pub port: u16,
    /// Owning process PID.
    pub pid: u32,
    /// Scoped bearer tokens.
    pub tokens: ScopedTokens,
}

impl fmt::Debug for HttpDiscoveryRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpDiscoveryRecord")
            .field("version", &self.version)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("pid", &self.pid)
            .field("tokens", &REDACTED_PLACEHOLDER)
            .finish()
    }
}

impl HttpDiscoveryRecord {
    /// Reads and validates an HTTP discovery file, enforcing loopback-only host
    /// and bounded file size.
    pub fn read_from(path: &Path) -> Result<Self, IpcError> {
        let bytes = std::fs::read(path)?;
        if bytes.len() > MAX_HANDSHAKE_BYTES {
            return Err(IpcError::FrameTooLarge {
                limit: MAX_HANDSHAKE_BYTES,
            });
        }
        let record: Self = serde_json::from_slice(&bytes)
            .map_err(|err| IpcError::Protocol(format!("invalid HTTP discovery file: {err}")))?;
        if record.version != HTTP_DISCOVERY_VERSION {
            return Err(IpcError::VersionMismatch {
                local: HTTP_DISCOVERY_VERSION,
                peer: record.version,
            });
        }
        if record.host != "127.0.0.1" || record.port == 0 {
            return Err(IpcError::Protocol(
                "HTTP discovery file must target 127.0.0.1 with a non-zero port".to_owned(),
            ));
        }
        Ok(record)
    }
}

/// JSON request payload accepted by `POST /v1/rpc`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HttpRpcRequest {
    /// Control-plane command name (e.g. `ui_status`, `doc_read`, `doc_edit_section`).
    pub command: String,
    /// Structured JSON arguments object.
    #[serde(default)]
    pub args: Value,
    /// Optional workspace path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<PathBuf>,
    /// Optional caller attribution label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
    /// Optional write-mode override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
}

/// Application callback implemented by a desktop host or background daemon
/// serving local `/v1/*` HTTP requests.
pub trait HttpHandler: Send + Sync + 'static {
    /// Returns a JSON status snapshot; the HTTP server automatically scrubs any
    /// sensitive keys via [`redact_sensitive_json`] before sending.
    fn status(&self, scope: TokenScope) -> Value;

    /// Dispatches a scoped RPC command after bearer authentication and scope
    /// authorization have passed.
    fn rpc(&self, scope: TokenScope, request: HttpRpcRequest) -> Result<Value, (String, String)>;
}

/// Configuration for [`LocalHttpServer::bind`].
#[derive(Clone)]
pub struct HttpServerConfig {
    /// Loopback TCP port (`0` selects an OS-assigned ephemeral port).
    pub port: u16,
    /// Optional path to write the `0600` discovery JSON file (`<name>.http.json`).
    pub discovery_path: Option<PathBuf>,
    /// Optional explicit tokens; `None` generates fresh 256-bit random tokens.
    pub tokens: Option<ScopedTokens>,
    /// Maximum accepted HTTP request body size (default 4 MiB).
    pub max_body_bytes: usize,
    /// Maximum concurrent active HTTP/SSE client threads (default 64).
    pub max_connections: usize,
}

impl Default for HttpServerConfig {
    fn default() -> Self {
        Self {
            port: 0,
            discovery_path: None,
            tokens: None,
            max_body_bytes: DEFAULT_MAX_HTTP_BODY_BYTES,
            max_connections: DEFAULT_MAX_CONNECTIONS,
        }
    }
}

impl fmt::Debug for HttpServerConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpServerConfig")
            .field("port", &self.port)
            .field("discovery_path", &self.discovery_path)
            .field(
                "tokens",
                &self.tokens.as_ref().map(|_| REDACTED_PLACEHOLDER),
            )
            .field("max_body_bytes", &self.max_body_bytes)
            .field("max_connections", &self.max_connections)
            .finish()
    }
}

/// Running local `127.0.0.1` HTTP `/v1/*` + `/v1/events` SSE server handle.
///
/// Dropping this handle shuts down the accept loop, closes all active SSE
/// streams, joins background threads, and removes its discovery file.
pub struct LocalHttpServer {
    addr: SocketAddr,
    tokens: ScopedTokens,
    discovery_path: Option<PathBuf>,
    broadcaster: EventBroadcaster,
    shutdown: Arc<AtomicBool>,
    acceptor: Option<JoinHandle<()>>,
    workers: Arc<Mutex<Vec<JoinHandle<()>>>>,
}

impl fmt::Debug for LocalHttpServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LocalHttpServer")
            .field("addr", &self.addr)
            .field("discovery_path", &self.discovery_path)
            .field("tokens", &REDACTED_PLACEHOLDER)
            .finish_non_exhaustive()
    }
}

impl LocalHttpServer {
    /// Binds strictly to `127.0.0.1:<port>`, writes the optional `0600`
    /// discovery file, and spawns the background HTTP/SSE accept loop.
    pub fn bind<H: HttpHandler>(config: HttpServerConfig, handler: H) -> Result<Self, IpcError> {
        let bind_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), config.port);
        let listener = TcpListener::bind(bind_addr)?;
        let addr = listener.local_addr()?;
        let tokens = match config.tokens {
            Some(tokens) => tokens,
            None => ScopedTokens::generate()?,
        };
        let max_body_bytes = config.max_body_bytes.clamp(1024, MAX_MESSAGE_BYTES);
        let max_connections = config.max_connections.max(1);

        if let Some(ref path) = config.discovery_path {
            if let Some(parent) = path.parent()
                && !parent.as_os_str().is_empty()
            {
                prepare_private_directory(parent)?;
            }
            let record = HttpDiscoveryRecord {
                version: HTTP_DISCOVERY_VERSION,
                host: "127.0.0.1".to_owned(),
                port: addr.port(),
                pid: std::process::id(),
                tokens: tokens.clone(),
            };
            write_private_json_atomic(path, &record)?;
        }

        let broadcaster = EventBroadcaster::new();
        let shutdown = Arc::new(AtomicBool::new(false));
        let active_connections = Arc::new(AtomicUsize::new(0));
        let workers: Arc<Mutex<Vec<JoinHandle<()>>>> = Arc::new(Mutex::new(Vec::new()));

        let ctx = Arc::new(ServerContext {
            tokens: tokens.clone(),
            handler,
            broadcaster: broadcaster.clone(),
            shutdown: Arc::clone(&shutdown),
            max_body_bytes,
        });

        let shutdown_bg = Arc::clone(&shutdown);
        let workers_bg = Arc::clone(&workers);
        let acceptor = thread::Builder::new()
            .name("pica-http-accept".to_owned())
            .spawn(move || {
                while !shutdown_bg.load(Ordering::Acquire) {
                    let (mut stream, _) = match listener.accept() {
                        Ok(pair) => pair,
                        Err(_) => {
                            if shutdown_bg.load(Ordering::Acquire) {
                                break;
                            }
                            thread::sleep(Duration::from_millis(10));
                            continue;
                        }
                    };
                    if shutdown_bg.load(Ordering::Acquire) {
                        break;
                    }
                    let peer_ok = stream.peer_addr().is_ok_and(|peer| peer.ip().is_loopback());
                    if !peer_ok {
                        continue;
                    }
                    let prev = active_connections.fetch_add(1, Ordering::AcqRel);
                    if prev >= max_connections {
                        active_connections.fetch_sub(1, Ordering::AcqRel);
                        let _ = write_json_response(
                            &mut stream,
                            503,
                            "Service Unavailable",
                            &json!({
                                "error": {
                                    "code": "too_many_connections",
                                    "message": "local HTTP server connection limit reached",
                                }
                            }),
                            None,
                        );
                        continue;
                    }

                    let ctx_peer = Arc::clone(&ctx);
                    let active_peer = Arc::clone(&active_connections);
                    let spawn_res = thread::Builder::new()
                        .name("pica-http-conn".to_owned())
                        .spawn(move || {
                            let _guard = ActiveConnGuard(active_peer);
                            handle_connection(stream, &ctx_peer);
                        });
                    match spawn_res {
                        Ok(handle) => {
                            if let Ok(mut list) = workers_bg.lock() {
                                list.retain(|h| !h.is_finished());
                                list.push(handle);
                            }
                        }
                        Err(_) => {
                            active_connections.fetch_sub(1, Ordering::AcqRel);
                        }
                    }
                }
            })?;

        Ok(Self {
            addr,
            tokens,
            discovery_path: config.discovery_path,
            broadcaster,
            shutdown,
            acceptor: Some(acceptor),
            workers,
        })
    }

    /// The bound `127.0.0.1:<port>` address.
    #[must_use]
    pub const fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// The bound loopback port.
    #[must_use]
    pub const fn port(&self) -> u16 {
        self.addr.port()
    }

    /// The issued scoped tokens.
    #[must_use]
    pub const fn tokens(&self) -> &ScopedTokens {
        &self.tokens
    }

    /// The written discovery file path, if configured.
    #[must_use]
    pub fn discovery_path(&self) -> Option<&Path> {
        self.discovery_path.as_deref()
    }

    /// The SSE event broadcaster for pushing live events to `/v1/events`.
    #[must_use]
    pub const fn broadcaster(&self) -> &EventBroadcaster {
        &self.broadcaster
    }

    /// Publishes one SSE event to all active `/v1/events` subscribers.
    pub fn publish_event(&self, event: SseEvent) -> usize {
        self.broadcaster.publish(event)
    }

    /// Explicitly stops the server and cleans up its discovery file.
    pub fn shutdown(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        if self.shutdown.swap(true, Ordering::AcqRel) {
            return;
        }
        self.broadcaster.close();
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(100));
        if let Some(acceptor) = self.acceptor.take() {
            let _ = acceptor.join();
        }
        if let Ok(mut list) = self.workers.lock() {
            for handle in list.drain(..) {
                let _ = handle.join();
            }
        }
        if let Some(ref path) = self.discovery_path
            && let Ok(record) = HttpDiscoveryRecord::read_from(path)
            && constant_time_str_eq(record.tokens.owner.expose(), self.tokens.owner.expose())
        {
            let _ = std::fs::remove_file(path);
        }
    }
}

impl Drop for LocalHttpServer {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

struct ActiveConnGuard(Arc<AtomicUsize>);

impl Drop for ActiveConnGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

struct ServerContext<H: HttpHandler> {
    tokens: ScopedTokens,
    handler: H,
    broadcaster: EventBroadcaster,
    shutdown: Arc<AtomicBool>,
    max_body_bytes: usize,
}

struct ParsedHttpRequest {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl ParsedHttpRequest {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

enum HttpReadError {
    BadRequest(&'static str),
    PayloadTooLarge,
    UnsupportedTransferEncoding,
    Io,
}

fn handle_connection<H: HttpHandler>(mut stream: TcpStream, ctx: &ServerContext<H>) {
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(FRAME_TIMEOUT));
    let _ = stream.set_write_timeout(Some(FRAME_TIMEOUT));

    let request = match read_http_request(&stream, ctx.max_body_bytes) {
        Ok(req) => req,
        Err(HttpReadError::BadRequest(msg)) => {
            let _ = write_error(&mut stream, 400, "Bad Request", "bad_request", msg, None);
            return;
        }
        Err(HttpReadError::PayloadTooLarge) => {
            let _ = write_error(
                &mut stream,
                413,
                "Payload Too Large",
                "payload_too_large",
                "HTTP request body exceeds configured limit",
                None,
            );
            return;
        }
        Err(HttpReadError::UnsupportedTransferEncoding) => {
            let _ = write_error(
                &mut stream,
                501,
                "Not Implemented",
                "unsupported_transfer_encoding",
                "Transfer-Encoding is not supported; send Content-Length",
                None,
            );
            return;
        }
        Err(HttpReadError::Io) => return,
    };

    // Constant-time Bearer token authentication on every `/v1/*` route.
    let Some(token) = request.header("authorization").and_then(parse_bearer_token) else {
        let _ = write_error(
            &mut stream,
            401,
            "Unauthorized",
            "unauthorized",
            "missing or malformed Authorization: Bearer <token> header",
            Some("WWW-Authenticate: Bearer realm=\"pica-local\""),
        );
        return;
    };

    let Some(scope) = ctx.tokens.verify(token) else {
        let _ = write_error(
            &mut stream,
            401,
            "Unauthorized",
            "unauthorized",
            "invalid bearer token",
            Some("WWW-Authenticate: Bearer realm=\"pica-local\""),
        );
        return;
    };

    let route = request.path.split('?').next().unwrap_or(&request.path);

    match (request.method.as_str(), route) {
        ("GET", "/v1/health") => {
            let payload = json!({
                "ok": true,
                "protocol_version": PROTOCOL_VERSION,
                "scope": scope.as_str(),
            });
            let _ = write_json_response(&mut stream, 200, "OK", &payload, None);
        }
        ("GET", "/v1/status") => {
            let raw = ctx.handler.status(scope);
            let sanitized = redact_sensitive_json(&raw);
            let _ = write_json_response(&mut stream, 200, "OK", &sanitized, None);
        }
        ("POST", "/v1/rpc") => {
            let rpc_req: HttpRpcRequest = match serde_json::from_slice(&request.body) {
                Ok(parsed) => parsed,
                Err(err) => {
                    let _ = write_error(
                        &mut stream,
                        400,
                        "Bad Request",
                        "invalid_json",
                        &format!("invalid /v1/rpc JSON payload: {err}"),
                        None,
                    );
                    return;
                }
            };
            let required = required_scope_for_command(&rpc_req.command);
            if !scope.satisfies(required) {
                let payload = json!({
                    "error": {
                        "code": "forbidden",
                        "message": format!(
                            "scope '{}' cannot invoke '{}' (requires '{}')",
                            scope.as_str(),
                            rpc_req.command,
                            required.as_str(),
                        ),
                        "required_scope": required.as_str(),
                        "actual_scope": scope.as_str(),
                    }
                });
                let _ = write_json_response(&mut stream, 403, "Forbidden", &payload, None);
                return;
            }
            match ctx.handler.rpc(scope, rpc_req) {
                Ok(data) => {
                    let sanitized = redact_sensitive_json(&data);
                    let _ = write_json_response(
                        &mut stream,
                        200,
                        "OK",
                        &json!({ "ok": true, "data": sanitized }),
                        None,
                    );
                }
                Err((code, message)) => {
                    let (status, reason) = match code.as_str() {
                        "forbidden" | "write_forbidden" | "WRITE_FORBIDDEN" => (403, "Forbidden"),
                        "not_found" | "NOT_FOUND" => (404, "Not Found"),
                        "conflict" | "REVISION_CONFLICT" | "DISK_CONFLICT" => (409, "Conflict"),
                        _ => (400, "Bad Request"),
                    };
                    let _ = write_error(&mut stream, status, reason, &code, &message, None);
                }
            }
        }
        ("GET", "/v1/events") => {
            serve_sse_stream(stream, ctx);
        }
        (_, "/v1/health" | "/v1/status" | "/v1/rpc" | "/v1/events") => {
            if !scope.satisfies(TokenScope::Agent)
                && matches!(request.method.as_str(), "POST" | "PUT" | "PATCH" | "DELETE")
            {
                let _ = write_error(
                    &mut stream,
                    403,
                    "Forbidden",
                    "forbidden",
                    "read_only token cannot issue mutating HTTP methods",
                    None,
                );
            } else {
                let _ = write_error(
                    &mut stream,
                    405,
                    "Method Not Allowed",
                    "method_not_allowed",
                    "HTTP method is not allowed for this route",
                    None,
                );
            }
        }
        _ => {
            let _ = write_error(
                &mut stream,
                404,
                "Not Found",
                "not_found",
                "unknown /v1 endpoint",
                None,
            );
        }
    }
}

fn serve_sse_stream<H: HttpHandler>(mut stream: TcpStream, ctx: &ServerContext<H>) {
    let Some(subscription) = ctx.broadcaster.subscribe() else {
        let _ = write_error(
            &mut stream,
            503,
            "Service Unavailable",
            "shutting_down",
            "event stream is shutting down",
            None,
        );
        return;
    };

    let headers = concat!(
        "HTTP/1.1 200 OK\r\n",
        "Content-Type: text/event-stream; charset=utf-8\r\n",
        "Cache-Control: no-cache\r\n",
        "Connection: keep-alive\r\n",
        "X-Accel-Buffering: no\r\n",
        "\r\n",
        ": connected\n\n",
    );
    if stream.write_all(headers.as_bytes()).is_err() || stream.flush().is_err() {
        return;
    }

    let _ = stream.set_read_timeout(Some(Duration::from_millis(5)));
    let _ = stream.set_write_timeout(Some(FRAME_TIMEOUT));

    while !ctx.shutdown.load(Ordering::Acquire) {
        match subscription.recv_timeout(Duration::from_millis(25)) {
            Ok(event) => {
                let wire = event.to_wire_bytes();
                if stream.write_all(&wire).is_err() || stream.flush().is_err() {
                    break;
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                if peer_disconnected(&stream) {
                    break;
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    let _ = stream.shutdown(std::net::Shutdown::Both);
}

fn peer_disconnected(stream: &TcpStream) -> bool {
    let mut probe = [0_u8; 1];
    match stream.peek(&mut probe) {
        Ok(0) => true,
        Ok(_) => false,
        Err(err)
            if matches!(
                err.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted
            ) =>
        {
            false
        }
        Err(_) => true,
    }
}

fn parse_bearer_token(header_value: &str) -> Option<&str> {
    let trimmed = header_value.trim();
    let (scheme, token) = trimmed.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = token.trim();
    if token.is_empty() || token.chars().any(char::is_whitespace) {
        return None;
    }
    Some(token)
}

fn read_http_request(
    stream: &TcpStream,
    max_body_bytes: usize,
) -> Result<ParsedHttpRequest, HttpReadError> {
    let mut reader = DeadlineReader::new(stream, FRAME_TIMEOUT);
    let mut buf = Vec::with_capacity(512);
    let mut scratch = [0_u8; 1024];

    let header_end = loop {
        if let Some(pos) = find_header_terminator(&buf) {
            break pos;
        }
        if buf.len() >= MAX_HTTP_HEADER_BYTES {
            return Err(HttpReadError::BadRequest("HTTP headers exceed size limit"));
        }
        let remaining = MAX_HTTP_HEADER_BYTES - buf.len();
        let to_read = remaining.min(scratch.len());
        let n = reader
            .read(&mut scratch[..to_read])
            .map_err(|_| HttpReadError::Io)?;
        if n == 0 {
            return Err(HttpReadError::Io);
        }
        buf.extend_from_slice(&scratch[..n]);
    };

    let header_bytes = &buf[..header_end];
    let leftover = &buf[header_end + 4..];

    let header_text = std::str::from_utf8(header_bytes)
        .map_err(|_| HttpReadError::BadRequest("HTTP headers must be valid UTF-8"))?;
    let mut lines = header_text.split("\r\n");
    let request_line = lines
        .next()
        .ok_or(HttpReadError::BadRequest("missing HTTP request line"))?;
    let mut parts = request_line.split_whitespace();
    let method = parts
        .next()
        .ok_or(HttpReadError::BadRequest("missing HTTP method"))?
        .to_owned();
    let path = parts
        .next()
        .ok_or(HttpReadError::BadRequest("missing HTTP path"))?
        .to_owned();
    let version = parts
        .next()
        .ok_or(HttpReadError::BadRequest("missing HTTP version"))?;
    if !matches!(version, "HTTP/1.1" | "HTTP/1.0") || parts.next().is_some() {
        return Err(HttpReadError::BadRequest("unsupported HTTP request line"));
    }

    let mut headers = Vec::new();
    let mut content_length: Option<usize> = None;
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let (name, value) = line
            .split_once(':')
            .ok_or(HttpReadError::BadRequest("malformed HTTP header line"))?;
        let name = name.trim();
        let value = value.trim();
        if name.eq_ignore_ascii_case("transfer-encoding") {
            return Err(HttpReadError::UnsupportedTransferEncoding);
        }
        if name.eq_ignore_ascii_case("content-length") {
            let parsed = value
                .parse::<usize>()
                .map_err(|_| HttpReadError::BadRequest("invalid Content-Length header"))?;
            if let Some(prev) = content_length
                && prev != parsed
            {
                return Err(HttpReadError::BadRequest(
                    "conflicting Content-Length headers",
                ));
            }
            content_length = Some(parsed);
        }
        headers.push((name.to_owned(), value.to_owned()));
    }

    let body_len = content_length.unwrap_or(0);
    if body_len > max_body_bytes {
        return Err(HttpReadError::PayloadTooLarge);
    }

    let mut body = Vec::with_capacity(body_len);
    if body_len > 0 {
        let initial = leftover.len().min(body_len);
        body.extend_from_slice(&leftover[..initial]);
        if body.len() < body_len {
            let rest_len = body_len - body.len();
            let start = body.len();
            body.resize(body_len, 0);
            reader
                .read_exact(&mut body[start..start + rest_len])
                .map_err(|_| HttpReadError::Io)?;
        }
    }

    Ok(ParsedHttpRequest {
        method,
        path,
        headers,
        body,
    })
}

fn find_header_terminator(bytes: &[u8]) -> Option<usize> {
    bytes.windows(4).position(|window| window == b"\r\n\r\n")
}

fn write_error(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    code: &str,
    message: &str,
    extra_header: Option<&str>,
) -> io::Result<()> {
    let payload = json!({
        "error": {
            "code": code,
            "message": message,
        }
    });
    write_json_response(stream, status, reason, &payload, extra_header)
}

fn write_json_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    payload: &Value,
    extra_header: Option<&str>,
) -> io::Result<()> {
    let body = serde_json::to_vec(payload).unwrap_or_else(|_| b"{}".to_vec());
    let mut head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len(),
    );
    if let Some(extra) = extra_header {
        head.push_str(extra);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    stream.write_all(&body)?;
    stream.flush()
}
