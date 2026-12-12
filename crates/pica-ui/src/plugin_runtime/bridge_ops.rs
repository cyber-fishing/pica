//! Write/mutation staging, private KV, proxied HTTPS, and `@rune/ui` whitelist
//! handlers dispatched by [`super::bridge`].

use std::path::{Component, Path};

use pica_buffer::{BufferOffset, Rope, SelectionSet, TextEdit, Transaction};
use pica_markdown::{
    DialectFlags, LintConfig, SyntaxTree, diagnostics_with_lints, outline, preferred_lint_edits,
};
use pica_workbench::plugin_contract::ui_component_spec;
use pica_workbench::plugin_security::OutboundHttpRequest;
use serde_json::{Value, json};

use super::bridge::BridgeShared;
use super::http_proxy::execute_proxied_http_request;

/// Maximum private KV entries per plugin.
const MAX_KV_ENTRIES: usize = 256;
/// Maximum total UTF-8 bytes in a plugin's private KV store (256 KiB).
const MAX_KV_BYTES: usize = 256 * 1024;

pub(super) fn handle_doc_apply_edits(
    state: &mut BridgeShared,
    args: &Value,
) -> Result<Value, String> {
    let raw_path = args
        .get("path")
        .and_then(Value::as_str)
        .ok_or_else(|| "doc.apply_edits requires 'path'".to_owned())?;
    let expected_rev = args.get("expected_revision").and_then(Value::as_u64);
    let summary = args
        .get("summary")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let raw_edits = args
        .get("edits")
        .and_then(Value::as_array)
        .ok_or_else(|| "doc.apply_edits requires 'edits' array".to_owned())?;

    let mut edits = Vec::with_capacity(raw_edits.len());
    for item in raw_edits {
        let start = item
            .get("start")
            .and_then(Value::as_u64)
            .ok_or_else(|| "edit missing numeric 'start'".to_owned())? as usize;
        let end = item
            .get("end")
            .and_then(Value::as_u64)
            .ok_or_else(|| "edit missing numeric 'end'".to_owned())? as usize;
        let replacement = item
            .get("replacement")
            .and_then(Value::as_str)
            .ok_or_else(|| "edit missing string 'replacement'".to_owned())?
            .to_owned();
        edits.push(TextEdit::replace(
            BufferOffset::new(start)..BufferOffset::new(end),
            replacement,
        ));
    }

    let arg_dry_run = args
        .get("dry_run")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    stage_edits_on_tx(state, raw_path, expected_rev, edits, arg_dry_run, summary)
}

pub(super) fn handle_doc_edit_section(
    state: &mut BridgeShared,
    args: &Value,
) -> Result<Value, String> {
    let raw_path = args
        .get("path")
        .and_then(Value::as_str)
        .ok_or_else(|| "doc.edit_section requires 'path'".to_owned())?;
    let slug = args
        .get("section_slug")
        .and_then(Value::as_str)
        .ok_or_else(|| "doc.edit_section requires 'section_slug'".to_owned())?;
    let content = args
        .get("content")
        .and_then(Value::as_str)
        .ok_or_else(|| "doc.edit_section requires 'content'".to_owned())?;
    let mode = args
        .get("mode")
        .and_then(Value::as_str)
        .unwrap_or("replace");
    let expected_rev = args.get("expected_revision").and_then(Value::as_u64);
    let dry_run = args
        .get("dry_run")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let (edit_range, replacement) = {
        let tx = state
            .active_tx
            .as_mut()
            .ok_or_else(|| "write operation not permitted in read-only panel render".to_owned())?;
        let rel = tx.resolve_staged_path(raw_path)?;
        let staged = tx.ensure_doc_loaded(&rel)?;
        let syntax = SyntaxTree::parse(&staged.current_rope, DialectFlags::default());
        let headings = outline(&syntax, &staged.current_rope);
        let secs = pica_mcp::sections(&headings, staged.current_rope.end());
        let section = headings
            .iter()
            .zip(secs)
            .find(|(h, _)| h.slug == slug)
            .map(|(_, s)| s)
            .ok_or_else(|| format!("section slug '{slug}' not found"))?;
        match mode {
            "replace" => (section.heading_end..section.range.end, content.to_owned()),
            "append" => (section.range.end..section.range.end, content.to_owned()),
            "prepend" => (section.heading_end..section.heading_end, content.to_owned()),
            other => return Err(format!("unsupported edit_section mode '{other}'")),
        }
    };
    stage_edits_on_tx(
        state,
        raw_path,
        expected_rev,
        vec![TextEdit::replace(edit_range, replacement)],
        dry_run,
        Some(format!("Edit section '{slug}'")),
    )
}

