//! Authenticated Live decisions over an exact, immutable proposal.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::{Value, json};

use super::{Tool, ToolContext, ToolKind, object_schema, parse_args};
use crate::error::{ErrorCode, McpError, ToolError, ToolFailure};
use crate::history::{DecisionActor, ProposalState};
use crate::proposal::ProposalId;

pub(super) struct ProposalAccept;
pub(super) struct ProposalReject;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(Debug)]
pub(crate) struct AcceptArgs {
    pub(crate) proposal_id: u64,
    pub(crate) expected_plan_hash: String,
    expected_base_revisions: BTreeMap<String, u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RejectArgs {
    proposal_id: u64,
    expected_plan_hash: String,
    reason: String,
}

impl Tool for ProposalAccept {
    fn name(&self) -> &'static str {
        "proposal_accept"
    }

    fn description(&self) -> &'static str {
        "Accept a pending proposal from another principal after reading its complete diff.          Pass the exact plan_hash and base_revisions returned by proposal_read."
    }

    fn input_schema(&self) -> Value {
        let mut properties = decision_properties();
        properties["expected_base_revisions"] = json!({
            "type": "object", "additionalProperties": {"type": "integer", "minimum": 0}
        });
        object_schema(
            properties,
            &[
                "proposal_id",
                "expected_plan_hash",
                "expected_base_revisions",
            ],
        )
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Approval
    }

    fn live_only(&self) -> bool {
        true
    }

    fn reviewer_only(&self) -> bool {
        true
    }

    fn call(&self, ctx: &mut ToolContext<'_>, args: Value) -> Result<Value, ToolError> {
        let args: AcceptArgs = parse_args(args)?;
        let (id, actor) = authorize_accept(ctx, &args)?;
        ctx.proposals
            .accept(
                &mut ctx.gate,
                id,
                &args.expected_plan_hash,
                actor,
                ctx.agent_changes,
            )
            .map_err(decision_error)?;
        ctx.review_reads.finish(id);
        result(ctx, id)
    }
}

pub(crate) fn authorize_accept(
    ctx: &ToolContext<'_>,
    args: &AcceptArgs,
) -> Result<(ProposalId, DecisionActor), ToolFailure> {
    let id = ProposalId::new(args.proposal_id);
    let actor = reviewer(ctx, id)?;
    let proposal = pending(ctx, id, &args.expected_plan_hash)?;
    if proposal.review.base_revisions != args.expected_base_revisions {
        return Err(ToolFailure::new(
            ErrorCode::RevisionConflict,
            "expected_base_revisions do not match the captured plan",
        ));
    }
    let session = ctx.owner.session.ok_or_else(reviewer_required)?;
    if !ctx
        .review_reads
        .is_complete(session, id, &args.expected_plan_hash)
    {
        return Err(ToolFailure::new(
            ErrorCode::ReviewIncomplete,
            "read every page of the exact proposal in order before accepting it",
        ));
    }
    Ok((id, actor))
}

impl Tool for ProposalReject {
    fn name(&self) -> &'static str {
        "proposal_reject"
    }

    fn description(&self) -> &'static str {
        "Reject another principal's exact plan and record a reason, including when the plan is stale."
    }

    fn input_schema(&self) -> Value {
        let mut properties = decision_properties();
        properties["reason"] = json!({"type": "string", "minLength": 1, "maxLength": 1024});
        object_schema(properties, &["proposal_id", "expected_plan_hash", "reason"])
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Approval
    }

    fn live_only(&self) -> bool {
        true
    }

    fn reviewer_only(&self) -> bool {
        true
    }

    fn call(&self, ctx: &mut ToolContext<'_>, args: Value) -> Result<Value, ToolError> {
        let args: RejectArgs = parse_args(args)?;
        let id = ProposalId::new(args.proposal_id);
        let actor = reviewer(ctx, id)?;
        pending(ctx, id, &args.expected_plan_hash)?;
        if args.reason.len() > 1024 || args.reason.trim().is_empty() {
            return Err(ToolFailure::new(
                ErrorCode::InvalidArgument,
                "a rejection reason must have content and use at most 1024 UTF-8 bytes",
            )
            .into());
        }
        ctx.proposals
            .reject(id, actor, Some(json!({"reason": args.reason})))
            .map_err(decision_error)?;
        ctx.review_reads.finish(id);
        result(ctx, id)
    }
}

fn decision_properties() -> Value {
    json!({
        "proposal_id": { "type": "integer", "minimum": 0 },
        "expected_plan_hash": { "type": "string", "pattern": "^[a-f0-9]{64}$" },
    })
}

fn reviewer_required() -> ToolFailure {
    ToolFailure::new(
        ErrorCode::ReviewerRequired,
        "this tool requires a registered Live Reviewer",
    )
}

fn reviewer(ctx: &ToolContext<'_>, id: ProposalId) -> Result<DecisionActor, ToolFailure> {
    let principal = ctx
        .owner
        .principal
        .as_deref()
        .filter(|_| ctx.reviewer)
        .ok_or_else(reviewer_required)?;
    let record = ctx.proposals.record(id).ok_or_else(|| missing(id))?;
    let author = record.author_principal().ok_or_else(|| {
        ToolFailure::new(
            ErrorCode::AuthorIdentityRequired,
            "a proposal from an unregistered Author needs a human decision",
        )
    })?;
    if author == principal {
        return Err(ToolFailure::new(
            ErrorCode::SelfReviewForbidden,
            "the proposal was submitted by this principal",
        ));
    }
    if record.state() != ProposalState::Pending {
        return Err(ToolFailure::new(
            ErrorCode::AlreadyResolved,
            "this proposal already has a decision",
        )
        .with("proposal", record.to_value()));
    }
    Ok(DecisionActor::Reviewer {
        principal: principal.to_owned(),
        client: ctx.client.to_owned(),
    })
}

fn pending<'a>(
    ctx: &'a ToolContext<'_>,
    id: ProposalId,
    expected_hash: &str,
) -> Result<&'a crate::proposal::PendingAgentProposal, ToolFailure> {
    let proposal = ctx.proposals.get(id).ok_or_else(|| missing(id))?;
    if proposal.plan_hash() != expected_hash {
        return Err(decision_error(McpError::PlanHashMismatch(id)));
    }
    Ok(proposal)
}

fn missing(id: ProposalId) -> ToolFailure {
    ToolFailure::new(
        ErrorCode::NotFound,
        format!("no accessible proposal {}", id.get()),
    )
}

pub(crate) fn result(ctx: &ToolContext<'_>, id: ProposalId) -> Result<Value, ToolError> {
    Ok(ctx
        .proposals
        .record(id)
        .ok_or_else(|| missing(id))?
        .to_value())
}

pub(crate) fn decision_error(error: McpError) -> ToolFailure {
    match error {
        McpError::ProposalNotFound(id) => missing(id),
        McpError::PlanHashMismatch(_) => {
            ToolFailure::new(ErrorCode::PlanHashMismatch, error.to_string())
        }
        McpError::Apply(error) => error,
        _ => ToolFailure::new(ErrorCode::ReviewUnavailable, error.to_string()),
    }
}
