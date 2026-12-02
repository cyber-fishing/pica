use std::path::PathBuf;
use std::time::Duration;

use pica_buffer::Revision;
use pica_editor::SessionError;

use crate::types::LinkId;

/// A classified transport, protocol, plan or local-session failure.
///
/// Variants deliberately do not retain Markdown bodies, raw stderr, file tokens
/// or credentials. CLI failures keep only bounded structural classification.
#[derive(Debug, thiserror::Error)]
pub enum LarkError {
    /// The configured CLI executable could not be started.
    #[error("lark-cli is not available")]
    CliNotFound,
    /// The installed CLI predates the pinned protocol baseline.
    #[error("lark-cli {found} is older than required {minimum}")]
    CliTooOld {
        /// Parsed installed version.
        found: String,
        /// Minimum supported version.
        minimum: String,
    },
    /// The CLI version output was not recognized.
    #[error("lark-cli version output is invalid")]
    InvalidCliVersion,
    /// A fixed input contract was violated before launching a process.
    #[error("invalid sync input: {0}")]
    InvalidInput(&'static str),
    /// A child exceeded its deadline and was terminated.
    #[error("lark-cli timed out after {0:?}")]
    Timeout(Duration),
    /// The caller cancelled the operation.
    #[error("sync operation was cancelled")]
    Cancelled,
    /// A bounded process stream exceeded its retention limit.
    #[error("lark-cli {stream} exceeded {limit} bytes")]
    OutputTooLarge {
        /// `stdout` or `stderr`.
        stream: &'static str,
        /// Retention budget in bytes.
        limit: usize,
    },
    /// JSON or a typed payload did not match the pinned protocol.
    #[error("invalid lark-cli output: {0}")]
    InvalidOutput(&'static str),
    /// Text or JSON was not strict UTF-8.
    #[error("lark-cli returned invalid UTF-8")]
    InvalidUtf8,
    /// Authentication is absent or expired.
    #[error("lark-cli user authentication is required")]
    AuthenticationRequired,
    /// The user lacks the required scope or file permission.
    #[error("feishu permission or scope was denied")]
    PermissionDenied,
    /// The remote file is confirmed absent.
    #[error("remote Markdown file was not found")]
    RemoteNotFound,
    /// The remote service asked the caller to retry later.
    #[error("feishu rate limit was reached")]
    RateLimited,
    /// No verified account probe is available.
    #[error("the current Feishu account cannot be verified")]
    AccountUnavailable,
    /// The current account differs from the persistent link.
    #[error("the current Feishu account differs from the link")]
    AccountMismatch,
    /// The CLI did not execute as the required user identity.
    #[error("lark-cli did not use the user identity")]
    IdentityMismatch,
    /// The target is not a native Drive `.md` file.
    #[error("remote target is not a native Markdown file")]
    UnsupportedRemoteType,
    /// Remote state changed while a snapshot or plan was being checked.
    #[error("remote state changed; the sync plan must be recreated")]
    RemoteChanged,
    /// Snapshot consistency did not stabilize within the retry budget.
    #[error("a consistent remote snapshot could not be obtained")]
    SnapshotRetriesExhausted,
    /// History pagination exceeded a bound or repeated a cursor.
    #[error("remote version history exceeded its pagination bound")]
    PaginationLimit,
    /// A structured CLI/API error not covered by a dedicated variant.
    #[error("feishu request failed: {kind}/{subtype:?}, code {code:?}")]
    Remote {
        /// Bounded envelope `error.type`.
        kind: String,
        /// Bounded envelope `error.subtype`.
        subtype: Option<String>,
        /// Numeric API code, if provided.
        code: Option<i64>,
    },
    /// Another task already owns this file token in the shared workspace gate.
    #[error("another sync task is already running for this remote file")]
    AlreadySyncing,
    /// The local document changed after a plan was frozen.
    #[error("local document changed; the sync plan is stale")]
    StalePlan,
    /// The operation requires a decision that has not been approved.
    #[error("the sync plan does not authorize this operation")]
    WrongPlan,
    /// Post-write verification failed; old Base and recovery data are retained.
    #[error("remote write verification failed; recovery information was retained")]
    VerificationFailed,
    /// The approved pull was committed, but its Base could not be persisted.
    #[error("pull committed at {revision:?}, but storing its Base failed: {source}")]
    BasePersist {
        /// Revision of the already-applied local transaction.
        revision: Revision,
        /// Private-store failure.
        #[source]
        source: StoreError,
    },
    /// The online document was created but could not be verified or linked.
    #[error("the Feishu document was created but could not be linked; link it from its URL")]
    CreatedUnlinked,
    /// A downloaded media file is larger than the configured limit.
    #[error("downloaded media exceeds the {limit}-byte limit")]
    MediaTooLarge {
        /// Per-file budget in bytes.
        limit: u64,
    },
    /// The host's media store refused a downloaded file.
    #[error("storing downloaded media failed: {0}")]
    MediaStore(#[source] Box<dyn std::error::Error + Send + Sync>),
    /// A local editor transaction was rejected.
    #[error(transparent)]
    Session(#[from] SessionError),
    /// A private sync-store operation failed.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// An operating-system or pipe operation failed.
    #[error("{action}: {source}")]
    Io {
        /// Static operation label, never a command string.
        action: &'static str,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },
}

impl LarkError {
    pub(crate) fn io(action: &'static str, source: std::io::Error) -> Self {
        Self::Io { action, source }
    }
}

/// Failures of the private, bounded link/Base store.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// A record or the store root violates a path/permission invariant.
    #[error("invalid private sync store: {0}")]
    Invalid(&'static str),
    /// A record uses an unsupported schema version.
    #[error("unsupported sync record version {0}")]
    UnsupportedVersion(u32),
    /// A stored record is malformed or fails its content hash check.
    #[error("corrupt sync record: {0}")]
    Corrupt(&'static str),
    /// A single record or the whole store would exceed its budget.
    #[error("private sync store budget exceeded: {0}")]
    Full(&'static str),
    /// The record changed between planning and conditional replacement.
    #[error("private sync record changed before its conditional replacement")]
    ConcurrentModification,
    /// The requested link does not exist.
    #[error("sync link {0:?} was not found")]
    NotFound(LinkId),
    /// Private storage I/O failed.
    #[error("private sync store I/O at {path}: {source}")]
    Io {
        /// Affected private path, never a workspace document path.
        path: PathBuf,
        /// Underlying error.
        #[source]
        source: std::io::Error,
    },
}

impl StoreError {
    pub(crate) fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        Self::Io {
            path: path.into(),
            source,
        }
    }
}
