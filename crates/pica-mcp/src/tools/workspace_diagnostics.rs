//! `workspace_diagnostics`: revision-tokenised diagnostics for every listed
//! Markdown document, backed by the same immutable scan as the Problems page.

use std::collections::BTreeSet;

use pica_editor::DocumentSession;
use pica_markdown::DiagnosticSet;
use pica_workspace::{WorkspaceDiagnosticFile, WorkspaceDiagnosticReport, WorkspacePath};
use serde_json::{Map, Value, json};

use super::{Tool, ToolContext, ToolKind, object_schema};
use crate::error::{ErrorCode, ToolError, ToolFailure};
use crate::gate::DocGate;
use crate::sections::line_of;

pub(super) struct WorkspaceDiagnostics;

impl Tool for WorkspaceDiagnostics {
    fn name(&self) -> &'static str {
        "workspace_diagnostics"
    }

    fn description(&self) -> &'static str {
        "Scan every listed Markdown file with the same structural, semantic, embedded-language, \
         resource and configured lint diagnostics as the editor. Open documents use unsaved \
         in-memory text; other files are read from disk. Returns only files with diagnostics, \
         exact UTF-8 spans, 1-based lines, all QuickFixes, an opaque revision per file and whether \
         workspace_apply_safe_fixes can repair it. Read/decode failures and sources changed during \
         a Live scan are reported separately. Use doc_apply_quickfix for one alternative, \
         workspace_apply_safe_fixes for stable repairs, and doc_apply_edits or structural tools \
         for findings without a safe structured fix."
    }

    fn input_schema(&self) -> Value {
        object_schema(json!({}), &[])
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Read
    }

    fn call(&self, ctx: &mut ToolContext<'_>, args: Value) -> Result<Value, ToolError> {
        validate_args(args)?;
        let report = ctx
            .gate
            .workspace
            .diagnostics_snapshot()
            .scan(&pica_workspace::WorkspaceDiagnosticsCancel::new());
        publish_report(&mut ctx.gate, report, &BTreeSet::new())
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyArgs {}

pub(super) fn validate_args(args: Value) -> Result<(), ToolError> {
    super::parse_args::<EmptyArgs>(args).map(|_| ())
}

/// Converts a completed immutable scan into the MCP response. Live calls this
/// on the foreground so tokens and freshness checks share the document gate.
pub(crate) fn publish_report(
    gate: &mut DocGate<'_>,
    report: WorkspaceDiagnosticReport,
    scanned_stale: &BTreeSet<WorkspacePath>,
) -> Result<Value, ToolError> {
    let mut files = Vec::new();
    let mut stale = Vec::new();
    let mut errors = Vec::new();
    let mut problem_count = 0_u64;
    let scanned_files = report.files.len();
    for file in report.files {
        if scanned_stale.contains(&file.path) {
            stale.push(stale_file(&file.path, None));
            continue;
        }
        if file.diagnostics.is_empty() {
            // An unchanged open revision proves the same immutable Rope. Clean
            // disk-only files were re-read at the end of a Live background job;
            // neither case needs a foreground open or token allocation.
            if let Some(id) = file.document {
                match gate.workspace.document(id) {
                    Some(document) if document.revision() == file.revision => {}
                    Some(document) => {
                        let revision = gate.ledger.token(id, document.revision()).get();
                        stale.push(stale_file(&file.path, Some(json!(revision))));
                    }
                    None => stale.push(stale_file(&file.path, None)),
                }
            }
            continue;
        }
        match publish_file(gate, &file) {
            Ok((value, count)) => {
                problem_count += count;
                files.push(value);
            }
            Err(ToolError::Failed(error)) if error.code == ErrorCode::RevisionConflict => {
                stale.push(stale_file(
                    &file.path,
                    error.extra.get("current_revision").cloned(),
                ));
            }
            Err(ToolError::Failed(error)) => {
                errors.push(json!({
                    "path": file.path.as_str(),
                    "code": error.code.as_str(),
                    "message": error.message,
                }));
            }
            Err(ToolError::InvalidParams(message)) => {
                return Err(ToolError::InvalidParams(message));
            }
        }
    }
    let complete =
        !report.cancelled && report.skipped.is_empty() && stale.is_empty() && errors.is_empty();
    let skipped: Vec<&str> = report.skipped.iter().map(|path| path.as_str()).collect();
    Ok(json!({
        "files": files,
        "problem_count": problem_count,
        "scanned_files": scanned_files,
        "skipped": skipped,
        "stale": stale,
        "errors": errors,
        "cancelled": report.cancelled,
        "complete": complete,
    }))
}

fn stale_file(path: &WorkspacePath, current_revision: Option<Value>) -> Value {
    json!({
        "path": path.as_str(),
        "code": ErrorCode::RevisionConflict.as_str(),
        "message": "the source changed after the background scan; scan again",
        "current_revision": current_revision,
    })
}

fn publish_file(
    gate: &mut DocGate<'_>,
    file: &WorkspaceDiagnosticFile,
) -> Result<(Value, u64), ToolError> {
    let opened = gate.open(file.path.as_str())?;
    let document = gate.session(opened.id)?;
    if document.revision() != file.revision || !file.source.same_content(&document.to_bytes()) {
        return Err(crate::gate::revision_conflict(opened.revision).into());
    }
    let count = u64::try_from(file.diagnostics.len()).unwrap_or(u64::MAX);
    let diagnostics = diagnostics_value(document, &file.diagnostics)?;
    Ok((
        json!({
            "path": opened.path.as_str(),
            "revision": opened.revision.get(),
            "diagnostics": diagnostics,
            "has_safe_fixes": file.has_safe_fixes(),
        }),
        count,
    ))
}

fn diagnostics_value(
    document: &DocumentSession,
    set: &DiagnosticSet,
) -> Result<Vec<Value>, ToolError> {
    set.iter()
        .map(|diagnostic| {
            let mut value = serde_json::to_value(diagnostic).map_err(|error| {
                ToolFailure::new(
                    ErrorCode::Internal,
                    format!("cannot serialise a diagnostic: {error}"),
                )
            })?;
            if let Some(object) = value.as_object_mut() {
                object.insert(
                    "line".to_owned(),
                    json!(line_of(document, diagnostic.span.start)),
                );
            }
            Ok(value)
        })
        .collect()
}

/// Converts one independent write failure without hiding earlier successes.
pub(super) fn file_error(path: &str, error: ToolError) -> Value {
    let (code, message, mut object) = match error {
        ToolError::Failed(error) => (error.code.as_str(), error.message, error.extra),
        ToolError::InvalidParams(message) => {
            (ErrorCode::InvalidArgument.as_str(), message, Map::new())
        }
    };
    object.insert("path".to_owned(), json!(path));
    object.insert("status".to_owned(), json!("failed"));
    object.insert("code".to_owned(), json!(code));
    object.insert("message".to_owned(), json!(message));
    Value::Object(object)
}
