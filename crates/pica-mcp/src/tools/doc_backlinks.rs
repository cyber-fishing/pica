//! `doc_backlinks`: the local incoming and outgoing link graph.

use serde::Deserialize;
use serde_json::{Value, json};

use super::{Tool, ToolContext, ToolKind, object_schema, parse_args};
use crate::error::ToolError;
use crate::views::backlinks_value;

pub(super) struct DocBacklinks;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    path: String,
}

impl Tool for DocBacklinks {
    fn name(&self) -> &'static str {
        "doc_backlinks"
    }

    fn description(&self) -> &'static str {
        "List incoming and outgoing workspace-local Markdown links and reference definitions, \
         including exact byte spans and valid/missing/invalid status, from one immutable index."
    }

    fn input_schema(&self) -> Value {
        object_schema(json!({ "path": { "type": "string" } }), &["path"])
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Read
    }

    fn call(&self, ctx: &mut ToolContext<'_>, args: Value) -> Result<Value, ToolError> {
        let args: Args = parse_args(args)?;
        let opened = ctx.gate.open(&args.path)?;
        let index = ctx.gate.workspace.workspace_index();
        Ok(backlinks_value(&opened.path, opened.revision, &index))
    }
}