pub(super) fn handle_doc_update_frontmatter(
    state: &mut BridgeShared,
    args: &Value,
) -> Result<Value, String> {
    let raw_path = args
        .get("path")
        .and_then(Value::as_str)
        .ok_or_else(|| "doc.update_frontmatter requires 'path'".to_owned())?;
    let updates = args
        .get("set")
        .and_then(Value::as_object)
        .ok_or_else(|| "doc.update_frontmatter requires 'set' object".to_owned())?;
    let expected_rev = args.get("expected_revision").and_then(Value::as_u64);
    let dry_run = args
        .get("dry_run")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let (edit, new_lines) = {
        let tx = state
            .active_tx
            .as_mut()
            .ok_or_else(|| "write operation not permitted in read-only panel render".to_owned())?;
        let rel = tx.resolve_staged_path(raw_path)?;
        let staged = tx.ensure_doc_loaded(&rel)?;
        let full_text = staged.current_rope.to_string();
        let mut block = String::from("---\n");
        for (k, v) in updates {
            let val_str = match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            block.push_str(k);
            block.push_str(": ");
            block.push_str(&val_str);
            block.push('\n');
        }
        block.push_str("---\n");
        let end = if let Some(rest) = full_text.strip_prefix("---\n")
            && let Some(close) = rest.find("\n---\n")
        {
            BufferOffset::new(4 + close + 5)
        } else {
            BufferOffset::ZERO
        };
        (
            TextEdit::replace(BufferOffset::ZERO..end, block),
            updates.len(),
        )
    };
    stage_edits_on_tx(
        state,
        raw_path,
        expected_rev,
        vec![edit],
        dry_run,
        Some(format!("Update {new_lines} frontmatter key(s)")),
    )
}

pub(super) fn handle_doc_apply_lint_fixes(
    state: &mut BridgeShared,
    args: &Value,
) -> Result<Value, String> {
    let raw_path = args
        .get("path")
        .and_then(Value::as_str)
        .ok_or_else(|| "doc.apply_lint_fixes requires 'path'".to_owned())?;
    let expected_rev = args.get("expected_revision").and_then(Value::as_u64);
    let dry_run = args
        .get("dry_run")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let edits = {
        let tx = state
            .active_tx
            .as_mut()
            .ok_or_else(|| "write operation not permitted in read-only panel render".to_owned())?;
        let rel = tx.resolve_staged_path(raw_path)?;
        let staged = tx.ensure_doc_loaded(&rel)?;
        let syntax = SyntaxTree::parse(&staged.current_rope, DialectFlags::default());
        let set = diagnostics_with_lints(&syntax, &staged.current_rope, &LintConfig::default());
        preferred_lint_edits(&set).map_err(|e| format!("lint fix generation failed: {e}"))?
    };
    stage_edits_on_tx(
        state,
        raw_path,
        expected_rev,
        edits,
        dry_run,
        Some("Apply lint fixes".to_owned()),
    )
}

