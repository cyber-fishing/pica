//! `doc_backlinks`: the local incoming and outgoing link graph.

use serde::Deserialize;
use serde_json::Value;

use super::{Tool, ToolContext, ToolKind, parse_args};
use crate::error::ToolError;
use crate::views::backlinks_value;

pub(super) struct DocBacklinks;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    path: String,
}

pub(crate) fn parse_path(args: Value) -> Result<String, ToolError> {
    Ok(parse_args::<Args>(args)?.path)
}

impl Tool for DocBacklinks {
    fn name(&self) -> &'static str {
        "doc_backlinks"
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Read
    }

    fn call(&self, ctx: &mut ToolContext<'_>, args: Value) -> Result<Value, ToolError> {
        let opened = ctx.gate.open(&parse_path(args)?)?;
        let index = ctx.gate.workspace.workspace_index();
        Ok(backlinks_value(&opened.path, opened.revision, &index))
    }
}
