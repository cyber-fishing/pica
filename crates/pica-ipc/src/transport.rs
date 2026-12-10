//! Current-user local transport and single-instance ownership.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[cfg(unix)]
use crate::deadline::DeadlineReader;
#[cfg(windows)]
use crate::loopback::{LoopbackClient, LoopbackConnection, LoopbackInstance, LoopbackPending};
use crate::protocol::{ClientKind, Handshake, LEGACY_VERSION, PROTOCOL_VERSION, Request, Response};
#[cfg(unix)]
use crate::{read_json, write_json};

/// Largest handshake frame (4 KiB).
pub const MAX_HANDSHAKE_BYTES: usize = 4 << 10;
/// Largest request or response frame (32 MiB), matching the MCP line limit.
pub const MAX_MESSAGE_BYTES: usize = 32 << 20;
const IO_TIMEOUT: Duration = Duration::from_secs(5);
/// Bound on the handshake and on every frame once its first byte arrived.
/// Unit tests shorten it so stalled-frame tests stay fast.
pub(crate) const FRAME_TIMEOUT: Duration = if cfg!(test) {
    Duration::from_millis(300)
} else {
    IO_TIMEOUT
};
/// MCP operations such as Pandoc export can legitimately outlast the handshake
/// timeout. CLI clients opt into this bound only after the handshake completes.
pub(crate) const REQUEST_TIMEOUT: Duration = Duration::from_secs(180);

/// Local IPC failures. No error includes document contents.
#[derive(Debug, thiserror::Error)]
pub enum IpcError {
    /// An operating-system transport failure.
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// A malformed wire message.
    #[error("invalid IPC protocol message: {0}")]
    Protocol(String),
    /// A peer announced a frame over the configured limit.
    #[error("IPC frame exceeds the {limit}-byte limit")]
    FrameTooLarge {
        /// The rejected limit.
        limit: usize,
    },
    /// The peer speaks an incompatible protocol.
    #[error("IPC protocol version mismatch: local {local}, peer {peer}")]
    VersionMismatch {
        /// This process's version.
        local: u32,
        /// The peer's version.
        peer: u32,
    },
    /// The host rejected a request.
    #[error("IPC host error ({code}): {message}")]
    Remote {
        /// Stable category.
        code: String,
        /// Human-readable detail.
        message: String,
    },
    /// This target has no safe current-user transport implementation yet.
    #[error("local IPC is unsupported on this platform")]
    Unsupported,
}

/// Files belonging to one current-user desktop or daemon endpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint {
    directory: PathBuf,
    name: String,
}

impl Endpoint {
    /// Uses `directory` for the primary desktop endpoint (`desktop.*`),
    /// creating and permission-checking it on acquisition.
    #[must_use]
    pub fn new(directory: PathBuf) -> Self {
        Self::with_name(directory, "desktop")
    }

