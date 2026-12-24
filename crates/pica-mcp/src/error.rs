//! Error types: tool failures reported to the client and the Rust-facing
//! [`McpError`].

use std::fmt;

use pica_buffer::{EditError, TransactionError};
use pica_editor::{FrontmatterError, SessionError, TableError};
use pica_workspace::WorkspaceError;
use serde_json::{Map, Value, json};

use crate::proposal::ProposalId;

/// Machine-readable code of a tool-level failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorCode {
    /// `expected_revision` is not the document's current revision.
    RevisionConflict,
    /// The path resolves to a location outside the workspace.
    OutsideWorkspace,
    /// The path is malformed.
    InvalidPath,
    /// Nothing exists at the path.
    NotFound,
    /// Something already exists at the path.
    AlreadyExists,
    /// A document is open for the file, so it cannot be rewritten directly.
    DocumentOpen,
    /// The file changed on disk while the editor holds unsaved changes or
    /// panes for it, so the two cannot be reconciled automatically.
    DiskConflict,
    /// The review queue is full.
    TooManyProposals,
    /// An exact immutable representation for human review could not be captured.
    ReviewUnavailable,
    /// The file is read-only.
    ReadOnlyFile,
    /// The server runs in `read_only` mode.
    WriteForbidden,
    /// The current Live connection cannot act as a Reviewer.
    ReviewerRequired,
    /// Live Agent decisions are disabled by the current workspace policy.
    AgentReviewDisabled,
    /// The current Reviewer principal submitted the proposal.
    SelfReviewForbidden,
    /// The proposal came from an unregistered Author and needs human review.
    AuthorIdentityRequired,
    /// A previous decision is already final.
    AlreadyResolved,
    /// The exact reviewed plan hash differs from the pending proposal.
    PlanHashMismatch,
    /// The current Reviewer session has not read the full exact diff.
    ReviewIncomplete,
    /// An edit range is invalid or the edits overlap.
    InvalidEdit,
    /// An argument is semantically invalid.
    InvalidArgument,
    /// A block fingerprint reference no longer matches the block's current
    /// content, was deleted, or moved ambiguously.
    StaleRef,
    /// No section of the document has the requested slug.
    SectionNotFound,
    /// No diagnostic with the requested code, span and fix exists.
    QuickfixNotFound,
    /// The document has no table with the requested index.
    TableNotFound,
    /// A table operation addresses a row or column that cannot take it.
    InvalidTableOp,
    /// The export pipeline could not prepare resources or run Pandoc.
    ExportFailed,
    /// Post-edit verification rejected the write because it introduced new blocking errors.
    VerifyFailed,
    /// The desktop user stopped the background task.
    Cancelled,
    /// Reading or writing the file system failed.
    IoError,
    /// An internal invariant was violated.
    Internal,
}

impl ErrorCode {
    /// The `SCREAMING_SNAKE_CASE` code sent to clients.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RevisionConflict => "REVISION_CONFLICT",
            Self::OutsideWorkspace => "OUTSIDE_WORKSPACE",
            Self::InvalidPath => "INVALID_PATH",
            Self::NotFound => "NOT_FOUND",
            Self::AlreadyExists => "ALREADY_EXISTS",
            Self::DocumentOpen => "DOCUMENT_OPEN",
            Self::DiskConflict => "DISK_CONFLICT",
            Self::TooManyProposals => "TOO_MANY_PROPOSALS",
            Self::ReviewUnavailable => "REVIEW_UNAVAILABLE",
            Self::ReadOnlyFile => "READ_ONLY_FILE",
            Self::WriteForbidden => "WRITE_FORBIDDEN",
            Self::ReviewerRequired => "REVIEWER_REQUIRED",
            Self::AgentReviewDisabled => "AGENT_REVIEW_DISABLED",
            Self::SelfReviewForbidden => "SELF_REVIEW_FORBIDDEN",
            Self::AuthorIdentityRequired => "AUTHOR_IDENTITY_REQUIRED",
            Self::AlreadyResolved => "ALREADY_RESOLVED",
            Self::PlanHashMismatch => "PLAN_HASH_MISMATCH",
            Self::ReviewIncomplete => "REVIEW_INCOMPLETE",
            Self::InvalidEdit => "INVALID_EDIT",
            Self::InvalidArgument => "INVALID_ARGUMENT",
            Self::StaleRef => "STALE_REF",
            Self::SectionNotFound => "SECTION_NOT_FOUND",
            Self::QuickfixNotFound => "QUICKFIX_NOT_FOUND",
            Self::TableNotFound => "TABLE_NOT_FOUND",
            Self::InvalidTableOp => "INVALID_TABLE_OP",
            Self::Cancelled => "CANCELLED",
            Self::ExportFailed => "EXPORT_FAILED",
            Self::VerifyFailed => "VERIFY_FAILED",
            Self::IoError => "IO_ERROR",
            Self::Internal => "INTERNAL_ERROR",
        }
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A structured command-level failure returned to CLI and Desktop callers.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{code}: {message}")]
pub struct ToolFailure {
    /// The machine-readable code.
    pub code: ErrorCode,
    /// A human-readable explanation.
    pub message: String,
    /// Additional fields merged into the structured result (for example
    /// `current_revision`).
    pub extra: Map<String, Value>,
}