fn stage_edits_on_tx(
    state: &mut BridgeShared,
    raw_path: &str,
    expected_rev: Option<u64>,
    edits: Vec<TextEdit>,
    arg_dry_run: bool,
    summary: Option<String>,
) -> Result<Value, String> {
    let tx = state
        .active_tx
        .as_mut()
        .ok_or_else(|| "document write not permitted outside transactional command".to_owned())?;
    let effective_dry_run = arg_dry_run || tx.default_dry_run;
    let rel = tx.resolve_staged_path(raw_path)?;
    let staged = tx.ensure_doc_loaded(&rel)?;
    if let Some(exp) = expected_rev
        && exp != staged.base_revision.get()
    {
        return Err(format!(
            "stale expected_revision for '{rel}': expected {exp}, current {}",
            staged.base_revision.get()
        ));
    }
    let edit_count = edits.len();
    let preview_tx = Transaction::new(edits.clone());
    let (next_rope, _) = preview_tx
        .apply(
            &staged.current_rope,
            &SelectionSet::caret(BufferOffset::ZERO),
        )
        .map_err(|err| format!("invalid edit batch for '{rel}': {err}"))?;
    let preview_text = next_rope.to_string();

    if effective_dry_run {
        tx.dry_run_edit_count = tx.dry_run_edit_count.saturating_add(edit_count);
        return Ok(json!({
            "path": rel,
            "applied": false,
            "dry_run": true,
            "edit_count": edit_count,
            "preview_text": preview_text,
        }));
    }

    if staged.write_calls == 0 {
        staged.first_batch_edits = Some(edits);
    } else {
        staged.first_batch_edits = None;
    }
    staged.write_calls = staged.write_calls.saturating_add(1);
    staged.total_edit_count = staged.total_edit_count.saturating_add(edit_count);
    staged.current_rope = next_rope;
    if summary.is_some() {
        staged.summary = summary;
    }
    Ok(json!({
        "path": rel,
        "applied": true,
        "dry_run": false,
        "edit_count": edit_count,
        "preview_text": preview_text,
    }))
}

pub(super) fn handle_kv_get(state: &BridgeShared, args: &Value) -> Result<Value, String> {
    let key = args
        .get("key")
        .and_then(Value::as_str)
        .ok_or_else(|| "kv.get requires string 'key'".to_owned())?;
    let val = state.kv.borrow().get(key).cloned();
    Ok(json!({ "key": key, "value": val }))
}

pub(super) fn handle_kv_set(state: &BridgeShared, args: &Value) -> Result<Value, String> {
    let key = args
        .get("key")
        .and_then(Value::as_str)
        .ok_or_else(|| "kv.set requires string 'key'".to_owned())?;
    let mut store = state.kv.borrow_mut();
    match args.get("value") {
        None | Some(Value::Null) => {
            store.remove(key);
            Ok(json!({ "ok": true, "removed": true }))
        }
        Some(Value::String(val)) => {
            if !store.contains_key(key) && store.len() >= MAX_KV_ENTRIES {
                return Err(format!("kv.set exceeded max entries ({MAX_KV_ENTRIES})"));
            }
            let current_bytes: usize = store
                .iter()
                .filter(|(k, _)| k.as_str() != key)
                .map(|(k, v)| k.len() + v.len())
                .sum();
            if current_bytes.saturating_add(key.len() + val.len()) > MAX_KV_BYTES {
                return Err(format!(
                    "kv.set exceeded max storage ({MAX_KV_BYTES} bytes)"
                ));
            }
            store.insert(key.to_owned(), val.clone());
            Ok(json!({ "ok": true }))
        }
        Some(_) => Err("kv.set 'value' must be a string or null".to_owned()),
    }
}

