//! `doc_apply_edits`: several replacements as one atomic transaction, with
//! optional touched-block formatting (`format_touched`) and write-time
//! verification gating (`verify`).

use pica_buffer::Revision;
use pica_editor::DocumentSession;
use pica_editor::format::{FormatLevel, FormatOptions, format_touched_after_edits};
use pica_markdown::BlockIndex;
use pica_workspace::AnalysisSnapshot;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Tool, ToolContext, ToolKind, parse_args};
use crate::convert::{self, EditArg};
use crate::error::{ErrorCode, ToolError, ToolFailure};
use crate::policy;
use crate::revision::RevisionToken;
use crate::sections::TrackedBlockRef;
use crate::verify_support::{
    enrich_diagnostic_json, newly_introduced_blocking, parse_format_level,
};

pub(super) struct DocApplyEdits;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    path: String,
    #[serde(default)]
    expected_revision: Option<u64>,
    edits: Vec<EditArg>,
    #[serde(default)]
    format_touched: bool,
    #[serde(default)]
    format_level: Option<u8>,
    #[serde(default)]
    verify: bool,
}

impl Tool for DocApplyEdits {
    fn name(&self) -> &'static str {
        "doc_apply_edits"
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
        convert::validate_edit_args(&args.edits)?;
        if args.expected_revision.is_none() && !convert::all_block_ref_addressed(&args.edits) {
            return Err(ToolError::InvalidParams(
                "expected_revision is required unless all edits use block_ref".to_owned(),
            ));
        }
        let format_level =
            parse_format_level(args.format_level.unwrap_or(1)).map_err(ToolError::InvalidParams)?;

        let mut tracked_refs: Vec<TrackedBlockRef> = Vec::new();
        let mut format_touched_edits: usize = 0;

        let mut result = policy::submit(ctx, |gate| {
            let opened = match args.expected_revision {
                Some(rev) => gate.open_expecting(&args.path, RevisionToken::new(rev))?,
                None => gate.open(&args.path)?,
            };
            let before_diags = if args.verify {
                Some(gate.diagnostics(opened.id)?)
            } else {
                None
            };
            let doc = gate.session(opened.id)?;
            let resolved = convert::resolve_edits(doc, &args.edits)?;
            tracked_refs = resolved.tracked_refs;

            let final_edits = if args.format_touched {
                let mut fmt_opts = match format_level {
                    FormatLevel::Strict => FormatOptions::strict(),
                    FormatLevel::Constructive => FormatOptions::constructive(),
                };
                fmt_opts.lint = gate.workspace.lint_config().clone();
                let (combined, fmt_count) =
                    format_touched_after_edits(doc, &resolved.edits, &fmt_opts);
                format_touched_edits = fmt_count;
                combined
            } else {
                resolved.edits
            };

            if let Some(before) = before_diags {
                let mut trial_text = doc.text().clone();
                trial_text.apply_edits(&final_edits)?;
                let trial_session = DocumentSession::new(
                    trial_text.clone(),
                    *doc.metadata(),
                    doc.syntax().dialect(),
                );
                let after = AnalysisSnapshot::for_trial(
                    gate.workspace.root().to_path_buf(),
                    *gate.workspace.config(),
                    opened.path.clone(),
                    Revision::default(),
                    trial_text,
                    trial_session.syntax().clone(),
                )
                .check_with_lints(gate.workspace.lint_config())
                .diagnostics;

                let introduced = newly_introduced_blocking(&before, &after);
                if !introduced.is_empty() {
                    let blocks = BlockIndex::build(trial_session.syntax(), trial_session.text());
                    let encoded: Vec<Value> = introduced
                        .iter()
                        .map(|diag| {
                            enrich_diagnostic_json(
                                Some(opened.path.as_str()),
                                trial_session.text(),
                                &blocks,
                                diag,
                            )
                        })
                        .collect();
                    let summary = introduced
                        .iter()
                        .take(3)
                        .map(|d| format!("[{}] {}", d.rule_code(), d.fallback_message))
                        .collect::<Vec<_>>()
                        .join("; ");
                    return Err(ToolFailure::new(
                        ErrorCode::VerifyFailed,
                        format!(
                            "write rejected by --verify ({} new error(s) in {}): {summary}",
                            introduced.len(),
                            opened.path.as_str()
                        ),
                    )
                    .with("path", opened.path.as_str())
                    .with("verified", false)
                    .with("rejected", true)
                    .with("new_error_count", introduced.len())
                    .with("new_errors", Value::Array(encoded))
                    .with(
                        "hint",
                        "Inspect new_errors[].block_ref and suggested_edit, fix the broken Markdown/LaTeX/Mermaid/link/table, and retry.",
                    ));
                }
            }

            gate.edits_action(&opened, final_edits)
        })?;
        if let Some(obj) = result.as_object_mut() {
            if !tracked_refs.is_empty() {
                obj.insert(
                    "tracked_refs".to_owned(),
                    Value::Array(tracked_refs.iter().map(TrackedBlockRef::to_value).collect()),
                );
            }
            if args.format_touched {
                obj.insert("formatted_touched".to_owned(), json!(true));
                obj.insert(
                    "format_touched_edits".to_owned(),
                    json!(format_touched_edits),
                );
            }
            if args.verify {
                obj.insert("verified".to_owned(), json!(true));
            }
        }
        Ok(result)
    }
}
