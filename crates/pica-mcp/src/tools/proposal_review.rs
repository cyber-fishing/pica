//! Reviewer discovery and exact, bounded reads of pending proposals.

use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{Tool, ToolContext, ToolKind, object_schema, parse_args};
use crate::error::{ErrorCode, McpError, ToolError, ToolFailure};
use crate::history::ProposalState;
use crate::preview::ProposalPreviewPage;
use crate::proposal::ProposalId;
use crate::server::McpServer;

const LIST_PAGE_SIZE: usize = 50;

pub(super) struct ProposalList;
pub(super) struct ProposalRead;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListArgs {
    path: Option<String>,
    author_principal: Option<String>,
    status: Option<ProposalState>,
    cursor: Option<String>,
}

impl Tool for ProposalList {
    fn name(&self) -> &'static str {
        "proposal_list"
    }

    fn description(&self) -> &'static str {
        "List Live review proposals, ordered by creation. Use next_cursor with the same filters to continue."
    }

    fn input_schema(&self) -> Value {
        object_schema(
            json!({
                "path": { "type": "string" },
                "author_principal": { "type": "string" },
                "status": { "enum": ["pending", "accepted", "partially_applied", "rejected"] },
                "cursor": { "type": "string" }
            }),
            &[],
        )
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Read
    }

    fn live_only(&self) -> bool {
        true
    }

    fn reviewer_only(&self) -> bool {
        true
    }

    fn call(&self, ctx: &mut ToolContext<'_>, args: Value) -> Result<Value, ToolError> {
        let args: ListArgs = parse_args(args)?;
        let path = args
            .path
            .as_deref()
            .map(|path| ctx.gate.workspace.resolve(path))
            .transpose()
            .map_err(ToolFailure::from)?;
        let filter = json!([
            path.as_ref().map(pica_workspace::WorkspacePath::as_str),
            args.author_principal,
            args.status.map(ProposalState::as_str)
        ]);
        let mut scope = Sha256::new();
        scope.update(ctx.gate.workspace.root().as_os_str().as_encoded_bytes());
        scope.update([0]);
        scope.update(ctx.owner.principal.as_deref().unwrap_or_default());
        scope.update([0]);
        scope.update(filter.to_string());
        let scope = crate::preview::hex_encode(&scope.finalize());
        let after = args
            .cursor
            .as_deref()
            .map(|cursor| list_cursor(cursor, &scope))
            .transpose()?;
        let mut matching = ctx.proposals.records().filter(|record| {
            after.is_none_or(|after| record.id().get() > after)
                && record.can_be_reviewed_by(&ctx.owner)
                && args
                    .author_principal
                    .as_deref()
                    .is_none_or(|principal| record.author_principal() == Some(principal))
                && args.status.is_none_or(|state| record.state() == state)
                && path.as_ref().is_none_or(|path| record.touches(path))
        });
        let page: Vec<_> = matching.by_ref().take(LIST_PAGE_SIZE).collect();
        let next_cursor = matching
            .next()
            .and_then(|_| page.last())
            .map(|record| format!("{scope}:{}", record.id().get()));
        Ok(json!({
            "proposals": page.iter().map(|record| super::proposal_get::summary(record, &mut ctx.gate, ctx.proposals)).collect::<Vec<_>>(),
            "next_cursor": next_cursor,
        }))
    }
}

fn list_cursor(cursor: &str, scope: &str) -> Result<u64, ToolFailure> {
    cursor
        .split_once(':')
        .filter(|(cursor_scope, _)| *cursor_scope == scope)
        .and_then(|(_, id)| id.parse().ok())
        .ok_or_else(|| ToolFailure::new(ErrorCode::InvalidArgument, "invalid proposal list cursor"))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadArgs {
    proposal_id: u64,
    cursor: Option<String>,
}

impl Tool for ProposalRead {
    fn name(&self) -> &'static str {
        "proposal_read"
    }

    fn description(&self) -> &'static str {
        "Read an exact Live proposal and one page of its immutable diff. Follow next_cursor until null."
    }

    fn input_schema(&self) -> Value {
        object_schema(
            json!({
                "proposal_id": { "type": "integer", "minimum": 0 },
                "cursor": { "type": "string" }
            }),
            &["proposal_id"],
        )
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Read
    }

    fn live_only(&self) -> bool {
        true
    }

    fn reviewer_only(&self) -> bool {
        true
    }

    fn call(&self, ctx: &mut ToolContext<'_>, args: Value) -> Result<Value, ToolError> {
        let args: ReadArgs = parse_args(args)?;
        let id = ProposalId::new(args.proposal_id);
        let proposal = ctx
            .proposals
            .get(id)
            .filter(|proposal| proposal.owner.can_be_reviewed_by(&ctx.owner))
            .ok_or_else(|| ToolFailure::new(ErrorCode::NotFound, "no such pending proposal"))?;
        let status = McpServer::review_status(ctx.gate.workspace, ctx.gate.ledger, proposal);
        let page = ProposalPreviewPage::build(proposal, status, args.cursor.as_deref()).map_err(
            |err| {
                let code = match err {
                    McpError::PreviewCursorMismatch(_) => ErrorCode::InvalidArgument,
                    _ => ErrorCode::ReviewUnavailable,
                };
                ToolFailure::new(code, err.to_string())
            },
        )?;
        if let Some(session) = ctx.owner.session {
            ctx.review_reads
                .observe(session, &page, args.cursor.as_deref());
        }
        Ok(page.to_value(proposal))
    }
}
