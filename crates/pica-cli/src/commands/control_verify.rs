//! Verification-gated edit payload helpers and structured `VERIFY_FAILED` output
//! for `pica doc apply` / `pica doc edit --format-touched --verify`.

use std::io::Write;

use serde_json::{Map, Value, json};

use crate::cli::{ProposalAction, ProposalArgs, RangeArgs};
use crate::commands::Outcome;
use crate::commands::control::{canonical_dir, dispatch_live_only};
use crate::error::CliError;
use crate::output::write_json_pretty;

#[derive(Clone, Copy, Default)]
pub(super) struct DocEditGuards {
    pub(super) dry_run: bool,
    pub(super) format_touched: bool,
    pub(super) format_level: u8,
    pub(super) verify: bool,
    pub(super) omit_null_revision: bool,
}

pub(super) fn doc_edits_payload_with_guards(
    path: &str,
    revision: Option<u64>,
    edits: Value,
    guards: DocEditGuards,
) -> Value {
    let mut map = Map::new();
    map.insert("path".to_owned(), json!(path));
    map.insert("edits".to_owned(), edits);
    if guards.dry_run {
        map.insert("dry_run".to_owned(), Value::Bool(true));
    }
    if guards.format_touched {
        map.insert("format_touched".to_owned(), Value::Bool(true));
        if guards.format_level > 1 {
            map.insert("format_level".to_owned(), json!(guards.format_level));
        }
    }
    if guards.verify {
        map.insert("verify".to_owned(), Value::Bool(true));
    }
    if guards.omit_null_revision {
        if let Some(rev) = revision {
            map.insert("expected_revision".to_owned(), json!(rev));
        }
    } else {
        map.insert("expected_revision".to_owned(), json!(revision));
    }
    Value::Object(map)
}

pub(super) fn parse_verify_failed_payload(message: &str) -> Value {
    if let Ok(val) = serde_json::from_str::<Value>(message)
        && val.get("new_errors").is_some()
    {
        return val;
    }
    json!({
        "code": "VERIFY_FAILED",
        "verified": false,
        "rejected": true,
        "message": message,
    })
}

pub(crate) fn emit_stale_ref_value(
    stale: &Value,
    json_mode: bool,
    output: &mut dyn Write,
) -> Result<Outcome, CliError> {
    emit_stale_ref(stale, json_mode, output)
}

pub(super) fn emit_stale_ref(
    stale: &Value,
    json_mode: bool,
    output: &mut dyn Write,
) -> Result<Outcome, CliError> {
    if json_mode {
        write_json_pretty(output, stale)?;
    } else {
        let requested = stale
            .get("requested_ref")
            .and_then(Value::as_str)
            .unwrap_or("<block_ref>");
        let message = stale
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("target block fingerprint is stale");
        writeln!(output, "STALE_REF ({requested}): {message}")
            .map_err(|e| CliError::io("writing output", e))?;
        if let Some(current_ref) = stale.get("current_ref").and_then(Value::as_str) {
            let excerpt = stale
                .get("current_excerpt")
                .and_then(Value::as_str)
                .unwrap_or("");
            writeln!(output, "  current: {current_ref}  {excerpt:?}")
                .map_err(|e| CliError::io("writing output", e))?;
        }
        if let Some(hint) = stale.get("suggested_action").and_then(Value::as_str) {
            writeln!(output, "  hint: {hint}").map_err(|e| CliError::io("writing output", e))?;
        }
    }
    Ok(Outcome::Incomplete)
}

