//! `doc_outline`: the headings of a document with slugs and section ranges.

use serde::Deserialize;
use serde_json::{Value, json};

use super::{Tool, ToolContext, ToolKind, object_schema, parse_args};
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

    fn description(&self) -> &'static str {
        "List a document's headings from its syntax tree: level, plain-text title, unique slug, \
         byte ranges (heading, title, and section_range running to the next heading of the \
         same or a higher level or the document end), and the 1-based line. Use a slug with \
         doc_read or doc_edit_section."
    }

    fn input_schema(&self) -> Value {
        object_schema(
            json!({ "path": { "type": "string", "description": "Workspace-relative document path." } }),
            &["path"],
        )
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
