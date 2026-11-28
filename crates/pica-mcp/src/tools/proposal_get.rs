//! `proposal_get`: the author's read-only view of how its own proposal ended.

use serde::Deserialize;
use serde_json::{Value, json};

use super::{Tool, ToolContext, ToolKind, object_schema, parse_args};
use crate::error::{ErrorCode, ToolError, ToolFailure};
use crate::proposal::ProposalId;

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
         partially_applied, rejected), base revision, plan hash and timestamps. Read-only; only \
         the human can accept or reject."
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
        ctx.proposals
            .record(ProposalId::new(args.proposal_id))
            .filter(|record| record.client == ctx.client)
            .map(|record| record.to_value())
            .ok_or_else(|| {
                ToolFailure::new(
                    ErrorCode::NotFound,
                    format!("no proposal {} from this client", args.proposal_id),
                )
                .into()
            })
    }
}
