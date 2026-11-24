//! The write gate (docs §6.1): every `Write` tool passes through [`submit`]
//! before its effect runs, and [`apply`] is the one place effects happen.

use pica_buffer::{Revision, Transaction, TransactionOrigin, UndoPolicy};
use pica_editor::DocumentSession;
use pica_workspace::{DocumentId, WorkspacePath, WorkspaceSession};
use serde_json::{Value, json};

use crate::clock;
use crate::error::{ErrorCode, ToolError, ToolFailure};
use crate::proposal::{ProposalAction, ProposalOutcome};
use crate::server::WriteMode;
use crate::tools::ToolContext;

/// Runs a write request under the server's [`WriteMode`].
///
/// `prepare` resolves and validates the request against the workspace and
/// returns what would be done. It runs only when the mode allows writes. In
/// `review_required` mode the action is stored as a proposal; in `auto_apply`
/// mode it is applied immediately.
pub(crate) fn submit(
    ctx: &mut ToolContext<'_>,
    prepare: impl FnOnce(&mut WorkspaceSession) -> Result<ProposalAction, ToolFailure>,
) -> Result<Value, ToolError> {
    match ctx.mode {
        WriteMode::ReadOnly => Err(write_forbidden().into()),
        WriteMode::ReviewRequired => {
            let action = prepare(ctx.workspace)?;
            validate(ctx.workspace, &action)?;
            let id = ctx.proposals.add(ctx.client, action);
            Ok(json!({ "status": "pending_review", "proposal_id": id.get() }))
        }
        WriteMode::AutoApply => {
            let action = prepare(ctx.workspace)?;
            let outcome = apply(ctx.workspace, ctx.client, &action)?;
            Ok(outcome.to_value())
        }
    }
}

/// The failure of a write attempted in `read_only` mode.
pub(crate) fn write_forbidden() -> ToolFailure {
    ToolFailure::new(
        ErrorCode::WriteForbidden,
        "the server runs in read_only mode; writes are disabled",
    )
}

/// Opens `path`, checks that it is at `expected` and returns the document.
///
/// # Errors
///
/// Returns the open failure or [`ErrorCode::RevisionConflict`].
pub(crate) fn document_at_revision<'w>(
    workspace: &'w mut WorkspaceSession,
    path: &WorkspacePath,
    expected: Revision,
) -> Result<&'w DocumentSession, ToolFailure> {
    let id = open_at_revision(workspace, path, expected)?;
    workspace.document(id).ok_or_else(missing_document)
}

/// Opens `path` and checks that it is at `expected`.
///
/// # Errors
///
/// Returns the open failure or [`ErrorCode::RevisionConflict`].
pub(crate) fn open_at_revision(
    workspace: &mut WorkspaceSession,
    path: &WorkspacePath,
    expected: Revision,
) -> Result<DocumentId, ToolFailure> {
    let id = workspace.open_document(path)?;
    let document = workspace.document(id).ok_or_else(missing_document)?;
    if document.revision() != expected {
        return Err(pica_editor::SessionError::RevisionConflict {
            expected,
            current: document.revision(),
        }
        .into());
    }
    Ok(id)
}

fn missing_document() -> ToolFailure {
    ToolFailure::new(ErrorCode::Internal, "an open document vanished")
}

/// Checks that `action` could be applied now, without changing anything.
fn validate(workspace: &mut WorkspaceSession, action: &ProposalAction) -> Result<(), ToolFailure> {
    match action {
        ProposalAction::Edits {
            path,
            base_revision,
            edits,
        } => {
            let id = open_at_revision(workspace, path, *base_revision)?;
            let document = workspace.document(id).ok_or_else(missing_document)?;
            document.text().validate_edits(edits)?;
            Ok(())
        }
        ProposalAction::Create {
            path, overwrite, ..
        } => validate_create(workspace, path, *overwrite),
        ProposalAction::Rename { from, to } => validate_rename(workspace, from, to),
    }
}

