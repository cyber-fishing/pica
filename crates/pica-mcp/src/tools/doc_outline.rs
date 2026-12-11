//! `doc_outline`: the headings of a document with slugs and section ranges.

use serde::Deserialize;
use serde_json::Value;

use super::{Tool, ToolContext, ToolKind, parse_args};
use crate::error::ToolError;
use crate::sections::outline_value;

pub(super) struct DocOutline;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    path: String,
}

impl Tool for DocOutline {
    fn name(&self) -> &'static str {
        "doc_outline"
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Read
    }

    fn call(&self, ctx: &mut ToolContext<'_>, args: Value) -> Result<Value, ToolError> {
        let args: Args = parse_args(args)?;
        let opened = ctx.gate.open(&args.path)?;
        let document = ctx.gate.session(opened.id)?;
        Ok(outline_value(
            opened.path.as_str(),
            opened.revision,
            document,
        ))
    }
}
