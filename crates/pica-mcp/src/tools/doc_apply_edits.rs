//! `doc_apply_edits`: several replacements as one atomic transaction.

use serde::Deserialize;
use serde_json::{Value, json};

use super::{Tool, ToolContext, ToolKind, object_schema, parse_args};
use crate::convert::{self, EditArg};
use crate::error::ToolError;
use crate::policy;
use crate::revision::RevisionToken;

pub(super) struct DocApplyEdits;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    path: String,
    expected_revision: u64,
    edits: Vec<EditArg>,
}

impl Tool for DocApplyEdits {
    fn name(&self) -> &'static str {
        "doc_apply_edits"
    }

    fn description(&self) -> &'static str {
        "Replace ranges of a document as one atomic, undoable transaction. Edits are in the \
         coordinates of the text at expected_revision (from doc_read), may be given in any \
         order and must not overlap. A range is either {start, end} UTF-8 byte offsets or \
         {start: {line, column}, end: {line, column}} with a 1-based line and a 0-based UTF-8 \
         byte column. Fails with REVISION_CONFLICT if the document changed."
    }

    fn input_schema(&self) -> Value {
        let point = json!({
            "type": "object",
            "properties": {
                "line": { "type": "integer", "minimum": 1 },
                "column": { "type": "integer", "minimum": 0 },
            },
            "required": ["line", "column"],
            "additionalProperties": false,
        });
        let range = json!({
            "oneOf": [
                {
                    "type": "object",
                    "properties": {
                        "start": { "type": "integer", "minimum": 0 },
                        "end": { "type": "integer", "minimum": 0 },
                    },
                    "required": ["start", "end"],
                    "additionalProperties": false,
                },
                {
                    "type": "object",
                    "properties": { "start": point, "end": point },
                    "required": ["start", "end"],
                    "additionalProperties": false,
                },
            ],
        });
        object_schema(
            json!({
                "path": { "type": "string", "description": "Workspace-relative document path." },
                "expected_revision": { "type": "integer", "minimum": 0 },
                "edits": {
                    "type": "array",
                    "minItems": 1,
                    "items": {
                        "type": "object",
                        "properties": {
                            "range": range,
                            "replacement": { "type": "string" },
                        },
                        "required": ["range", "replacement"],
                        "additionalProperties": false,
                    },
                },
            }),
            &["path", "expected_revision", "edits"],
        )
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Write
    }

    fn call(&self, ctx: &mut ToolContext<'_>, args: Value) -> Result<Value, ToolError> {
        let args: Args = parse_args(args)?;
        if args.edits.is_empty() {
            return Err(ToolError::InvalidParams(
                "edits must contain at least one edit".to_owned(),
            ));
        }
        policy::submit(ctx, |gate| {
            let opened =
                gate.open_expecting(&args.path, RevisionToken::new(args.expected_revision))?;
            let edits = convert::to_text_edits(gate.session(opened.id)?.text(), &args.edits)?;
            gate.edits_action(&opened, edits)
        })
    }
}
