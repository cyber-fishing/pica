//! `doc_apply_lint_fixes`: apply every preferred workspace lint fix at once.

use pica_markdown::preferred_lint_edits;
use serde::Deserialize;
use serde_json::Value;

use super::{Tool, ToolContext, ToolKind, parse_args};
use crate::error::{ErrorCode, ToolError, ToolFailure};
use crate::policy;
use crate::revision::RevisionToken;

pub(super) struct DocApplyLintFixes;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    path: String,
    expected_revision: u64,
}

impl Tool for DocApplyLintFixes {
    fn name(&self) -> &'static str {
        "doc_apply_lint_fixes"
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Write
    }

    fn call(&self, ctx: &mut ToolContext<'_>, args: Value) -> Result<Value, ToolError> {
        let args: Args = parse_args(args)?;
        policy::submit(ctx, |gate| {
            let opened =
                gate.open_expecting(&args.path, RevisionToken::new(args.expected_revision))?;
            let set = gate.diagnostics(opened.id)?;
            let edits = preferred_lint_edits(&set)
                .map_err(|error| ToolFailure::new(ErrorCode::InvalidEdit, error.to_string()))?;
            if edits.is_empty() {
                return Err(ToolFailure::new(
                    ErrorCode::QuickfixNotFound,
                    "the document has no available lint fixes at this revision",
                ));
            }
            gate.edits_action(&opened, edits)
        })
    }
}