    /// Uses `directory` with a custom logical role prefix (such as `"desktop"`
    /// or `"daemon"`).
    #[must_use]
    pub fn with_name(directory: PathBuf, name: impl Into<String>) -> Self {
        let raw = name.into();
        let sanitized = if raw.is_empty()
            || !raw
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            "desktop".to_owned()
        } else {
            raw
        };
        Self {
            directory,
            name: sanitized,
        }
    }

    /// Derives the background daemon endpoint (`daemon.*`) inside the same
    /// private user directory.
    #[must_use]
    pub fn daemon(&self) -> Self {
        Self::with_name(self.directory.clone(), "daemon")
    }

    /// The per-user runtime endpoint. `PICA_IPC_DIR` is an explicit override,
    /// primarily for isolated application instances and tests.
    ///
    /// # Errors
    ///
    /// Returns an error when no usable runtime directory can be determined.
    #[cfg(unix)]
    pub fn user() -> Result<Self, IpcError> {
        if let Some(directory) = std::env::var_os("PICA_IPC_DIR")
            && !directory.is_empty()
        {
            return Ok(Self::new(PathBuf::from(directory)));
        }
        if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR")
            && !runtime.is_empty()
        {
            return Ok(Self::new(PathBuf::from(runtime).join("pica")));
        }
        let uid = rustix::process::getuid().as_raw();
        Ok(Self::new(std::env::temp_dir().join(format!("pica-{uid}"))))
    }

    /// The per-user runtime endpoint on Windows (`%LOCALAPPDATA%\pica\ipc`).
    /// `PICA_IPC_DIR` overrides the directory for isolated instances and tests.
    ///
    /// # Errors
    ///
    /// Returns an error when no usable runtime directory can be determined.
    #[cfg(windows)]
    pub fn user() -> Result<Self, IpcError> {
        if let Some(directory) = std::env::var_os("PICA_IPC_DIR")
            && !directory.is_empty()
        {
            return Ok(Self::new(PathBuf::from(directory)));
        }
        if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA")
            && !local_app_data.is_empty()
        {
            return Ok(Self::new(
                PathBuf::from(local_app_data).join("pica").join("ipc"),
            ));
        }
        Ok(Self::new(std::env::temp_dir().join("pica-ipc")))
    }

    /// The per-user runtime endpoint on unsupported targets.
    #[cfg(not(any(unix, windows)))]
    pub fn user() -> Result<Self, IpcError> {
        Err(IpcError::Unsupported)
    }

    /// The private directory.
    #[must_use]
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// Logical endpoint prefix (`"desktop"` or `"daemon"`).
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The Unix socket path (`<name>.sock`).
    #[must_use]
    pub fn socket_path(&self) -> PathBuf {
        self.directory.join(format!("{}.sock", self.name))
    }

    /// The primary-process ownership lock file (`<name>.lock`).
    #[must_use]
    pub fn lock_path(&self) -> PathBuf {
        self.directory.join(format!("{}.lock", self.name))
    }

    /// The local loopback discovery file (`<name>.ipc.json`) used on Windows
    /// and by [`crate::loopback`].
    #[must_use]
    pub fn loopback_info_path(&self) -> PathBuf {
        self.directory.join(format!("{}.ipc.json", self.name))
    }

    /// Best-effort wakeup of a blocking listener (`accept_blocking`) during
    /// clean shutdown.
    pub fn wake(&self) {
        #[cfg(unix)]
        {
            let _ = std::os::unix::net::UnixStream::connect(self.socket_path());
        }
        #[cfg(windows)]
        {
            LoopbackInstance::wake(self);
        }
    }

    /// Probes whether a live primary process currently holds the exclusive
    /// kernel lock on [`Self::lock_path`].
    #[must_use]
    #[cfg(unix)]
    pub fn is_primary_running(&self) -> bool {
        let Ok(file) = File::open(self.lock_path()) else {
            return false;
        };
        match rustix::fs::flock(&file, rustix::fs::FlockOperation::NonBlockingLockShared) {
            Ok(()) => {
                let _ = rustix::fs::flock(&file, rustix::fs::FlockOperation::Unlock);
                false
            }
            Err(rustix::io::Errno::WOULDBLOCK) => true,
            Err(_) => false,
        }
    }

    /// Probes whether a live primary process currently holds the exclusive
    /// lock on Windows.
    #[must_use]
    #[cfg(windows)]
    pub fn is_primary_running(&self) -> bool {
        LoopbackInstance::is_primary_running(self)
    }

    /// Non-Unix/non-Windows stub for [`Self::is_primary_running`].
    #[must_use]
    #[cfg(not(any(unix, windows)))]
    pub fn is_primary_running(&self) -> bool {
        false
    }
}

/// The acquired primary instance. Dropping it removes only its own endpoint.
#[cfg(unix)]
pub struct SingleInstance {
    endpoint: Endpoint,
    listener: std::os::unix::net::UnixListener,
    /// Holds the exclusive `flock` that makes this process the primary.
    lock: File,
}

/// The acquired primary instance on Windows (authenticated loopback TCP).
#[cfg(windows)]
pub struct SingleInstance {
    inner: LoopbackInstance,
}

/// Unsupported platforms cannot acquire a primary instance.
#[cfg(not(any(unix, windows)))]
pub struct SingleInstance;

