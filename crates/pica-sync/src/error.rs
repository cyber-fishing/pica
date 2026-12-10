//! Error types returned by `pica-sync` operations.

use std::path::PathBuf;

/// Errors emitted while configuring, encrypting, backing up, syncing, or
/// restoring a content-addressed Pica backup repository.
#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    /// Filesystem I/O failure.
    #[error("I/O error at {path}: {source}")]
    Io {
        /// Path associated with the I/O failure.
        path: PathBuf,
        /// Underlying OS error.
        #[source]
        source: std::io::Error,
    },

    /// Repository configuration (`.pica-sync.toml`) is missing or invalid.
    #[error("invalid sync configuration: {0}")]
    InvalidConfig(String),

    /// Required secret credential (S3 secret key, WebDAV password, or E2EE passphrase) is absent.
    #[error("missing credential: {0}")]
    MissingCredential(String),

    /// Credential store (OS keychain) failure.
    #[error("credential store error: {0}")]
    CredentialStore(String),

    /// Encryption or decryption failure (wrong passphrase or corrupted ciphertext).
    #[error("encryption error: {0}")]
    Crypto(String),

    /// Remote storage backend (S3 / WebDAV / Local) returned an error.
    #[error("storage backend error: {0}")]
    Backend(String),

    /// Requested snapshot or blob does not exist in the repository.
    #[error("not found in backup repository: {0}")]
    NotFound(String),

    /// A path in a remote manifest attempted to escape the workspace root.
    #[error("unsafe workspace path rejected: {0}")]
    UnsafePath(String),

    /// JSON or TOML serialization/deserialization error.
    #[error("format error: {0}")]
    Format(String),
}

impl SyncError {
    /// Helper wrapping an I/O error with its path.
    pub(crate) fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        Self::Io {
            path: path.into(),
            source,
        }
    }
}

/// Convenience result alias for `pica-sync`.
pub type SyncResult<T> = Result<T, SyncError>;
