//! Local loopback TCP transport (`127.0.0.1:<ephemeral-port>`) with a
//! per-user discovery file and per-instance random handshake token.
//!
//! Used directly on Windows as the primary [`crate::SingleInstance`] /
//! [`crate::IpcClient`] transport, and compiled on all platforms so the full
//! protocol, single-instance lock, and token-authentication test suite runs
//! everywhere without `unsafe` code.

use std::collections::hash_map::RandomState;
use std::fs::{File, OpenOptions, TryLockError};
use std::hash::{BuildHasher, Hasher};
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::deadline::DeadlineReader;
use crate::protocol::{ClientKind, Handshake, LEGACY_VERSION, PROTOCOL_VERSION, Request, Response};
use crate::transport::{
    Endpoint, FRAME_TIMEOUT, IpcError, MAX_HANDSHAKE_BYTES, MAX_MESSAGE_BYTES, REQUEST_TIMEOUT,
};
use crate::{read_json, write_json};

const DISCOVERY_VERSION: u32 = 1;
const TOKEN_BYTES: usize = 32;

/// Discovery payload persisted to `<name>.ipc.json` inside the private user
/// IPC directory.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DiscoveryRecord {
    version: u32,
    host: String,
    port: u16,
    pid: u32,
    token: String,
}

/// A loopback single-instance listener strictly bound to `127.0.0.1:<ephemeral>`.
pub struct LoopbackInstance {
    endpoint: Endpoint,
    listener: TcpListener,
    token: String,
    /// Holds the exclusive kernel file lock for the lifetime of this instance.
    _lock: File,
}

impl LoopbackInstance {
    /// Acquires the exclusive lock and binds a `127.0.0.1:0` loopback socket
    /// with a fresh 256-bit random auth token, or returns `Ok(None)` if a live
    /// primary already holds the lock.
    ///
    /// # Errors
    ///
    /// Returns directory, lock, RNG, socket, or discovery-file I/O errors.
    pub fn acquire(endpoint: Endpoint) -> Result<Option<Self>, IpcError> {
        prepare_loopback_directory(endpoint.directory())?;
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
        let token = generate_auth_token()?;

        let record = DiscoveryRecord {
            version: DISCOVERY_VERSION,
            host: "127.0.0.1".to_owned(),
            port: local_addr.port(),
            pid,
            token: token.clone(),
        };
        write_discovery_file(&endpoint.loopback_info_path(), &record)?;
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
    ///
    /// # Errors
    ///
    /// Returns accept, timeout, framing, version, or auth failures.
    pub fn try_accept(&self) -> Result<Option<LoopbackConnection>, IpcError> {
        self.try_accept_pending()?
            .map(LoopbackPending::handshake)
            .transpose()
    }

    /// Polls one TCP socket without reading peer-controlled bytes.
    ///
    /// # Errors
    ///
    /// Returns socket accept errors.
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
    ///
    /// # Errors
    ///
    /// Returns socket configuration errors.
    pub fn set_nonblocking(&self, nonblocking: bool) -> Result<(), IpcError> {
        self.listener.set_nonblocking(nonblocking)?;
        Ok(())
    }

    /// Blocks until a peer connects on loopback.
    ///
    /// # Errors
    ///
    /// Returns socket accept errors.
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
            && constant_time_str_eq(&record.token, &self.token)
        {
            let _ = std::fs::remove_file(&info_path);
            let _ = std::fs::remove_file(self.endpoint.lock_path());
        }
    }
}

/// An accepted loopback socket that has not completed token handshake yet.
pub struct LoopbackPending {
    stream: TcpStream,
    expected_token: String,
}

impl LoopbackPending {
    /// Performs the bounded, token-authenticated handshake.
    ///
    /// # Errors
    ///
    /// Returns timeout, framing, version, non-loopback peer, or auth failures.
    pub fn handshake(self) -> Result<LoopbackConnection, IpcError> {
        self.stream.set_nonblocking(false)?;
        let _ = self.stream.set_nodelay(true);
        LoopbackConnection::accept(self.stream, &self.expected_token)
    }
}

/// An accepted, loopback-verified, token-authenticated local connection.
pub struct LoopbackConnection {
    stream: TcpStream,
    kind: ClientKind,
    workspace: Option<PathBuf>,
}

