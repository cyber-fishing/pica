//! Output formatting, finding projection, and filtering helpers for `pica check`.

use std::io::Write;
use std::ops::Range;

use pica_buffer::{BufferOffset, Rope, TextSource};
use pica_editor::DocumentSession;
use pica_markdown::{BlockIndex, CodeActionKind, Diagnostic, DiagnosticSet, DiagnosticSeverity};
use pica_mcp::verify_support::{
    block_ref_for_diagnostic, line_column_of, matches_filters, parse_severity, snippet_for_span,
    suggested_edit_json,
};
use serde::Serialize;
use serde_json::{Value, json};

use crate::error::CliError;
use crate::output::{escape_control, write_json, write_line};

/// A byte range.
#[derive(Serialize)]
pub(super) struct RangeOut {
    start: usize,
    end: usize,
}

/// One diagnostic as printed (preserves legacy fields and adds `#595` agent fields).
#[derive(Serialize)]
pub(super) struct Finding {
    pub(super) path: String,
    pub(super) code: String,
    pub(super) severity: DiagnosticSeverity,
    pub(super) message: String,
    pub(super) range: RangeOut,
    pub(super) line: u32,
    pub(super) column: usize,
    pub(super) fixes: Vec<CodeActionKind>,
    pub(super) block_ref: Option<String>,
    pub(super) can_auto_fix: bool,
    pub(super) suggested_edit: Option<Value>,
    pub(super) snippet: String,
}

pub(super) fn filter_set(
    set: &DiagnosticSet,
    block_span: Option<&Range<BufferOffset>>,
    rules: &[String],
    min_severity: Option<DiagnosticSeverity>,
) -> DiagnosticSet {
    set.iter()
        .filter(|diag| matches_filters(diag, block_span, rules, min_severity))
        .cloned()
        .collect()
}

pub(super) fn collect_findings(
    path: &str,
    document: &DocumentSession,
    set: &DiagnosticSet,
) -> Vec<Finding> {
    let text = document.text();
    let blocks = BlockIndex::build(document.syntax(), text);
    set.iter()
        .map(|diag| to_finding(path, text, &blocks, diag))
        .collect()
}

pub(super) fn to_finding(
    path: &str,
    text: &Rope,
    blocks: &BlockIndex,
    diagnostic: &Diagnostic,
) -> Finding {
    let (line, column) = line_column_of(text, diagnostic.span.start);
    let block_ref = block_ref_for_diagnostic(blocks, diagnostic);
    let can_auto_fix = diagnostic
        .fixes
        .iter()
        .any(|fix| fix.is_preferred && !fix.edits.is_empty());
    let suggested_edit = suggested_edit_json(text, diagnostic);
    let snippet = snippet_for_span(text, &diagnostic.span);
    Finding {
        path: path.to_owned(),
        code: diagnostic.rule_code().to_owned(),
        severity: diagnostic.severity,
        message: diagnostic.fallback_message.clone(),
        range: RangeOut {
            start: diagnostic.span.start.get(),
            end: diagnostic.span.end.get(),
        },
        line,
        column,
        fixes: diagnostic.fixes.iter().map(|fix| fix.kind).collect(),
        block_ref,
        can_auto_fix,
        suggested_edit,
        snippet,
    }
}

pub(super) fn edits_to_hunks(text: &Rope, edits: &[pica_buffer::TextEdit]) -> Vec<Value> {
    edits
        .iter()
        .map(|edit| {
            json!({
                "start": edit.range.start.get(),
                "end": edit.range.end.get(),
                "before": text.slice(edit.range.clone()).into_owned(),
                "after": edit.replacement,
            })
        })
        .collect()
}

pub(super) fn emit_findings(
    findings: &[Finding],
    json_mode: bool,
    out: &mut dyn Write,
) -> Result<(), CliError> {
    if json_mode {
        write_json(out, &findings)?;
    } else {
        for finding in findings {
            write_line(
                out,
                &format!(
                    "{}:{}:{}: {}[{}]: {}",
                    escape_control(&finding.path),
                    finding.line,
                    finding.column,
                    severity_name(finding.severity),
                    finding.code,
                    finding.message
                ),
            )?;
        }
    }
    Ok(())
}

pub(super) fn live_item_matches(
    item: &Value,
    rules: &[String],
    min_severity: Option<DiagnosticSeverity>,
) -> bool {
    if !rules.is_empty() {
        let code = item.get("code").and_then(Value::as_str).unwrap_or("");
        if !rules.iter().any(|r| r.eq_ignore_ascii_case(code)) {
            return false;
        }
    }
    if let Some(min) = min_severity {
        let sev_str = item
            .get("severity")
            .and_then(Value::as_str)
            .unwrap_or("info");
        if let Ok(sev) = parse_severity(sev_str)
            && sev > min
        {
            return false;
        }
    }
    true
}

pub(super) fn normalize_live_arg(ws: &std::path::Path, raw: &std::path::Path) -> String {
    if let Ok(rel) = raw.strip_prefix(ws) {
        return rel.to_string_lossy().replace('\\', "/");
    }
    raw.to_string_lossy().replace('\\', "/")
}

pub(super) fn severity_name(severity: DiagnosticSeverity) -> &'static str {
    match severity {
        DiagnosticSeverity::Error => "error",
        DiagnosticSeverity::Warning => "warning",
        DiagnosticSeverity::Info => "info",
    }
}
