//! `doc_create`: a new Markdown file, or a whole-text replacement of an
//! existing one.

use pica_buffer::{BufferOffset, TextEdit};
use serde::Deserialize;
use serde_json::Value;

use super::{Tool, ToolContext, ToolKind, parse_args};
use crate::error::{ErrorCode, ToolError, ToolFailure};
use crate::policy;
use crate::proposal::ProposalAction;
use crate::revision::RevisionToken;

pub(super) struct DocCreate;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    path: String,
    content: String,
    #[serde(default)]
    overwrite: bool,
    expected_revision: Option<u64>,
}

impl Tool for DocCreate {
    fn name(&self) -> &'static str {
        "doc_create"
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Write
    }

    fn call(&self, ctx: &mut ToolContext<'_>, args: Value) -> Result<Value, ToolError> {
        let args: Args = parse_args(args)?;
        policy::submit(ctx, |gate| {
            let path = gate.workspace.resolve(&args.path)?;
            gate.check_new_target(&path)?;
            let exists = std::fs::symlink_metadata(gate.workspace.absolute(&path)).is_ok();
            if exists && args.overwrite {
                let expected = args.expected_revision.ok_or_else(|| {
                    ToolFailure::new(
                        ErrorCode::InvalidArgument,
                        "expected_revision is required to overwrite an existing document",
                    )
                })?;
                let opened = gate.open_expecting(&args.path, RevisionToken::new(expected))?;
                let end = gate.session(opened.id)?.text().end();
                let replace = TextEdit::replace(BufferOffset::ZERO..end, args.content.clone());
                return gate.edits_action(&opened, vec![replace]);
            }
            gate.workspace.check_create(&path)?;
            Ok(ProposalAction::Create {
                path,
                content: args.content,
            })
        })
    }
}
