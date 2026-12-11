//! `doc_apply_edits`: several replacements as one atomic transaction.

use serde::Deserialize;
use serde_json::Value;

use super::{Tool, ToolContext, ToolKind, parse_args};
use crate::convert::{self, EditArg};
use crate::error::ToolError;
use crate::policy;
use crate::revision::RevisionToken;

pub(super) struct DocApplyEdits;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    path: String,
    expected_revision: u64,
    edits: Vec<EditArg>,
}

impl Tool for DocApplyEdits {
    fn name(&self) -> &'static str {
        "doc_apply_edits"
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Write
    }

    fn call(&self, ctx: &mut ToolContext<'_>, args: Value) -> Result<Value, ToolError> {
        let args: Args = parse_args(args)?;
        if args.edits.is_empty() {
            return Err(ToolError::InvalidParams(
                "edits must contain at least one edit".to_owned(),
            ));
        }
        policy::submit(ctx, |gate| {
            let opened =
                gate.open_expecting(&args.path, RevisionToken::new(args.expected_revision))?;
            let edits = convert::to_text_edits(gate.session(opened.id)?.text(), &args.edits)?;
            gate.edits_action(&opened, edits)
        })
    }
}