pub(super) fn emit_verify_failed(
    payload: &Value,
    json_mode: bool,
    output: &mut dyn Write,
) -> Result<Outcome, CliError> {
    if json_mode {
        write_json_pretty(output, payload)?;
    } else {
        let message = payload
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("write rejected by --verify");
        writeln!(output, "VERIFY_FAILED: {message}")
            .map_err(|e| CliError::io("writing output", e))?;
        if let Some(errors) = payload.get("new_errors").and_then(Value::as_array) {
            for err in errors {
                let code = err.get("code").and_then(Value::as_str).unwrap_or("VMD");
                let line = err.get("line").and_then(Value::as_u64).unwrap_or(1);
                let col = err.get("column").and_then(Value::as_u64).unwrap_or(1);
                let msg = err.get("message").and_then(Value::as_str).unwrap_or("");
                let br = err.get("block_ref").and_then(Value::as_str).unwrap_or("");
                writeln!(output, "  {line}:{col} [{code}] {br}: {msg}")
                    .map_err(|e| CliError::io("writing output", e))?;
            }
        }
        if let Some(hint) = payload.get("hint").and_then(Value::as_str) {
            writeln!(output, "  hint: {hint}").map_err(|e| CliError::io("writing output", e))?;
        }
    }
    Ok(Outcome::Problems)
}

/// Runs `pica proposal <ACTION>`.
pub fn run_proposal(args: &ProposalArgs, output: &mut dyn Write) -> Result<Outcome, CliError> {
    let ws = canonical_dir(&args.conn.workspace);
    let (command, payload) = match &args.action {
        ProposalAction::List => ("ui_proposal_list", json!({})),
        ProposalAction::Show { id, cursor } => {
            let mut m = Map::new();
            m.insert("id".to_owned(), json!(*id));
            if let Some(c) = cursor {
                m.insert("cursor".to_owned(), json!(c));
            }
            ("ui_proposal_show", Value::Object(m))
        }
        ProposalAction::Accept { id, plan_hash } => {
            let mut m = Map::new();
            m.insert("id".to_owned(), json!(*id));
            if let Some(h) = plan_hash {
                m.insert("plan_hash".to_owned(), json!(h));
            }
            ("ui_proposal_accept", Value::Object(m))
        }
        ProposalAction::Reject { id } => ("ui_proposal_reject", json!({ "id": id })),
    };

    let data = dispatch_live_only(&args.conn, Some(ws), command, payload)?;
    if args.conn.json {
        write_json_pretty(output, &data)?;
        return Ok(Outcome::Success);
    }

    match &args.action {
        ProposalAction::List => {
            let proposals = data
                .get("proposals")
                .and_then(Value::as_array)
                .map_or(&[][..], Vec::as_slice);
            if proposals.is_empty() {
                writeln!(output, "no pending proposals")
                    .map_err(|e| CliError::io("writing output", e))?;
            } else {
                for p in proposals {
                    let id = p.get("id").and_then(Value::as_u64).unwrap_or(0);
                    let client = p.get("client").and_then(Value::as_str).unwrap_or("-");
                    let kind = p.get("kind").and_then(Value::as_str).unwrap_or("-");
                    let paths = p
                        .get("paths")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(Value::as_str)
                                .collect::<Vec<_>>()
                                .join(", ")
                        })
                        .unwrap_or_default();
                    let status = p
                        .get("status")
                        .and_then(|s| s.get("state"))
                        .and_then(Value::as_str)
                        .unwrap_or("ready");
                    writeln!(output, "#{id} [{status}] ({client}) {kind}: {paths}")
                        .map_err(|e| CliError::io("writing output", e))?;
                }
            }
        }
        _ => write_json_pretty(output, &data)?,
    }
    Ok(Outcome::Success)
}

pub(super) fn build_edit_range(range: &RangeArgs, verb: &str) -> Result<Value, CliError> {
    if let (Some(s), Some(e)) = (range.start, range.end) {
        return Ok(json!({ "start": s, "end": e }));
    }
    if let (Some(sl), Some(el)) = (range.start_line, range.end_line) {
        if sl == 0 || el == 0 {
            return Err(CliError::Usage(
                "--start-line and --end-line are 1-based".to_owned(),
            ));
        }
        return Ok(json!({
            "start": { "line": sl, "column": 0 },
            "end": { "line": el, "column": 0 },
        }));
    }
    Err(CliError::Usage(format!(
        "provide --start/--end, --start-line/--end-line, or --block-ref <REF> for `pica doc {verb}`"
    )))
}
