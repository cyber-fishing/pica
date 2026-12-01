//! `proposal_get`: the author's read-only view of how its own proposal ended.

use serde::Deserialize;
use serde_json::{Value, json};

use super::{Tool, ToolContext, ToolKind, object_schema, parse_args};
use crate::error::{ErrorCode, ToolError, ToolFailure};
use crate::proposal::{ProposalAction, ProposalId};
use crate::server::McpServer;

pub(super) struct ProposalGet;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    proposal_id: u64,
}

impl Tool for ProposalGet {
    fn name(&self) -> &'static str {
        "proposal_get"
    }

    fn description(&self) -> &'static str {
        "Look up one of your own review proposals by proposal_id: its state (pending, accepted, \
         partially_applied, rejected), revision freshness, plan hash, timestamps and result. \
         Read-only; only the human can accept or reject."
    }

    fn input_schema(&self) -> Value {
        object_schema(
            json!({ "proposal_id": { "type": "integer", "minimum": 0 } }),
            &["proposal_id"],
        )
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Read
    }

    fn call(&self, ctx: &mut ToolContext<'_>, args: Value) -> Result<Value, ToolError> {
        let args: Args = parse_args(args)?;
        let id = ProposalId::new(args.proposal_id);
        let mut value = ctx
            .proposals
            .record(id)
            .filter(|record| record.belongs_to(ctx.live_session))
            .map(|record| record.to_value())
            .ok_or_else(|| {
                ToolFailure::new(
                    ErrorCode::NotFound,
                    format!("no proposal {} from this client", args.proposal_id),
                )
            })?;
        if let Some(proposal) = ctx.proposals.get(id)
            && let ProposalAction::Edits { base_revision, .. } = &proposal.action
        {
            let current = McpServer::review_current(ctx.gate.workspace, ctx.gate.ledger, proposal);
            value["freshness"] = json!(if current == Some(*base_revision) {
                "ready"
            } else {
                "stale"
            });
        }
        Ok(value)
    }
}
