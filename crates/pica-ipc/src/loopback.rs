//! Local loopback TCP transport (`127.0.0.1:<ephemeral-port>`) with a
//! per-user discovery file and per-instance random handshake token.

use std::collections::hash_map::RandomState;
use std::fmt;
use std::fs::{File, OpenOptions, TryLockError};
use std::hash::{BuildHasher, Hasher};
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::framing::{FramedConnection, FramedStream};
use crate::protocol::{ClientKind, Handshake, PROTOCOL_VERSION, Request, Response};
use crate::redaction::{REDACTED_PLACEHOLDER, Redacted, constant_time_str_eq};
use crate::transport::{
    Endpoint, FRAME_TIMEOUT, IpcError, MAX_HANDSHAKE_BYTES, prepare_private_directory,
};

const DISCOVERY_VERSION: u32 = 1;
const TOKEN_BYTES: usize = 32;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DiscoveryRecord {
    version: u32,
    host: String,
    port: u16,
    pid: u32,
    token: Redacted<String>,
}

impl fmt::Debug for DiscoveryRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DiscoveryRecord")
            .field("version", &self.version)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("pid", &self.pid)
            .field("token", &REDACTED_PLACEHOLDER)
            .finish()
    }
}

/// An accepted, loopback-verified, token-authenticated local connection.
pub type LoopbackConnection = FramedConnection<TcpStream>;

/// A loopback single-instance listener strictly bound to `127.0.0.1:<ephemeral>`.
pub struct LoopbackInstance {
    endpoint: Endpoint,
    listener: TcpListener,
    token: Redacted<String>,
    _lock: File,
}

impl fmt::Debug for LoopbackInstance {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoopbackInstance")
            .field("endpoint", &self.endpoint)
            .field("port", &self.port())
            .field("token", &REDACTED_PLACEHOLDER)
            .finish_non_exhaustive()
    }
}

impl LoopbackInstance {
    /// Acquires the exclusive lock and binds a `127.0.0.1:0` loopback socket
    /// with a fresh 256-bit random auth token, or `Ok(None)` if already owned.
    pub fn acquire(endpoint: Endpoint) -> Result<Option<Self>, IpcError> {
        prepare_private_directory(endpoint.directory())?;
        let mut lock = open_private_file(&endpoint.lock_path(), true)?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Error(err)) => return Err(err.into()),
        }

        let pid = std::process::id();
        lock.set_len(0)?;
        write!(lock, "{pid}")?;
        lock.sync_all()?;

        let bind_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
        let listener = TcpListener::bind(bind_addr)?;
        let local_addr = listener.local_addr()?;
        let token = Redacted::new(generate_auth_token()?);

        let record = DiscoveryRecord {
            version: DISCOVERY_VERSION,
            host: "127.0.0.1".to_owned(),
            port: local_addr.port(),
            pid,
            token: token.clone(),
        };
        write_private_json_atomic(&endpoint.loopback_info_path(), &record)?;
        listener.set_nonblocking(true)?;

        Ok(Some(Self {
            endpoint,
            listener,
            token,
            _lock: lock,
        }))
    }

    /// Probes whether a live loopback primary holds the exclusive lock.
    #[must_use]
    pub fn is_primary_running(endpoint: &Endpoint) -> bool {
        let Ok(file) = File::open(endpoint.lock_path()) else {
            return false;
        };
        match file.try_lock_shared() {
            Ok(()) => {
                let _ = file.unlock();
                false
            }
            Err(TryLockError::WouldBlock) => true,
            Err(TryLockError::Error(_)) => false,
        }
    }

    /// Wakes a blocking [`Self::accept_blocking`] call during shutdown.
    pub fn wake(endpoint: &Endpoint) {
        if let Ok(record) = read_discovery_file(&endpoint.loopback_info_path()) {
            let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), record.port);
            let _ = TcpStream::connect_timeout(&addr, Duration::from_millis(100));
        }
    }

    /// Polls one pending connection and completes the authenticated handshake.
    pub fn try_accept(&self) -> Result<Option<LoopbackConnection>, IpcError> {
        self.try_accept_pending()?
            .map(LoopbackPending::handshake)
            .transpose()
    }

    /// Polls one TCP socket without reading peer-controlled bytes.
    pub fn try_accept_pending(&self) -> Result<Option<LoopbackPending>, IpcError> {
        match self.listener.accept() {
            Ok((stream, _)) => Ok(Some(LoopbackPending {
                stream,
                expected_token: self.token.clone(),
            })),
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => Ok(None),
            Err(err) => Err(err.into()),
        }
    }

    /// Switches the listener between non-blocking and blocking accept mode.
    pub fn set_nonblocking(&self, nonblocking: bool) -> Result<(), IpcError> {
        self.listener.set_nonblocking(nonblocking)?;
        Ok(())
    }

    /// Blocks until a peer connects on loopback.
    pub fn accept_blocking(&self) -> Result<LoopbackPending, IpcError> {
        let (stream, _) = self.listener.accept()?;
        Ok(LoopbackPending {
            stream,
            expected_token: self.token.clone(),
        })
    }

    /// The endpoint owned by this instance.
    #[must_use]
    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    /// The bound loopback port.
    #[must_use]
    pub fn port(&self) -> u16 {
        self.listener.local_addr().map_or(0, |addr| addr.port())
    }
}

