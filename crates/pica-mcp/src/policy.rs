//! The write gate (docs §6.1): every `Write` tool passes through [`submit`]
//! before its effect runs, and [`apply`] is the one place effects happen.

use pica_buffer::{TextEdit, Transaction, TransactionOrigin, UndoPolicy};
use serde_json::{Value, json};

use crate::clock;
use crate::error::{ErrorCode, ToolError, ToolFailure};
use crate::gate::{DocGate, missing_document};
use crate::proposal::{ProposalAction, ProposalOutcome};
use crate::server::WriteMode;
use crate::tools::ToolContext;

/// Runs a write request under the server's [`WriteMode`].
///
/// `prepare` resolves the request against the workspace through the document
/// gate, validates it completely and returns what would be done. It runs only
/// when the mode allows writes. In `review_required` mode the action is stored
/// as a proposal; in `auto_apply` mode it is applied immediately.
pub(crate) fn submit(
    ctx: &mut ToolContext<'_>,
    prepare: impl FnOnce(&mut DocGate<'_>) -> Result<ProposalAction, ToolFailure>,
) -> Result<Value, ToolError> {
    match ctx.mode {
        WriteMode::ReadOnly => Err(write_forbidden().into()),
        WriteMode::ReviewRequired => {
            let action = prepare(&mut ctx.gate)?;
            let id = ctx.proposals.add(ctx.client, action)?;
            Ok(json!({ "status": "pending_review", "proposal_id": id.get() }))
        }
        WriteMode::AutoApply => {
            let action = prepare(&mut ctx.gate)?;
            let outcome = apply(&mut ctx.gate, ctx.client, &action)?;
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

/// The transaction an agent's edits are committed as: one undo step,
/// attributed to the agent `client`.
fn agent_transaction(client: &str, edits: &[TextEdit]) -> Transaction {
    Transaction::new(edits.to_vec())
        .with_undo_policy(UndoPolicy::Boundary)
        .with_origin(TransactionOrigin::Agent {
            client: client.to_owned(),
        })
}

/// Performs `action` for the agent `client`: the single code path behind
/// `auto_apply` and a human's accept.
///
/// The document is passed through the gate again, so a file that changed or a
/// document that was closed and reopened since the proposal was made is a
/// revision conflict. Edits are committed as one agent transaction and then
/// saved atomically. A commit that succeeded stands: when only the save fails
/// the outcome carries `save_error` and the document stays dirty in memory.
///
/// # Errors
///
/// Returns the failure of the underlying operation; nothing has been changed
/// then.
pub(crate) fn apply(
    gate: &mut DocGate<'_>,
    client: &str,
    action: &ProposalAction,
) -> Result<ProposalOutcome, ToolFailure> {
    match action {
        ProposalAction::Edits {
            path,
            base_revision,
            edits,
        } => {
            let opened = gate.open_expecting(path.as_str(), *base_revision)?;
            let transaction = agent_transaction(client, edits);
            let document = gate
                .workspace
                .document_mut(opened.id)
                .ok_or_else(missing_document)?;
            let current = document.revision();
            let change = document.commit(None, &transaction, Some(current), clock::now())?;
            let revision = gate.ledger.token(opened.id, change.revision);
            let save_error = gate
                .workspace
                .save_document(opened.id)
                .err()
                .map(ToolFailure::from);
            Ok(ProposalOutcome::Edited {
                path: path.clone(),
                revision,
                save_error,
            })
        }
        ProposalAction::Create { path, content } => {
            gate.check_new_target(path)?;
            gate.workspace.create_file(path, content, false)?;
            Ok(ProposalOutcome::Created { path: path.clone() })
        }
        ProposalAction::Rename { from, to } => {
            gate.check_existing_source(from)?;
            gate.check_new_target(to)?;
            gate.workspace.rename(from, to)?;
            Ok(ProposalOutcome::Renamed {
                from: from.clone(),
                to: to.clone(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use pica_buffer::BufferOffset;

    use super::*;

    #[test]
    fn agent_edits_are_committed_as_one_attributed_undo_step() {
        let edit = TextEdit::insert(BufferOffset::ZERO, "x");
        let transaction = agent_transaction("claude-desktop", std::slice::from_ref(&edit));
        assert_eq!(
            transaction.origin,
            TransactionOrigin::Agent {
                client: "claude-desktop".to_owned()
            }
        );
        assert_eq!(transaction.edits, [edit]);
        assert_eq!(transaction.undo_policy, UndoPolicy::Boundary);
    }
}
