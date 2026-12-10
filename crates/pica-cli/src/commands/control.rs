//! Live desktop control-plane and headless semantic document commands.
//!
//! Commands talk to the running Pica desktop over its current-user Unix socket
//! (`pica-ipc`) first so edits land directly in the live editor's canonical
//! `Rope` / lossless CST. When no desktop holds the requested workspace (and
//! `--live` is not set), document commands fall back cleanly to headless disk
//! execution over the same `WorkspaceSession` + `pica-mcp` semantic engine.

use std::fs;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

use pica_ipc::{Endpoint, IpcClient, IpcError};
use pica_mcp::{McpServer, ServerConfig, WriteMode};
use pica_workspace::{WorkspaceConfig, WorkspaceSession};
use serde_json::{Map, Value, json};

use crate::cli::{
    CallArgs, ControlConnArgs, DocAction, DocArgs, ModeArg, OpenArgs, ProposalAction, ProposalArgs,
    StatusArgs, UiAction, UiArgs,
};
use crate::commands::Outcome;
use crate::error::CliError;

enum LiveDispatchError {
    Offline(IpcError),
    Remote { code: String, message: String },
}

fn resolve_endpoint(ipc_dir: Option<&Path>) -> Result<Endpoint, CliError> {
    if let Some(dir) = ipc_dir {
        return Ok(Endpoint::new(dir.to_path_buf()));
    }
    if let Some(env_dir) = std::env::var_os("PICA_IPC_DIR")
        && !env_dir.is_empty()
    {
        return Ok(Endpoint::new(PathBuf::from(env_dir)));
    }
    Endpoint::user().map_err(CliError::Ipc)
}

