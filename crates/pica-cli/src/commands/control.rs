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
use pica_mcp::{BatchOperation, ErrorCode, McpServer, ServerConfig, WriteMode};
use pica_workspace::{WorkspaceConfig, WorkspaceSession};
use serde_json::{Map, Value, json};

use crate::cli::{
    CallArgs, ControlConnArgs, DocAction, DocArgs, MetadataAction, ModeArg, OpenArgs,
    ProposalAction, ProposalArgs, RangeArgs, StatusArgs, UiAction, UiArgs,
};
use crate::commands::Outcome;
use crate::commands::daemon::send_daemon_command;
use crate::error::CliError;
use crate::output::write_json_pretty;

#[derive(Default)]
struct JsonArgs(Map<String, Value>);

impl JsonArgs {
    fn set(mut self, key: &str, value: impl Into<Value>) -> Self {
        self.0.insert(key.to_owned(), value.into());
        self
    }

    fn opt_str(mut self, key: &str, value: Option<&String>) -> Self {
        if let Some(val) = value {
            self.0.insert(key.to_owned(), Value::String(val.clone()));
        }
        self
    }

    fn opt_json<T: serde::Serialize>(mut self, key: &str, value: Option<&T>) -> Self {
        if let Some(val) = value {
            self.0.insert(key.to_owned(), json!(val));
        }
        self
    }

    fn flag(mut self, key: &str, enabled: bool) -> Self {
        if enabled {
            self.0.insert(key.to_owned(), Value::Bool(true));
        }
        self
    }

    fn build(self) -> Value {
        Value::Object(self.0)
    }
}

fn doc_edits_payload(path: &str, revision: Option<u64>, edits: Value, dry_run: bool) -> Value {
    JsonArgs::default()
        .set("path", path)
        .set("expected_revision", json!(revision))
        .set("edits", edits)
        .flag("dry_run", dry_run)
        .build()
}

fn doc_block_ref_edits_payload(
    path: &str,
    revision: Option<u64>,
    edits: Value,
    dry_run: bool,
) -> Value {
    let mut builder = JsonArgs::default()
        .set("path", path)
        .set("edits", edits)
        .flag("dry_run", dry_run);
    if let Some(rev) = revision {
        builder = builder.set("expected_revision", rev);
    }
    builder.build()
}

fn edits_all_use_block_ref(edits: &Value) -> bool {
    edits.as_array().is_some_and(|items| {
        !items.is_empty()
            && items
                .iter()
                .all(|item| item.get("block_ref").and_then(Value::as_str).is_some())
    })
}

enum ControlDispatchError {
    StaleRef(Value),
    Cli(CliError),
}

impl From<CliError> for ControlDispatchError {
    fn from(error: CliError) -> Self {
        Self::Cli(error)
    }
}

impl ControlDispatchError {
    fn into_cli(self) -> CliError {
        match self {
            Self::Cli(err) => err,
            Self::StaleRef(val) => CliError::CommandFailed {
                code: "STALE_REF".to_owned(),
                message: val
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("stale block_ref")
                    .to_owned(),
            },
        }
    }
}

