//! `doc_verify`: unified verification gate combining Markdown structural/lint
//! checks, LaTeX, Mermaid, local broken links, custom syntax conflicts, and
//! CST formatting checks against live or disk-backed workspace documents.

use pica_workspace::WorkspacePath;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Tool, ToolContext, ToolKind, parse_args};
use crate::error::ToolError;
use crate::verify_support::{
    VerifyCategoryCounts, VerifyDocOptions, check_workspace_syntax_conflicts, parse_format_level,
    resolve_block_ref, verify_one_document,
};

pub(super) struct DocVerify;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    paths: Option<Vec<String>>,
    #[serde(default)]
    block_ref: Option<String>,
    #[serde(default)]
    format_level: Option<u8>,
    #[serde(default)]
    check_format: Option<bool>,
}

impl Tool for DocVerify {
    fn name(&self) -> &'static str {
        "doc_verify"
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Read
    }

    fn call(&self, ctx: &mut ToolContext<'_>, args: Value) -> Result<Value, ToolError> {
        let args: Args = parse_args(args)?;
        let level_num = args.format_level.unwrap_or(1);
        let format_level = parse_format_level(level_num).map_err(ToolError::InvalidParams)?;
        let check_format = args.check_format.unwrap_or(true);

        let mut target_paths: Vec<WorkspacePath> = Vec::new();
        if let Some(ref single) = args.path {
            target_paths.push(ctx.gate.workspace.resolve(single)?);
        }
        if let Some(ref list) = args.paths {
            for raw in list {
                target_paths.push(ctx.gate.workspace.resolve(raw)?);
            }
        }
        if target_paths.is_empty() {
            target_paths = ctx.gate.workspace.markdown_files()?;
        }
        target_paths.sort();
        target_paths.dedup();

        if args.block_ref.is_some() && target_paths.len() != 1 {
            return Err(ToolError::InvalidParams(
                "block_ref requires exactly one target path".to_owned(),
            ));
        }

        let syntax = check_workspace_syntax_conflicts(ctx.gate.workspace.root());
        let mut total_counts = VerifyCategoryCounts::default();
        let mut files_needing_format = 0usize;
        let mut file_reports: Vec<Value> = Vec::with_capacity(target_paths.len());

        for rel in &target_paths {
            let opened = ctx.gate.open(rel.as_str())?;
            let set = ctx.gate.diagnostics(opened.id)?;
            let doc = ctx.gate.session(opened.id)?;
            let (block_span, scoped_ref) = if let Some(ref raw_ref) = args.block_ref {
                let block = resolve_block_ref(doc, raw_ref)?;
                (Some(block.range), Some(block.block_ref))
            } else {
                (None, None)
            };
            let report = verify_one_document(
                rel.as_str(),
                ctx.gate.workspace.lint_config(),
                doc,
                &set,
                VerifyDocOptions {
                    block_span: block_span.as_ref(),
                    scoped_block_ref: scoped_ref,
                    format_level,
                    check_format,
                },
            );
            total_counts.add(report.counts);
            if report.needs_format {
                files_needing_format += 1;
            }
            file_reports.push(report.to_json());
        }

        let ok = total_counts.blocking_total() == 0
            && !syntax.has_errors
            && (!check_format || files_needing_format == 0);

        Ok(json!({
            "ok": ok,
            "format_level": level_num,
            "check_format": check_format,
            "summary": {
                "files_checked": file_reports.len(),
                "markdown_errors": total_counts.markdown_errors,
                "lint_warnings": total_counts.lint_warnings,
                "latex_errors": total_counts.latex_errors,
                "mermaid_errors": total_counts.mermaid_errors,
                "broken_links": total_counts.broken_links,
                "malformed_tables": total_counts.malformed_tables,
                "blocking_errors": total_counts.blocking_total(),
                "syntax_conflicts": syntax.conflicts.len(),
                "syntax_has_errors": syntax.has_errors,
                "files_needing_format": files_needing_format,
            },
            "syntax_parse_error": syntax.parse_error,
            "syntax_conflicts": syntax.conflicts,
            "files": file_reports,
        }))
    }
}