pub(crate) fn canonical_dir(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn map_mode(mode: ModeArg) -> WriteMode {
    match mode {
        ModeArg::ReadOnly => WriteMode::ReadOnly,
        ModeArg::InlineReview => WriteMode::InlineReview,
        ModeArg::ReviewRequired => WriteMode::ReviewRequired,
        ModeArg::AutoApply => WriteMode::AutoApply,
    }
}

fn is_desktop_genuinely_absent(ipc_dir: Option<&Path>, err: &IpcError) -> bool {
    if let Ok(endpoint) = resolve_endpoint(ipc_dir)
        && endpoint.is_primary_running()
    {
        return false;
    }
    match err {
        IpcError::Io(io_err) => !matches!(
            io_err.kind(),
            std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
        ),
        IpcError::Unsupported => true,
        IpcError::Protocol(_)
        | IpcError::FrameTooLarge { .. }
        | IpcError::VersionMismatch { .. }
        | IpcError::Remote { .. } => false,
    }
}

fn send_live_command(
    ipc_dir: Option<&Path>,
    workspace: Option<PathBuf>,
    command: &str,
    args: Value,
    client_name: Option<&str>,
    mode: Option<ModeArg>,
) -> Result<Value, LiveDispatchError> {
    let endpoint = resolve_endpoint(ipc_dir).map_err(|err| LiveDispatchError::Remote {
        code: "ipc_endpoint".to_owned(),
        message: err.to_string(),
    })?;
    match IpcClient::command(
        &endpoint,
        workspace,
        command,
        args,
        client_name.map(str::to_owned),
        mode.map(|m| m.as_str().to_owned()),
    ) {
        Ok(data) => Ok(data),
        Err(IpcError::Remote { code, message }) => Err(LiveDispatchError::Remote { code, message }),
        Err(other) => Err(LiveDispatchError::Offline(other)),
    }
}

fn run_headless_command(
    conn: &ControlConnArgs,
    command: &str,
    mut args: Value,
) -> Result<Value, CliError> {
    let session = WorkspaceSession::open(&conn.workspace, WorkspaceConfig::default())?;
    let mode = conn.mode.map_or(WriteMode::AutoApply, map_mode);
    let config = ServerConfig {
        mode,
        ..ServerConfig::default()
    };
    let mut server = McpServer::new(session, config);
    // In one-shot headless mode, when a write command omitted `--revision`,
    // resolve the document's freshly opened revision inside this session.
    if let Some(obj) = args.as_object_mut()
        && obj.get("expected_revision").is_some_and(Value::is_null)
        && let Some(path) = obj.get("path").and_then(Value::as_str).map(str::to_owned)
    {
        let read = server
            .execute_command(
                &conn.client,
                "doc_read",
                json!({ "path": path }),
                Some(mode),
            )
            .map_err(|failure| CliError::CommandFailed {
                code: failure.code.as_str().to_owned(),
                message: failure.message,
            })?;
        if let Some(rev) = read.get("revision").and_then(Value::as_u64) {
            obj.insert("expected_revision".to_owned(), json!(rev));
        }
    }
    server
        .execute_command(&conn.client, command, args, Some(mode))
        .map_err(|failure| CliError::CommandFailed {
            code: failure.code.as_str().to_owned(),
            message: failure.message,
        })
}

pub(crate) fn dispatch_live_only(
    conn: &ControlConnArgs,
    workspace_hint: Option<PathBuf>,
    command: &str,
    args: Value,
) -> Result<Value, CliError> {
    if conn.headless {
        return Err(CliError::Usage(format!(
            "`{command}` requires a running Pica desktop and cannot run with --headless"
        )));
    }
    match send_live_command(
        conn.ipc_dir.as_deref(),
        workspace_hint,
        command,
        args,
        Some(&conn.client),
        conn.mode,
    ) {
        Ok(data) => Ok(data),
        Err(LiveDispatchError::Offline(err)) => {
            if conn.live {
                Err(CliError::Ipc(err))
            } else {
                Err(CliError::Usage(format!(
                    "Pica desktop is not running ({err}); open Pica desktop to use `{command}`"
                )))
            }
        }
        Err(LiveDispatchError::Remote { code, message }) => {
            Err(CliError::CommandFailed { code, message })
        }
    }
}

pub(crate) fn dispatch_live_or_headless(
    conn: &ControlConnArgs,
    command: &str,
    args: Value,
) -> Result<(Value, bool), CliError> {
    if conn.headless {
        let data = run_headless_command(conn, command, args)?;
        return Ok((data, false));
    }
    let missing_live_revision = args
        .as_object()
        .is_some_and(|obj| obj.get("expected_revision").is_some_and(Value::is_null));
    let ws = canonical_dir(&conn.workspace);
    if missing_live_revision {
        // Check if desktop is holding this workspace; if so, require explicit --revision
        // so live edits never silently bypass optimistic concurrency.
        match send_live_command(
            conn.ipc_dir.as_deref(),
            None,
            "ui_status",
            json!({}),
            Some(&conn.client),
            None,
        ) {
            Ok(status)
                if status
                    .get("workspace")
                    .and_then(Value::as_str)
                    .is_some_and(|live_ws| canonical_dir(Path::new(live_ws)) == ws) =>
            {
                return Err(CliError::Usage(format!(
                    "`{command}` against a live desktop requires --revision <REV> from `pica doc read --json`"
                )));
            }
            Ok(_) if conn.live => {
                return Err(CliError::Usage(format!(
                    "`{command}` with --live requires --revision <REV> from `pica doc read --json`"
                )));
            }
            Err(LiveDispatchError::Offline(err)) => {
                if conn.live || !is_desktop_genuinely_absent(conn.ipc_dir.as_deref(), &err) {
                    return Err(CliError::Ipc(err));
                }
                let data = run_headless_command(conn, command, args)?;
                return Ok((data, false));
            }
            _ => {
                let data = run_headless_command(conn, command, args)?;
                return Ok((data, false));
            }
        }
    }
    match send_live_command(
        conn.ipc_dir.as_deref(),
        Some(ws),
        command,
        args.clone(),
        Some(&conn.client),
        conn.mode,
    ) {
        Ok(data) => Ok((data, true)),
        Err(LiveDispatchError::Offline(err)) => {
            if conn.live || !is_desktop_genuinely_absent(conn.ipc_dir.as_deref(), &err) {
                Err(CliError::Ipc(err))
            } else {
                let data = run_headless_command(conn, command, args)?;
                Ok((data, false))
            }
        }
        Err(LiveDispatchError::Remote { code, message }) => {
            if !conn.live && matches!(code.as_str(), "workspace_mismatch" | "no_workspace") {
                let data = run_headless_command(conn, command, args)?;
                Ok((data, false))
            } else {
                Err(CliError::CommandFailed { code, message })
            }
        }
    }
}

fn write_json(output: &mut dyn Write, value: &Value) -> Result<(), CliError> {
    serde_json::to_writer_pretty(&mut *output, value)?;
    writeln!(output).map_err(|source| CliError::io("writing output", source))?;
    Ok(())
}

fn read_text_payload(
    inline: Option<&str>,
    file: Option<&Path>,
    use_stdin: bool,
    input: &mut dyn BufRead,
    flag_hint: &str,
) -> Result<String, CliError> {
    use std::io::Read as _;
    let max_bytes = pica_ipc::MAX_MESSAGE_BYTES;
    if let Some(text) = inline {
        if text.len() > max_bytes {
            return Err(CliError::Usage(format!(
                "input payload exceeds the {max_bytes}-byte limit"
            )));
        }
        return Ok(text.to_owned());
    }
    if let Some(path) = file {
        let mut f = fs::File::open(path)
            .map_err(|source| CliError::io(format!("reading {}", path.display()), source))?;
        let mut bytes = Vec::new();
        (&mut f)
            .take(max_bytes as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|source| CliError::io(format!("reading {}", path.display()), source))?;
        if bytes.len() > max_bytes {
            return Err(CliError::Usage(format!(
                "{} exceeds the {max_bytes}-byte payload limit",
                path.display()
            )));
        }
        return String::from_utf8(bytes).map_err(|err| {
            CliError::io(
                format!("decoding UTF-8 in {}", path.display()),
                std::io::Error::new(std::io::ErrorKind::InvalidData, err),
            )
        });
    }
    if use_stdin {
        let mut bytes = Vec::new();
        input
            .take(max_bytes as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|source| CliError::io("reading stdin", source))?;
        if bytes.len() > max_bytes {
            return Err(CliError::Usage(format!(
                "stdin payload exceeds the {max_bytes}-byte limit"
            )));
        }
        return String::from_utf8(bytes).map_err(|err| {
            CliError::io(
                "decoding UTF-8 from stdin",
                std::io::Error::new(std::io::ErrorKind::InvalidData, err),
            )
        });
    }
    Err(CliError::Usage(format!(
        "provide {flag_hint}, --*-file, or --stdin"
    )))
}

/// Best-effort live desktop notification after `pica style` persists `settings.toml`.
pub(crate) fn notify_settings_reloaded(ipc_dir: Option<&Path>, settings_toml: &str) -> bool {
    send_live_command(
        ipc_dir,
        None,
        "ui_reload_settings",
        json!({ "settings_toml": settings_toml }),
        Some("pica-cli"),
        None,
    )
    .is_ok()
}

/// Best-effort live desktop open with an optional subtle top micro-toast (used by `pica artifact publish --open`).
pub(crate) fn try_open_with_toast(
    conn: &ControlConnArgs,
    workspace: &Path,
    path: &Path,
    toast: Option<&str>,
) -> bool {
    if conn.headless {
        return false;
    }
    let mut payload = Map::new();
    payload.insert("path".to_owned(), json!(path.display().to_string()));
    if let Some(msg) = toast
        && !msg.trim().is_empty()
    {
        payload.insert("toast".to_owned(), json!(msg.trim()));
    }
    send_live_command(
        conn.ipc_dir.as_deref(),
        Some(workspace.to_path_buf()),
        "ui_open",
        Value::Object(payload),
        Some(&conn.client),
        None,
    )
    .is_ok()
}

/// Runs `pica status`.
pub fn run_status(args: &StatusArgs, output: &mut dyn Write) -> Result<Outcome, CliError> {
    match send_live_command(
        args.ipc_dir.as_deref(),
        None,
        "ui_status",
        json!({}),
        Some("pica-cli"),
        None,
    ) {
        Ok(data) => {
            if args.json {
                write_json(output, &data)?;
            } else {
                let ws = data
                    .get("workspace")
                    .and_then(Value::as_str)
                    .unwrap_or("(welcome)");
                let doc = data
                    .get("active_document")
                    .and_then(Value::as_str)
                    .unwrap_or("(none)");
                let dirty = data
                    .get("active_document_dirty")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let proj = data
                    .get("projection")
                    .and_then(Value::as_str)
                    .unwrap_or("-");
                let proposals = data
                    .get("pending_proposals")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let mode = data
                    .get("write_mode")
                    .and_then(Value::as_str)
                    .unwrap_or("review-required");
                writeln!(output, "status: live").map_err(|e| CliError::io("writing output", e))?;
                writeln!(output, "workspace: {ws}")
                    .map_err(|e| CliError::io("writing output", e))?;
                writeln!(
                    output,
                    "active_document: {doc}{}",
                    if dirty { " (modified)" } else { "" }
                )
                .map_err(|e| CliError::io("writing output", e))?;
                writeln!(output, "projection: {proj}")
                    .map_err(|e| CliError::io("writing output", e))?;
                writeln!(output, "write_mode: {mode}")
                    .map_err(|e| CliError::io("writing output", e))?;
                writeln!(output, "pending_proposals: {proposals}")
                    .map_err(|e| CliError::io("writing output", e))?;
            }
            Ok(Outcome::Success)
        }
        Err(LiveDispatchError::Offline(_)) => {
            let ws = canonical_dir(&args.workspace);
            let offline = json!({
                "live": false,
                "workspace": ws.display().to_string(),
            });
            if args.json {
                write_json(output, &offline)?;
            } else {
                writeln!(output, "status: offline (desktop not running)")
                    .map_err(|e| CliError::io("writing output", e))?;
                writeln!(output, "workspace: {}", ws.display())
                    .map_err(|e| CliError::io("writing output", e))?;
            }
            Ok(Outcome::Success)
        }
        Err(LiveDispatchError::Remote { code, message }) => {
            Err(CliError::CommandFailed { code, message })
        }
    }
}

/// Runs `pica open <PATH>`.
pub fn run_open(args: &OpenArgs, output: &mut dyn Write) -> Result<Outcome, CliError> {
    let target = if args.path.is_absolute() {
        args.path.clone()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(&args.path))
            .unwrap_or_else(|_| args.path.clone())
    };
    let resolved = fs::canonicalize(&target).unwrap_or(target);
    let data = send_live_command(
        args.ipc_dir.as_deref(),
        None,
        "ui_open",
        json!({ "path": resolved.display().to_string() }),
        Some("pica-cli"),
        None,
    )
    .map_err(|err| match err {
        LiveDispatchError::Offline(ipc) => CliError::Usage(format!(
            "Pica desktop is not running ({ipc}); launch pica-desktop first"
        )),
        LiveDispatchError::Remote { code, message } => CliError::CommandFailed { code, message },
    })?;
    if args.json {
        write_json(output, &data)?;
    } else {
        writeln!(output, "opened {}", resolved.display())
            .map_err(|e| CliError::io("writing output", e))?;
    }
    Ok(Outcome::Success)
}