impl LoopbackConnection {
    fn accept(mut stream: TcpStream, expected_token: &str) -> Result<Self, IpcError> {
        let peer_ip = stream.peer_addr()?.ip();
        if !peer_ip.is_loopback() {
            return Err(IpcError::Protocol(
                "rejected non-loopback IPC peer".to_owned(),
            ));
        }
        stream.set_read_timeout(Some(FRAME_TIMEOUT))?;
        stream.set_write_timeout(Some(FRAME_TIMEOUT))?;
        let handshake = read_json::<Handshake>(
            &mut DeadlineReader::new(&stream, FRAME_TIMEOUT),
            MAX_HANDSHAKE_BYTES,
        )
        .map_err(|error| match error {
            IpcError::Protocol(_) => IpcError::Protocol("invalid handshake".to_owned()),
            other => other,
        })?
        .ok_or_else(|| IpcError::Protocol("missing handshake".to_owned()))?;

        let token_ok = handshake
            .auth_token
            .as_deref()
            .is_some_and(|presented| constant_time_str_eq(presented, expected_token));
        if !token_ok {
            let _ = write_json(
                &mut stream,
                &Response::Error {
                    code: "unauthorized".to_owned(),
                    message: "invalid or missing loopback IPC auth token".to_owned(),
                },
                MAX_HANDSHAKE_BYTES,
            );
            return Err(IpcError::Protocol(
                "invalid or missing loopback IPC auth token".to_owned(),
            ));
        }

        if !matches!(handshake.version, LEGACY_VERSION | PROTOCOL_VERSION) {
            let peer = handshake.version;
            write_json(
                &mut stream,
                &Response::Error {
                    code: "version_mismatch".to_owned(),
                    message: format!(
                        "host supports IPC protocols {LEGACY_VERSION} and {PROTOCOL_VERSION}"
                    ),
                },
                MAX_HANDSHAKE_BYTES,
            )?;
            return Err(IpcError::VersionMismatch {
                local: PROTOCOL_VERSION,
                peer,
            });
        }

        write_json(
            &mut stream,
            &Response::Ready {
                version: handshake.version,
            },
            MAX_HANDSHAKE_BYTES,
        )?;
        Ok(Self {
            stream,
            kind: handshake.kind,
            workspace: handshake.workspace,
        })
    }

    /// The role negotiated during the handshake.
    #[must_use]
    pub const fn kind(&self) -> ClientKind {
        self.kind
    }

    /// The canonical workspace requested by a CLI client.
    #[must_use]
    pub fn workspace(&self) -> Option<&Path> {
        self.workspace.as_deref()
    }

    /// Receives one request, or `None` after clean EOF.
    ///
    /// # Errors
    ///
    /// Returns timeout, framing, or protocol failures.
    pub fn receive(&mut self) -> Result<Option<Request>, IpcError> {
        self.stream.set_read_timeout(None)?;
        let mut first = [0_u8; 1];
        let count = loop {
            match self.stream.read(&mut first) {
                Ok(count) => break count,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error.into()),
            }
        };
        if count == 0 {
            return Ok(None);
        }
        read_json(
            &mut first
                .as_slice()
                .chain(DeadlineReader::new(&self.stream, FRAME_TIMEOUT)),
            MAX_MESSAGE_BYTES,
        )
    }

    /// Sends one response.
    ///
    /// # Errors
    ///
    /// Returns timeout, framing, or I/O failures.
    pub fn respond(&mut self, response: &Response) -> Result<(), IpcError> {
        write_json(&mut self.stream, response, MAX_MESSAGE_BYTES)
    }
}

/// A connected loopback TCP client.
#[derive(Debug)]
pub struct LoopbackClient {
    stream: TcpStream,
    frame_timeout: Duration,
}

impl LoopbackClient {
    /// Connects and performs the authenticated handshake.
    ///
    /// # Errors
    ///
    /// Returns discovery, connection, timeout, version, or auth failures.
    pub fn connect(endpoint: &Endpoint, kind: ClientKind) -> Result<Self, IpcError> {
        Self::connect_with_handshake(endpoint, Handshake::new(kind))
    }

    /// Connects a `pica` CLI client with long request timeout.
    ///
    /// # Errors
    ///
    /// Returns discovery, connection, timeout, version, or auth failures.
    pub fn connect_cli(endpoint: &Endpoint, workspace: Option<PathBuf>) -> Result<Self, IpcError> {
        let mut handshake = Handshake::new(ClientKind::Cli);
        handshake.version = PROTOCOL_VERSION;
        handshake.workspace = workspace;
        let mut client = Self::connect_with_handshake(endpoint, handshake)?;
        client.use_long_request_timeout()?;
        Ok(client)
    }

