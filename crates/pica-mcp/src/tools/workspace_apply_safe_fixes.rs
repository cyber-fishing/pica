//! `workspace_apply_safe_fixes`: independently guarded stable repairs for a
//! selected set of workspace documents.

use std::collections::BTreeSet;

use pica_workspace::safe_workspace_fix_edits;
use serde::Deserialize;
use serde_json::{Value, json};

use super::workspace_diagnostics::file_error;
use super::{Tool, ToolContext, ToolKind, object_schema, parse_args};
use crate::error::{ErrorCode, ToolError, ToolFailure};
use crate::policy;
use crate::revision::RevisionToken;

const MAX_FILES: usize = 256;

pub(super) struct WorkspaceApplySafeFixes;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    files: Vec<FileArgs>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(Debug)]
pub(crate) struct FileArgs {
    pub(crate) path: String,
    pub(crate) expected_revision: u64,
}

impl Tool for WorkspaceApplySafeFixes {
    fn name(&self) -> &'static str {
        "workspace_apply_safe_fixes"
    }

    fn description(&self) -> &'static str {
        "Apply all currently available stable, preferred, non-destructive QuickFixes to each \
         selected file, using revisions returned by workspace_diagnostics. Every file is reopened, \
         reconciled with disk, rediagnosed and committed as one independent undoable agent \
         transaction. Files are never fixed from stale scan edits. In review_required mode each \
         file gets its own human-review proposal and nothing is applied; auto_apply applies and \
         saves with agent attribution; read_only refuses the call. One file's failure does not \
         stop later files: inspect each result's status/code. Run workspace_diagnostics again for \
         remaining semantic problems, then use doc_apply_quickfix, doc_apply_edits or structural \
         editing tools. Safe batching deliberately excludes semantic choices such as disabling an \
         opening fence."
    }

    fn input_schema(&self) -> Value {
        object_schema(
            json!({
                "files": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": MAX_FILES,
                    "items": {
                        "type": "object",
                        "properties": {
                            "path": { "type": "string", "description": "Workspace-relative Markdown path." },
                            "expected_revision": { "type": "integer", "minimum": 0 },
                        },
                        "required": ["path", "expected_revision"],
                        "additionalProperties": false,
                    },
                },
            }),
            &["files"],
        )
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Write
    }

    fn call(&self, ctx: &mut ToolContext<'_>, args: Value) -> Result<Value, ToolError> {
        let files = parse_files(args)?;
        let mut results = Vec::with_capacity(files.len());
        for file in files {
            let path = file.path.clone();
            let outcome = policy::submit(ctx, |gate| {
                let opened =
                    gate.open_expecting(&file.path, RevisionToken::new(file.expected_revision))?;
                let diagnostics = gate.diagnostics(opened.id)?;
                let edits = safe_workspace_fix_edits(&diagnostics)
                    .map_err(|error| ToolFailure::new(ErrorCode::InvalidEdit, error.to_string()))?;
                if edits.is_empty() {
                    return Err(ToolFailure::new(
                        ErrorCode::QuickfixNotFound,
                        "the document has no stable safe fixes at this revision",
                    ));
                }
                gate.edits_action(&opened, edits)
            });
            let result = file_result(&path, outcome);
            results.push(result);
        }
        Ok(json!({ "files": results }))
    }
}

pub(crate) fn parse_files(args: Value) -> Result<Vec<FileArgs>, ToolError> {
    let args: Args = parse_args(args)?;
    if args.files.is_empty() || args.files.len() > MAX_FILES {
        return Err(ToolError::InvalidParams(format!(
            "files must contain between 1 and {MAX_FILES} entries"
        )));
    }
    let mut paths = BTreeSet::new();
    if args
        .files
        .iter()
        .any(|file| !paths.insert(file.path.as_str()))
    {
        return Err(ToolError::InvalidParams(
            "files must not contain duplicate paths".to_owned(),
        ));
    }
    Ok(args.files)
}

pub(crate) fn file_result(path: &str, outcome: Result<Value, ToolError>) -> Value {
    match outcome {
        Ok(mut value) => {
            if let Some(object) = value.as_object_mut() {
                object.insert("path".to_owned(), json!(path));
            }
            value
        }
        Err(error) => file_error(path, error),
    }
}