/// Runs `pica ui <ACTION>`.
pub fn run_ui(args: &UiArgs, output: &mut dyn Write) -> Result<Outcome, CliError> {
    let ws = canonical_dir(&args.conn.workspace);
    let (command, payload, hint) = match &args.action {
        UiAction::Focus { path } => (
            "ui_focus",
            path.as_ref()
                .map_or_else(|| json!({}), |p| json!({ "path": p })),
            None,
        ),
        UiAction::Save { path, all } => {
            let mut obj = Map::new();
            if *all {
                obj.insert("all".to_owned(), Value::Bool(true));
            }
            if let Some(p) = path {
                obj.insert("path".to_owned(), Value::String(p.clone()));
            }
            ("ui_save", Value::Object(obj), Some(ws))
        }
        UiAction::Close { path, force } => {
            let mut obj = Map::new();
            if *force {
                obj.insert("force".to_owned(), Value::Bool(true));
            }
            if let Some(p) = path {
                obj.insert("path".to_owned(), Value::String(p.clone()));
            }
            ("ui_close_tab", Value::Object(obj), Some(ws))
        }
        UiAction::Projection { mode } => {
            ("ui_projection", json!({ "mode": mode.as_str() }), Some(ws))
        }
        UiAction::Context => ("editor_get_context", json!({}), Some(ws)),
        UiAction::Audit => ("ui_audit", json!({}), None),
        UiAction::Changes => ("ui_changes_list", json!({}), Some(ws)),
        UiAction::Keep { file, id } => {
            let mut obj = Map::new();
            if let Some(f) = file {
                obj.insert("path".to_owned(), Value::String(f.clone()));
            }
            if let Some(hunk_id) = id {
                obj.insert("id".to_owned(), json!(hunk_id));
            }
            ("ui_changes_keep", Value::Object(obj), Some(ws))
        }
        UiAction::Revert { file, id } => {
            let mut obj = Map::new();
            if let Some(f) = file {
                obj.insert("path".to_owned(), Value::String(f.clone()));
            }
            if let Some(hunk_id) = id {
                obj.insert("id".to_owned(), json!(hunk_id));
            }
            ("ui_changes_revert", Value::Object(obj), Some(ws))
        }
        UiAction::Reveal {
            path,
            section,
            offset,
        } => {
            let mut obj = Map::new();
            obj.insert("path".to_owned(), Value::String(path.clone()));
            if let Some(slug) = section {
                obj.insert("section_slug".to_owned(), Value::String(slug.clone()));
            }
            if let Some(off) = offset {
                obj.insert("offset".to_owned(), json!(off));
            }
            ("editor_reveal", Value::Object(obj), Some(ws))
        }
    };
    let data = dispatch_live_only(&args.conn, hint, command, payload)?;
    write_json(output, &data)?;
    Ok(Outcome::Success)
}