impl Drop for LoopbackInstance {
    fn drop(&mut self) {
        let info_path = self.endpoint.loopback_info_path();
        if let Ok(record) = read_discovery_file(&info_path)
            && constant_time_str_eq(record.token.expose(), self.token.expose())
        {
            let _ = std::fs::remove_file(&info_path);
            let _ = std::fs::remove_file(self.endpoint.lock_path());
        }
    }
}

/// An accepted loopback socket that has not completed token handshake yet.
pub struct LoopbackPending {
    stream: TcpStream,
    expected_token: Redacted<String>,
}

impl fmt::Debug for LoopbackPending {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoopbackPending")
            .field("expected_token", &REDACTED_PLACEHOLDER)
            .finish_non_exhaustive()
    }
}

impl LoopbackPending {
    /// Performs the bounded, loopback-verified, token-authenticated handshake.
    pub fn handshake(self) -> Result<LoopbackConnection, IpcError> {
        self.stream.set_nonblocking(false)?;
        let _ = self.stream.set_nodelay(true);
        if !self.stream.peer_addr()?.ip().is_loopback() {
            return Err(IpcError::Protocol(
                "rejected non-loopback IPC peer".to_owned(),
            ));
        }
        FramedConnection::accept(self.stream, Some(self.expected_token.expose()))
    }
}

/// A connected loopback TCP client.
#[derive(Debug)]
pub struct LoopbackClient {
    framed: FramedStream<TcpStream>,
}

impl LoopbackClient {
    /// Connects and performs the authenticated handshake.
    pub fn connect(endpoint: &Endpoint, kind: ClientKind) -> Result<Self, IpcError> {
        Self::connect_with_handshake(endpoint, Handshake::new(kind))
    }

    /// Connects a `pica` CLI client with long request timeout.
    pub fn connect_cli(endpoint: &Endpoint, workspace: Option<PathBuf>) -> Result<Self, IpcError> {
        let mut handshake = Handshake::new(ClientKind::Cli);
        handshake.version = PROTOCOL_VERSION;
        handshake.workspace = workspace;
        let mut client = Self::connect_with_handshake(endpoint, handshake)?;
        client.use_long_request_timeout()?;
        Ok(client)
    }

    pub(crate) fn connect_with_handshake(
        endpoint: &Endpoint,
        mut handshake: Handshake,
    ) -> Result<Self, IpcError> {
        let record = read_discovery_file(&endpoint.loopback_info_path())?;
        if record.host != "127.0.0.1" || record.port == 0 {
            return Err(IpcError::Protocol(
                "IPC discovery file does not target 127.0.0.1".to_owned(),
            ));
        }
        if handshake.auth_token.is_none() {
            handshake.auth_token = Some(record.token.into_inner());
        }
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), record.port);
        let stream = TcpStream::connect_timeout(&addr, FRAME_TIMEOUT)?;
        let _ = stream.set_nodelay(true);
        Ok(Self {
            framed: FramedStream::connect_handshake(stream, &handshake)?,
        })
    }

    #[cfg(windows)]
    pub(crate) fn into_framed(self) -> FramedStream<TcpStream> {
        self.framed
    }

    /// Extends the per-request I/O bound for long-running operations.
    pub fn use_long_request_timeout(&mut self) -> Result<(), IpcError> {
        self.framed.use_long_request_timeout()
    }

    /// Sends one request and waits for its bounded response.
    pub fn request(&mut self, request: &Request) -> Result<Response, IpcError> {
        self.framed.request(request)
    }

    /// Sends one structured control-plane command and returns its JSON payload.
    pub fn command(
        endpoint: &Endpoint,
        workspace: Option<PathBuf>,
        command: impl Into<String>,
        args: serde_json::Value,
        client_name: Option<String>,
        mode: Option<String>,
    ) -> Result<serde_json::Value, IpcError> {
        let mut client = Self::connect_cli(endpoint, workspace.clone())?;
        client
            .framed
            .command_request(workspace, command, args, client_name, mode)
    }
}