impl ToolFailure {
    /// A failure with no extra fields.
    #[must_use]
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            extra: Map::new(),
        }
    }

    /// Adds an extra structured field.
    #[must_use]
    pub fn with(mut self, key: &str, value: impl Into<Value>) -> Self {
        self.extra.insert(key.to_owned(), value.into());
        self
    }

    /// Prefixes the message with `context`.
    #[must_use]
    pub fn context(mut self, context: &str) -> Self {
        self.message = format!("{context}: {}", self.message);
        self
    }

    /// The structured content sent to the client.
    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut object = Map::new();
        object.insert("code".to_owned(), json!(self.code.as_str()));
        object.insert("message".to_owned(), json!(self.message));
        for (key, value) in &self.extra {
            object.insert(key.clone(), value.clone());
        }
        Value::Object(object)
    }

    /// Builds a structured `STALE_REF` tool failure from a CST block-ref mismatch.
    #[must_use]
    pub(crate) fn stale_ref(stale: pica_markdown::StaleBlockRef) -> Self {
        let summary = if stale.current_excerpt.is_empty() {
            format!(
                "stale block_ref {}: {}",
                stale.requested_ref, stale.suggested_action
            )
        } else {
            format!(
                "stale block_ref {}: current block is {:?}; {}",
                stale.requested_ref, stale.current_excerpt, stale.suggested_action
            )
        };
        Self::new(ErrorCode::StaleRef, summary)
            .with("stale_ref", true)
            .with("requested_ref", stale.requested_ref)
            .with("reason", stale.reason.as_str())
            .with("current_ref", json!(stale.current_ref))
            .with("current_excerpt", stale.current_excerpt)
            .with("candidate_refs", json!(stale.candidate_refs))
            .with("suggested_action", stale.suggested_action)
    }
}

impl From<WorkspaceError> for ToolFailure {
    fn from(error: WorkspaceError) -> Self {
        if let WorkspaceError::RevisionConflict { .. } = error {
            return Self::new(
                ErrorCode::RevisionConflict,
                "a document changed after the reference plan was captured; re-read and retry",
            );
        }
        let code = match &error {
            WorkspaceError::Cancelled => ErrorCode::Cancelled,
            WorkspaceError::OutsideWorkspace { .. } => ErrorCode::OutsideWorkspace,
            WorkspaceError::InvalidPath { .. } | WorkspaceError::NotAFile { .. } => {
                ErrorCode::InvalidPath
            }
            WorkspaceError::NotFound { .. } => ErrorCode::NotFound,
            WorkspaceError::AlreadyExists { .. } => ErrorCode::AlreadyExists,
            WorkspaceError::DocumentOpen { .. } | WorkspaceError::SaveInProgress { .. } => {
                ErrorCode::DocumentOpen
            }
            WorkspaceError::DiskChanged { .. } => ErrorCode::DiskConflict,
            WorkspaceError::RevisionConflict { .. } => ErrorCode::RevisionConflict,
            WorkspaceError::Edit { .. } => ErrorCode::InvalidEdit,
            WorkspaceError::ReadOnly { .. } => ErrorCode::ReadOnlyFile,
            WorkspaceError::Decode { .. }
            | WorkspaceError::Io { .. }
            | WorkspaceError::Trash { .. } => ErrorCode::IoError,
            WorkspaceError::UnknownDocument(_) => ErrorCode::Internal,
            WorkspaceError::Search(_)
            | WorkspaceError::InvalidLintConfig { .. }
            | WorkspaceError::InvalidSiteConfig { .. }
            | WorkspaceError::SiteConfigChanged { .. }
            | WorkspaceError::IncompleteRenamePlan { .. } => ErrorCode::InvalidArgument,
        };
        Self::new(code, error.to_string())
    }
}