#[cfg(unix)]
impl SingleInstance {
    /// Acquires the primary role, or returns `Ok(None)` if a live process owns
    /// it.
    ///
    /// Ownership is an exclusive `flock` on the lock file, held until this
    /// value is dropped. The kernel releases it when the owner exits however
    /// it exits, so a dead owner's lock needs no reclaiming and two starters
    /// cannot both win: whoever does not get the lock gets `Ok(None)`. After
    /// locking, the path must still name the locked file (a closing owner
    /// unlinks it), otherwise the attempt starts over. Only the owner removes
    /// a stale socket, so a live endpoint is never deleted by a starter.
    ///
    /// # Errors
    ///
    /// Returns directory-permission, lock, or socket failures.
    pub fn acquire(endpoint: Endpoint) -> Result<Option<Self>, IpcError> {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

        prepare_directory(&endpoint.directory)?;
        for _ in 0..16 {
            let mut lock = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .mode(0o600)
                .open(endpoint.lock_path())?;
            match rustix::fs::flock(&lock, rustix::fs::FlockOperation::NonBlockingLockExclusive) {
                Ok(()) => {}
                Err(rustix::io::Errno::WOULDBLOCK) => return Ok(None),
                Err(error) => return Err(std::io::Error::from(error).into()),
            }
            if !names_file(&endpoint.lock_path(), &lock)? {
                // The previous owner unlinked this file while closing; the
                // lock must be taken on the file the path names now.
                continue;
            }
            lock.set_permissions(std::fs::Permissions::from_mode(0o600))?;
            // The pid is informational only; the lock decides ownership.
            let pid = std::process::id();
            lock.set_len(0)?;
            write!(lock, "{pid}")?;
            lock.sync_all()?;
            let socket = endpoint.socket_path();
            remove_stale_socket(&socket)?;
            let listener = std::os::unix::net::UnixListener::bind(&socket)?;
            std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))?;
            listener.set_nonblocking(true)?;
            return Ok(Some(Self {
                endpoint,
                listener,
                lock,
            }));
        }
        Err(IpcError::Protocol(
            "single-instance lock kept changing while it was acquired".to_owned(),
        ))
    }

    /// Polls and performs the handshake synchronously. This convenience is for
    /// blocking hosts and tests; a UI host should use [`Self::try_accept_pending`]
    /// and run the handshake on a background executor.
    ///
    /// # Errors
    ///
    /// Returns socket, timeout, framing, or handshake failures.
    pub fn try_accept(&self) -> Result<Option<IpcConnection>, IpcError> {
        self.try_accept_pending()?
            .map(PendingConnection::handshake)
            .transpose()
    }

    /// Polls one socket without reading from it. No peer-controlled wait occurs
    /// on the caller's thread.
    ///
    /// # Errors
    ///
    /// Returns socket accept failures.
    pub fn try_accept_pending(&self) -> Result<Option<PendingConnection>, IpcError> {
        match self.listener.accept() {
            Ok((stream, _)) => Ok(Some(PendingConnection { stream })),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    /// Switches the underlying socket listener between non-blocking poll mode
    /// and kernel-blocking accept mode (for dedicated background acceptor threads).
    ///
    /// # Errors
    ///
    /// Returns socket configuration failures.
    pub fn set_nonblocking(&self, nonblocking: bool) -> Result<(), IpcError> {
        self.listener.set_nonblocking(nonblocking)?;
        Ok(())
    }

    /// Blocks until a peer connects to the socket (zero idle CPU on a dedicated
    /// background acceptor thread).
    ///
    /// # Errors
    ///
    /// Returns socket accept failures.
    pub fn accept_blocking(&self) -> Result<PendingConnection, IpcError> {
        let (stream, _) = self.listener.accept()?;
        Ok(PendingConnection { stream })
    }

    /// The endpoint owned by this primary instance.
    #[must_use]
    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }
}

#[cfg(windows)]
impl SingleInstance {
    /// Acquires the primary role over `127.0.0.1` loopback, or returns
    /// `Ok(None)` if a live process already holds the lock.
    ///
    /// # Errors
    ///
    /// Returns directory, lock, RNG, socket, or discovery-file failures.
    pub fn acquire(endpoint: Endpoint) -> Result<Option<Self>, IpcError> {
        Ok(LoopbackInstance::acquire(endpoint)?.map(|inner| Self { inner }))
    }

    /// Polls and performs the authenticated handshake synchronously.
    ///
    /// # Errors
    ///
    /// Returns socket, timeout, framing, version, or auth failures.
    pub fn try_accept(&self) -> Result<Option<IpcConnection>, IpcError> {
        Ok(self
            .inner
            .try_accept()?
            .map(|inner| IpcConnection { inner }))
    }

    /// Polls one loopback connection without reading peer-controlled bytes.
    ///
    /// # Errors
    ///
    /// Returns socket accept failures.
    pub fn try_accept_pending(&self) -> Result<Option<PendingConnection>, IpcError> {
        Ok(self
            .inner
            .try_accept_pending()?
            .map(|inner| PendingConnection { inner }))
    }

    /// Switches the loopback listener between non-blocking and blocking accept mode.
    ///
    /// # Errors
    ///
    /// Returns socket configuration failures.
    pub fn set_nonblocking(&self, nonblocking: bool) -> Result<(), IpcError> {
        self.inner.set_nonblocking(nonblocking)
    }

    /// Blocks until a peer connects to the loopback socket.
    ///
    /// # Errors
    ///
    /// Returns socket accept failures.
    pub fn accept_blocking(&self) -> Result<PendingConnection, IpcError> {
        Ok(PendingConnection {
            inner: self.inner.accept_blocking()?,
        })
    }

    /// The endpoint owned by this primary instance.
    #[must_use]
    pub fn endpoint(&self) -> &Endpoint {
        self.inner.endpoint()
    }
}

#[cfg(not(any(unix, windows)))]
impl SingleInstance {
    /// Reports that no current-user transport is available on this target.
    pub fn acquire(_endpoint: Endpoint) -> Result<Option<Self>, IpcError> {
        Err(IpcError::Unsupported)
    }

