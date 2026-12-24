//! `pica check`: Markdown diagnostics with `--live`, `--stdin`, `--block-ref`,
//! `--rule`, `--severity`, `--fix`, `--fix-dry-run`, and enriched JSON output.

use std::io::{BufRead, Read as _, Write};
use std::ops::Range;

use pica_buffer::{BufferMetadata, BufferOffset, Rope, TextSource, Timestamp, Transaction};
use pica_editor::DocumentSession;
use pica_markdown::{
    BlockIndex, CodeActionKind, Diagnostic, DiagnosticSet, DiagnosticSeverity, DialectFlags,
    LintConfig, diagnostics_with_lints,
};
use pica_mcp::verify_support::{
    block_ref_for_diagnostic, line_column_of, matches_filters, parse_severity, resolve_block_ref,
    snippet_for_span, suggested_edit_json,
};
use pica_workspace::{
    WorkspaceConfig, WorkspaceError, WorkspacePath, WorkspaceSession, safe_workspace_fix_edits,
};
use serde::Serialize;
use serde_json::{Value, json};

use super::Outcome;
use super::control::emit_stale_ref_value;
use crate::cli::{CheckArgs, ControlConnArgs, OutputFormat};
use crate::error::CliError;
use crate::output::{escape_control, write_json, write_json_pretty, write_line};

/// A byte range.
#[derive(Serialize)]
struct RangeOut {
    start: usize,
    end: usize,
}

/// One diagnostic as printed (preserves legacy fields and adds `#595` agent fields).
#[derive(Serialize)]
struct Finding {
    path: String,
    code: String,
    severity: DiagnosticSeverity,
    message: String,
    range: RangeOut,
    line: u32,
    column: usize,
    fixes: Vec<CodeActionKind>,
    block_ref: Option<String>,
    can_auto_fix: bool,
    suggested_edit: Option<Value>,
    snippet: String,
}

