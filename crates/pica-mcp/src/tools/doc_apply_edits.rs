//! `doc_apply_edits`: several replacements as one atomic transaction.

use serde::Deserialize;
use serde_json::Value;

use super::{Tool, ToolContext, ToolKind, parse_args};
use crate::convert::{self, EditArg};
use crate::error::ToolError;
use crate::policy;
use crate::revision::RevisionToken;
use crate::sections::TrackedBlockRef;

pub(super) struct DocApplyEdits;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    path: String,
    #[serde(default)]
    expected_revision: Option<u64>,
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
        convert::validate_edit_args(&args.edits)?;
        if args.expected_revision.is_none() && !convert::all_block_ref_addressed(&args.edits) {
            return Err(ToolError::InvalidParams(
                "expected_revision is required unless all edits use block_ref".to_owned(),
            ));
        }
        let mut tracked_refs: Vec<TrackedBlockRef> = Vec::new();
        let mut result = policy::submit(ctx, |gate| {
            let opened = match args.expected_revision {
                Some(rev) => gate.open_expecting(&args.path, RevisionToken::new(rev))?,
                None => gate.open(&args.path)?,
            };
            let resolved = convert::resolve_edits(gate.session(opened.id)?, &args.edits)?;
            tracked_refs = resolved.tracked_refs;
            gate.edits_action(&opened, resolved.edits)
        })?;
        if !tracked_refs.is_empty()
            && let Some(obj) = result.as_object_mut()
        {
            obj.insert(
                "tracked_refs".to_owned(),
                Value::Array(tracked_refs.iter().map(TrackedBlockRef::to_value).collect()),
            );
        }
        Ok(result)
    }
}