    /// Unsupported platform stub.
    pub fn set_nonblocking(&self, _nonblocking: bool) -> Result<(), IpcError> {
        Err(IpcError::Unsupported)
    }

    /// Unsupported platform stub.
    pub fn accept_blocking(&self) -> Result<PendingConnection, IpcError> {
        Err(IpcError::Unsupported)
    }
}

#[cfg(unix)]
impl Drop for SingleInstance {
    fn drop(&mut self) {
        // While the lock is held no successor can have bound the socket, so
        // the endpoint is still this instance's own; unless someone removed
        // the lock file from under it, in which case the paths may belong to
        // a successor and are left alone. The lock file is unlinked before
        // the lock is released, and a waiting starter re-checks the path.
        if names_file(&self.endpoint.lock_path(), &self.lock).unwrap_or(false) {
            let _ = remove_stale_socket(&self.endpoint.socket_path());
            let _ = std::fs::remove_file(self.endpoint.lock_path());
        }
    }
}

/// A socket accepted without reading peer-controlled bytes yet.
#[cfg(unix)]
pub struct PendingConnection {
    stream: std::os::unix::net::UnixStream,
}

/// A loopback socket accepted without reading peer-controlled bytes yet.
#[cfg(windows)]
pub struct PendingConnection {
    inner: LoopbackPending,
}

#[cfg(windows)]
impl PendingConnection {
    /// Performs the bounded, token-authenticated handshake.
    ///
    /// # Errors
    ///
    /// Returns timeout, framing, version, or auth failures.
    pub fn handshake(self) -> Result<IpcConnection, IpcError> {
        Ok(IpcConnection {
            inner: self.inner.handshake()?,
        })
    }
}

/// An unsupported pending connection.
#[cfg(not(any(unix, windows)))]
pub struct PendingConnection;

#[cfg(unix)]
impl PendingConnection {
    /// Performs the bounded handshake and first-protocol setup.
    ///
    /// # Errors
    ///
    /// Returns timeout, framing, version, or protocol failures.
    pub fn handshake(self) -> Result<IpcConnection, IpcError> {
        // Accepted sockets may inherit the listener's nonblocking mode on some
        // Unix targets. The bounded handshake needs ordinary blocking reads with
        // the explicit timeouts installed by `accept`.
        self.stream.set_nonblocking(false)?;
        IpcConnection::accept(self.stream)
    }
}

/// An accepted, authenticated-by-filesystem-permissions local connection.
#[cfg(unix)]
pub struct IpcConnection {
    stream: std::os::unix::net::UnixStream,
    kind: ClientKind,
    workspace: Option<PathBuf>,
}

/// An accepted, token-authenticated local loopback connection on Windows.
#[cfg(windows)]
pub struct IpcConnection {
    inner: LoopbackConnection,
}

#[cfg(windows)]
impl IpcConnection {
    /// The role negotiated during the handshake.
    #[must_use]
    pub const fn kind(&self) -> ClientKind {
        self.inner.kind()
    }

    /// The canonical workspace requested by a CLI client.
    #[must_use]
    pub fn workspace(&self) -> Option<&Path> {
        self.inner.workspace()
    }

    /// Receives one request, or `None` after clean EOF.
    ///
    /// # Errors
    ///
    /// Returns timeout, framing, or protocol failures.
    pub fn receive(&mut self) -> Result<Option<Request>, IpcError> {
        self.inner.receive()
    }

    /// Sends one response.
    ///
    /// # Errors
    ///
    /// Returns timeout, framing, or protocol failures.
    pub fn respond(&mut self, response: &Response) -> Result<(), IpcError> {
        self.inner.respond(response)
    }
}

/// An unsupported accepted connection.
#[cfg(not(any(unix, windows)))]
pub struct IpcConnection;