impl From<FrontmatterError> for ToolFailure {
    fn from(error: FrontmatterError) -> Self {
        let code = match error {
            FrontmatterError::InvalidExisting | FrontmatterError::InvalidDraft => {
                ErrorCode::InvalidEdit
            }
            FrontmatterError::InvalidPatch(_)
            | FrontmatterError::Toml(_)
            | FrontmatterError::Yaml(_) => ErrorCode::InvalidArgument,
        };
        Self::new(code, error.to_string())
    }
}

impl From<pica_export::ExportError> for ToolFailure {
    fn from(error: pica_export::ExportError) -> Self {
        let code = match error {
            pica_export::ExportError::OutputExists { .. } => ErrorCode::AlreadyExists,
            pica_export::ExportError::Cancelled => ErrorCode::Cancelled,
            _ => ErrorCode::ExportFailed,
        };
        Self::new(code, error.to_string())
    }
}

impl From<SessionError> for ToolFailure {
    fn from(error: SessionError) -> Self {
        match error {
            // Clients only ever see revision tokens, and the server compares
            // those before it commits, so the session's own check cannot
            // fire; its raw revision must never reach a client.
            SessionError::RevisionConflict { .. } | SessionError::UnknownPane(_) => {
                Self::new(ErrorCode::Internal, error.to_string())
            }
            SessionError::Transaction(inner) => Self::from(inner),
        }
    }
}

impl From<TransactionError> for ToolFailure {
    fn from(error: TransactionError) -> Self {
        Self::new(ErrorCode::InvalidEdit, error.to_string())
    }
}

impl From<TableError> for ToolFailure {
    fn from(error: TableError) -> Self {
        match error {
            // The tool builds the view from the current tree, so a stale view
            // is an internal fault rather than a client mistake.
            TableError::NotATable | TableError::StaleView => {
                Self::new(ErrorCode::Internal, error.to_string())
            }
            TableError::RowOutOfRange { .. }
            | TableError::ColumnOutOfRange { .. }
            | TableError::HeaderRow
            | TableError::LastColumn => Self::new(ErrorCode::InvalidTableOp, error.to_string()),
        }
    }
}

impl From<EditError> for ToolFailure {
    fn from(error: EditError) -> Self {
        Self::new(ErrorCode::InvalidEdit, error.to_string())
    }
}

/// What a tool can fail with.
#[derive(Debug)]
pub(crate) enum ToolError {
    /// The arguments do not match the command's schema (mapped to
    /// [`ErrorCode::InvalidArgument`]).
    InvalidParams(String),
    /// The call was understood but failed with a structured [`ToolFailure`].
    Failed(ToolFailure),
}

impl<E: Into<ToolFailure>> From<E> for ToolError {
    fn from(error: E) -> Self {
        Self::Failed(error.into())
    }
}

/// Errors of the Rust-facing human-in-the-loop API.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum McpError {
    /// No pending proposal has this id.
    #[error("no pending proposal {0:?}")]
    ProposalNotFound(ProposalId),
    /// The reviewed hash is not the pending proposal's hash. This is checked
    /// before revision, disk or any other apply gate.
    #[error("expected_plan_hash does not match pending proposal {0:?}")]
    PlanHashMismatch(ProposalId),
    /// A preview cursor is malformed, invalid for its position, or bound to a
    /// different plan hash.
    #[error("preview cursor does not match pending proposal {0:?}")]
    PreviewCursorMismatch(ProposalId),
    /// The exact immutable review representation is no longer available.
    #[error("REVIEW_UNAVAILABLE: exact review base for proposal {0:?} is unavailable")]
    ReviewUnavailable(ProposalId),
    /// Applying the proposal failed; it stays pending.
    #[error(transparent)]
    Apply(#[from] ToolFailure),
}