/// Checks the preconditions of creating `path`, mirroring the file operation.
///
/// # Errors
///
/// Returns [`ErrorCode::DocumentOpen`], [`ErrorCode::AlreadyExists`],
/// [`ErrorCode::InvalidPath`], [`ErrorCode::OutsideWorkspace`] or
/// [`ErrorCode::IoError`].
pub(crate) fn validate_create(
    workspace: &WorkspaceSession,
    path: &WorkspacePath,
    overwrite: bool,
) -> Result<(), ToolFailure> {
    if workspace.find_open(path).is_some() {
        return Err(ToolFailure::new(
            ErrorCode::DocumentOpen,
            format!("a document is open for {path}; edit it with doc_apply_edits"),
        ));
    }
    // Re-run the sandbox check at use time, like the operation itself does.
    let path = &workspace.resolve(path.as_str())?;
    match std::fs::metadata(workspace.absolute(path)) {
        Ok(_) if !overwrite => Err(ToolFailure::new(
            ErrorCode::AlreadyExists,
            format!("already exists: {path}"),
        )),
        Ok(meta) if meta.is_dir() => Err(ToolFailure::new(
            ErrorCode::InvalidPath,
            format!("not a file: {path}"),
        )),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(ToolFailure::new(ErrorCode::IoError, error.to_string())),
    }
}

/// Checks the preconditions of renaming `from` to `to`, mirroring the file
/// operation.
///
/// # Errors
///
/// Returns [`ErrorCode::NotFound`], [`ErrorCode::AlreadyExists`] or
/// [`ErrorCode::OutsideWorkspace`] or [`ErrorCode::IoError`].
pub(crate) fn validate_rename(
    workspace: &WorkspaceSession,
    from: &WorkspacePath,
    to: &WorkspacePath,
) -> Result<(), ToolFailure> {
    // Re-run the sandbox check at use time, like the operation itself does.
    let (from, to) = (
        &workspace.resolve(from.as_str())?,
        &workspace.resolve(to.as_str())?,
    );
    let exists = |path: &WorkspacePath| {
        std::fs::symlink_metadata(workspace.absolute(path))
            .map(|_| true)
            .or_else(|error| match error.kind() {
                std::io::ErrorKind::NotFound => Ok(false),
                _ => Err(ToolFailure::new(ErrorCode::IoError, error.to_string())),
            })
    };
    if !exists(from)? {
        return Err(ToolFailure::new(
            ErrorCode::NotFound,
            format!("not found: {from}"),
        ));
    }
    // A case-only rename names an existing entry on case-insensitive file
    // systems and is left to the file operation to judge.
    let case_only = from.as_str().to_lowercase() == to.as_str().to_lowercase();
    if from == to || (!case_only && exists(to)?) {
        return Err(ToolFailure::new(
            ErrorCode::AlreadyExists,
            format!("already exists: {to}"),
        ));
    }
    Ok(())
}

/// Performs `action` for the agent `client`: the single code path behind
/// `auto_apply` and a human's accept.
///
/// Edits are committed as one agent transaction with `expected_revision` set to
/// the base revision and then saved atomically. If the save fails the commit
/// stays in memory and the document stays dirty.
///
/// # Errors
///
/// Returns the failure of the underlying operation.
pub(crate) fn apply(
    workspace: &mut WorkspaceSession,
    client: &str,
    action: &ProposalAction,
) -> Result<ProposalOutcome, ToolFailure> {
    match action {
        ProposalAction::Edits {
            path,
            base_revision,
            edits,
        } => {
            let id = workspace.open_document(path)?;
            let transaction = Transaction::new(edits.clone())
                .with_undo_policy(UndoPolicy::Boundary)
                .with_origin(TransactionOrigin::Agent {
                    client: client.to_owned(),
                });
            let document = workspace.document_mut(id).ok_or_else(missing_document)?;
            let change = document.commit(None, &transaction, Some(*base_revision), clock::now())?;
            workspace.save_document(id).map_err(|error| {
                ToolFailure::from(error).context(
                    "the edits were committed in memory but saving failed; the document is dirty",
                )
            })?;
            Ok(ProposalOutcome::Edited {
                path: path.clone(),
                revision: change.revision,
            })
        }
        ProposalAction::Create {
            path,
            content,
            overwrite,
        } => {
            workspace.create_file(path, content, *overwrite)?;
            Ok(ProposalOutcome::Created { path: path.clone() })
        }
        ProposalAction::Rename { from, to } => {
            workspace.rename(from, to)?;
            Ok(ProposalOutcome::Renamed {
                from: from.clone(),
                to: to.clone(),
            })
        }
    }
}