/// Runs `pica doc <ACTION>`.
pub fn run_doc(
    args: &DocArgs,
    input: &mut dyn BufRead,
    output: &mut dyn Write,
) -> Result<Outcome, CliError> {
    let (command, payload) = match &args.action {
        DocAction::List { dir } => {
            let mut obj = Map::new();
            if let Some(d) = dir {
                obj.insert("dir".to_owned(), Value::String(d.clone()));
            }
            ("workspace_list", Value::Object(obj))
        }
        DocAction::Read {
            path,
            section,
            start_line,
            end_line,
            multimodal,
            embed_images,
        } => {
            let mut obj = Map::new();
            obj.insert("path".to_owned(), Value::String(path.clone()));
            if let Some(slug) = section {
                obj.insert("section_slug".to_owned(), Value::String(slug.clone()));
            }
            if let (Some(start), Some(end)) = (start_line, end_line) {
                obj.insert(
                    "line_range".to_owned(),
                    json!({ "start": start, "end": end }),
                );
            }
            if *multimodal || *embed_images {
                if *embed_images {
                    obj.insert("embed_images".to_owned(), Value::Bool(true));
                }
                ("doc_read_multimodal", Value::Object(obj))
            } else {
                ("doc_read", Value::Object(obj))
            }
        }
        DocAction::Search {
            query,
            regex,
            case_sensitive,
            whole_word,
            limit,
        } => {
            let mut obj = Map::new();
            obj.insert("query".to_owned(), Value::String(query.clone()));
            if *regex {
                obj.insert("regex".to_owned(), Value::Bool(true));
            }
            if *case_sensitive {
                obj.insert("case_sensitive".to_owned(), Value::Bool(true));
            }
            if *whole_word {
                obj.insert("whole_word".to_owned(), Value::Bool(true));
            }
            if let Some(lim) = limit {
                obj.insert("limit".to_owned(), json!(lim));
            }
            ("workspace_search_structured", Value::Object(obj))
        }
        DocAction::Outline { path } => ("doc_outline", json!({ "path": path })),
        DocAction::Ast { path } => ("doc_ast", json!({ "path": path })),
        DocAction::Frontmatter { path } => ("doc_frontmatter", json!({ "path": path })),
        DocAction::Backlinks { path } => ("doc_backlinks", json!({ "path": path })),
        DocAction::Diagnostics { path } => ("doc_diagnostics", json!({ "path": path })),
        DocAction::Create {
            path,
            content,
            content_file,
            stdin,
            overwrite,
            revision,
        } => {
            let body = read_text_payload(
                content.as_deref(),
                content_file.as_deref(),
                *stdin,
                input,
                "--content",
            )?;
            let mut obj = Map::new();
            obj.insert("path".to_owned(), Value::String(path.clone()));
            obj.insert("content".to_owned(), Value::String(body));
            if *overwrite {
                obj.insert("overwrite".to_owned(), Value::Bool(true));
            }
            if let Some(rev) = revision {
                obj.insert("expected_revision".to_owned(), json!(rev));
            }
            ("doc_create", Value::Object(obj))
        }
        DocAction::EditSection {
            path,
            revision,
            section,
            op,
            markdown,
            markdown_file,
            stdin,
        } => {
            let body = read_text_payload(
                markdown.as_deref(),
                markdown_file.as_deref(),
                *stdin,
                input,
                "--markdown",
            )?;
            (
                "doc_edit_section",
                json!({
                    "path": path,
                    "expected_revision": revision,
                    "section_slug": section,
                    "mode": op.as_str(),
                    "markdown": body,
                }),
            )
        }
        DocAction::SetFrontmatter {
            path,
            revision,
            patch_json,
            remove_keys,
        } => {
            let patch: Map<String, Value> = match patch_json {
                Some(raw) => serde_json::from_str(raw).map_err(|err| {
                    CliError::Usage(format!("--patch-json must be a JSON object: {err}"))
                })?,
                None => Map::new(),
            };
            (
                "doc_update_frontmatter",
                json!({
                    "path": path,
                    "expected_revision": revision,
                    "patch": patch,
                    "remove_keys": remove_keys,
                }),
            )
        }
        DocAction::Fix { path, revision } => (
            "doc_apply_lint_fixes",
            json!({
                "path": path,
                "expected_revision": revision,
            }),
        ),
        DocAction::Rename {
            from,
            to,
            no_update_links,
            allow_incomplete,
        } => (
            "doc_rename",
            json!({
                "from_path": from,
                "to_path": to,
                "update_links": !no_update_links,
                "allow_incomplete": allow_incomplete,
            }),
        ),
    };

    let (data, _live) = dispatch_live_or_headless(&args.conn, command, payload)?;
    if args.conn.json {
        write_json(output, &data)?;
        return Ok(Outcome::Success);
    }

    match &args.action {
        DocAction::Read { .. } => {
            if let Some(content) = data.get("text").and_then(Value::as_str) {
                output
                    .write_all(content.as_bytes())
                    .map_err(|e| CliError::io("writing output", e))?;
                if !content.ends_with('\n') {
                    writeln!(output).map_err(|e| CliError::io("writing output", e))?;
                }
            } else {
                write_json(output, &data)?;
            }
        }
        DocAction::List { .. } => {
            if let Some(entries) = data.get("entries").and_then(Value::as_array) {
                for entry in entries {
                    let kind = entry.get("kind").and_then(Value::as_str).unwrap_or("file");
                    let path = entry.get("path").and_then(Value::as_str).unwrap_or("");
                    let suffix = if kind == "dir" || kind == "directory" {
                        "/"
                    } else {
                        ""
                    };
                    writeln!(output, "{path}{suffix}")
                        .map_err(|e| CliError::io("writing output", e))?;
                }
            } else {
                write_json(output, &data)?;
            }
        }
        DocAction::Outline { .. } => {
            if let Some(headings) = data.get("headings").and_then(Value::as_array) {
                for heading in headings {
                    let level = heading.get("level").and_then(Value::as_u64).unwrap_or(1) as usize;
                    let title = heading.get("text").and_then(Value::as_str).unwrap_or("");
                    let slug = heading.get("slug").and_then(Value::as_str).unwrap_or("");
                    let hashes = "#".repeat(level.clamp(1, 6));
                    writeln!(output, "{hashes} {title}  [{slug}]")
                        .map_err(|e| CliError::io("writing output", e))?;
                }
            } else {
                write_json(output, &data)?;
            }
        }
        _ => write_json(output, &data)?,
    }
    Ok(Outcome::Success)
}