/// Checks files on disk, stdin, or running Pica desktop live buffers.
///
/// # Errors
///
/// Returns workspace, IPC, usage, or I/O errors.
pub fn run(
    args: &CheckArgs,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<Outcome, CliError> {
    super::plugins::ensure_plugin_allowed("markdown_checks")?;
    let json_mode = args.json || args.format == OutputFormat::Json;
    let min_severity = args
        .severity
        .as_deref()
        .map(parse_severity)
        .transpose()
        .map_err(CliError::Usage)?;

    if args.stdin {
        return run_stdin(args, input, out, json_mode, min_severity);
    }
    if args.live {
        return run_live(args, out, json_mode, min_severity);
    }

    let mut session =
        WorkspaceSession::open_unwatched(&args.workspace, WorkspaceConfig::default())?;
    let mut paths = if args.paths.is_empty() {
        session.markdown_files()?
    } else {
        args.paths
            .iter()
            .map(|path| session.resolve(&path.to_string_lossy()))
            .collect::<Result<Vec<_>, _>>()?
    };
    paths.sort_by(|a, b| a.as_str().cmp(b.as_str()));
    paths.dedup();

    if args.block_ref.is_some() && paths.len() != 1 {
        return Err(CliError::Usage(
            "`--block-ref` requires exactly one file path".to_owned(),
        ));
    }

    if args.fix || args.fix_dry_run {
        return run_disk_fix(&mut session, &paths, args, out, json_mode, min_severity);
    }

    let mut findings = Vec::new();
    let mut skipped = false;
    for path in &paths {
        match check_file(
            &mut session,
            path,
            args.block_ref.as_deref(),
            &args.rules,
            min_severity,
            &mut findings,
        ) {
            Ok(None) => {}
            Ok(Some(stale)) => return emit_stale_ref_value(&stale, json_mode, out),
            Err(error @ (WorkspaceError::Io { .. } | WorkspaceError::Decode { .. })) => {
                skipped = true;
                eprintln!(
                    "pica: skipped {}: {}",
                    escape_control(path.as_str()),
                    escape_control(&CliError::from(error).one_line())
                );
            }
            Err(error) => return Err(error.into()),
        }
    }

    emit_findings(&findings, json_mode, out)?;
    let failed = findings
        .iter()
        .any(|finding| finding.severity == DiagnosticSeverity::Error);
    Ok(if skipped {
        Outcome::Skipped
    } else if failed {
        Outcome::Problems
    } else {
        Outcome::Success
    })
}

fn run_stdin(
    args: &CheckArgs,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    json_mode: bool,
    min_severity: Option<DiagnosticSeverity>,
) -> Result<Outcome, CliError> {
    if !args.paths.is_empty() {
        return Err(CliError::Usage(
            "`--stdin` cannot be combined with file paths".to_owned(),
        ));
    }
    let mut raw = Vec::new();
    input
        .take(pica_ipc::MAX_MESSAGE_BYTES as u64 + 1)
        .read_to_end(&mut raw)
        .map_err(|err| CliError::io("reading stdin", err))?;
    let (rope, meta) = BufferMetadata::decode(&raw).map_err(|source| CliError::Decode {
        path: std::path::PathBuf::from("<stdin>"),
        source,
    })?;
    let doc = DocumentSession::new(rope, meta, DialectFlags::pica());
    let block_span = if let Some(raw_ref) = args.block_ref.as_deref() {
        match resolve_block_ref(&doc, raw_ref) {
            Ok(block) => Some(block.range),
            Err(failure) if failure.code == pica_mcp::ErrorCode::StaleRef => {
                return emit_stale_ref_value(&failure.to_value(), json_mode, out);
            }
            Err(failure) => return Err(CliError::Usage(failure.message)),
        }
    } else {
        None
    };

    let set = diagnostics_with_lints(doc.syntax(), doc.text(), &LintConfig::default());
    let filtered = filter_set(&set, block_span.as_ref(), &args.rules, min_severity);

    if args.fix_dry_run {
        let edits =
            safe_workspace_fix_edits(&filtered).map_err(|err| CliError::Usage(err.to_string()))?;
        let hunks = edits_to_hunks(doc.text(), &edits);
        let findings = collect_findings("<stdin>", &doc, &filtered);
        if json_mode {
            write_json_pretty(
                out,
                &json!({
                    "dry_run": true,
                    "applied": false,
                    "fixed_files": usize::from(!hunks.is_empty()),
                    "fixed_count": hunks.len(),
                    "changes": [{
                        "path": "<stdin>",
                        "edit_count": hunks.len(),
                        "hunks": hunks,
                    }],
                    "remaining_problems": findings.len(),
                    "findings": findings,
                }),
            )?;
        } else {
            write_line(
                out,
                &format!("would apply {} safe fix edit(s) to <stdin>", hunks.len()),
            )?;
        }
        return Ok(Outcome::Success);
    }

    let findings = collect_findings("<stdin>", &doc, &filtered);
    emit_findings(&findings, json_mode, out)?;
    let failed = findings
        .iter()
        .any(|finding| finding.severity == DiagnosticSeverity::Error);
    Ok(if failed {
        Outcome::Problems
    } else {
        Outcome::Success
    })
}

fn run_live(
    args: &CheckArgs,
    out: &mut dyn Write,
    json_mode: bool,
    min_severity: Option<DiagnosticSeverity>,
) -> Result<Outcome, CliError> {
    let conn = ControlConnArgs {
        workspace: args.workspace.clone(),
        headless: false,
        live: true,
        mode: args.mode,
        client: args.client.clone(),
        json: json_mode,
        ipc_dir: args.ipc_dir.clone(),
    };
    let ws = super::control::canonical_dir(&args.workspace);
    let paths: Vec<String> = args
        .paths
        .iter()
        .map(|p| normalize_live_arg(&ws, p))
        .collect();

    if args.block_ref.is_some() && paths.len() != 1 {
        return Err(CliError::Usage(
            "`--block-ref` requires exactly one file path".to_owned(),
        ));
    }

    if args.fix || args.fix_dry_run {
        let target_paths = if paths.is_empty() {
            let ws_diag = super::control::dispatch_live_only(
                &conn,
                Some(ws.clone()),
                "workspace_diagnostics",
                json!({}),
            )?;
            ws_diag
                .get("files")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|f| f.get("path").and_then(Value::as_str).map(str::to_owned))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        } else {
            paths.clone()
        };

        let mut changes = Vec::new();
        let mut total_edits = 0usize;
        for rel in &target_paths {
            let mut payload = json!({
                "path": rel,
                "include_safe_structural": true,
                "dry_run": args.fix_dry_run,
            });
            if let Some(obj) = payload.as_object_mut() {
                if let Some(ref br) = args.block_ref {
                    obj.insert("block_ref".to_owned(), json!(br));
                }
                if !args.rules.is_empty() {
                    obj.insert("rules".to_owned(), json!(args.rules));
                }
                if let Some(ref sev) = args.severity {
                    obj.insert("severity".to_owned(), json!(sev));
                }
            }
            match super::control::dispatch_live_only(
                &conn,
                Some(ws.clone()),
                "doc_apply_lint_fixes",
                payload,
            ) {
                Ok(res) => {
                    let count = res
                        .get("hunks")
                        .and_then(Value::as_array)
                        .map_or(1, Vec::len);
                    total_edits += count;
                    changes.push(json!({
                        "path": rel,
                        "result": res,
                    }));
                }
                Err(CliError::CommandFailed { ref code, .. }) if code == "QUICKFIX_NOT_FOUND" => {}
                Err(err) => return Err(err),
            }
        }
        let payload = json!({
            "live": true,
            "dry_run": args.fix_dry_run,
            "applied": args.fix,
            "fixed_files": changes.len(),
            "fixed_count": total_edits,
            "changes": changes,
        });
        if json_mode {
            write_json_pretty(out, &payload)?;
        } else {
            let verb = if args.fix_dry_run {
                "would fix"
            } else {
                "fixed"
            };
            write_line(
                out,
                &format!(
                    "{verb} {} live file(s) ({total_edits} edit(s))",
                    changes.len()
                ),
            )?;
        }
        return Ok(Outcome::Success);
    }

    let mut live_items: Vec<Value> = Vec::new();
    if paths.is_empty() {
        let data = super::control::dispatch_live_only(
            &conn,
            Some(ws),
            "workspace_diagnostics",
            json!({}),
        )?;
        if let Some(files) = data.get("files").and_then(Value::as_array) {
            for file in files {
                if let Some(diags) = file.get("diagnostics").and_then(Value::as_array) {
                    for item in diags {
                        if live_item_matches(item, &args.rules, min_severity) {
                            live_items.push(item.clone());
                        }
                    }
                }
            }
        }
    } else {
        for rel in &paths {
            let mut payload = json!({ "path": rel });
            if let Some(obj) = payload.as_object_mut() {
                if let Some(ref br) = args.block_ref {
                    obj.insert("block_ref".to_owned(), json!(br));
                }
                if !args.rules.is_empty() {
                    obj.insert("rules".to_owned(), json!(args.rules));
                }
                if let Some(ref sev) = args.severity {
                    obj.insert("severity".to_owned(), json!(sev));
                }
            }
            let data = super::control::dispatch_live_only(
                &conn,
                Some(ws.clone()),
                "doc_diagnostics",
                payload,
            )?;
            if let Some(diags) = data.get("diagnostics").and_then(Value::as_array) {
                live_items.extend(diags.iter().cloned());
            }
        }
    }

    if json_mode {
        write_json(out, &live_items)?;
    } else {
        for item in &live_items {
            let path = item.get("path").and_then(Value::as_str).unwrap_or("");
            let line = item.get("line").and_then(Value::as_u64).unwrap_or(1);
            let col = item.get("column").and_then(Value::as_u64).unwrap_or(1);
            let sev = item
                .get("severity")
                .and_then(Value::as_str)
                .unwrap_or("warning");
            let code = item.get("code").and_then(Value::as_str).unwrap_or("VMD");
            let msg = item.get("message").and_then(Value::as_str).unwrap_or("");
            write_line(
                out,
                &format!(
                    "{}:{}:{}: {}[{}]: {}",
                    escape_control(path),
                    line,
                    col,
                    sev,
                    code,
                    msg
                ),
            )?;
        }
    }
    let failed = live_items
        .iter()
        .any(|item| item.get("severity").and_then(Value::as_str) == Some("error"));
    Ok(if failed {
        Outcome::Problems
    } else {
        Outcome::Success
    })
}

