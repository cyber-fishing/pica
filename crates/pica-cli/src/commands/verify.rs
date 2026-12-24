//! `pica verify`: unified verification gate combining Markdown structural/lint
//! checks, LaTeX, Mermaid, local broken links, custom syntax conflicts, and
//! CST formatting verification in one command.

use std::io::{BufRead, Read as _, Write};

use pica_buffer::BufferMetadata;
use pica_editor::DocumentSession;
use pica_markdown::{DialectFlags, LintConfig, diagnostics_with_lints};
use pica_mcp::verify_support::{
    VerifyCategoryCounts, VerifyDocOptions, check_workspace_syntax_conflicts, parse_format_level,
    resolve_block_ref, verify_one_document,
};
use pica_workspace::{WorkspaceConfig, WorkspaceSession};
use serde_json::{Value, json};

use super::Outcome;
use super::control::{canonical_dir, emit_stale_ref_value};
use crate::cli::{ControlConnArgs, VerifyArgs};
use crate::error::CliError;
use crate::output::{escape_control, write_json_pretty, write_line};

/// Runs the unified 6-part verification gate on disk, stdin, or live desktop.
///
/// # Errors
///
/// Returns workspace, IPC, usage, decode, or I/O errors.
pub fn run(
    args: &VerifyArgs,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<Outcome, CliError> {
    let format_level = parse_format_level(args.format_level).map_err(CliError::Usage)?;
    let check_format = !args.no_format_check;

    if args.stdin {
        return run_stdin(args, format_level, check_format, input, out);
    }

    if args.live {
        return run_live(args, check_format, out);
    }

    let mut session =
        WorkspaceSession::open_unwatched(&args.workspace, WorkspaceConfig::default())?;
    let mut paths = if args.paths.is_empty() {
        session.markdown_files()?
    } else {
        args.paths
            .iter()
            .map(|p| session.resolve(&p.to_string_lossy()))
            .collect::<Result<Vec<_>, _>>()?
    };
    paths.sort();
    paths.dedup();

    if args.block_ref.is_some() && paths.len() != 1 {
        return Err(CliError::Usage(
            "`--block-ref` requires exactly one file path".to_owned(),
        ));
    }

    let syntax = check_workspace_syntax_conflicts(session.root());
    let mut total_counts = VerifyCategoryCounts::default();
    let mut files_needing_format = 0usize;
    let mut file_reports: Vec<Value> = Vec::with_capacity(paths.len());

    for rel in &paths {
        let id = session.open_document(rel)?;
        let set = session.diagnostics_with_resources(id);
        let doc = session
            .document(id)
            .ok_or(pica_workspace::WorkspaceError::UnknownDocument(id))?;
        let (block_span, scoped_ref) = if let Some(raw_ref) = args.block_ref.as_deref() {
            match resolve_block_ref(doc, raw_ref) {
                Ok(block) => (Some(block.range), Some(block.block_ref)),
                Err(failure) if failure.code == pica_mcp::ErrorCode::StaleRef => {
                    session.close_document(id);
                    return emit_stale_ref_value(&failure.to_value(), args.json, out);
                }
                Err(failure) => {
                    session.close_document(id);
                    return Err(CliError::Usage(failure.message));
                }
            }
        } else {
            (None, None)
        };
        let report = verify_one_document(
            rel.as_str(),
            session.lint_config(),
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
        session.close_document(id);
    }

    let ok = total_counts.blocking_total() == 0
        && !syntax.has_errors
        && (!check_format || files_needing_format == 0);

    let payload = json!({
        "ok": ok,
        "format_level": args.format_level,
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
    });

    emit_verify_report(&payload, args.json, out)?;
    Ok(if ok {
        Outcome::Success
    } else {
        Outcome::Problems
    })
}

fn run_stdin(
    args: &VerifyArgs,
    format_level: pica_editor::format::FormatLevel,
    check_format: bool,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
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
    let (block_span, scoped_ref) = if let Some(raw_ref) = args.block_ref.as_deref() {
        match resolve_block_ref(&doc, raw_ref) {
            Ok(block) => (Some(block.range), Some(block.block_ref)),
            Err(failure) if failure.code == pica_mcp::ErrorCode::StaleRef => {
                return emit_stale_ref_value(&failure.to_value(), args.json, out);
            }
            Err(failure) => return Err(CliError::Usage(failure.message)),
        }
    } else {
        (None, None)
    };
    let lint = LintConfig::default();
    let set = diagnostics_with_lints(doc.syntax(), doc.text(), &lint);
    let report = verify_one_document(
        "<stdin>",
        &lint,
        &doc,
        &set,
        VerifyDocOptions {
            block_span: block_span.as_ref(),
            scoped_block_ref: scoped_ref,
            format_level,
            check_format,
        },
    );
    let ok = report.ok(check_format);
    let payload = json!({
        "ok": ok,
        "format_level": args.format_level,
        "check_format": check_format,
        "summary": {
            "files_checked": 1,
            "markdown_errors": report.counts.markdown_errors,
            "lint_warnings": report.counts.lint_warnings,
            "latex_errors": report.counts.latex_errors,
            "mermaid_errors": report.counts.mermaid_errors,
            "broken_links": report.counts.broken_links,
            "malformed_tables": report.counts.malformed_tables,
            "blocking_errors": report.counts.blocking_total(),
            "syntax_conflicts": 0,
            "syntax_has_errors": false,
            "files_needing_format": usize::from(report.needs_format),
        },
        "syntax_parse_error": Value::Null,
        "syntax_conflicts": [],
        "files": [report.to_json()],
    });
    emit_verify_report(&payload, args.json, out)?;
    Ok(if ok {
        Outcome::Success
    } else {
        Outcome::Problems
    })
}

fn run_live(
    args: &VerifyArgs,
    check_format: bool,
    out: &mut dyn Write,
) -> Result<Outcome, CliError> {
    let conn = ControlConnArgs {
        workspace: args.workspace.clone(),
        headless: false,
        live: true,
        mode: None,
        client: args.client.clone(),
        json: args.json,
        ipc_dir: args.ipc_dir.clone(),
    };
    let ws = canonical_dir(&args.workspace);
    let mut payload = json!({
        "format_level": args.format_level,
        "check_format": check_format,
    });
    if let Some(obj) = payload.as_object_mut() {
        if !args.paths.is_empty() {
            let rels: Vec<String> = args
                .paths
                .iter()
                .map(|p| {
                    p.strip_prefix(&ws)
                        .unwrap_or(p)
                        .to_string_lossy()
                        .replace('\\', "/")
                })
                .collect();
            obj.insert("paths".to_owned(), json!(rels));
        }
        if let Some(ref br) = args.block_ref {
            obj.insert("block_ref".to_owned(), json!(br));
        }
    }
    let data = super::control::dispatch_live_only(&conn, Some(ws), "doc_verify", payload)?;
    let ok = data.get("ok").and_then(Value::as_bool).unwrap_or(false);
    emit_verify_report(&data, args.json, out)?;
    Ok(if ok {
        Outcome::Success
    } else {
        Outcome::Problems
    })
}

fn emit_verify_report(
    payload: &Value,
    json_mode: bool,
    out: &mut dyn Write,
) -> Result<(), CliError> {
    if json_mode {
        write_json_pretty(out, payload)?;
        return Ok(());
    }
    if let Some(err) = payload.get("syntax_parse_error").and_then(Value::as_str) {
        write_line(out, &format!("error[syntax]: {err}"))?;
    }
    if let Some(conflicts) = payload.get("syntax_conflicts").and_then(Value::as_array) {
        for c in conflicts {
            let sev = c
                .get("severity")
                .and_then(Value::as_str)
                .unwrap_or("warning");
            let rule = c.get("rule_id").and_then(Value::as_str).unwrap_or("?");
            let reason = c.get("reason").and_then(Value::as_str).unwrap_or("");
            write_line(out, &format!("{sev}[syntax:{rule}]: {reason}"))?;
        }
    }
    if let Some(files) = payload.get("files").and_then(Value::as_array) {
        for file in files {
            let path = file.get("path").and_then(Value::as_str).unwrap_or("");
            if let Some(diags) = file.get("diagnostics").and_then(Value::as_array) {
                for d in diags {
                    let line = d.get("line").and_then(Value::as_u64).unwrap_or(1);
                    let col = d.get("column").and_then(Value::as_u64).unwrap_or(1);
                    let sev = d
                        .get("severity")
                        .and_then(Value::as_str)
                        .unwrap_or("warning");
                    let code = d.get("code").and_then(Value::as_str).unwrap_or("VMD");
                    let msg = d.get("message").and_then(Value::as_str).unwrap_or("");
                    let br = d.get("block_ref").and_then(Value::as_str).unwrap_or("");
                    let suffix = if br.is_empty() {
                        String::new()
                    } else {
                        format!(" ({br})")
                    };
                    write_line(
                        out,
                        &format!(
                            "{}:{}:{}: {}[{}]: {}{}",
                            escape_control(path),
                            line,
                            col,
                            sev,
                            code,
                            msg,
                            suffix
                        ),
                    )?;
                }
            }
            if file
                .get("needs_format")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                let count = file
                    .get("format_edit_count")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                write_line(
                    out,
                    &format!(
                        "{}: format[needs_format]: {} formatting edit(s) needed (run `pica format --write {}`)",
                        escape_control(path),
                        count,
                        escape_control(path)
                    ),
                )?;
            }
        }
    }
    let summary = &payload["summary"];
    let ok = payload.get("ok").and_then(Value::as_bool).unwrap_or(false);
    let status = if ok { "OK" } else { "FAILED" };
    write_line(
        out,
        &format!(
            "verify {status}: {} file(s), {} blocking error(s), {} warning(s), {} syntax conflict(s), {} file(s) needing format",
            summary["files_checked"].as_u64().unwrap_or(0),
            summary["blocking_errors"].as_u64().unwrap_or(0),
            summary["lint_warnings"].as_u64().unwrap_or(0),
            summary["syntax_conflicts"].as_u64().unwrap_or(0),
            summary["files_needing_format"].as_u64().unwrap_or(0),
        ),
    )?;
    Ok(())
}
