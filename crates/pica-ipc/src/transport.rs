//! Current-user local transport and single-instance ownership.

#[cfg(unix)]
use std::fs::{File, OpenOptions};
#[cfg(unix)]
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[cfg(any(unix, windows))]
use crate::framing::{FramedConnection, FramedStream};
#[cfg(windows)]
use crate::loopback::{LoopbackClient, LoopbackInstance, LoopbackPending};
#[cfg(any(unix, windows))]
use crate::protocol::{ClientKind, Handshake, PROTOCOL_VERSION, Request, Response};

/// Largest handshake frame (4 KiB).
pub const MAX_HANDSHAKE_BYTES: usize = 4 << 10;
/// Largest request or response frame (32 MiB), matching the MCP line limit.
pub const MAX_MESSAGE_BYTES: usize = 32 << 20;
const IO_TIMEOUT: Duration = Duration::from_secs(5);
/// Bound on the handshake and on every frame once its first byte arrived.
pub(crate) const FRAME_TIMEOUT: Duration = if cfg!(test) {
    Duration::from_millis(300)
} else {
    IO_TIMEOUT
};
/// Extended timeout opted into after handshake for long-running CLI commands.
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
        /// Optional actionable next-step hint returned by the host.
        hint: Option<String>,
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
    /// Uses `directory` for the primary desktop endpoint (`desktop.*`).
    #[must_use]
    pub fn new(directory: PathBuf) -> Self {
        Self::with_name(directory, "desktop")
    }

    /// Uses `directory` with a custom logical role prefix (`"desktop"`, `"daemon"`).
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

    /// Derives the background daemon endpoint (`daemon.*`) in the same private dir.
    #[must_use]
    pub fn daemon(&self) -> Self {
        Self::with_name(self.directory.clone(), "daemon")
    }

    /// The per-user runtime endpoint (`PICA_IPC_DIR` overrides the platform path).
    pub fn user() -> Result<Self, IpcError> {
        #[cfg(not(any(unix, windows)))]
        {
            Err(IpcError::Unsupported)
        }
        #[cfg(any(unix, windows))]
        {
            if let Some(directory) = std::env::var_os("PICA_IPC_DIR")
                && !directory.is_empty()
            {
                return Ok(Self::new(PathBuf::from(directory)));
            }
            #[cfg(unix)]
            {
                if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR")
                    && !runtime.is_empty()
                {
                    return Ok(Self::new(PathBuf::from(runtime).join("pica")));
                }
                let uid = rustix::process::getuid().as_raw();
                Ok(Self::new(std::env::temp_dir().join(format!("pica-{uid}"))))
            }
            #[cfg(windows)]
            {
                if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA")
                    && !local_app_data.is_empty()
                {
                    return Ok(Self::new(
                        PathBuf::from(local_app_data).join("pica").join("ipc"),
                    ));
                }
                Ok(Self::new(std::env::temp_dir().join("pica-ipc")))
            }
        }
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

    /// The local loopback discovery file (`<name>.ipc.json`).
    #[must_use]
    pub fn loopback_info_path(&self) -> PathBuf {
        self.directory.join(format!("{}.ipc.json", self.name))
    }

    /// The local loopback HTTP/SSE discovery file (`<name>.http.json`).
    #[must_use]
    pub fn http_info_path(&self) -> PathBuf {
        self.directory.join(format!("{}.http.json", self.name))
    }

    /// Best-effort wakeup of a blocking listener (`accept_blocking`) during shutdown.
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

    /// Probes whether a live primary process holds the exclusive kernel lock.
    #[must_use]
    pub fn is_primary_running(&self) -> bool {
        #[cfg(unix)]
        {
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
        #[cfg(windows)]
        {
            LoopbackInstance::is_primary_running(self)
        }
        #[cfg(not(any(unix, windows)))]
        {
            false
        }
    }
}

#[cfg(unix)]
type PlatformStream = std::os::unix::net::UnixStream;
#[cfg(windows)]
type PlatformStream = std::net::TcpStream;

/// The acquired primary instance. Dropping it removes only its own endpoint.
#[cfg(unix)]
pub struct SingleInstance {
    endpoint: Endpoint,
    listener: std::os::unix::net::UnixListener,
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

#[cfg(any(unix, windows))]
impl SingleInstance {
    /// Acquires the primary role, or returns `Ok(None)` if a live process owns it.
    pub fn acquire(endpoint: Endpoint) -> Result<Option<Self>, IpcError> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

            prepare_private_directory(&endpoint.directory)?;
            for _ in 0..16 {
                let mut lock = OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create(true)
                    .truncate(false)
                    .mode(0o600)
                    .open(endpoint.lock_path())?;
                match rustix::fs::flock(&lock, rustix::fs::FlockOperation::NonBlockingLockExclusive)
                {
                    Ok(()) => {}
                    Err(rustix::io::Errno::WOULDBLOCK) => return Ok(None),
                    Err(error) => return Err(std::io::Error::from(error).into()),
                }
                if !names_file(&endpoint.lock_path(), &lock)? {
                    continue;
                }
                lock.set_permissions(std::fs::Permissions::from_mode(0o600))?;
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
        #[cfg(windows)]
        {
            Ok(LoopbackInstance::acquire(endpoint)?.map(|inner| Self { inner }))
        }
    }

    /// Polls and performs the handshake synchronously.
    pub fn try_accept(&self) -> Result<Option<IpcConnection>, IpcError> {
        self.try_accept_pending()?
            .map(PendingConnection::handshake)
            .transpose()
    }

    /// Polls one socket without reading peer-controlled bytes.
    pub fn try_accept_pending(&self) -> Result<Option<PendingConnection>, IpcError> {
        #[cfg(unix)]
        match self.listener.accept() {
            Ok((stream, _)) => Ok(Some(PendingConnection { stream })),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => Ok(None),
            Err(error) => Err(error.into()),
        }
        #[cfg(windows)]
        Ok(self
            .inner
            .try_accept_pending()?
            .map(|inner| PendingConnection { inner }))
    }

    /// Switches the listener between non-blocking poll and blocking accept mode.
    pub fn set_nonblocking(&self, nonblocking: bool) -> Result<(), IpcError> {
        #[cfg(unix)]
        {
            self.listener.set_nonblocking(nonblocking)?;
            Ok(())
        }
        #[cfg(windows)]
        {
            self.inner.set_nonblocking(nonblocking)
        }
    }

    /// Blocks until a peer connects to the listener.
    pub fn accept_blocking(&self) -> Result<PendingConnection, IpcError> {
        #[cfg(unix)]
        {
            let (stream, _) = self.listener.accept()?;
            Ok(PendingConnection { stream })
        }
        #[cfg(windows)]
        {
            Ok(PendingConnection {
                inner: self.inner.accept_blocking()?,
            })
        }
    }

    /// The endpoint owned by this primary instance.
    #[must_use]
    pub fn endpoint(&self) -> &Endpoint {
        #[cfg(unix)]
        {
            &self.endpoint
        }
        #[cfg(windows)]
        {
            self.inner.endpoint()
        }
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

/// An unsupported pending connection.
#[cfg(not(any(unix, windows)))]
pub struct PendingConnection;

#[cfg(any(unix, windows))]
impl PendingConnection {
    /// Performs the bounded handshake and first-protocol setup.
    pub fn handshake(self) -> Result<IpcConnection, IpcError> {
        #[cfg(unix)]
        {
            self.stream.set_nonblocking(false)?;
            FramedConnection::accept(self.stream, None)
        }
        #[cfg(windows)]
        {
            self.inner.handshake()
        }
    }
}

/// An accepted local connection authenticated by filesystem ACLs (Unix) or
/// loopback discovery token (Windows).
#[cfg(any(unix, windows))]
pub type IpcConnection = FramedConnection<PlatformStream>;

/// An unsupported accepted connection.
#[cfg(not(any(unix, windows)))]
pub struct IpcConnection;

/// A connected secondary desktop or CLI control-plane client.
#[cfg(any(unix, windows))]
#[derive(Debug)]
pub struct IpcClient {
    framed: FramedStream<PlatformStream>,
}

/// An unsupported client.
#[cfg(not(any(unix, windows)))]
pub struct IpcClient;

#[cfg(any(unix, windows))]
impl IpcClient {
    /// Connects and performs the version handshake.
    pub fn connect(endpoint: &Endpoint, kind: ClientKind) -> Result<Self, IpcError> {
        Self::connect_inner(endpoint, Handshake::new(kind))
    }

    fn connect_inner(endpoint: &Endpoint, handshake: Handshake) -> Result<Self, IpcError> {
        #[cfg(unix)]
        {
            let stream = std::os::unix::net::UnixStream::connect(endpoint.socket_path())?;
            Ok(Self {
                framed: FramedStream::connect_handshake(stream, &handshake)?,
            })
        }
        #[cfg(windows)]
        {
            let client = LoopbackClient::connect_with_handshake(endpoint, handshake)?;
            Ok(Self {
                framed: client.into_framed(),
            })
        }
    }

    /// Extends the per-request I/O bound for long-running MCP operations.
    pub fn use_long_request_timeout(&mut self) -> Result<(), IpcError> {
        self.framed.use_long_request_timeout()
    }

    /// Sends one request and waits for its bounded response.
    pub fn request(&mut self, request: &Request) -> Result<Response, IpcError> {
        self.framed.request(request)
    }

    /// Forwards one path to the primary desktop.
    pub fn open(path: impl Into<PathBuf>, endpoint: &Endpoint) -> Result<(), IpcError> {
        let mut client = Self::connect(endpoint, ClientKind::Desktop)?;
        match client.request(&Request::Open { path: path.into() })? {
            Response::Opened => Ok(()),
            _ => Err(IpcError::Protocol("expected an open response".to_owned())),
        }
    }

    /// Activates an existing primary without opening another workspace.
    pub fn activate(endpoint: &Endpoint) -> Result<(), IpcError> {
        let mut client = Self::connect(endpoint, ClientKind::Desktop)?;
        match client.request(&Request::Activate)? {
            Response::Opened => Ok(()),
            _ => Err(IpcError::Protocol(
                "expected an activation response".to_owned(),
            )),
        }
    }

    /// Connects a `pica` CLI control-plane client over the current-user private transport.
    pub fn connect_cli(endpoint: &Endpoint, workspace: Option<PathBuf>) -> Result<Self, IpcError> {
        let mut handshake = Handshake::new(ClientKind::Cli);
        handshake.version = PROTOCOL_VERSION;
        handshake.workspace = workspace;
        let mut client = Self::connect_inner(endpoint, handshake)?;
        client.use_long_request_timeout()?;
        Ok(client)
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

/// Ensures `path` is a non-symlink directory private to the current user
/// (`0700` and owned by current uid on Unix).
pub(crate) fn prepare_private_directory(path: &Path) -> Result<(), IpcError> {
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
#[path = "transport_tests.rs"]
mod tests;
