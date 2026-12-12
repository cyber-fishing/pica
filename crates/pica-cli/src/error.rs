//! The error type of every command and its exit-code mapping.

use std::path::PathBuf;
use std::process::ExitCode;

use pica_buffer::DecodeError;
use pica_export::ExportError;
use pica_workspace::{SidecarError, WorkspaceError};
use thiserror::Error;

/// Why a command could not run to completion. Every variant exits with code 2.
#[derive(Debug, Error)]
pub enum CliError {
    /// A workspace operation failed (sandbox, missing file, bad pattern).
    #[error("{0}")]
    Workspace(#[from] WorkspaceError),
    /// The export pipeline failed.
    #[error("{}", describe_export(.0))]
    Export(ExportError),
    /// Git failed while publishing; the message says what to do.
    #[error("{0}")]
    Git(#[from] pica_git::GitError),
    /// Content-addressed backup / sync operation failed.
    #[error("{0}")]
    Sync(#[from] pica_sync::SyncError),
    /// Live desktop IPC failed.
    #[error("live desktop IPC: {0}")]
    Ipc(#[from] pica_ipc::IpcError),
    /// Debug / headless / automation profile safety guard refused real user profile access.
    #[error("{0}")]
    ProfileGuard(#[from] pica_settings::ProfileGuardError),
    /// A control-plane or document command returned a structured domain error.
    #[error("{code}: {message}")]
    CommandFailed {
        /// Machine-readable error code.
        code: String,
        /// Human-readable error message.
        message: String,
    },
    /// A file or stream could not be read or written.
    #[error("{context}: {source}")]
    Io {
        /// What was being done.
        context: String,
        /// The underlying error.
        source: std::io::Error,
    },
    /// A file is not valid UTF-8 text.
    #[error("cannot decode {}: {source}", path.display())]
    Decode {
        /// The file.
        path: PathBuf,
        /// The decoding failure.
        source: DecodeError,
    },
    /// Output could not be serialised.
    #[error("cannot serialise output: {0}")]
    Json(#[from] serde_json::Error),
    /// The arguments are valid for the parser but not for the command.
    #[error("{0}")]
    Usage(String),
}

impl CliError {
    /// Wraps an I/O error with a description of the operation.
    #[must_use]
    pub fn io(context: impl Into<String>, source: std::io::Error) -> Self {
        Self::Io {
            context: context.into(),
            source,
        }
    }

    /// The process exit code: always 2 (usage or runtime error).
    pub fn exit_code(&self) -> ExitCode {
        ExitCode::from(2)
    }

    /// The message on a single line, whatever the cause contained.
    #[must_use]
    pub fn one_line(&self) -> String {
        self.to_string()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    }
}

impl From<ExportError> for CliError {
    fn from(error: ExportError) -> Self {
        Self::Export(error)
    }
}

impl From<SidecarError> for CliError {
    fn from(error: SidecarError) -> Self {
        match error {
            SidecarError::SingleFileModeDisallowed => Self::CommandFailed {
                code: "SINGLE_FILE_DISALLOWED".to_owned(),
                message: "sidecar storage is disallowed in single-file mode; pass --workspace <DIR> for a folder workspace".to_owned(),
            },
            SidecarError::PathOutsideWorkspace { path } => Self::CommandFailed {
                code: "PATH_OUTSIDE_WORKSPACE".to_owned(),
                message: format!(
                    "path is outside workspace (standalone single-file sidecars are disallowed): {}",
                    path.display()
                ),
            },
            SidecarError::InvalidWorkspaceRoot { path, reason } => Self::CommandFailed {
                code: "INVALID_WORKSPACE".to_owned(),
                message: format!("invalid workspace root {}: {reason}", path.display()),
            },
            SidecarError::InvalidDeviceId { device_id } => Self::CommandFailed {
                code: "INVALID_DEVICE_ID".to_owned(),
                message: format!("invalid sidecar device id: '{device_id}'"),
            },
            SidecarError::InvalidDocumentPath { path, reason } => Self::CommandFailed {
                code: "INVALID_DOCUMENT_PATH".to_owned(),
                message: format!("invalid document path '{path}': {reason}"),
            },
            SidecarError::InvalidData { path, reason } => Self::CommandFailed {
                code: "INVALID_SIDECAR_DATA".to_owned(),
                message: format!("invalid sidecar data in {}: {reason}", path.display()),
            },
            SidecarError::NotFound { id } => Self::CommandFailed {
                code: "COMMENT_NOT_FOUND".to_owned(),
                message: format!("comment thread not found: {id}"),
            },
            SidecarError::Io { path, source } => {
                Self::io(format!("sidecar i/o error on {}", path.display()), source)
            }
            SidecarError::Workspace(ws) => Self::Workspace(ws),
        }
    }
}

/// A user-facing message for an export failure.
fn describe_export(error: &ExportError) -> String {
    match error {
        ExportError::RuntimeUnavailable { detail } => format!(
            "the export runtime installed with Pica is missing, damaged or the wrong version \
             ({detail}); reinstall Pica"
        ),
        ExportError::Timeout => {
            "the export timed out; raise the limit with --timeout <SECONDS>".to_owned()
        }
        ExportError::Cancelled => "export cancelled".to_owned(),
        ExportError::Failed {
            tool,
            status,
            stderr,
        } => match status {
            Some(code) => format!("{tool} failed with status {code}: {}", head(stderr)),
            None => format!("{tool} was terminated by a signal: {}", head(stderr)),
        },
        ExportError::OutputExists { path } => {
            format!("{} already exists; choose a new name", path.display())
        }
        ExportError::SiteOutput { path, reason } => {
            format!("cannot export the site to {}: {reason}", path.display())
        }
        ExportError::SiteOutputModified { .. } => error.to_string(),
        ExportError::SiteConfig { .. } => error.to_string(),
        ExportError::SiteBroken { count, first } => format!(
            "the site has {count} broken link(s) or missing resource(s) (first: {first}); \
             run without --strict to export anyway"
        ),
        ExportError::Io { context, source } => format!("{context}: {source}"),
        ExportError::Mermaid { index, message } => {
            format!(
                "cannot render Mermaid diagram {}: {}",
                index + 1,
                head(message)
            )
        }
    }
}

/// The most lines of a converter's output shown in an error message.
const OUTPUT_LINES: usize = 20;

/// The first [`OUTPUT_LINES`] lines of `output`, trimmed, with a marker when
/// there are more.
fn head(output: &str) -> String {
    let trimmed = output.trim();
    let mut lines = trimmed.lines();
    let shown: Vec<&str> = lines.by_ref().take(OUTPUT_LINES).collect();
    let mut text = shown.join("\n");
    if lines.next().is_some() {
        text.push_str("\n[further output omitted]");
    }
    text
}
