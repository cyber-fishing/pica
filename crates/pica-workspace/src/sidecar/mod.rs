//! Zero-intrusion, fingerprint-guarded workspace sidecar storage engine.
//!
//! Stores display-only table/block presentation overlays in 64-shard
//! `.pica-meta/<device-id>/<00..3f>.json` files and W3C `TextQuoteSelector`
//! comment threads in `.pica-comments/<device-id>/<doc-hash>.json` files,
//! without ever modifying a single byte of any `.md` document.
//!
//! Core guarantees:
//! - **Zero `.md` intrusion**: Markdown files remain 100% standard plain text.
//! - **Single-file isolation**: [`SidecarStore`] strictly refuses single-file
//!   mode or non-directory targets so scattered `.md` files never pollute their
//!   host directory with hidden sidecar folders.
//! - **Multi-device convergence**: Each device writes only inside its own
//!   `<device-id>` directory; reads deterministically merge every device's
//!   shards and comment files using HLC LWW stamps and tombstones.
//! - **Fingerprint guard**: Table and fold overlays are matched against live
//!   `pica-markdown` CST fingerprints and safely fall back on structural drift.

mod cleanup;
mod comments;
mod fingerprint;
mod hlc;
mod presentation;
mod relocate;
mod store;
mod store_comments;
mod store_meta;

use std::path::PathBuf;

use crate::error::WorkspaceError;
use crate::path::WorkspacePath;

pub use cleanup::{
    OrphanedSidecarPlan, OrphanedSidecarReport, clean_orphaned_sidecars, scan_orphaned_sidecars,
};
pub use comments::{
    AnchorMatch, COMMENTS_FILE_VERSION, CommentReply, CommentStatus, CommentThread,
    DocumentCommentsFile, ResolvedCommentThread, SELECTOR_CONTEXT_CHARS, TextQuoteSelector,
    document_comments_hash, relocate_selector,
};
pub use fingerprint::{
    DocumentFingerprints, FoldBlockKind, FoldFingerprint, PresentationIndex, TableFingerprint,
    compute_document_fingerprints, compute_document_fingerprints_from_tree,
    compute_document_fingerprints_with_rules,
};
pub use hlc::{
    HlcClock, HlcStamp, LwwEntry, LwwValue, SHARD_COUNT, fnv1a_64, fnv1a_64_hex, now_unix_ms,
    sha1_digest, sha1_hex, shard_file_name, shard_index,
};
pub use presentation::{
    BlockPresentation, CellMerge, DocumentPresentationRecord, META_SHARD_VERSION, MetaShardFile,
    PruneStalePresentationReport, ResolvedBlockPresentation, ResolvedDocumentPresentation,
    ResolvedTablePresentation, TablePresentation, resolve_presentation,
};
pub use store::{ResolvedDocumentSidecar, SidecarStore};
pub use store_comments::{NewCommentInput, NewReplyInput};

/// Hidden workspace directory holding 64-shard HLC presentation metadata
/// (`.pica-meta/<device-id>/<00..3f>.json`).
pub const SIDECAR_META_DIR: &str = ".pica-meta";

/// Hidden workspace directory holding per-device W3C comment threads
/// (`.pica-comments/<device-id>/<doc-hash>.json`).
pub const SIDECAR_COMMENTS_DIR: &str = ".pica-comments";

/// Whether a session is operating in folder-workspace mode or single-file mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SidecarWorkspaceMode {
    /// Standard folder workspace: sidecar directories are permitted inside root.
    Workspace,
    /// Single-file mode: sidecar creation is strictly prohibited.
    SingleFile,
}

/// Errors returned by the workspace sidecar storage engine.
#[derive(Debug, thiserror::Error)]
pub enum SidecarError {
    /// Sidecar initialization or writes are forbidden in single-file mode.
    #[error("sidecar storage is disallowed in single-file mode")]
    SingleFileModeDisallowed,
    /// Target path escapes the canonical workspace root (directly or via symlink).
    #[error("sidecar path is outside workspace: {}", path.display())]
    PathOutsideWorkspace {
        /// Offending path.
        path: PathBuf,
    },
    /// Workspace root does not exist or is not a directory.
    #[error("invalid workspace root {}: {reason}", path.display())]
    InvalidWorkspaceRoot {
        /// Given root path.
        path: PathBuf,
        /// Explanation.
        reason: &'static str,
    },
    /// Device identifier is empty or contains unsafe path characters.
    #[error("invalid sidecar device id: '{device_id}'")]
    InvalidDeviceId {
        /// Rejected device identifier.
        device_id: String,
    },
    /// Document relative path is malformed or targets an internal directory.
    #[error("invalid sidecar document path '{path}': {reason}")]
    InvalidDocumentPath {
        /// Offending document path.
        path: String,
        /// Explanation.
        reason: &'static str,
    },
    /// Sidecar JSON file could not be parsed or serialized.
    #[error("invalid sidecar data in {}: {reason}", path.display())]
    InvalidData {
        /// Sidecar file path.
        path: PathBuf,
        /// Error details.
        reason: String,
    },
    /// Referenced comment thread does not exist (or was deleted).
    #[error("sidecar comment thread not found: {id}")]
    NotFound {
        /// Thread identifier.
        id: String,
    },
    /// Filesystem I/O failure.
    #[error("sidecar i/o error on {}: {source}", path.display())]
    Io {
        /// Path accessed.
        path: PathBuf,
        /// Underlying OS error.
        source: std::io::Error,
    },
    /// Underlying workspace sandbox error.
    #[error(transparent)]
    Workspace(#[from] WorkspaceError),
}

/// Returns `true` when `path` resides inside `.pica-meta/` or `.pica-comments/`.
#[must_use]
pub fn is_sidecar_path(path: &WorkspacePath) -> bool {
    path.components().any(|part| {
        part.eq_ignore_ascii_case(SIDECAR_META_DIR)
            || part.eq_ignore_ascii_case(SIDECAR_COMMENTS_DIR)
    })
}

/// Returns `true` when normalized workspace-relative string `rel` resides inside
/// `.pica-meta/` or `.pica-comments/`.
#[must_use]
pub fn is_sidecar_rel(rel: &str) -> bool {
    rel.trim_start_matches("./").split('/').any(|part| {
        part.eq_ignore_ascii_case(SIDECAR_META_DIR)
            || part.eq_ignore_ascii_case(SIDECAR_COMMENTS_DIR)
    })
}
