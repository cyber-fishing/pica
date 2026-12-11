//! `workspace_apply_safe_fixes`: independently guarded stable repairs for a
//! selected set of workspace documents.

use std::collections::BTreeSet;

use pica_workspace::safe_workspace_fix_edits;
use serde::Deserialize;
use serde_json::{Value, json};

use super::workspace_diagnostics::file_error;
use super::{Tool, ToolContext, ToolKind, parse_args};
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