fn run_disk_fix(
    session: &mut WorkspaceSession,
    paths: &[WorkspacePath],
    args: &CheckArgs,
    out: &mut dyn Write,
    json_mode: bool,
    min_severity: Option<DiagnosticSeverity>,
) -> Result<Outcome, CliError> {
    let mut changes: Vec<Value> = Vec::new();
    let mut remaining: Vec<Finding> = Vec::new();
    let mut fixed_files = 0usize;
    let mut fixed_count = 0usize;

    for path in paths {
        let id = session.open_document(path)?;
        let set = session.diagnostics_with_resources(id);
        let block_span = {
            let doc = session
                .document(id)
                .ok_or(WorkspaceError::UnknownDocument(id))?;
            if let Some(raw_ref) = args.block_ref.as_deref() {
                match resolve_block_ref(doc, raw_ref) {
                    Ok(block) => Some(block.range),
                    Err(failure) if failure.code == pica_mcp::ErrorCode::StaleRef => {
                        session.close_document(id);
                        return emit_stale_ref_value(&failure.to_value(), json_mode, out);
                    }
                    Err(failure) => {
                        session.close_document(id);
                        return Err(CliError::Usage(failure.message));
                    }
                }
            } else {
                None
            }
        };
        let filtered = filter_set(&set, block_span.as_ref(), &args.rules, min_severity);
        let edits =
            safe_workspace_fix_edits(&filtered).map_err(|err| CliError::Usage(err.to_string()))?;
        if !edits.is_empty() {
            let hunks = {
                let doc = session
                    .document(id)
                    .ok_or(WorkspaceError::UnknownDocument(id))?;
                edits_to_hunks(doc.text(), &edits)
            };
            fixed_files += 1;
            fixed_count += hunks.len();
            changes.push(json!({
                "path": path.as_str(),
                "edit_count": hunks.len(),
                "hunks": hunks,
            }));
            if args.fix {
                let doc = session
                    .document_mut(id)
                    .ok_or(WorkspaceError::UnknownDocument(id))?;
                doc.commit(None, &Transaction::new(edits), None, Timestamp::default())
                    .map_err(|source| WorkspaceError::Edit {
                        path: path.as_str().into(),
                        reason: source.to_string(),
                    })?;
                session.save_document(id)?;
            }
        }
        let after_set = if args.fix {
            session.diagnostics_with_resources(id)
        } else {
            set
        };
        let after_filtered = filter_set(&after_set, None, &args.rules, min_severity);
        if let Some(doc) = session.document(id) {
            remaining.extend(collect_findings(path.as_str(), doc, &after_filtered));
        }
        session.close_document(id);
    }

    if json_mode {
        write_json_pretty(
            out,
            &json!({
                "dry_run": args.fix_dry_run,
                "applied": args.fix,
                "fixed_files": fixed_files,
                "fixed_count": fixed_count,
                "changes": changes,
                "remaining_problems": remaining.len(),
                "findings": remaining,
            }),
        )?;
    } else {
        let verb = if args.fix_dry_run {
            "would fix"
        } else {
            "fixed"
        };
        write_line(
            out,
            &format!(
                "{verb} {fixed_files} file(s) ({fixed_count} edit(s)); {} remaining finding(s)",
                remaining.len()
            ),
        )?;
    }

    let failed = args.fix
        && remaining
            .iter()
            .any(|f| f.severity == DiagnosticSeverity::Error);
    Ok(if failed {
        Outcome::Problems
    } else {
        Outcome::Success
    })
}

