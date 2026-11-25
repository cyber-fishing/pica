//! `doc_frontmatter`: parsed leading YAML/TOML metadata.

use pica_editor::frontmatter_metadata;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Tool, ToolContext, ToolKind, object_schema, parse_args};
use crate::error::ToolError;

pub(super) struct DocFrontmatter;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    path: String,
}

impl Tool for DocFrontmatter {
    fn name(&self) -> &'static str {
        "doc_frontmatter"
    }

    fn description(&self) -> &'static str {
        "Return the leading closed YAML/TOML frontmatter as structured JSON, with the document's \
         opaque revision. Missing, unclosed, malformed and non-map frontmatter returns null."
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
        let document = ctx.gate.session(opened.id)?;
        let metadata = frontmatter_metadata(document.syntax(), document.text());
        Ok(json!({
            "path": opened.path.as_str(),
            "revision": opened.revision.get(),
            "frontmatter": metadata,
        }))
    }
}
