//! `doc_apply_lint_fixes`: apply every preferred workspace lint fix at once.

use pica_markdown::preferred_lint_edits;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Tool, ToolContext, ToolKind, object_schema, parse_args};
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

    fn description(&self) -> &'static str {
        "Apply the preferred fix for every VML lint in one document as one atomic, undoable \
         transaction. Only the named document is changed; structural VMD findings are left \
         alone. Diagnostics and edits are recomputed at expected_revision. In review_required \
         mode the complete edit batch is stored for human review; auto_apply commits and saves \
         it with agent attribution. Fails with REVISION_CONFLICT when the document changed and \
         QUICKFIX_NOT_FOUND when no lint fix is available."
    }

    fn input_schema(&self) -> Value {
        object_schema(
            json!({
                "path": { "type": "string", "description": "Workspace-relative document path." },
                "expected_revision": { "type": "integer", "minimum": 0 },
            }),
            &["path", "expected_revision"],
        )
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