fn check_file(
    session: &mut WorkspaceSession,
    path: &WorkspacePath,
    block_ref: Option<&str>,
    rules: &[String],
    min_severity: Option<DiagnosticSeverity>,
    findings: &mut Vec<Finding>,
) -> Result<Option<Value>, WorkspaceError> {
    let id = session.open_document(path)?;
    let set = session.diagnostics_with_resources(id);
    let mut stale_out = None;
    if let Some(document) = session.document(id) {
        let block_span = if let Some(raw_ref) = block_ref {
            match resolve_block_ref(document, raw_ref) {
                Ok(block) => Some(block.range),
                Err(failure) if failure.code == pica_mcp::ErrorCode::StaleRef => {
                    stale_out = Some(failure.to_value());
                    None
                }
                Err(_) => None,
            }
        } else {
            None
        };
        if stale_out.is_none() {
            let filtered = filter_set(&set, block_span.as_ref(), rules, min_severity);
            findings.extend(collect_findings(path.as_str(), document, &filtered));
        }
    }
    session.close_document(id);
    Ok(stale_out)
}

fn filter_set(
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

fn collect_findings(path: &str, document: &DocumentSession, set: &DiagnosticSet) -> Vec<Finding> {
    let text = document.text();
    let blocks = BlockIndex::build(document.syntax(), text);
    set.iter()
        .map(|diag| to_finding(path, text, &blocks, diag))
        .collect()
}

fn to_finding(path: &str, text: &Rope, blocks: &BlockIndex, diagnostic: &Diagnostic) -> Finding {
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

fn edits_to_hunks(text: &Rope, edits: &[pica_buffer::TextEdit]) -> Vec<Value> {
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

fn emit_findings(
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

fn live_item_matches(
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

fn normalize_live_arg(ws: &std::path::Path, raw: &std::path::Path) -> String {
    if let Ok(rel) = raw.strip_prefix(ws) {
        return rel.to_string_lossy().replace('\\', "/");
    }
    raw.to_string_lossy().replace('\\', "/")
}

fn severity_name(severity: DiagnosticSeverity) -> &'static str {
    match severity {
        DiagnosticSeverity::Error => "error",
        DiagnosticSeverity::Warning => "warning",
        DiagnosticSeverity::Info => "info",
    }
}
