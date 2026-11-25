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
    #[serde(default = "default_update_links")]
    update_links: bool,
}

const fn default_update_links() -> bool {
    true
}

impl Tool for DocRename {
    fn name(&self) -> &'static str {
        "doc_rename"
    }

    fn description(&self) -> &'static str {
        "Rename or move a Markdown document. By default, also plan exact CST destination updates \
         for every incoming and moved-document outgoing link. The proposal includes every affected \
         path and edit. Pass update_links=false to move only the directory entry."
    }

    fn input_schema(&self) -> Value {
        object_schema(
            json!({
                "from_path": { "type": "string" },
                "to_path": { "type": "string" },
                "update_links": { "type": "boolean", "default": true },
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
            // Reconcile the source through the same gate even when no incoming
            // link changes: an unresolved dirty/disk divergence must not move.
            gate.open(from.as_str())?;
            let references = if args.update_links {
                Some(gate.workspace.plan_rename_references(&from, &to)?)
            } else {
                gate.workspace.check_rename(&from, &to)?;
                None
            };
            Ok(ProposalAction::Rename {
                from,
                to,
                references,
            })
        })
    }
}
