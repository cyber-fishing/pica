//! Content-addressed incremental backup and multi-device sync for Pica
//! workspaces (`LocalDir`, `S3 / R2 / OSS / MinIO`, and `WebDAV`).
//!
//! Designed specifically for image- and PDF-heavy Markdown knowledge bases:
//! - Workspace files remain 100% plain Markdown and standard relative media.
//! - Every image, video, PDF, and note is stored once by SHA-256 content hash,
//!   eliminating Git repository bloat and duplicate uploads on rename/move.
//! - Optional zero-trust client-side ChaCha20-Poly1305 encryption (`PICAENC1`).
//! - 3-way multi-device bidirectional sync with non-destructive conflict copies,
//!   single-file / full-snapshot restore, and unreferenced blob garbage collection.

mod atomic;
mod backend;
mod credentials;
mod crypto;
mod engine;
mod engine_helpers;
mod error;
mod model;
mod snapshot_io;
#[cfg(test)]
pub mod state_graph;

pub use backend::{LocalDirBackend, S3Backend, SyncBackend, WebDavBackend, open_backend};
pub use credentials::{
    KeyringSyncCredentials, MemorySyncCredentials, RepoSecrets, SecretSlot, SyncCredentialStore,
};
pub use crypto::{EncryptionKey, sha256_hex};
pub use engine::SyncEngine;
pub use error::{SyncError, SyncResult};
pub use model::{
    BackendConfig, BackupPlan, BackupReport, CONFIG_FILE_NAME, ConflictPolicy,
    DEFAULT_AUTO_BACKUP_INTERVAL_MINS, DEFAULT_KEEP_SNAPSHOTS, EntryKind, GcPlan, GcReport,
    RepoHeader, RestoreFileAction, RestoreFilePlan, RestorePlan, RestoreReport, SnapshotEntry,
    SnapshotManifest, SyncConflict, SyncPlan, SyncProgress, SyncRepoConfig, SyncReport,
    default_local_backup_dir,
};
pub use snapshot_io::SnapshotSummary;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod three_device_tests;
