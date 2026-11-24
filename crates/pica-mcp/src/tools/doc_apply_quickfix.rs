//! `doc_apply_quickfix`: apply one fix of one diagnostic.

use pica_buffer::Revision;
use pica_markdown::diagnostics;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Tool, ToolContext, ToolKind, object_schema, parse_args};
use crate::convert::SpanArg;
use crate::error::{ErrorCode, ToolError, ToolFailure};
use crate::policy;
use crate::proposal::ProposalAction;

pub(super) struct DocApplyQuickfix;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    path: String,
    expected_revision: u64,
    diagnostic_code: String,
    span: SpanArg,
    action_kind: String,
}

impl Tool for DocApplyQuickfix {
    fn name(&self) -> &'static str {
        "doc_apply_quickfix"
    }

    fn description(&self) -> &'static str {
        "Apply a diagnostic's quick fix as one atomic, undoable transaction. Name the diagnostic \
         by its code and exact span and the fix by its kind, all as listed by doc_diagnostics. \
         Diagnostics are recomputed at expected_revision; fails with QUICKFIX_NOT_FOUND when no \
         diagnostic with that code and span offers that kind, and with REVISION_CONFLICT if the \
         document changed."
    }

    fn input_schema(&self) -> Value {
        object_schema(
            json!({
                "path": { "type": "string", "description": "Workspace-relative document path." },
                "expected_revision": { "type": "integer", "minimum": 0 },
                "diagnostic_code": { "type": "string", "examples": ["VMD001"] },
                "span": {
                    "type": "object",
                    "properties": {
                        "start": { "type": "integer", "minimum": 0 },
                        "end": { "type": "integer", "minimum": 0 },
                    },
                    "required": ["start", "end"],
                    "additionalProperties": false,
                },
                "action_kind": { "type": "string", "examples": ["close_fence_at_end"] },
            }),
            &[
                "path",
                "expected_revision",
                "diagnostic_code",
                "span",
                "action_kind",
            ],
        )
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Write
    }

    fn call(&self, ctx: &mut ToolContext<'_>, args: Value) -> Result<Value, ToolError> {
        let args: Args = parse_args(args)?;
        policy::submit(ctx, |workspace| {
            let path = workspace.resolve(&args.path)?;
            let base_revision = Revision::new(args.expected_revision);
            let document = policy::document_at_revision(workspace, &path, base_revision)?;
            let span = args.span.range()?;
            let set = diagnostics(document.syntax(), document.text());
            let edits = set
                .iter()
                .filter(|diagnostic| {
                    diagnostic.code.as_str() == args.diagnostic_code && diagnostic.span == span
                })
                .flat_map(|diagnostic| &diagnostic.fixes)
                .find(|fix| fix.kind.as_str() == args.action_kind)
                .map(|fix| fix.edits.clone())
                .ok_or_else(|| {
                    ToolFailure::new(
                        ErrorCode::QuickfixNotFound,
                        format!(
                            "no {} diagnostic at {}..{} offers the fix {:?}",
                            args.diagnostic_code,
                            span.start.get(),
                            span.end.get(),
                            args.action_kind
                        ),
                    )
                })?;
            Ok(ProposalAction::Edits {
                path,
                base_revision,
                edits,
            })
        })
    }
}