/// Runs `pica proposal <ACTION>`.
pub fn run_proposal(args: &ProposalArgs, output: &mut dyn Write) -> Result<Outcome, CliError> {
    let ws = canonical_dir(&args.conn.workspace);
    let (command, payload) = match &args.action {
        ProposalAction::List => ("ui_proposal_list", json!({})),
        ProposalAction::Show { id, cursor } => {
            let mut obj = Map::new();
            obj.insert("id".to_owned(), json!(id));
            if let Some(c) = cursor {
                obj.insert("cursor".to_owned(), Value::String(c.clone()));
            }
            ("ui_proposal_show", Value::Object(obj))
        }
        ProposalAction::Accept { id, plan_hash } => {
            let mut obj = Map::new();
            obj.insert("id".to_owned(), json!(id));
            if let Some(h) = plan_hash {
                obj.insert("plan_hash".to_owned(), Value::String(h.clone()));
            }
            ("ui_proposal_accept", Value::Object(obj))
        }
        ProposalAction::Reject { id } => ("ui_proposal_reject", json!({ "id": id })),
    };

    let data = dispatch_live_only(&args.conn, Some(ws), command, payload)?;
    if args.conn.json {
        write_json(output, &data)?;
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
        _ => write_json(output, &data)?,
    }
    Ok(Outcome::Success)
}

/// Runs `pica call <COMMAND>`.
pub fn run_call(args: &CallArgs, output: &mut dyn Write) -> Result<Outcome, CliError> {
    let payload: Value = match &args.args_json {
        Some(raw) => serde_json::from_str(raw)
            .map_err(|err| CliError::Usage(format!("--args-json is not valid JSON: {err}")))?,
        None => json!({}),
    };
    let is_live_only = args.command.starts_with("ui_") || args.command.starts_with("editor_");
    let data = if is_live_only {
        let hint = if matches!(
            args.command.as_str(),
            "ui_status" | "ui_open" | "ui_focus" | "ui_audit" | "ui_reload_settings"
        ) {
            None
        } else {
            Some(canonical_dir(&args.conn.workspace))
        };
        dispatch_live_only(&args.conn, hint, &args.command, payload)?
    } else {
        dispatch_live_or_headless(&args.conn, &args.command, payload)?.0
    };
    write_json(output, &data)?;
    Ok(Outcome::Success)
}
