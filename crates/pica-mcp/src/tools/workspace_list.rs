//! `workspace_list`: the immediate children of a directory.

use pica_workspace::EntryKind;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Tool, ToolContext, ToolKind, object_schema, parse_args};
use crate::error::ToolError;

pub(super) struct WorkspaceList;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    dir: Option<String>,
}

impl Tool for WorkspaceList {
    fn name(&self) -> &'static str {
        "workspace_list"
    }

    fn description(&self) -> &'static str {
        "List the immediate children of a workspace directory (the root by default): \
         directories first, then files."
    }

    fn input_schema(&self) -> Value {
        object_schema(
            json!({ "dir": { "type": "string", "description": "Workspace-relative directory." } }),
            &[],
        )
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Read
    }

    fn call(&self, ctx: &mut ToolContext<'_>, args: Value) -> Result<Value, ToolError> {
        let args: Args = parse_args(args)?;
        let dir = args
            .dir
            .as_deref()
            .map(|dir| ctx.gate.workspace.resolve(dir))
            .transpose()?;
        let entries: Vec<Value> = ctx
            .gate
            .workspace
            .list_dir(dir.as_ref())?
            .iter()
            .map(|entry| {
                let kind = match entry.kind {
                    EntryKind::Directory => "directory",
                    EntryKind::Markdown => "markdown",
                    EntryKind::Pdf => "pdf",
                    EntryKind::Other => "other",
                };
                json!({ "path": entry.path.as_str(), "name": entry.name, "kind": kind })
            })
            .collect();
        Ok(json!({ "entries": entries }))
    }
}