    /// Connects with an explicit handshake (attaching the discovery token automatically).
    ///
    /// # Errors
    ///
    /// Returns discovery, connection, timeout, version, or auth failures.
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
            handshake.auth_token = Some(record.token);
        }
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), record.port);
        let mut stream = TcpStream::connect_timeout(&addr, FRAME_TIMEOUT)?;
        let _ = stream.set_nodelay(true);
        stream.set_read_timeout(Some(FRAME_TIMEOUT))?;
        stream.set_write_timeout(Some(FRAME_TIMEOUT))?;
        let version_requested = handshake.version;
        write_json(&mut stream, &handshake, MAX_HANDSHAKE_BYTES)?;
        match read_json::<Response>(
            &mut DeadlineReader::new(&stream, FRAME_TIMEOUT),
            MAX_HANDSHAKE_BYTES,
        )? {
            Some(Response::Ready { version }) if version == version_requested => Ok(Self {
                stream,
                frame_timeout: FRAME_TIMEOUT,
            }),
            Some(Response::Ready { version }) => Err(IpcError::VersionMismatch {
                local: version_requested,
                peer: version,
            }),
            Some(Response::Error { code, message }) => Err(IpcError::Remote { code, message }),
            Some(_) => Err(IpcError::Protocol(
                "expected a handshake response".to_owned(),
            )),
            None => Err(IpcError::Protocol(
                "host closed during the handshake".to_owned(),
            )),
        }
    }

    /// Extends the per-request I/O bound for long-running operations.
    ///
    /// # Errors
    ///
    /// Returns socket configuration errors.
    pub fn use_long_request_timeout(&mut self) -> Result<(), IpcError> {
        self.frame_timeout = REQUEST_TIMEOUT;
        self.stream.set_read_timeout(Some(REQUEST_TIMEOUT))?;
        self.stream.set_write_timeout(Some(REQUEST_TIMEOUT))?;
        Ok(())
    }

    /// Sends one request and waits for its bounded response.
    ///
    /// # Errors
    ///
    /// Returns connection, timeout, protocol, or remote-host errors.
    pub fn request(&mut self, request: &Request) -> Result<Response, IpcError> {
        write_json(&mut self.stream, request, MAX_MESSAGE_BYTES)?;
        match read_json::<Response>(
            &mut DeadlineReader::new(&self.stream, self.frame_timeout),
            MAX_MESSAGE_BYTES,
        )? {
            Some(Response::Error { code, message }) => Err(IpcError::Remote { code, message }),
            Some(response) => Ok(response),
            None => Err(IpcError::Protocol(
                "host closed before responding".to_owned(),
            )),
        }
    }

    /// Sends one structured control-plane command and returns its JSON payload.
    ///
    /// # Errors
    ///
    /// Returns connection, timeout, protocol, or remote-host failures.
    pub fn command(
        endpoint: &Endpoint,
        workspace: Option<PathBuf>,
        command: impl Into<String>,
        args: serde_json::Value,
        client_name: Option<String>,
        mode: Option<String>,
    ) -> Result<serde_json::Value, IpcError> {
        let mut client = Self::connect_cli(endpoint, workspace.clone())?;
        match client.request(&Request::Command {
            workspace,
            command: command.into(),
            args,
            client: client_name,
            mode,
        })? {
            Response::CommandResult { data } => Ok(data),
            _ => Err(IpcError::Protocol(
                "expected a command_result response".to_owned(),
            )),
        }
    }
}

fn constant_time_str_eq(a: &str, b: &str) -> bool {
    let a = a.as_bytes();
    let b = b.as_bytes();
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0_u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    std::hint::black_box(diff) == 0
}

fn generate_auth_token() -> Result<String, IpcError> {
    let mut raw = [0_u8; TOKEN_BYTES];
    #[cfg(unix)]
    let filled_from_os = File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut raw))
        .is_ok();
    #[cfg(not(unix))]
    let filled_from_os = false;

    if !filled_from_os {
        // `RandomState::new()` draws fresh OS CSPRNG entropy (e.g. BCryptGenRandom
        // on Windows) for every instance; mix four independent states across 32 bytes.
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

fn prepare_loopback_directory(path: &Path) -> Result<(), IpcError> {
    if let Ok(metadata) = std::fs::symlink_metadata(path)
        && metadata.file_type().is_symlink()
    {
        return Err(IpcError::Protocol(format!(
            "IPC directory must not be a symlink: {}",
            path.display()
        )));
    }
    std::fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
        let metadata = std::fs::symlink_metadata(path)?;
        if !metadata.is_dir()
            || metadata.uid() != rustix::process::getuid().as_raw()
            || metadata.mode() & 0o077 != 0
        {
            return Err(IpcError::Protocol(format!(
                "IPC directory is not private to the current user: {}",
                path.display()
            )));
        }
    }
    Ok(())
}

fn open_private_file(path: &Path, create: bool) -> Result<File, IpcError> {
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

fn write_discovery_file(path: &Path, record: &DiscoveryRecord) -> Result<(), IpcError> {
    let payload = serde_json::to_vec(record).map_err(|err| IpcError::Protocol(err.to_string()))?;
    let tmp_name = format!(
        ".{}.tmp-{}",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("ipc"),
        std::process::id()
    );
    let tmp_path = path
        .parent()
        .map_or_else(|| PathBuf::from(&tmp_name), |parent| parent.join(&tmp_name));
    let mut file = open_private_file(&tmp_path, true)?;
    file.set_len(0)?;
    file.write_all(&payload)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&tmp_path, path)?;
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
        prepare_loopback_directory(endpoint.directory()).expect("dir");
        let record = DiscoveryRecord {
            version: DISCOVERY_VERSION,
            host: "192.168.1.10".to_owned(),
            port: 12345,
            pid: 1,
            token: "aa".repeat(TOKEN_BYTES),
        };
        write_discovery_file(&endpoint.loopback_info_path(), &record).expect("write");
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
                client.stream.write_all(&[0, 0]).expect("partial prefix");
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
}