pub(super) fn handle_http_request(state: &BridgeShared, args: &Value) -> Result<Value, String> {
    let tx = state
        .active_tx
        .as_ref()
        .ok_or_else(|| "http.request requires an active plugin command context".to_owned())?;
    let method = args
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or("GET")
        .to_owned();
    let url = args
        .get("url")
        .and_then(Value::as_str)
        .ok_or_else(|| "http.request requires string 'url'".to_owned())?
        .to_owned();
    let mut headers = Vec::new();
    if let Some(obj) = args.get("headers").and_then(Value::as_object) {
        for (k, v) in obj {
            if let Some(s) = v.as_str() {
                headers.push((k.clone(), s.to_owned()));
            }
        }
    }
    let body = args.get("body").and_then(Value::as_str).map(str::to_owned);
    let req = OutboundHttpRequest {
        method,
        url,
        headers,
        body,
    };
    let resp = execute_proxied_http_request(
        &state.plugin_id,
        &tx.current_content_hash,
        &tx.approvals,
        tx.vault.as_ref(),
        &req,
        tx.http_transport.as_deref(),
    )?;
    Ok(json!({
        "status": resp.status,
        "body": resp.body,
        "headers": resp.headers,
    }))
}

pub(super) fn handle_ui_render(args: &Value) -> Result<Value, String> {
    if let Some(component) = args.get("component").and_then(Value::as_str)
        && ui_component_spec(component).is_none()
    {
        return Err(format!(
            "component '{component}' is not in the @rune/ui whitelist"
        ));
    }
    Ok(json!({ "ok": true }))
}

pub(super) fn build_outline_json(path: &str, rev: u64, syntax: &SyntaxTree, rope: &Rope) -> Value {
    let items = outline(syntax, rope);
    let headings: Vec<Value> = items
        .iter()
        .map(|h| {
            let line = u64::from(rope.offset_to_point(h.range.start).row).saturating_add(1);
            json!({
                "level": h.level,
                "text": h.title,
                "slug": h.slug,
                "line": line,
                "range": {
                    "start": h.range.start.get(),
                    "end": h.range.end.get(),
                }
            })
        })
        .collect();
    json!({
        "path": path,
        "revision": rev,
        "headings": headings,
    })
}

pub(super) fn build_diagnostics_json(
    path: &str,
    rev: u64,
    syntax: &SyntaxTree,
    rope: &Rope,
) -> Value {
    let set = diagnostics_with_lints(syntax, rope, &LintConfig::default());
    let items: Vec<Value> = set
        .iter()
        .map(|d| {
            let line = u64::from(rope.offset_to_point(d.span.start).row).saturating_add(1);
            json!({
                "code": format!("{:?}", d.code),
                "severity": format!("{:?}", d.severity),
                "message": format!("{:?}", d.code),
                "line": line,
            })
        })
        .collect();
    json!({
        "path": path,
        "revision": rev,
        "diagnostics": items,
    })
}

pub(super) fn parse_line_range(val: Option<&Value>) -> Option<(usize, usize)> {
    let obj = val?.as_object()?;
    let start = obj.get("start")?.as_u64()? as usize;
    let end = obj.get("end")?.as_u64()? as usize;
    Some((start.max(1), end.max(start.max(1))))
}

pub(super) fn slice_line_range(text: &str, range: Option<(usize, usize)>) -> String {
    let Some((start, end)) = range else {
        return text.to_owned();
    };
    text.lines()
        .enumerate()
        .filter_map(|(i, line)| {
            let line_no = i + 1;
            (line_no >= start && line_no <= end).then_some(line)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) fn normalize_workspace_rel_path(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err("path must be a non-empty workspace-relative path".to_owned());
    }
    let path = Path::new(trimmed);
    if path.is_absolute() {
        return Err(format!("unauthorized absolute path '{trimmed}'"));
    }
    let mut parts = Vec::new();
    for comp in path.components() {
        match comp {
            Component::Normal(seg) => parts.push(seg.to_string_lossy().into_owned()),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!(
                    "unauthorized path '{trimmed}': parent traversal is forbidden"
                ));
            }
        }
    }
    if parts.is_empty() {
        return Err("path must name a file inside the workspace".to_owned());
    }
    Ok(parts.join("/"))
}