/// Generates a fresh 256-bit (64 hex char) random authentication token without `unsafe`.
pub(crate) fn generate_auth_token() -> Result<String, IpcError> {
    let mut raw = [0_u8; TOKEN_BYTES];
    #[cfg(unix)]
    let filled_from_os = {
        use std::io::Read as _;
        File::open("/dev/urandom")
            .and_then(|mut file| file.read_exact(&mut raw))
            .is_ok()
    };
    #[cfg(not(unix))]
    let filled_from_os = false;

    if !filled_from_os {
        let pid = std::process::id();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0_u128, |d| d.as_nanos());
        let (chunks, _) = raw.as_chunks_mut::<8>();
        for (chunk_idx, chunk) in chunks.iter_mut().enumerate() {
            let mut hasher = RandomState::new().build_hasher();
            hasher.write_u32(pid);
            hasher.write_u128(nanos);
            hasher.write_usize(chunk_idx);
            *chunk = hasher.finish().to_le_bytes();
        }
    }

    let mut hex = String::with_capacity(TOKEN_BYTES * 2);
    for byte in raw {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Ok(hex)
}

/// Opens a current-user-only (`0600` on Unix) file.
pub(crate) fn open_private_file(path: &Path, create: bool) -> Result<File, IpcError> {
    let mut opts = OpenOptions::new();
    opts.read(true).write(true).create(create).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let file = opts.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(file)
}

/// Atomically writes a JSON discovery record to a `0600` private file via a
/// unique sibling temp file, `sync_all`, and atomic rename.
pub(crate) fn write_private_json_atomic<T: Serialize>(
    path: &Path,
    record: &T,
) -> Result<(), IpcError> {
    static NEXT_TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let payload = serde_json::to_vec(record).map_err(|err| IpcError::Protocol(err.to_string()))?;
    let seq = NEXT_TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp_name = format!(
        ".{}.tmp-{}-{seq}",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("ipc"),
        std::process::id()
    );
    let tmp_path = path
        .parent()
        .map_or_else(|| PathBuf::from(&tmp_name), |parent| parent.join(&tmp_name));
    let write_res = (|| -> Result<(), IpcError> {
        let mut file = open_private_file(&tmp_path, true)?;
        file.set_len(0)?;
        file.write_all(&payload)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }
    if let Err(err) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err.into());
    }
    Ok(())
}

