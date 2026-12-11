//! `doc_apply_quickfix`: apply one fix of one diagnostic.

use serde::Deserialize;
use serde_json::Value;

use super::{Tool, ToolContext, ToolKind, parse_args};
use crate::convert::SpanArg;
use crate::error::{ErrorCode, ToolError, ToolFailure};
use crate::policy;
use crate::revision::RevisionToken;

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

    fn kind(&self) -> ToolKind {
        ToolKind::Write
    }

    fn call(&self, ctx: &mut ToolContext<'_>, args: Value) -> Result<Value, ToolError> {
        let args: Args = parse_args(args)?;
        policy::submit(ctx, |gate| {
            let opened =
                gate.open_expecting(&args.path, RevisionToken::new(args.expected_revision))?;
            let span = args.span.range()?;
            let set = gate.diagnostics(opened.id)?;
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
            gate.edits_action(&opened, edits)
        })
    }
}
