//! `doc_rename`: move a Markdown file.

use serde::Deserialize;
use serde_json::{Value, json};

use super::{Tool, ToolContext, ToolKind, object_schema, parse_args};
use crate::error::ToolError;
use crate::policy;
use crate::proposal::ProposalAction;

pub(super) struct DocRename;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    from_path: String,
    to_path: String,
}

impl Tool for DocRename {
    fn name(&self) -> &'static str {
        "doc_rename"
    }

    fn description(&self) -> &'static str {
        "Rename or move a Markdown document. An open document follows the move and keeps \
         its revision. Links to the document are not updated."
    }

    fn input_schema(&self) -> Value {
        object_schema(
            json!({
                "from_path": { "type": "string" },
                "to_path": { "type": "string" },
            }),
            &["from_path", "to_path"],
        )
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Write
    }

    fn call(&self, ctx: &mut ToolContext<'_>, args: Value) -> Result<Value, ToolError> {
        let args: Args = parse_args(args)?;
        policy::submit(ctx, |gate| {
            let from = gate.workspace.resolve(&args.from_path)?;
            let to = gate.workspace.resolve(&args.to_path)?;
            gate.check_existing_source(&from)?;
            gate.check_new_target(&to)?;
            gate.workspace.check_rename(&from, &to)?;
            Ok(ProposalAction::Rename { from, to })
        })
    }
}
