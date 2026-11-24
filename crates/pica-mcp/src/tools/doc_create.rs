//! `doc_create`: a new Markdown file.

use serde::Deserialize;
use serde_json::{Value, json};

use super::{Tool, ToolContext, ToolKind, object_schema, parse_args};
use crate::error::{ErrorCode, ToolError, ToolFailure};
use crate::policy;
use crate::proposal::ProposalAction;

pub(super) struct DocCreate;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    path: String,
    content: String,
    #[serde(default)]
    overwrite: bool,
}

impl Tool for DocCreate {
    fn name(&self) -> &'static str {
        "doc_create"
    }

    fn description(&self) -> &'static str {
        "Create a Markdown document (.md or .markdown), with missing parent directories. \
         An open document is never overwritten; edit it with doc_apply_edits."
    }

    fn input_schema(&self) -> Value {
        object_schema(
            json!({
                "path": { "type": "string", "description": "Workspace-relative Markdown path." },
                "content": { "type": "string" },
                "overwrite": { "type": "boolean", "default": false },
            }),
            &["path", "content"],
        )
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Write
    }

    fn call(&self, ctx: &mut ToolContext<'_>, args: Value) -> Result<Value, ToolError> {
        let args: Args = parse_args(args)?;
        policy::submit(ctx, |workspace| {
            let path = workspace.resolve(&args.path)?;
            if !path.is_markdown() {
                return Err(ToolFailure::new(
                    ErrorCode::InvalidArgument,
                    "only Markdown paths (.md, .markdown) can be created",
                ));
            }
            policy::validate_create(workspace, &path, args.overwrite)?;
            Ok(ProposalAction::Create {
                path,
                content: args.content,
                overwrite: args.overwrite,
            })
        })
    }
}