fn read_discovery_file(path: &Path) -> Result<DiscoveryRecord, IpcError> {
    let bytes = std::fs::read(path)?;
    if bytes.len() > MAX_HANDSHAKE_BYTES {
        return Err(IpcError::FrameTooLarge {
            limit: MAX_HANDSHAKE_BYTES,
        });
    }
    let record: DiscoveryRecord = serde_json::from_slice(&bytes)
        .map_err(|err| IpcError::Protocol(format!("invalid IPC discovery file: {err}")))?;
    if record.version != DISCOVERY_VERSION {
        return Err(IpcError::VersionMismatch {
            local: DISCOVERY_VERSION,
            peer: record.version,
        });
    }
    Ok(record)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[allow(clippy::expect_used, reason = "test helper")]
    fn accepted(primary: &LoopbackInstance) -> LoopbackConnection {
        for _ in 0..200 {
            if let Some(conn) = primary.try_accept().expect("accept") {
                return conn;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("timed out waiting for loopback connection");
    }

    #[test]
    fn loopback_single_instance_and_authenticated_command_round_trip() {
        let dir = tempfile::tempdir().expect("temp dir");
        let endpoint = Endpoint::new(dir.path().join("ipc"));
        assert!(!LoopbackInstance::is_primary_running(&endpoint));

        let primary = LoopbackInstance::acquire(endpoint.clone())
            .expect("acquire")
            .expect("primary");
        assert!(LoopbackInstance::is_primary_running(&endpoint));
        assert!(primary.port() > 0);
        assert!(
            LoopbackInstance::acquire(endpoint.clone())
                .expect("second acquire")
                .is_none()
        );

        let worker = std::thread::spawn({
            let endpoint = endpoint.clone();
            move || {
                LoopbackClient::command(
                    &endpoint,
                    None,
                    "ui_status",
                    serde_json::json!({ "ping": true }),
                    Some("win-cli".to_owned()),
                    Some("inline-review".to_owned()),
                )
            }
        });

        let mut conn = accepted(&primary);
        assert_eq!(conn.kind(), ClientKind::Cli);
        let Some(Request::Command {
            command,
            args,
            client,
            mode,
            ..
        }) = conn.receive().expect("receive")
        else {
            panic!("expected command request");
        };
        assert_eq!(command, "ui_status");
        assert_eq!(args["ping"], true);
        assert_eq!(client.as_deref(), Some("win-cli"));
        assert_eq!(mode.as_deref(), Some("inline-review"));
        conn.respond(&Response::CommandResult {
            data: serde_json::json!({ "live": true, "transport": "loopback" }),
        })
        .expect("respond");

        let reply = worker.join().expect("join").expect("reply");
        assert_eq!(reply["live"], true);
        assert_eq!(reply["transport"], "loopback");

        drop(primary);
        assert!(!endpoint.loopback_info_path().exists());
        assert!(!endpoint.lock_path().exists());
        assert!(!LoopbackInstance::is_primary_running(&endpoint));
    }

    #[test]
    fn loopback_rejects_missing_or_wrong_auth_token() {
        let dir = tempfile::tempdir().expect("temp dir");
        let endpoint = Endpoint::new(dir.path().join("ipc"));
        let primary = LoopbackInstance::acquire(endpoint.clone())
            .expect("acquire")
            .expect("primary");

        let bad_client = std::thread::spawn({
            let endpoint = endpoint.clone();
            move || {
                let mut hs = Handshake::new(ClientKind::Cli);
                hs.version = PROTOCOL_VERSION;
                hs.auth_token = Some("00".repeat(TOKEN_BYTES));
                LoopbackClient::connect_with_handshake(&endpoint, hs)
            }
        });

        let server_result = loop {
            if let Some(pending) = primary.try_accept_pending().expect("accept") {
                break pending.handshake();
            }
            std::thread::sleep(Duration::from_millis(2));
        };
        assert!(server_result.is_err(), "wrong token must be rejected");

        let client_result = bad_client.join().expect("join");
        assert!(
            matches!(client_result, Err(IpcError::Remote { ref code, .. }) if code == "unauthorized"),
            "expected unauthorized remote error, got {client_result:?}"
        );
    }

    #[test]
    fn loopback_rejects_non_loopback_discovery_host() {
        let dir = tempfile::tempdir().expect("temp dir");
        let endpoint = Endpoint::new(dir.path().join("ipc"));
        prepare_private_directory(endpoint.directory()).expect("dir");
        let record = DiscoveryRecord {
            version: DISCOVERY_VERSION,
            host: "192.168.1.10".to_owned(),
            port: 12345,
            pid: 1,
            token: Redacted::new("aa".repeat(TOKEN_BYTES)),
        };
        write_private_json_atomic(&endpoint.loopback_info_path(), &record).expect("write");
        let err = LoopbackClient::connect(&endpoint, ClientKind::Cli).err();
        assert!(matches!(err, Some(IpcError::Protocol(_))), "{err:?}");
    }

    #[test]
    fn loopback_stalled_frame_times_out() {
        let dir = tempfile::tempdir().expect("temp dir");
        let endpoint = Endpoint::new(dir.path().join("ipc"));
        let primary = LoopbackInstance::acquire(endpoint.clone())
            .expect("acquire")
            .expect("primary");
        let (stalled, release) = std::sync::mpsc::channel::<()>();
        let worker = std::thread::spawn({
            let endpoint = endpoint.clone();
            move || {
                let mut client = LoopbackClient::connect_cli(&endpoint, None).expect("connect");
                client
                    .framed
                    .get_mut()
                    .write_all(&[0, 0])
                    .expect("partial prefix");
                let _ = release.recv();
            }
        });
        let mut conn = accepted(&primary);
        let result = conn.receive();
        assert!(
            matches!(&result, Err(IpcError::Io(err)) if matches!(
                err.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            )),
            "{result:?}"
        );
        drop(stalled);
        worker.join().expect("join");
    }

    #[test]
    fn loopback_debug_output_redacts_tokens() {
        let dir = tempfile::tempdir().expect("temp dir");
        let endpoint = Endpoint::new(dir.path().join("ipc"));
        let primary = LoopbackInstance::acquire(endpoint)
            .expect("acquire")
            .expect("primary");
        let raw_token = primary.token.expose().clone();
        let dbg = format!("{primary:?}");
        assert!(dbg.contains("[redacted]"), "{dbg}");
        assert!(!dbg.contains(&raw_token), "{dbg}");
    }
}
