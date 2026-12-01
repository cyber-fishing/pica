//! `proposal_get`: the author's read-only view of how its own proposal ended.

use serde::Deserialize;
use serde_json::{Value, json};

use super::{Tool, ToolContext, ToolKind, object_schema, parse_args};
use crate::error::{ErrorCode, ToolError, ToolFailure};
use crate::gate::DocGate;
use crate::history::ProposalRecord;
use crate::proposal::{ProposalId, ProposalStore};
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
        "Look up an authorized review proposal by proposal_id, with its state, revision freshness, \
         plan hash, timestamps and final result. Authors can poll their own proposals."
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
        let record = ctx
            .proposals
            .record(id)
            .filter(|record| {
                if ctx.reviewer {
                    record.can_be_reviewed_by(&ctx.owner)
                } else {
                    record.belongs_to(&ctx.owner)
                }
            })
            .ok_or_else(|| {
                ToolFailure::new(
                    ErrorCode::NotFound,
                    format!("no accessible proposal {}", args.proposal_id),
                )
            })?;
        Ok(summary(record, &mut ctx.gate, ctx.proposals))
    }
}

pub(super) fn summary(
    record: &ProposalRecord,
    gate: &mut DocGate<'_>,
    proposals: &ProposalStore,
) -> Value {
    let mut value = record.to_value();
    if let Some(proposal) = proposals.get(record.id()) {
        let status = McpServer::review_status(gate.workspace, gate.ledger, proposal);
        value["freshness"] = json!(status.as_str());
    }
    value
}
