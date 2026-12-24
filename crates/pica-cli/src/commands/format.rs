//! `pica format`: CST-verified Level 1/2 formatting with `--live`, `--stdin`,
//! `--block-ref`, `--level 1|2`, and optional `--cjk-spacing`.

use std::io::{BufRead, Read as _, Write};

use pica_buffer::{BufferMetadata, TextSource, Timestamp, Transaction};
use pica_editor::DocumentSession;
use pica_editor::format::{
    FormatLevel, FormatOptions, format_block_edits, format_edits_with_options,
};
use pica_markdown::DialectFlags;
use pica_mcp::verify_support::{parse_format_level, resolve_block_ref};
use pica_workspace::{WorkspaceConfig, WorkspaceError, WorkspaceSession};
use serde_json::{Value, json};

use super::Outcome;
use super::control::emit_stale_ref_value;
use crate::cli::{ControlConnArgs, FormatArgs};
use crate::error::CliError;
use crate::output::{escape_control, write_json_pretty, write_line};

/// Formats the selected Markdown files (or stdin / live desktop buffers).
///
/// # Errors
///
/// Returns a path, decode, IPC, usage, concurrent modification, or output error.
pub fn run(
    args: &FormatArgs,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<Outcome, CliError> {
    super::plugins::ensure_plugin_allowed("formatter")?;
    let level = parse_format_level(args.level).map_err(CliError::Usage)?;
    let mut base_options = match level {
        FormatLevel::Strict => FormatOptions::strict(),
        FormatLevel::Constructive => FormatOptions::constructive(),
    }
    .with_cjk_spacing(args.cjk_spacing);

    if args.stdin {
        return run_stdin(args, &base_options, input, out);
    }
    if args.paths.is_empty() {
        return Err(CliError::Usage(
            "provide at least one Markdown path, or pass `--stdin`".to_owned(),
        ));
    }
    if args.block_ref.is_some() && args.paths.len() != 1 {
        return Err(CliError::Usage(
            "`--block-ref` requires exactly one Markdown file path".to_owned(),
        ));
    }
    if args.live {
        return run_live(args, out);
    }
    if !args.write && !args.check && !args.dry_run && !args.json && args.paths.len() != 1 {
        return Err(CliError::Usage(
            "formatting multiple files requires --check, --dry-run, or --write".to_owned(),
        ));
    }

    let mut workspace =
        WorkspaceSession::open_unwatched(&args.workspace, WorkspaceConfig::default())?;
    base_options.lint = workspace.lint_config().clone();

    let mut paths = Vec::with_capacity(args.paths.len());
    for arg in &args.paths {
        let raw = arg
            .to_str()
            .ok_or_else(|| CliError::Usage("format requires UTF-8 Markdown paths".to_owned()))?;
        let path = workspace.resolve(raw)?;
        if !path.is_markdown() {
            return Err(CliError::Usage(format!(
                "{} is not a Markdown path (.md or .markdown)",
                escape_control(path.as_str())
            )));
        }
        paths.push(path);
    }
    paths.sort();
    paths.dedup();

    let mut changed = false;
    let mut json_files: Vec<Value> = Vec::new();
    let mut changed_paths: Vec<String> = Vec::new();

    for path in paths {
        let id = workspace.open_document(&path)?;
        let document = workspace
            .document_mut(id)
            .ok_or(WorkspaceError::UnknownDocument(id))?;
        let (resolved_block_ref, edits) = if let Some(raw_ref) = args.block_ref.as_deref() {
            match resolve_block_ref(document, raw_ref) {
                Ok(block) => {
                    let edits = format_block_edits(document, block.range.clone(), &base_options);
                    (Some(block.block_ref), edits)
                }
                Err(failure) if failure.code == pica_mcp::ErrorCode::StaleRef => {
                    workspace.close_document(id);
                    return emit_stale_ref_value(&failure.to_value(), args.json, out);
                }
                Err(failure) => {
                    workspace.close_document(id);
                    return Err(CliError::Usage(failure.message));
                }
            }
        } else {
            (None, format_edits_with_options(document, &base_options))
        };
        let needs_formatting = !edits.is_empty();

        if args.json || args.dry_run {
            let hunks: Vec<Value> = edits
                .iter()
                .map(|edit| {
                    let before = document.text().slice(edit.range.clone()).into_owned();
                    json!({
                        "start": edit.range.start.get(),
                        "end": edit.range.end.get(),
                        "before": before,
                        "after": edit.replacement,
                    })
                })
                .collect();
            if needs_formatting {
                changed = true;
                changed_paths.push(path.as_str().to_owned());
            }
            if args.write && !args.dry_run && needs_formatting {
                document
                    .commit(None, &Transaction::new(edits), None, Timestamp::default())
                    .map_err(|source| WorkspaceError::Edit {
                        path: path.as_str().into(),
                        reason: source.to_string(),
                    })?;
                workspace.save_document(id)?;
            }
            let mut file_json = json!({
                "path": path.as_str(),
                "level": args.level,
                "changed": needs_formatting,
                "edit_count": hunks.len(),
                "hunks": hunks,
            });
            if let Some(br) = resolved_block_ref
                && let Some(obj) = file_json.as_object_mut()
            {
                obj.insert("block_ref".to_owned(), json!(br));
            }
            json_files.push(file_json);
            if !args.json && needs_formatting {
                write_line(
                    out,
                    &format!(
                        "would format {} ({} edit(s))",
                        escape_control(path.as_str()),
                        json_files
                            .last()
                            .and_then(|v| v["edit_count"].as_u64())
                            .unwrap_or(0)
                    ),
                )?;
            }
        } else if args.check {
            if needs_formatting {
                changed = true;
                write_line(out, &escape_control(path.as_str()))?;
            }
        } else {
            if needs_formatting {
                document
                    .commit(None, &Transaction::new(edits), None, Timestamp::default())
                    .map_err(|source| WorkspaceError::Edit {
                        path: path.as_str().into(),
                        reason: source.to_string(),
                    })?;
            }
            if !args.write {
                out.write_all(&document.to_bytes())
                    .map_err(|source| CliError::io("writing formatted Markdown", source))?;
            } else if needs_formatting {
                workspace.save_document(id)?;
            }
        }
        workspace.close_document(id);
    }

    if args.json {
        let payload = json!({
            "level": args.level,
            "cjk_spacing": args.cjk_spacing,
            "dry_run": args.dry_run || !args.write,
            "write": args.write && !args.dry_run,
            "check": args.check,
            "changed": changed_paths,
            "files": json_files,
        });
        write_json_pretty(out, &payload)?;
    }

    Ok(if args.check && changed {
        Outcome::Problems
    } else {
        Outcome::Success
    })
}

fn run_stdin(
    args: &FormatArgs,
    options: &FormatOptions,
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
    let mut doc = DocumentSession::new(rope, meta, DialectFlags::pica());
    let (resolved_ref, edits) = if let Some(raw_ref) = args.block_ref.as_deref() {
        match resolve_block_ref(&doc, raw_ref) {
            Ok(block) => (
                Some(block.block_ref),
                format_block_edits(&doc, block.range.clone(), options),
            ),
            Err(failure) if failure.code == pica_mcp::ErrorCode::StaleRef => {
                return emit_stale_ref_value(&failure.to_value(), args.json, out);
            }
            Err(failure) => return Err(CliError::Usage(failure.message)),
        }
    } else {
        (None, format_edits_with_options(&doc, options))
    };
    let needs_formatting = !edits.is_empty();
    let hunks: Vec<Value> = edits
        .iter()
        .map(|edit| {
            json!({
                "start": edit.range.start.get(),
                "end": edit.range.end.get(),
                "before": doc.text().slice(edit.range.clone()).into_owned(),
                "after": edit.replacement,
            })
        })
        .collect();
    if args.json {
        write_json_pretty(
            out,
            &json!({
                "path": "<stdin>",
                "level": args.level,
                "block_ref": resolved_ref,
                "changed": needs_formatting,
                "edit_count": hunks.len(),
                "hunks": hunks,
            }),
        )?;
        return Ok(if args.check && needs_formatting {
            Outcome::Problems
        } else {
            Outcome::Success
        });
    }
    if args.check {
        if needs_formatting {
            write_line(out, "<stdin>")?;
            return Ok(Outcome::Problems);
        }
        return Ok(Outcome::Success);
    }
    if args.dry_run {
        if needs_formatting {
            write_line(
                out,
                &format!("would format <stdin> ({} edit(s))", hunks.len()),
            )?;
        }
        return Ok(Outcome::Success);
    }
    if needs_formatting {
        doc.commit(None, &Transaction::new(edits), None, Timestamp::default())
            .map_err(|err| CliError::Usage(err.to_string()))?;
    }
    out.write_all(&doc.to_bytes())
        .map_err(|err| CliError::io("writing formatted Markdown", err))?;
    Ok(Outcome::Success)
}

fn run_live(args: &FormatArgs, out: &mut dyn Write) -> Result<Outcome, CliError> {
    let conn = ControlConnArgs {
        workspace: args.workspace.clone(),
        headless: false,
        live: true,
        mode: args.mode,
        client: args.client.clone(),
        json: args.json,
        ipc_dir: args.ipc_dir.clone(),
    };
    let ws = super::control::canonical_dir(&args.workspace);
    let check_only = args.check || args.dry_run || !args.write;

    let mut any_changed = false;
    let mut files = Vec::new();
    let mut changed_paths = Vec::new();

    for path_arg in &args.paths {
        let rel = path_arg
            .strip_prefix(&ws)
            .unwrap_or(path_arg)
            .to_string_lossy()
            .replace('\\', "/");
        let mut payload = json!({
            "path": rel,
            "level": args.level,
            "cjk_spacing": args.cjk_spacing,
            "check_only": check_only,
            "dry_run": args.dry_run,
        });
        if let Some(obj) = payload.as_object_mut() {
            if let Some(ref br) = args.block_ref {
                obj.insert("block_ref".to_owned(), json!(br));
            } else if !check_only {
                let read = super::control::dispatch_live_only(
                    &conn,
                    Some(ws.clone()),
                    "doc_read",
                    json!({ "path": rel }),
                )?;
                if let Some(rev) = read.get("revision").and_then(Value::as_u64) {
                    obj.insert("expected_revision".to_owned(), json!(rev));
                }
            }
        }
        let res =
            super::control::dispatch_live_only(&conn, Some(ws.clone()), "doc_format", payload)?;
        let changed = res.get("changed").and_then(Value::as_bool).unwrap_or(false);
        if changed {
            any_changed = true;
            changed_paths.push(rel.clone());
        }
        if !args.json {
            if args.check && changed {
                write_line(out, &escape_control(&rel))?;
            } else if args.dry_run && changed {
                let edits = res.get("edit_count").and_then(Value::as_u64).unwrap_or(0);
                write_line(
                    out,
                    &format!("would format {} ({edits} edit(s))", escape_control(&rel)),
                )?;
            } else if !check_only && changed {
                let edits = res.get("edit_count").and_then(Value::as_u64).unwrap_or(0);
                write_line(
                    out,
                    &format!("formatted {} ({edits} edit(s))", escape_control(&rel)),
                )?;
            }
        }
        files.push(res);
    }

    if args.json {
        write_json_pretty(
            out,
            &json!({
                "live": true,
                "level": args.level,
                "cjk_spacing": args.cjk_spacing,
                "dry_run": check_only,
                "write": !check_only,
                "check": args.check,
                "changed": changed_paths,
                "files": files,
            }),
        )?;
    }
    Ok(if args.check && any_changed {
        Outcome::Problems
    } else {
        Outcome::Success
    })
}
