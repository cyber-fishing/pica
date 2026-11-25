//! Live-only active-editor context and navigation tools.

use pica_buffer::BufferOffset;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::{ErrorCode, ToolError, ToolFailure};
use crate::live::RevealRequest;
use crate::sections::locate;
use crate::tools::{Tool, ToolContext, ToolKind, object_schema, parse_args};

pub(crate) struct EditorGetContext;
pub(crate) struct EditorReveal;

impl Tool for EditorGetContext {
    fn name(&self) -> &'static str {
        "editor_get_context"
    }

    fn description(&self) -> &'static str {
        "Read the Live desktop's active path, revision, cursor/selection, selected Markdown, \
         containing heading slug and visible line range. Returns null without an active editor."
    }

    fn input_schema(&self) -> Value {
        object_schema(json!({}), &[])
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Read
    }

    fn live_only(&self) -> bool {
        true
    }

    fn call(&self, ctx: &mut ToolContext<'_>, args: Value) -> Result<Value, ToolError> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Empty {}
        parse_args::<Empty>(args)?;
        Ok(ctx.editor_context.clone().unwrap_or(Value::Null))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RevealArgs {
    path: String,
    section_slug: Option<String>,
    offset: Option<usize>,
}

impl Tool for EditorReveal {
    fn name(&self) -> &'static str {
        "editor_reveal"
    }

    fn description(&self) -> &'static str {
        "Open a Markdown document in the Live desktop and reveal a UTF-8 buffer offset or a \
         heading slug. The offset and section_slug are mutually exclusive."
    }

    fn input_schema(&self) -> Value {
        object_schema(
            json!({
                "path": {"type": "string"},
                "section_slug": {"type": "string"},
                "offset": {"type": "integer", "minimum": 0},
            }),
            &["path"],
        )
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Read
    }

    fn live_only(&self) -> bool {
        true
    }

    fn call(&self, ctx: &mut ToolContext<'_>, args: Value) -> Result<Value, ToolError> {
        let args: RevealArgs = parse_args(args)?;
        if args.offset.is_some() && args.section_slug.is_some() {
            return Err(ToolFailure::new(
                ErrorCode::InvalidArgument,
                "offset and section_slug are mutually exclusive",
            )
            .into());
        }
        let opened = ctx.gate.open(&args.path)?;
        let document = ctx.gate.session(opened.id)?;
        let offset = if let Some(slug) = args.section_slug {
            locate(document, &slug)?.range.start
        } else if let Some(offset) = args.offset {
            BufferOffset::new(offset)
        } else {
            BufferOffset::ZERO
        };
        document.text().check_offset(offset).map_err(|error| {
            ToolFailure::new(
                ErrorCode::InvalidArgument,
                format!("invalid offset: {error}"),
            )
        })?;
        *ctx.pending_reveal = Some(RevealRequest {
            path: opened.path.clone(),
            offset,
        });
        Ok(json!({
            "path": opened.path.to_string(),
            "revision": opened.revision.get(),
            "offset": offset.get(),
            "revealed": true,
        }))
    }
}
