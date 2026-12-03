//! Errors reported by the workspace engine.

use std::path::PathBuf;

use pica_buffer::{DecodeError, Revision};

use crate::session::DocumentId;

/// Why a workspace operation failed.
///
/// Paths are for display only and are never used to make decisions.
#[derive(Debug, thiserror::Error)]
pub enum WorkspaceError {
    /// The caller requested that the workspace operation stop.
    #[error("operation cancelled")]
    Cancelled,
    /// The path resolves to a location outside the workspace root.
    #[error("path is outside the workspace: {}", path.display())]
    OutsideWorkspace {
        /// The path as given.
        path: PathBuf,
    },
    /// The path is malformed or cannot be addressed inside the workspace.
    #[error("invalid path {}: {reason}", path.display())]
    InvalidPath {
        /// The path as given.
        path: PathBuf,
        /// What is wrong with it.
        reason: &'static str,
    },
    /// Nothing exists at the path.
    #[error("not found: {}", path.display())]
    NotFound {
        /// The missing path.
        path: PathBuf,
    },
    /// Something already exists at the path.
    #[error("already exists: {}", path.display())]
    AlreadyExists {
        /// The occupied path.
        path: PathBuf,
    },
    /// The operation needs a regular file (or a directory) and found another kind.
    #[error("not a file: {}", path.display())]
    NotAFile {
        /// The offending path.
        path: PathBuf,
    },
    /// An open document exists for the file; edit it through its
    /// `DocumentSession` instead of rewriting the file.
    #[error("a document is open for {}", path.display())]
    DocumentOpen {
        /// The path as given.
        path: PathBuf,
    },
    /// The system trash could not accept the entry. The entry is never
    /// permanently removed as a fallback.
    #[error("cannot move {} to the system trash: {reason}", path.display())]
    Trash {
        /// The workspace entry that was not deleted.
        path: PathBuf,
        /// The platform trash failure.
        reason: String,
    },
    /// The file is read-only and is not replaced.
    #[error("file is read-only: {}", path.display())]
    ReadOnly {
        /// The path as given.
        path: PathBuf,
    },
    /// The file on disk no longer holds what the document was loaded from or
    /// last saved as, or is gone; saving would overwrite someone else's work.
    #[error("the file changed on disk: {}", path.display())]
    DiskChanged {
        /// The document's path.
        path: PathBuf,
    },
    /// A background save of this document is in flight; the operation would
    /// race it. Retry once the save has been recorded.
    #[error("a save of this document is in progress: {}", path.display())]
    SaveInProgress {
        /// The document's path.
        path: PathBuf,
    },
    /// The file is not valid UTF-8 text.
    #[error("cannot decode {}: {source}", path.display())]
    Decode {
        /// The file that failed to decode.
        path: PathBuf,
        /// The decoding failure.
        source: DecodeError,
    },
    /// The shared Markdown lint configuration is malformed or unsupported.
    #[error("invalid lint configuration {}: {reason}", path.display())]
    InvalidLintConfig {
        /// The workspace-relative configuration path.
        path: PathBuf,
        /// The TOML, schema, version, or parameter error.
        reason: String,
    },
    /// The site visibility file `.pica-site.toml` is corrupt or unknown.
    #[error("invalid site configuration {}: {reason}", path.display())]
    InvalidSiteConfig {
        /// The workspace-relative configuration path.
        path: PathBuf,
        /// What is wrong with it.
        reason: String,
    },
    /// `.pica-site.toml` changed while it was being edited; nothing was written.
    #[error("{} changed on disk; review the list and try again", path.display())]
    SiteConfigChanged {
        /// The workspace-relative configuration path.
        path: PathBuf,
    },
    /// An I/O operation failed.
    #[error("i/o error on {}: {source}", path.display())]
    Io {
        /// The path being accessed.
        path: PathBuf,
        /// The underlying error.
        source: std::io::Error,
    },
    /// The document id is not (or no longer) open.
    #[error("unknown document {0:?}")]
    UnknownDocument(DocumentId),
    /// An open document changed after a reference-update plan was captured.
    #[error("revision conflict on {}: expected {expected:?}, current {current:?}", path.display())]
    RevisionConflict {
        /// The document path.
        path: PathBuf,
        /// Revision pinned by the plan.
        expected: Revision,
        /// Current revision.
        current: Revision,
    },
    /// A planned text edit could not be applied.
    #[error("cannot edit {}: {reason}", path.display())]
    Edit {
        /// The document path.
        path: PathBuf,
        /// The transaction failure.
        reason: String,
    },
    /// A rename plan could not scan every visible Markdown file, so it may
    /// miss references; nothing was changed.
    #[error(
        "rename plan is incomplete; unreadable files: {}",
        display_paths(skipped)
    )]
    IncompleteRenamePlan {
        /// The visible Markdown files that were skipped.
        skipped: Vec<PathBuf>,
    },
    /// The search query is invalid.
    #[error("invalid search: {0}")]
    Search(String),
}

fn display_paths(paths: &[PathBuf]) -> String {
    paths
        .iter()
        .map(|path| path.display().to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

impl WorkspaceError {
    /// Maps an I/O error on `path` to the most specific variant.
    pub(crate) fn from_io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        let path = path.into();
        match source.kind() {
            std::io::ErrorKind::NotFound => Self::NotFound { path },
            std::io::ErrorKind::AlreadyExists => Self::AlreadyExists { path },
            _ => Self::Io { path, source },
        }
    }
}