fn emit_stale_ref(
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

pub(crate) enum LiveDispatchError {
    Offline(IpcError),
    Remote { code: String, message: String },
}

pub(crate) fn resolve_endpoint(ipc_dir: Option<&Path>) -> Result<Endpoint, CliError> {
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

pub(crate) fn send_live_command(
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

fn map_tool_failure(failure: pica_mcp::ToolFailure) -> ControlDispatchError {
    if failure.code == ErrorCode::StaleRef {
        ControlDispatchError::StaleRef(failure.to_value())
    } else {
        ControlDispatchError::Cli(CliError::CommandFailed {
            code: failure.code.as_str().to_owned(),
            message: failure.message,
        })
    }
}

fn run_headless_command(
    conn: &ControlConnArgs,
    command: &str,
    mut args: Value,
) -> Result<Value, ControlDispatchError> {
    let session = WorkspaceSession::open_unwatched(&conn.workspace, WorkspaceConfig::default())
        .map_err(CliError::from)?;
    let mode = conn.mode.map_or(WriteMode::AutoApply, map_mode);
    let config = ServerConfig {
        mode,
        ..ServerConfig::default()
    };
    let client = conn.effective_client();
    let mut server = McpServer::new(session, config);

    if command == "pica_guide" {
        let target = args
            .get("command")
            .and_then(Value::as_str)
            .map(str::to_owned);
        return server
            .command_guide(target.as_deref())
            .map_err(map_tool_failure);
    }
    if command == "pica_batch" {
        let dry_run = args
            .get("dry_run")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let atomic = args.get("atomic").and_then(Value::as_bool).unwrap_or(true);
        let ops_val = args.get("operations").cloned().unwrap_or(Value::Null);
        let operations: Vec<BatchOperation> = serde_json::from_value(ops_val).map_err(|err| {
            ControlDispatchError::Cli(CliError::Usage(format!(
                "invalid pica_batch operations: {err}"
            )))
        })?;
        return server
            .execute_batch(&client, operations, dry_run, atomic, Some(mode))
            .map_err(map_tool_failure);
    }

    // In one-shot headless mode, when a write command omitted `--revision`,
    // resolve the document's freshly opened revision inside this session.
    if let Some(obj) = args.as_object_mut()
        && obj.get("expected_revision").is_some_and(Value::is_null)
        && let Some(path) = obj.get("path").and_then(Value::as_str).map(str::to_owned)
    {
        let read = server
            .execute_command(&client, "doc_read", json!({ "path": path }), Some(mode))
            .map_err(map_tool_failure)?;
        if let Some(rev) = read.get("revision").and_then(Value::as_u64) {
            obj.insert("expected_revision".to_owned(), json!(rev));
        }
    }
    server
        .execute_command(&client, command, args, Some(mode))
        .map_err(map_tool_failure)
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
    let client = conn.effective_client();
    match send_live_command(
        conn.ipc_dir.as_deref(),
        workspace_hint,
        command,
        args,
        Some(&client),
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

fn dispatch_daemon_or_headless(
    conn: &ControlConnArgs,
    ws: &Path,
    command: &str,
    args: Value,
) -> Result<(Value, bool), ControlDispatchError> {
    let client = conn.effective_client();
    match send_daemon_command(
        conn.ipc_dir.as_deref(),
        Some(ws.to_path_buf()),
        command,
        args.clone(),
        Some(&client),
        conn.mode,
    ) {
        Ok(data) => Ok((data, false)),
        Err(IpcError::Remote { code, message }) => {
            if code == "STALE_REF" {
                Err(ControlDispatchError::StaleRef(json!({
                    "code": "STALE_REF",
                    "stale_ref": true,
                    "message": message,
                })))
            } else {
                Err(ControlDispatchError::Cli(CliError::CommandFailed {
                    code,
                    message,
                }))
            }
        }
        Err(_) => {
            let data = run_headless_command(conn, command, args)?;
            Ok((data, false))
        }
    }
}

fn dispatch_live_or_headless_detailed(
    conn: &ControlConnArgs,
    command: &str,
    args: Value,
) -> Result<(Value, bool), ControlDispatchError> {
    if conn.headless {
        let data = run_headless_command(conn, command, args)?;
        return Ok((data, false));
    }
    let client = conn.effective_client();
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
            Some(&client),
            None,
        ) {
            Ok(status)
                if status.get("host_mode").and_then(Value::as_str) != Some("serve")
                    && status
                        .get("workspace")
                        .and_then(Value::as_str)
                        .is_some_and(|live_ws| canonical_dir(Path::new(live_ws)) == ws) =>
            {
                return Err(ControlDispatchError::Cli(CliError::Usage(format!(
                    "`{command}` against a live desktop requires --revision <REV> from `pica doc read --json`"
                ))));
            }
            Ok(_) if conn.live => {
                return Err(ControlDispatchError::Cli(CliError::Usage(format!(
                    "`{command}` with --live requires --revision <REV> from `pica doc read --json`"
                ))));
            }
            Err(LiveDispatchError::Offline(err)) => {
                if conn.live || !is_desktop_genuinely_absent(conn.ipc_dir.as_deref(), &err) {
                    return Err(ControlDispatchError::Cli(CliError::Ipc(err)));
                }
                return dispatch_daemon_or_headless(conn, &ws, command, args);
            }
            _ => {
                return dispatch_daemon_or_headless(conn, &ws, command, args);
            }
        }
    }
    match send_live_command(
        conn.ipc_dir.as_deref(),
        Some(ws.clone()),
        command,
        args.clone(),
        Some(&client),
        conn.mode,
    ) {
        Ok(data) => Ok((data, true)),
        Err(LiveDispatchError::Offline(err)) => {
            if conn.live || !is_desktop_genuinely_absent(conn.ipc_dir.as_deref(), &err) {
                Err(ControlDispatchError::Cli(CliError::Ipc(err)))
            } else {
                dispatch_daemon_or_headless(conn, &ws, command, args)
            }
        }
        Err(LiveDispatchError::Remote { code, message }) => {
            if !conn.live && matches!(code.as_str(), "workspace_mismatch" | "no_workspace") {
                dispatch_daemon_or_headless(conn, &ws, command, args)
            } else if code == "STALE_REF" {
                Err(ControlDispatchError::StaleRef(json!({
                    "code": "STALE_REF",
                    "stale_ref": true,
                    "message": message,
                })))
            } else {
                Err(ControlDispatchError::Cli(CliError::CommandFailed {
                    code,
                    message,
                }))
            }
        }
    }
}

pub(crate) fn dispatch_live_or_headless(
    conn: &ControlConnArgs,
    command: &str,
    args: Value,
) -> Result<(Value, bool), CliError> {
    dispatch_live_or_headless_detailed(conn, command, args).map_err(ControlDispatchError::into_cli)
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
    let payload = JsonArgs::default()
        .set("path", path.display().to_string())
        .opt_str(
            "toast",
            toast
                .map(str::trim)
                .filter(|msg| !msg.is_empty())
                .map(str::to_owned)
                .as_ref(),
        )
        .build();
    let client = conn.effective_client();
    send_live_command(
        conn.ipc_dir.as_deref(),
        Some(workspace.to_path_buf()),
        "ui_open",
        payload,
        Some(&client),
        None,
    )
    .is_ok()
}

/// Runs `pica status`.
pub fn run_status(args: &StatusArgs, output: &mut dyn Write) -> Result<Outcome, CliError> {
    match send_live_command(
        args.ipc.ipc_dir.as_deref(),
        None,
        "ui_status",
        json!({}),
        Some("pica-cli"),
        None,
    ) {
        Ok(data) => {
            if args.ipc.json {
                write_json_pretty(output, &data)?;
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
            let daemon = send_daemon_command(
                args.ipc.ipc_dir.as_deref(),
                None,
                "daemon_status",
                json!({}),
                Some("pica-cli"),
                None,
            )
            .ok();
            let daemon_running = daemon.is_some();
            let mut offline = json!({
                "live": false,
                "daemon_running": daemon_running,
                "workspace": ws.display().to_string(),
            });
            if let Some(d) = daemon
                && let Some(obj) = offline.as_object_mut()
            {
                obj.insert("daemon".to_owned(), d);
            }
            if args.ipc.json {
                write_json_pretty(output, &offline)?;
            } else {
                writeln!(output, "status: offline (desktop not running)")
                    .map_err(|e| CliError::io("writing output", e))?;
                writeln!(
                    output,
                    "daemon: {}",
                    if daemon_running { "running" } else { "stopped" }
                )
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
        args.ipc.ipc_dir.as_deref(),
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
    if args.ipc.json {
        write_json_pretty(output, &data)?;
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
            JsonArgs::default().opt_str("path", path.as_ref()).build(),
            None,
        ),
        UiAction::Save { path, all } => (
            "ui_save",
            JsonArgs::default()
                .flag("all", *all)
                .opt_str("path", path.as_ref())
                .build(),
            Some(ws),
        ),
        UiAction::Close { path, force } => (
            "ui_close_tab",
            JsonArgs::default()
                .flag("force", *force)
                .opt_str("path", path.as_ref())
                .build(),
            Some(ws),
        ),
        UiAction::Projection { mode } => {
            ("ui_projection", json!({ "mode": mode.as_str() }), Some(ws))
        }
        UiAction::Context => ("editor_get_context", json!({}), Some(ws)),
        UiAction::Audit => ("ui_audit", json!({}), None),
        UiAction::Changes => ("ui_changes_list", json!({}), Some(ws)),
        UiAction::Keep { file, id } => (
            "ui_changes_keep",
            JsonArgs::default()
                .opt_str("path", file.as_ref())
                .opt_json("id", id.as_ref())
                .build(),
            Some(ws),
        ),
        UiAction::Revert { file, id } => (
            "ui_changes_revert",
            JsonArgs::default()
                .opt_str("path", file.as_ref())
                .opt_json("id", id.as_ref())
                .build(),
            Some(ws),
        ),
        UiAction::Reveal {
            path,
            section,
            offset,
        } => (
            "editor_reveal",
            JsonArgs::default()
                .set("path", path.as_str())
                .opt_str("section_slug", section.as_ref())
                .opt_json("offset", offset.as_ref())
                .build(),
            Some(ws),
        ),
    };
    let data = dispatch_live_only(&args.conn, hint, command, payload)?;
    write_json_pretty(output, &data)?;
    Ok(Outcome::Success)
}

/// Runs `pica doc <ACTION>`.
pub fn run_doc(
    args: &DocArgs,
    input: &mut dyn BufRead,
    output: &mut dyn Write,
) -> Result<Outcome, CliError> {
    let (command, payload) = match &args.action {
        DocAction::List { dir } => (
            "workspace_list",
            JsonArgs::default().opt_str("dir", dir.as_ref()).build(),
        ),
        DocAction::Tags { limit, prefix } => (
            "workspace_tags",
            JsonArgs::default()
                .opt_json("limit", limit.as_ref())
                .opt_str("prefix", prefix.as_ref())
                .build(),
        ),
        DocAction::Context {
            path,
            section,
            line,
            window,
            embed_images,
        } => (
            "doc_context",
            JsonArgs::default()
                .opt_str("path", path.as_ref())
                .opt_str("section_slug", section.as_ref())
                .opt_json("line", line.as_ref())
                .opt_json("window", window.as_ref())
                .flag("embed_images", *embed_images)
                .build(),
        ),
        DocAction::Metadata(meta) => match &meta.action {
            MetadataAction::Suggest { path, max_tags } => (
                "doc_metadata_suggest",
                JsonArgs::default()
                    .set("path", path.as_str())
                    .opt_json("max_tags", max_tags.as_ref())
                    .build(),
            ),
            MetadataAction::Get { path } => ("doc_frontmatter", json!({ "path": path })),
        },
        DocAction::Read {
            path,
            section,
            block_ref,
            start_line,
            end_line,
            multimodal,
            embed_images,
        } => {
            let mut builder = JsonArgs::default()
                .set("path", path.as_str())
                .opt_str("section_slug", section.as_ref())
                .opt_str("block_ref", block_ref.as_ref());
            if let (Some(start), Some(end)) = (start_line, end_line) {
                builder = builder.set("line_range", json!({ "start": start, "end": end }));
            }
            if *multimodal || *embed_images {
                (
                    "doc_read_multimodal",
                    builder.flag("embed_images", *embed_images).build(),
                )
            } else {
                ("doc_read", builder.build())
            }
        }
        DocAction::Search {
            query,
            regex,
            case_sensitive,
            whole_word,
            limit,
        } => (
            "workspace_search_structured",
            JsonArgs::default()
                .set("query", query.as_str())
                .flag("regex", *regex)
                .flag("case_sensitive", *case_sensitive)
                .flag("whole_word", *whole_word)
                .opt_json("limit", limit.as_ref())
                .build(),
        ),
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
            dry_run,
        } => {
            let body = read_text_payload(
                content.as_deref(),
                content_file.as_deref(),
                *stdin,
                input,
                "--content",
            )?;
            (
                "doc_create",
                JsonArgs::default()
                    .set("path", path.as_str())
                    .set("content", body)
                    .flag("overwrite", *overwrite)
                    .opt_json("expected_revision", revision.as_ref())
                    .flag("dry_run", *dry_run)
                    .build(),
            )
        }
        DocAction::Edit {
            path,
            revision,
            edits_json,
            dry_run,
        } => {
            let edits: Value = serde_json::from_str(edits_json).map_err(|err| {
                CliError::Usage(format!("--edits-json must be a JSON array: {err}"))
            })?;
            let payload = if revision.is_none() && edits_all_use_block_ref(&edits) {
                doc_block_ref_edits_payload(path, None, edits, *dry_run)
            } else {
                doc_edits_payload(path, *revision, edits, *dry_run)
            };
            ("doc_apply_edits", payload)
        }
        DocAction::Insert {
            path,
            revision,
            offset,
            line,
            block_ref,
            before,
            payload,
            dry_run,
        } => {
            let body = read_text_payload(
                payload.text.as_deref(),
                payload.text_file.as_deref(),
                payload.stdin,
                input,
                "--text",
            )?;
            if let Some(br) = block_ref {
                let pos = if *before { "before" } else { "after" };
                (
                    "doc_apply_edits",
                    doc_block_ref_edits_payload(
                        path,
                        *revision,
                        json!([{ "block_ref": br, "position": pos, "replacement": body }]),
                        *dry_run,
                    ),
                )
            } else {
                let range = if let Some(off) = offset {
                    json!({ "start": off, "end": off })
                } else if let Some(l) = line {
                    if *l == 0 {
                        return Err(CliError::Usage("--line is 1-based".to_owned()));
                    }
                    json!({
                        "start": { "line": l, "column": 0 },
                        "end": { "line": l, "column": 0 },
                    })
                } else {
                    return Err(CliError::Usage(
                        "provide --offset <BYTE>, --line <N>, or --block-ref <REF> for `pica doc insert`"
                            .to_owned(),
                    ));
                };
                (
                    "doc_apply_edits",
                    doc_edits_payload(
                        path,
                        *revision,
                        json!([{ "range": range, "replacement": body }]),
                        *dry_run,
                    ),
                )
            }
        }
        DocAction::Replace {
            path,
            revision,
            range,
            payload,
            dry_run,
        } => {
            let body = read_text_payload(
                payload.text.as_deref(),
                payload.text_file.as_deref(),
                payload.stdin,
                input,
                "--text",
            )?;
            if let Some(br) = &range.block_ref {
                (
                    "doc_apply_edits",
                    doc_block_ref_edits_payload(
                        path,
                        *revision,
                        json!([{ "block_ref": br, "position": "replace", "replacement": body }]),
                        *dry_run,
                    ),
                )
            } else {
                let range_val = build_edit_range(range, "replace")?;
                (
                    "doc_apply_edits",
                    doc_edits_payload(
                        path,
                        *revision,
                        json!([{ "range": range_val, "replacement": body }]),
                        *dry_run,
                    ),
                )
            }
        }
        DocAction::Delete {
            path,
            revision,
            range,
            dry_run,
        } => {
            if let Some(br) = &range.block_ref {
                (
                    "doc_apply_edits",
                    doc_block_ref_edits_payload(
                        path,
                        *revision,
                        json!([{ "block_ref": br, "position": "delete" }]),
                        *dry_run,
                    ),
                )
            } else {
                let range_val = build_edit_range(range, "delete")?;
                (
                    "doc_apply_edits",
                    doc_edits_payload(
                        path,
                        *revision,
                        json!([{ "range": range_val, "replacement": "" }]),
                        *dry_run,
                    ),
                )
            }
        }
        DocAction::EditSection {
            path,
            revision,
            section,
            block_ref,
            op,
            markdown,
            markdown_file,
            stdin,
            dry_run,
        } => {
            let body = read_text_payload(
                markdown.as_deref(),
                markdown_file.as_deref(),
                *stdin,
                input,
                "--markdown",
            )?;
            let mut builder = JsonArgs::default()
                .set("path", path.as_str())
                .set("mode", op.as_str())
                .set("markdown", body)
                .flag("dry_run", *dry_run);
            if let Some(br) = block_ref {
                builder = builder.set("block_ref", br.as_str());
                if let Some(rev) = revision {
                    builder = builder.set("expected_revision", *rev);
                }
            } else if let Some(sec) = section {
                builder = builder
                    .set("section_slug", sec.as_str())
                    .set("expected_revision", json!(revision));
            } else {
                return Err(CliError::Usage(
                    "provide --section <SLUG> or --block-ref <REF> for `pica doc edit-section`"
                        .to_owned(),
                ));
            }
            ("doc_edit_section", builder.build())
        }
        DocAction::SetFrontmatter {
            path,
            revision,
            title,
            summary,
            slug,
            tags,
            patch_json,
            remove_keys,
            dry_run,
        } => {
            let mut patch: Map<String, Value> = match patch_json {
                Some(raw) => serde_json::from_str(raw).map_err(|err| {
                    CliError::Usage(format!("--patch-json must be a JSON object: {err}"))
                })?,
                None => Map::new(),
            };
            if let Some(t) = title {
                patch.insert("title".to_owned(), Value::String(t.clone()));
            }
            if let Some(s) = summary {
                patch.insert("summary".to_owned(), Value::String(s.clone()));
            }
            if let Some(sl) = slug {
                patch.insert("slug".to_owned(), Value::String(sl.clone()));
            }
            if !tags.is_empty() {
                let normalized: Vec<Value> = tags
                    .iter()
                    .map(|raw| raw.trim().trim_start_matches('#').trim())
                    .filter(|s| !s.is_empty())
                    .map(|s| Value::String(s.to_owned()))
                    .collect();
                patch.insert("tags".to_owned(), Value::Array(normalized));
            }
            (
                "doc_update_frontmatter",
                JsonArgs::default()
                    .set("path", path.as_str())
                    .set("expected_revision", json!(revision))
                    .set("patch", Value::Object(patch))
                    .set("remove_keys", json!(remove_keys))
                    .flag("dry_run", *dry_run)
                    .build(),
            )
        }
        DocAction::Fix {
            path,
            revision,
            dry_run,
        } => (
            "doc_apply_lint_fixes",
            JsonArgs::default()
                .set("path", path.as_str())
                .set("expected_revision", json!(revision))
                .flag("dry_run", *dry_run)
                .build(),
        ),
        DocAction::Rename {
            from,
            to,
            no_update_links,
            allow_incomplete,
            dry_run,
        } => (
            "doc_rename",
            JsonArgs::default()
                .set("from_path", from.as_str())
                .set("to_path", to.as_str())
                .set("update_links", !no_update_links)
                .set("allow_incomplete", *allow_incomplete)
                .flag("dry_run", *dry_run)
                .build(),
        ),
    };

    let (data, _live) = match dispatch_live_or_headless_detailed(&args.conn, command, payload) {
        Ok(res) => res,
        Err(ControlDispatchError::StaleRef(stale)) => {
            return emit_stale_ref(&stale, args.conn.json, output);
        }
        Err(ControlDispatchError::Cli(err)) => return Err(err),
    };
    if args.conn.json {
        write_json_pretty(output, &data)?;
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
                write_json_pretty(output, &data)?;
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
                write_json_pretty(output, &data)?;
            }
        }
        DocAction::Tags { .. } => {
            if let Some(tags) = data.get("tags").and_then(Value::as_array) {
                if tags.is_empty() {
                    writeln!(output, "no tags found")
                        .map_err(|e| CliError::io("writing output", e))?;
                } else {
                    for entry in tags {
                        let tag = entry.get("tag").and_then(Value::as_str).unwrap_or("");
                        let count = entry.get("count").and_then(Value::as_u64).unwrap_or(0);
                        let docs = entry
                            .get("document_count")
                            .and_then(Value::as_u64)
                            .unwrap_or(0);
                        writeln!(output, "#{tag}  ({count} uses across {docs} docs)")
                            .map_err(|e| CliError::io("writing output", e))?;
                    }
                }
            } else {
                write_json_pretty(output, &data)?;
            }
        }
        DocAction::Outline { .. } => {
            if let Some(headings) = data.get("headings").and_then(Value::as_array) {
                for heading in headings {
                    let level = heading.get("level").and_then(Value::as_u64).unwrap_or(1) as usize;
                    let title = heading
                        .get("title")
                        .or_else(|| heading.get("text"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let slug = heading.get("slug").and_then(Value::as_str).unwrap_or("");
                    let hashes = "#".repeat(level.clamp(1, 6));
                    if let Some(block_ref) = heading.get("block_ref").and_then(Value::as_str) {
                        writeln!(output, "{hashes} {title}  [{slug}]  {block_ref}")
                            .map_err(|e| CliError::io("writing output", e))?;
                    } else {
                        writeln!(output, "{hashes} {title}  [{slug}]")
                            .map_err(|e| CliError::io("writing output", e))?;
                    }
                }
            } else {
                write_json_pretty(output, &data)?;
            }
        }
        _ => write_json_pretty(output, &data)?,
    }
    Ok(Outcome::Success)
}

/// Runs `pica proposal <ACTION>`.
pub fn run_proposal(args: &ProposalArgs, output: &mut dyn Write) -> Result<Outcome, CliError> {
    let ws = canonical_dir(&args.conn.workspace);
    let (command, payload) = match &args.action {
        ProposalAction::List => ("ui_proposal_list", json!({})),
        ProposalAction::Show { id, cursor } => (
            "ui_proposal_show",
            JsonArgs::default()
                .set("id", *id)
                .opt_str("cursor", cursor.as_ref())
                .build(),
        ),
        ProposalAction::Accept { id, plan_hash } => (
            "ui_proposal_accept",
            JsonArgs::default()
                .set("id", *id)
                .opt_str("plan_hash", plan_hash.as_ref())
                .build(),
        ),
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

/// Runs `pica call <COMMAND>`.
pub fn run_call(args: &CallArgs, output: &mut dyn Write) -> Result<Outcome, CliError> {
    let mut payload: Value = match &args.args_json {
        Some(raw) => serde_json::from_str(raw)
            .map_err(|err| CliError::Usage(format!("--args-json is not valid JSON: {err}")))?,
        None => json!({}),
    };
    if let Some(obj) = payload.as_object_mut() {
        if args.dry_run {
            obj.insert("dry_run".to_owned(), Value::Bool(true));
        }
        if args.atomic {
            obj.insert("atomic".to_owned(), Value::Bool(true));
        }
    }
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
        match dispatch_live_or_headless_detailed(&args.conn, &args.command, payload) {
            Ok((data, _)) => data,
            Err(ControlDispatchError::StaleRef(stale)) => {
                return emit_stale_ref(&stale, true, output);
            }
            Err(ControlDispatchError::Cli(err)) => return Err(err),
        }
    };
    write_json_pretty(output, &data)?;
    Ok(Outcome::Success)
}

fn build_edit_range(range: &RangeArgs, verb: &str) -> Result<Value, CliError> {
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
