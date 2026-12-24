//! `doc_apply_lint_fixes`: apply every preferred workspace lint (or safe
//! diagnostic) fix at once.

use pica_markdown::{DiagnosticSet, preferred_lint_edits};
use pica_workspace::safe_workspace_fix_edits;
use serde::Deserialize;
use serde_json::Value;

use super::{Tool, ToolContext, ToolKind, parse_args};
use crate::error::{ErrorCode, ToolError, ToolFailure};
use crate::policy;
use crate::revision::RevisionToken;
use crate::verify_support::{matches_filters, parse_severity, resolve_block_ref};

pub(super) struct DocApplyLintFixes;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    path: String,
    #[serde(default)]
    expected_revision: Option<u64>,
    #[serde(default)]
    include_safe_structural: bool,
    #[serde(default)]
    block_ref: Option<String>,
    #[serde(default)]
    rules: Option<Vec<String>>,
    #[serde(default)]
    severity: Option<String>,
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
        let min_severity = args
            .severity
            .as_deref()
            .map(parse_severity)
            .transpose()
            .map_err(ToolError::InvalidParams)?;
        let rules = args.rules.unwrap_or_default();
        if args.expected_revision.is_none()
            && args.block_ref.is_none()
            && !args.include_safe_structural
        {
            return Err(ToolError::InvalidParams(
                "expected_revision is required".to_owned(),
            ));
        }
        policy::submit(ctx, |gate| {
            let opened = match args.expected_revision {
                Some(rev) => gate.open_expecting(&args.path, RevisionToken::new(rev))?,
                None => gate.open(&args.path)?,
            };
            let set = gate.diagnostics(opened.id)?;
            let doc = gate.session(opened.id)?;
            let block_span = if let Some(ref raw_ref) = args.block_ref {
                let block = resolve_block_ref(doc, raw_ref)?;
                Some(block.range)
            } else {
                None
            };
            let filtered: DiagnosticSet = set
                .into_iter()
                .filter(|diag| matches_filters(diag, block_span.as_ref(), &rules, min_severity))
                .collect();
            let edits = if args.include_safe_structural {
                safe_workspace_fix_edits(&filtered)
            } else {
                preferred_lint_edits(&filtered)
            }
            .map_err(|error| ToolFailure::new(ErrorCode::InvalidEdit, error.to_string()))?;
            if edits.is_empty() {
                return Err(ToolFailure::new(
                    ErrorCode::QuickfixNotFound,
                    "the document has no available safe fixes at this revision",
                ));
            }
            gate.edits_action(&opened, edits)
        })
    }
}