#[cfg(unix)]
impl IpcConnection {
    fn accept(mut stream: std::os::unix::net::UnixStream) -> Result<Self, IpcError> {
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
        if !matches!(handshake.version, LEGACY_VERSION | PROTOCOL_VERSION) {
            let peer = handshake.version;
            write_json(
                &mut stream,
                &Response::Error {
                    code: "version_mismatch".to_owned(),
                    message: format!(
                        "desktop supports IPC protocols {LEGACY_VERSION} and {PROTOCOL_VERSION}"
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

    /// The canonical workspace requested by an MCP client.
    #[must_use]
    pub fn workspace(&self) -> Option<&Path> {
        self.workspace.as_deref()
    }

    /// Receives one request, or `None` after clean EOF.
    ///
    /// Waiting for the next request has no time limit: a client such as an
    /// MCP agent may stay idle between requests for as long as it likes.
    /// Once the first byte of a frame arrived, the rest of the frame must
    /// follow within the frame timeout, so a stalled client cannot pin the
    /// connection mid-frame.
    ///
    /// # Errors
    ///
    /// Returns timeout (a frame that stopped half-way), framing, and protocol
    /// failures.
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
    /// Returns timeout, framing, and protocol failures.
    pub fn respond(&mut self, response: &Response) -> Result<(), IpcError> {
        write_json(&mut self.stream, response, MAX_MESSAGE_BYTES)
    }
}

/// A connected secondary desktop or CLI control-plane client.
#[cfg(unix)]
pub struct IpcClient {
    stream: std::os::unix::net::UnixStream,
    /// The total time one response frame may take to arrive.
    frame_timeout: Duration,
}

/// A connected secondary desktop or CLI control-plane client on Windows.
#[cfg(windows)]
pub struct IpcClient {
    inner: LoopbackClient,
}

#[cfg(windows)]
impl IpcClient {
    /// Connects and performs the authenticated version handshake.
    ///
    /// # Errors
    ///
    /// Returns discovery, connection, timeout, auth, or version failures.
    pub fn connect(endpoint: &Endpoint, kind: ClientKind) -> Result<Self, IpcError> {
        Ok(Self {
            inner: LoopbackClient::connect(endpoint, kind)?,
        })
    }

    /// Extends the per-request I/O bound for long-running operations.
    ///
    /// # Errors
    ///
    /// Returns socket configuration failures.
    pub fn use_long_request_timeout(&mut self) -> Result<(), IpcError> {
        self.inner.use_long_request_timeout()
    }

    /// Sends one request and waits for its bounded response.
    ///
    /// # Errors
    ///
    /// Returns connection, timeout, protocol, or remote-host failures.
    pub fn request(&mut self, request: &Request) -> Result<Response, IpcError> {
        self.inner.request(request)
    }

    /// Forwards one path to the primary desktop.
    ///
    /// # Errors
    ///
    /// Returns an error unless the primary explicitly accepted the path.
    pub fn open(path: impl Into<PathBuf>, endpoint: &Endpoint) -> Result<(), IpcError> {
        let mut client = Self::connect(endpoint, ClientKind::Desktop)?;
        match client.request(&Request::Open { path: path.into() })? {
            Response::Opened => Ok(()),
            _ => Err(IpcError::Protocol("expected an open response".to_owned())),
        }
    }

    /// Activates an existing primary without opening another workspace.
    ///
    /// # Errors
    ///
    /// Returns connection, timeout, protocol, or remote-host failures.
    pub fn activate(endpoint: &Endpoint) -> Result<(), IpcError> {
        let mut client = Self::connect(endpoint, ClientKind::Desktop)?;
        match client.request(&Request::Activate)? {
            Response::Opened => Ok(()),
            _ => Err(IpcError::Protocol(
                "expected an activation response".to_owned(),
            )),
        }
    }

    /// Connects a `pica` CLI control-plane client over loopback TCP.
    ///
    /// # Errors
    ///
    /// Returns discovery, connection, timeout, auth, or version failures.
    pub fn connect_cli(endpoint: &Endpoint, workspace: Option<PathBuf>) -> Result<Self, IpcError> {
        Ok(Self {
            inner: LoopbackClient::connect_cli(endpoint, workspace)?,
        })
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
        LoopbackClient::command(endpoint, workspace, command, args, client_name, mode)
    }
}

/// An unsupported client.
#[cfg(not(any(unix, windows)))]
pub struct IpcClient;

#[cfg(unix)]
impl IpcClient {
    /// Connects and performs the version handshake.
    ///
    /// # Errors
    ///
    /// Returns connection, permission, timeout, or version failures.
    pub fn connect(endpoint: &Endpoint, kind: ClientKind) -> Result<Self, IpcError> {
        Self::connect_inner(endpoint, Handshake::new(kind))
    }

    fn connect_inner(endpoint: &Endpoint, handshake: Handshake) -> Result<Self, IpcError> {
        let mut stream = std::os::unix::net::UnixStream::connect(endpoint.socket_path())?;
        stream.set_read_timeout(Some(FRAME_TIMEOUT))?;
        stream.set_write_timeout(Some(FRAME_TIMEOUT))?;
        let version_requested = handshake.version;
        write_json(&mut stream, &handshake, MAX_HANDSHAKE_BYTES)?;
        drop(handshake);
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

    /// Extends the per-request I/O bound for long-running MCP operations.
    /// The handshake always retains its short timeout.
    ///
    /// # Errors
    ///
    /// Returns an operating-system socket configuration failure.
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
    /// Returns connection, timeout, protocol, or remote-host failures.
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

    /// Forwards one path to the primary desktop.
    ///
    /// # Errors
    ///
    /// Returns an error unless the primary explicitly accepted the path.
    pub fn open(path: impl Into<PathBuf>, endpoint: &Endpoint) -> Result<(), IpcError> {
        let mut client = Self::connect(endpoint, ClientKind::Desktop)?;
        match client.request(&Request::Open { path: path.into() })? {
            Response::Opened => Ok(()),
            _ => Err(IpcError::Protocol("expected an open response".to_owned())),
        }
    }

    /// Activates an existing primary without opening another workspace.
    ///
    /// # Errors
    ///
    /// Returns connection, timeout, protocol, or remote-host failures.
    pub fn activate(endpoint: &Endpoint) -> Result<(), IpcError> {
        let mut client = Self::connect(endpoint, ClientKind::Desktop)?;
        match client.request(&Request::Activate)? {
            Response::Opened => Ok(()),
            _ => Err(IpcError::Protocol(
                "expected an activation response".to_owned(),
            )),
        }
    }

    /// Connects a `pica` CLI control-plane client over the current-user private socket.
    ///
    /// # Errors
    ///
    /// Returns connection, permission, timeout, or version failures.
    pub fn connect_cli(endpoint: &Endpoint, workspace: Option<PathBuf>) -> Result<Self, IpcError> {
        let mut handshake = Handshake::new(ClientKind::Cli);
        handshake.version = PROTOCOL_VERSION;
        handshake.workspace = workspace;
        let mut client = Self::connect_inner(endpoint, handshake)?;
        client.use_long_request_timeout()?;
        Ok(client)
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

#[cfg(unix)]
fn prepare_directory(path: &Path) -> Result<(), IpcError> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    if let Ok(metadata) = std::fs::symlink_metadata(path)
        && metadata.file_type().is_symlink()
    {
        return Err(IpcError::Protocol(format!(
            "IPC directory must not be a symlink: {}",
            path.display()
        )));
    }
    std::fs::create_dir_all(path)?;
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
    Ok(())
}

/// Whether `path` currently names the very file `file` has open.
#[cfg(unix)]
fn names_file(path: &Path, file: &File) -> Result<bool, IpcError> {
    use std::os::unix::fs::MetadataExt;

    let open = file.metadata()?;
    match std::fs::symlink_metadata(path) {
        Ok(named) => Ok(named.dev() == open.dev() && named.ino() == open.ino()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

#[cfg(unix)]
fn remove_stale_socket(path: &Path) -> Result<(), IpcError> {
    use std::os::unix::fs::FileTypeExt;

    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_socket() => std::fs::remove_file(path)?,
        Ok(_) => {
            return Err(IpcError::Protocol(format!(
                "refusing to replace a non-socket IPC path: {}",
                path.display()
            )));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn one_primary_owns_the_endpoint_and_secondary_open_is_forwarded() {
        let dir = tempfile::tempdir().expect("temp dir");
        let endpoint = Endpoint::new(dir.path().join("ipc"));
        let primary = SingleInstance::acquire(endpoint.clone())
            .expect("acquire")
            .expect("primary");
        assert!(
            SingleInstance::acquire(endpoint.clone())
                .expect("second acquire")
                .is_none()
        );

        let worker = std::thread::spawn({
            let endpoint = endpoint.clone();
            move || IpcClient::open("笔记🙂.md", &endpoint)
        });
        let mut forwarded = None;
        for _ in 0..100 {
            if let Some(mut connection) = primary.try_accept().expect("accept") {
                assert_eq!(connection.kind(), ClientKind::Desktop);
                forwarded = connection.receive().expect("request");
                connection.respond(&Response::Opened).expect("response");
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        worker.join().expect("client").expect("forwarded");
        assert_eq!(
            forwarded,
            Some(Request::Open {
                path: PathBuf::from("笔记🙂.md")
            })
        );
        let mode = std::os::unix::fs::PermissionsExt::mode(
            &std::fs::metadata(endpoint.socket_path())
                .expect("socket metadata")
                .permissions(),
        );
        assert_eq!(mode & 0o777, 0o600);
        drop(primary);
        assert!(!endpoint.socket_path().exists());
        assert!(!endpoint.lock_path().exists());
    }

    #[test]
    fn a_dead_owner_and_stale_socket_are_reclaimed_without_removing_other_files() {
        let dir = tempfile::tempdir().expect("temp dir");
        let endpoint = Endpoint::new(dir.path().join("ipc"));
        prepare_directory(endpoint.directory()).expect("directory");
        std::fs::write(endpoint.lock_path(), "99999999").expect("stale lock");
        let stale = std::os::unix::net::UnixListener::bind(endpoint.socket_path()).expect("socket");
        drop(stale);
        let primary = SingleInstance::acquire(endpoint.clone())
            .expect("reclaim")
            .expect("new primary");
        drop(primary);

        std::fs::write(endpoint.socket_path(), "not a socket").expect("regular file");
        assert!(SingleInstance::acquire(endpoint.clone()).is_err());
        assert!(endpoint.socket_path().exists());
    }

    /// Concurrent starters over a dead owner's leftover lock: exactly one
    /// becomes primary and every other one is told so, never an error (#48).
    #[test]
    fn concurrent_starters_over_a_stale_lock_elect_exactly_one_primary() {
        for _ in 0..200 {
            let dir = tempfile::tempdir().expect("temp dir");
            let endpoint = Endpoint::new(dir.path().join("ipc"));
            prepare_directory(endpoint.directory()).expect("directory");
            std::fs::write(endpoint.lock_path(), "99999999").expect("stale lock");
            let start = std::sync::Arc::new(std::sync::Barrier::new(4));
            let starters: Vec<_> = (0..4)
                .map(|_| {
                    let (endpoint, start) = (endpoint.clone(), std::sync::Arc::clone(&start));
                    std::thread::spawn(move || {
                        start.wait();
                        SingleInstance::acquire(endpoint)
                    })
                })
                .collect();
            let results: Vec<_> = starters
                .into_iter()
                .map(|starter| starter.join().expect("starter"))
                .collect();
            let primaries = results
                .iter()
                .filter(|result| matches!(result, Ok(Some(_))))
                .count();
            let secondaries = results
                .iter()
                .filter(|result| matches!(result, Ok(None)))
                .count();
            assert_eq!((primaries, secondaries), (1, 3));
        }
    }

    /// A starter that opened the lock file just before the owner closed must
    /// not keep a lock on the unlinked file: it retries on the path's file.
    #[test]
    fn a_closing_owner_hands_over_to_the_next_starter() {
        let dir = tempfile::tempdir().expect("temp dir");
        let endpoint = Endpoint::new(dir.path().join("ipc"));
        let first = SingleInstance::acquire(endpoint.clone())
            .expect("acquire")
            .expect("primary");
        // Opened before the owner unlinks the file, like a racing starter.
        let early = File::open(endpoint.lock_path()).expect("early open");
        drop(first);
        assert!(!endpoint.lock_path().exists());
        rustix::fs::flock(&early, rustix::fs::FlockOperation::NonBlockingLockExclusive)
            .expect("the old file is free");
        let second = SingleInstance::acquire(endpoint.clone())
            .expect("acquire")
            .expect("the path's file is free too");
        assert!(endpoint.socket_path().exists());
        assert!(
            SingleInstance::acquire(endpoint.clone())
                .expect("third")
                .is_none()
        );
        drop(early);
        drop(second);
    }

    /// An instance whose lock file was replaced under it leaves the paths of
    /// the instance that now owns them alone when it is dropped.
    #[test]
    fn dropping_an_ousted_instance_keeps_the_successors_endpoint() {
        let dir = tempfile::tempdir().expect("temp dir");
        let endpoint = Endpoint::new(dir.path().join("ipc"));
        let ousted = SingleInstance::acquire(endpoint.clone())
            .expect("acquire")
            .expect("primary");
        std::fs::remove_file(endpoint.lock_path()).expect("lock removed by someone");
        std::fs::remove_file(endpoint.socket_path()).expect("socket removed by someone");
        let successor = SingleInstance::acquire(endpoint.clone())
            .expect("acquire")
            .expect("successor");
        drop(ousted);
        assert!(endpoint.lock_path().exists(), "the successor's lock stays");
        assert!(
            endpoint.socket_path().exists(),
            "the successor's socket stays"
        );
        drop(successor);
        assert!(!endpoint.lock_path().exists());
        assert!(!endpoint.socket_path().exists());
    }

    #[test]
    fn cli_commands_round_trip_with_workspace_and_json_payload() {
        let dir = tempfile::tempdir().expect("temp dir");
        let endpoint = Endpoint::new(dir.path().join("ipc"));
        let primary = SingleInstance::acquire(endpoint.clone())
            .expect("acquire")
            .expect("primary");
        let workspace = dir.path().canonicalize().expect("canonical");
        let worker = std::thread::spawn({
            let endpoint = endpoint.clone();
            let workspace = workspace.clone();
            move || {
                IpcClient::command(
                    &endpoint,
                    Some(workspace),
                    "ui_status",
                    serde_json::json!({ "verbose": true }),
                    Some("test-cli".to_owned()),
                    Some("auto-apply".to_owned()),
                )
            }
        });
        let mut connection = accepted(&primary);
        assert_eq!(connection.kind(), ClientKind::Cli);
        assert_eq!(connection.workspace(), Some(workspace.as_path()));
        let Some(Request::Command {
            command,
            args,
            client,
            mode,
            ..
        }) = connection.receive().expect("request")
        else {
            panic!("wrong request");
        };
        assert_eq!(command, "ui_status");
        assert_eq!(args["verbose"], serde_json::Value::Bool(true));
        assert_eq!(client.as_deref(), Some("test-cli"));
        assert_eq!(mode.as_deref(), Some("auto-apply"));
        connection
            .respond(&Response::CommandResult {
                data: serde_json::json!({ "live": true }),
            })
            .expect("response");
        assert_eq!(
            worker.join().expect("client").expect("command")["live"],
            serde_json::Value::Bool(true)
        );
    }

    #[allow(clippy::expect_used, reason = "a test helper; a failure is the point")]
    fn accepted(primary: &SingleInstance) -> IpcConnection {
        loop {
            if let Some(connection) = primary.try_accept().expect("accept") {
                return connection;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// A CLI control-plane connection may stay open across idle gaps longer
    /// than the per-frame timeout (#49).
    #[test]
    fn an_idle_connection_stays_open_between_requests() {
        let dir = tempfile::tempdir().expect("temp dir");
        let endpoint = Endpoint::new(dir.path().join("ipc"));
        let primary = SingleInstance::acquire(endpoint.clone())
            .expect("acquire")
            .expect("primary");
        let workspace = dir.path().canonicalize().expect("canonical");
        let worker = std::thread::spawn({
            let endpoint = endpoint.clone();
            move || {
                let mut client = IpcClient::connect_cli(&endpoint, Some(workspace))?;
                let first = client.request(&Request::Command {
                    workspace: None,
                    command: "doc_read".to_owned(),
                    args: serde_json::json!({ "path": "初始化🙂.md" }),
                    client: None,
                    mode: None,
                })?;
                std::thread::sleep(FRAME_TIMEOUT * 5);
                let second = client.request(&Request::Command {
                    workspace: None,
                    command: "ui_status".to_owned(),
                    args: serde_json::json!({}),
                    client: None,
                    mode: None,
                })?;
                Ok::<_, IpcError>((first, second))
            }
        });
        let mut connection = accepted(&primary);
        let mut served = Vec::new();
        while let Ok(Some(Request::Command { command, .. })) = connection.receive() {
            served.push(command.clone());
            connection
                .respond(&Response::CommandResult {
                    data: serde_json::json!({ "ok": command }),
                })
                .expect("response");
        }
        let (first, second) = worker
            .join()
            .expect("client")
            .expect("both requests answered");
        assert_eq!(served, ["doc_read", "ui_status"]);
        assert_eq!(
            first,
            Response::CommandResult {
                data: serde_json::json!({ "ok": "doc_read" })
            }
        );
        assert_eq!(
            second,
            Response::CommandResult {
                data: serde_json::json!({ "ok": "ui_status" })
            }
        );
    }

    /// A frame that stops half-way still times out, and is an error rather
    /// than a clean end of the connection.
    #[test]
    fn a_stalled_frame_times_out_as_an_error() {
        let dir = tempfile::tempdir().expect("temp dir");
        let endpoint = Endpoint::new(dir.path().join("ipc"));
        let primary = SingleInstance::acquire(endpoint.clone())
            .expect("acquire")
            .expect("primary");
        let (stalled, release) = std::sync::mpsc::channel::<()>();
        let worker = std::thread::spawn({
            let endpoint = endpoint.clone();
            move || {
                let client = IpcClient::connect_cli(&endpoint, None).expect("connect");
                let mut stream = &client.stream;
                stream.write_all(&[0, 0]).expect("half a length prefix");
                let _ = release.recv();
            }
        });
        let mut connection = accepted(&primary);
        let started = std::time::Instant::now();
        let result = connection.receive();
        assert!(
            matches!(&result, Err(IpcError::Io(error)) if matches!(
                error.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            )),
            "{result:?}"
        );
        assert!(started.elapsed() < FRAME_TIMEOUT * 10);
        drop(stalled);
        worker.join().expect("client");
    }

    #[test]
    fn a_client_that_hangs_up_while_idle_is_a_clean_end() {
        let dir = tempfile::tempdir().expect("temp dir");
        let endpoint = Endpoint::new(dir.path().join("ipc"));
        let primary = SingleInstance::acquire(endpoint.clone())
            .expect("acquire")
            .expect("primary");
        let worker = std::thread::spawn({
            let endpoint = endpoint.clone();
            move || {
                let client = IpcClient::connect_cli(&endpoint, None).expect("connect");
                std::thread::sleep(FRAME_TIMEOUT * 2);
                drop(client);
            }
        });
        let mut connection = accepted(&primary);
        assert!(matches!(connection.receive(), Ok(None)));
        worker.join().expect("client");
    }
}
