//! `doc_rename`: move a Markdown file.

use serde::Deserialize;
use serde_json::{Value, json};

use super::{Tool, ToolContext, ToolKind, object_schema, parse_args};
use pica_workspace::{RenameReferences, WorkspacePath};

use crate::error::{ErrorCode, ToolError, ToolFailure};
use crate::policy;
use crate::proposal::ProposalAction;

pub(super) struct DocRename;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Args {
    from_path: String,
    to_path: String,
    #[serde(default = "default_update_links")]
    update_links: bool,
    #[serde(default)]
    pub(crate) allow_incomplete: bool,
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
         path and edit. Pass update_links=false to move only the directory entry. If some visible \
         Markdown files cannot be read, the plan is incomplete and refused unless \
         allow_incomplete=true."
    }

    fn input_schema(&self) -> Value {
        object_schema(
            json!({
                "from_path": { "type": "string" },
                "to_path": { "type": "string" },
                "update_links": { "type": "boolean", "default": true },
                "allow_incomplete": { "type": "boolean", "default": false },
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
            let (opened, to) = prepare_source(gate, &args)?;
            let from = opened.path;
            let references = if args.update_links {
                let plan = gate.workspace.plan_rename_references(&from, &to)?;
                Some(accept_plan(plan, args.allow_incomplete)?)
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

pub(crate) fn prepare_source(
    gate: &mut crate::gate::DocGate<'_>,
    args: &Args,
) -> Result<(crate::gate::Opened, WorkspacePath), ToolFailure> {
    let from = gate.workspace.resolve(&args.from_path)?;
    let to = gate.workspace.resolve(&args.to_path)?;
    gate.check_existing_source(&from)?;
    gate.check_new_target(&to)?;
    let opened = gate.open(from.as_str())?;
    Ok((opened, to))
}

pub(crate) fn accept_plan(
    plan: RenameReferences,
    allow_incomplete: bool,
) -> Result<RenameReferences, ToolFailure> {
    if plan.is_complete() {
        Ok(plan)
    } else if allow_incomplete {
        Ok(plan.allow_incomplete())
    } else {
        Err(incomplete_plan(&plan))
    }
}

/// The refusal of a plan that could not scan every visible Markdown file.
fn incomplete_plan(plan: &RenameReferences) -> ToolFailure {
    let skipped: Vec<&str> = plan.skipped().iter().map(WorkspacePath::as_str).collect();
    ToolFailure::new(
        ErrorCode::InvalidArgument,
        "the reference plan is incomplete because some Markdown files could not be read; \
         fix them or pass allow_incomplete=true to rename without updating their links",
    )
    .with("skipped", skipped)
}
