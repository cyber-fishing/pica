//! `doc_diagnostics`: the diagnostics of a document with their quick fixes.

use serde::Deserialize;
use serde_json::{Value, json};

use super::{Tool, ToolContext, ToolKind, object_schema, parse_args};
use crate::error::{ErrorCode, ToolError, ToolFailure};
use crate::sections::line_of;

pub(super) struct DocDiagnostics;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    path: String,
}

impl Tool for DocDiagnostics {
    fn name(&self) -> &'static str {
        "doc_diagnostics"
    }

    fn description(&self) -> &'static str {
        "List the structural, semantic, and configured style-lint diagnostics of a document at \
         its current revision: code, severity, span {start, end} in UTF-8 bytes, the 1-based \
         line, a message and the available fixes (each with a kind and its edits). Apply one \
         fix with doc_apply_quickfix, or all preferred VML fixes with doc_apply_lint_fixes."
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
        let set = ctx.gate.diagnostics(opened.id)?;
        let mut items = Vec::with_capacity(set.len());
        for diagnostic in &set {
            let mut value = serde_json::to_value(diagnostic).map_err(|error| {
                ToolFailure::new(
                    ErrorCode::Internal,
                    format!("cannot serialise a diagnostic: {error}"),
                )
            })?;
            if let Some(object) = value.as_object_mut() {
                object.insert(
                    "line".to_owned(),
                    json!(line_of(document, diagnostic.span.start)),
                );
            }
            items.push(value);
        }
        Ok(json!({
            "path": opened.path.as_str(),
            "revision": opened.revision.get(),
            "diagnostics": items,
        }))
    }
}
