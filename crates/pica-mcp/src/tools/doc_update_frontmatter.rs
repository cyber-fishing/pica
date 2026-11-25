//! `doc_update_frontmatter`: revision-checked semantic metadata edits.

use pica_editor::frontmatter_rewrite;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{Tool, ToolContext, ToolKind, object_schema, parse_args};
use crate::error::{ErrorCode, ToolError, ToolFailure};
use crate::policy;
use crate::revision::RevisionToken;

pub(super) struct DocUpdateFrontmatter;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    path: String,
    expected_revision: u64,
    #[serde(default)]
    patch: Map<String, Value>,
    #[serde(default)]
    remove_keys: Vec<String>,
}

impl Tool for DocUpdateFrontmatter {
    fn name(&self) -> &'static str {
        "doc_update_frontmatter"
    }

    fn description(&self) -> &'static str {
        "Recursively merge frontmatter keys and remove top-level keys through one revision-checked, \
         undoable transaction. Existing TOML stays TOML; new blocks use YAML. The Markdown body \
         is not edited, and malformed existing metadata is never discarded."
    }

    fn input_schema(&self) -> Value {
        object_schema(
            json!({
                "path": { "type": "string" },
                "expected_revision": { "type": "integer", "minimum": 1 },
                "patch": { "type": "object", "additionalProperties": true },
                "remove_keys": { "type": "array", "items": { "type": "string" } }
            }),
            &["path", "expected_revision"],
        )
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Write
    }

    fn call(&self, ctx: &mut ToolContext<'_>, args: Value) -> Result<Value, ToolError> {
        let args: Args = parse_args(args)?;
        policy::submit(ctx, |gate| {
            let opened =
                gate.open_expecting(&args.path, RevisionToken::new(args.expected_revision))?;
            let document = gate.session(opened.id)?;
            let edit = frontmatter_rewrite(
                document.syntax(),
                document.text(),
                &args.patch,
                &args.remove_keys,
            )?
            .ok_or_else(|| {
                ToolFailure::new(
                    ErrorCode::InvalidArgument,
                    "patch and remove_keys cannot both be empty",
                )
            })?;
            gate.edits_action(&opened, vec![edit])
        })
    }
}
