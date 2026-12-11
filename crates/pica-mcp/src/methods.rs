//! Server methods: MCP `initialize`, compact dual-tool facade (`tools/list`,
//! `tools/call` exposing `pica`, `pica_batch`, and `pica_guide`), response
//! budgeting, direct control-plane `execute_command`, transactional
//! `execute_batch`, and multi-agent collision tracking.

use std::collections::HashSet;
use std::path::PathBuf;

use pica_buffer::Revision;
use pica_workspace::WorkspacePath;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::activity::{AgentTouch, ConcurrentAgentWarning, workspace_touch};
use crate::clock;
use crate::error::{ErrorCode, ToolFailure};
use crate::gate::DocGate;
use crate::identity::{ProposalOwner, agent_from_env, resolve_client_identity};
use crate::proposal::ProposalId;
use crate::protocol::{INVALID_PARAMS, INVALID_REQUEST, RpcError};
use crate::server::{McpServer, WriteMode, parse_params};
use crate::tools::{self, ToolContext, ToolKind};

/// Protocol versions this server speaks, oldest first.
const SUPPORTED_VERSIONS: [&str; 3] = ["2024-11-05", "2025-03-26", "2025-06-18"];
/// The version offered when the client's is not supported.
const LATEST_VERSION: &str = "2025-06-18";
/// Maximum operations permitted in one `pica_batch` call.
const MAX_BATCH_OPERATIONS: usize = 64;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InitializeParams {
    protocol_version: String,
    client_info: Option<ClientInfo>,
}

#[derive(Deserialize)]
struct ClientInfo {
    name: String,
}

#[derive(Deserialize)]
struct ToolsCallParams {
    name: String,
    #[serde(default)]
    arguments: Option<Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PicaToolArgs {
    command: String,
    #[serde(default)]
    args: Value,
    #[serde(default)]
    dry_run: bool,
    #[serde(default = "default_true")]
    atomic: bool,
}

/// One command step inside a `pica_batch` execution.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BatchOperation {
    /// Control-plane command name (e.g. `doc_apply_edits`, `doc_edit_section`).
    pub command: String,
    /// Arguments object passed to `command` (defaults to `{}`).
    #[serde(default)]
    pub args: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PicaBatchArgs {
    operations: Vec<BatchOperation>,
    #[serde(default)]
    dry_run: bool,
    #[serde(default = "default_true")]
    atomic: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PicaGuideArgs {
    #[serde(default)]
    command: Option<String>,
}

const fn default_true() -> bool {
    true
}

/// Pre-operation snapshot of one file touched during an atomic batch.
struct PreOpFileState {
    rel: WorkspacePath,
    disk_path: PathBuf,
    existed_on_disk: bool,
    disk_bytes: Option<Vec<u8>>,
    was_open: bool,
    was_dirty: bool,
    pre_revision: Option<Revision>,
}

/// One completed step recorded for reverse-order atomic rollback.
struct RollbackStep {
    command: String,
    pre_states: Vec<PreOpFileState>,
}

impl McpServer {
    pub(crate) fn initialize(&mut self, params: Option<Value>) -> Result<Value, RpcError> {
        if self.initialized {
            return Err(RpcError::new(
                INVALID_REQUEST,
                "already initialized; the client identity is fixed by the first initialize",
            ));
        }
        let params: InitializeParams = parse_params(params)?;
        if let Some(info) = params
            .client_info
            .filter(|info| !info.name.trim().is_empty())
        {
            self.client = info.name.trim().to_owned();
        } else if let Some(detected) = agent_from_env() {
            self.client = detected.to_owned();
        }
        self.initialized = true;
        let version = if SUPPORTED_VERSIONS.contains(&params.protocol_version.as_str()) {
            params.protocol_version.as_str()
        } else {
            LATEST_VERSION
        };
        Ok(json!({
            "protocolVersion": version,
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "pica", "version": env!("CARGO_PKG_VERSION") },
        }))
    }

    /// Compact dual-tool MCP facade (`tools/list`): exposes 3 minimal-schema
    /// tools (`pica`, `pica_batch`, `pica_guide`) instead of ~30 verbose schemas.
    #[must_use]
    pub(crate) fn tools_list(&self) -> Value {
        json!({
            "tools": [
                {
                    "name": "pica",
                    "description": "Execute a Pica workspace or document command (CST read/outline/search/edit/section/table/frontmatter/diagnostics/export). Supports self-verifying block_ref (#path~4char), dry_run diff preview, and atomic execution. Call pica_guide for command details.",
                    "inputSchema": {
                        "type": "object",
                        "required": ["command"],
                        "additionalProperties": false,
                        "properties": {
                            "command": { "type": "string", "description": "Control-plane command name (e.g. doc_read, doc_outline, doc_apply_edits, doc_edit_section, workspace_search)." },
                            "args": { "type": "object", "description": "Command arguments object (defaults to {})." },
                            "dry_run": { "type": "boolean", "description": "Preview write changes without mutating disk, live buffers, or proposals." },
                            "atomic": { "type": "boolean", "description": "Single-transaction atomic execution (default true)." }
                        }
                    }
                },
                {
                    "name": "pica_batch",
                    "description": "Execute multiple Pica commands sequentially with dry_run preview and atomic all-or-nothing rollback on failure.",
                    "inputSchema": {
                        "type": "object",
                        "required": ["operations"],
                        "additionalProperties": false,
                        "properties": {
                            "operations": {
                                "type": "array",
                                "minItems": 1,
                                "items": {
                                    "type": "object",
                                    "required": ["command"],
                                    "additionalProperties": false,
                                    "properties": {
                                        "command": { "type": "string" },
                                        "args": { "type": "object" }
                                    }
                                }
                            },
                            "dry_run": { "type": "boolean", "description": "Preview every operation without mutating workspace state." },
                            "atomic": { "type": "boolean", "description": "Roll back earlier mutations if any operation fails (default true)." }
                        }
                    }
                },
                {
                    "name": "pica_guide",
                    "description": "On-demand self-documentation of available Pica commands, arguments, block_ref addressing, and dry_run/atomic semantics.",
                    "inputSchema": {
                        "type": "object",
                        "additionalProperties": false,
                        "properties": {
                            "command": { "type": "string", "description": "Optional command name to inspect in detail." }
                        }
                    }
                }
            ]
        })
    }

    /// Handles MCP `tools/call`, dispatching through `execute_command`,
    /// `execute_batch`, or `command_guide` and enforcing `max_response_chars`.
    pub(crate) fn tools_call(&mut self, params: Option<Value>) -> Result<Value, RpcError> {
        let params: ToolsCallParams = parse_params(params)?;
        let raw_args = params.arguments.unwrap_or_else(|| json!({}));
        let client = self.effective_mcp_client();
        let outcome: Result<Value, ToolFailure> = match params.name.as_str() {
            "pica" => {
                let parsed: PicaToolArgs = parse_params(Some(raw_args))?;
                let _atomic = parsed.atomic;
                let args = normalize_object_args(parsed.args)?;
                self.execute_command_with_options(
                    &client,
                    &parsed.command,
                    args,
                    None,
                    parsed.dry_run,
                    None,
                )
            }
            "pica_batch" => {
                let parsed: PicaBatchArgs = parse_params(Some(raw_args))?;
                self.execute_batch(
                    &client,
                    parsed.operations,
                    parsed.dry_run,
                    parsed.atomic,
                    None,
                )
            }
            "pica_guide" => {
                let parsed: PicaGuideArgs = parse_params(Some(raw_args))?;
                self.command_guide(parsed.command.as_deref())
            }
            other => {
                return Err(RpcError::new(
                    INVALID_PARAMS,
                    format!("unknown tool {other:?}; use pica, pica_batch, or pica_guide"),
                ));
            }
        };

        let budget = self.config.max_response_chars;
        Ok(match outcome {
            Ok(value) => format_tool_result(value, false, budget),
            Err(failure) => format_tool_result(failure.to_value(), true, budget),
        })
    }

    /// Executes a registered control-plane command directly (protocol-free, without
    /// JSON-RPC/MCP framing or `initialize` handshake) for the `pica` CLI and Live
    /// desktop control plane.
    ///
    /// Preserves all Pica invariants: single canonical `WorkspaceSession` / `Rope`,
    /// `DocGate` optimistic revision validation, `WriteMode` policy enforcement,
    /// `ProposalStore` review ledger, `AgentChange` recording, `RevealRequest`,
    /// and multi-agent collision detection (`concurrent_agents`).
    ///
    /// # Errors
    ///
    /// Returns a structured [`ToolFailure`] when the command name is unknown,
    /// arguments fail schema/type deserialization, or a domain/revision/policy gate
    /// rejects the operation.
    pub fn execute_command(
        &mut self,
        client: &str,
        name: &str,
        arguments: Value,
        mode_override: Option<WriteMode>,
    ) -> Result<Value, ToolFailure> {
        self.execute_command_with_options(client, name, arguments, mode_override, false, None)
    }

    fn execute_command_with_options(
        &mut self,
        client: &str,
        name: &str,
        arguments: Value,
        mode_override: Option<WriteMode>,
        dry_run_override: bool,
        mut deferred_touches: Option<&mut Vec<AgentTouch>>,
    ) -> Result<Value, ToolFailure> {
        let tool = self
            .tools
            .iter()
            .find(|tool| tool.name() == name && (self.live || !tool.live_only()))
            .ok_or_else(|| {
                ToolFailure::new(
                    ErrorCode::InvalidArgument,
                    format!("unknown or unavailable command: {name}"),
                )
            })?;
        let tool_kind = tool.kind();
        let effective_mode = mode_override.unwrap_or(self.config.mode);
        let effective_client = self.resolve_effective_client(client);
        let is_dry_run = dry_run_override
            || arguments
                .get("dry_run")
                .and_then(Value::as_bool)
                .unwrap_or(false);
        let is_write = tool_kind != ToolKind::Read && !is_dry_run;
        let arg_path = extract_arg_path(&arguments);
        let arg_targets = extract_arg_targets(&arguments);

        let mut agent_changes = Vec::new();
        let mut context = ToolContext {
            gate: DocGate {
                workspace: &mut self.workspace,
                ledger: &mut self.ledger,
                cache: &mut self.cache,
                export: &*self.export,
            },
            mode: effective_mode,
            client: &effective_client,
            owner: ProposalOwner {
                session: None,
                principal: Some(effective_client.clone()),
            },
            proposals: &mut self.proposals,
            agent_changes: &mut agent_changes,
            max_payload_bytes: self.config.max_payload_bytes,
            editor_context: &self.editor_context,
            pending_reveal: &mut self.pending_reveal,
            dry_run: dry_run_override,
        };
        let res = tools::run(&**tool, &mut context, arguments);
        self.record_agent_changes(agent_changes);
        self.tidy();
        let mut value = match res {
            Ok(value) => value,
            Err(crate::error::ToolError::Failed(failure)) => return Err(failure),
            Err(crate::error::ToolError::InvalidParams(message)) => {
                return Err(ToolFailure::new(ErrorCode::InvalidArgument, message));
            }
        };

        // Track document/section/block activity and surface multi-agent overlaps.
        if let Some(doc_path) = self.canonical_doc_path(extract_result_path(&value).or(arg_path)) {
            let targets = resolve_touch_targets(&value, arg_targets);
            let now_ms = clock::now_millis();
            let mut all_warnings: Vec<ConcurrentAgentWarning> = Vec::new();
            for target in targets {
                let touch = AgentTouch {
                    doc_path: doc_path.clone(),
                    target,
                    agent_name: effective_client.clone(),
                    timestamp_ms: now_ms,
                    command: name.to_owned(),
                    is_write,
                };
                let record_now = !is_dry_run && deferred_touches.is_none();
                let warnings = workspace_touch(
                    self.workspace.root(),
                    self.config.collision_window_ms,
                    touch.clone(),
                    record_now,
                );
                all_warnings.extend(warnings);
                if !is_dry_run && let Some(pending) = deferred_touches.as_deref_mut() {
                    pending.push(touch);
                }
            }
            attach_concurrent_warnings(&mut value, all_warnings);
        }

        Ok(value)
    }

    /// Executes a sequence of commands with optional `dry_run` preview and
    /// `atomic` all-or-nothing rollback on failure.
    ///
    /// # Errors
    ///
    /// Returns a structured [`ToolFailure`] when the batch arguments are invalid
    /// or when an operation fails in `atomic` mode (after rolling back earlier
    /// writes, proposals, and uncommitted activity).
    pub fn execute_batch(
        &mut self,
        client: &str,
        operations: Vec<BatchOperation>,
        dry_run: bool,
        atomic: bool,
        mode_override: Option<WriteMode>,
    ) -> Result<Value, ToolFailure> {
        if operations.is_empty() {
            return Err(ToolFailure::new(
                ErrorCode::InvalidArgument,
                "operations must contain at least one command",
            ));
        }
        if operations.len() > MAX_BATCH_OPERATIONS {
            return Err(ToolFailure::new(
                ErrorCode::InvalidArgument,
                format!(
                    "batch has {} operations; the limit is {MAX_BATCH_OPERATIONS}",
                    operations.len()
                ),
            ));
        }

        let total = operations.len();
        let mut results: Vec<Value> = Vec::with_capacity(total);
        let mut rollback_stack: Vec<RollbackStep> = Vec::new();
        let mut created_proposals: Vec<ProposalId> = Vec::new();
        let mut pending_touches: Vec<AgentTouch> = Vec::new();
        let mut collected_warnings: Vec<Value> = Vec::new();
        let agent_changes_start = self.agent_changes.len();
        let mut completed = 0usize;
        let mut all_succeeded = true;

        for (index, op) in operations.into_iter().enumerate() {
            let args = match normalize_object_args(op.args) {
                Ok(args) => args,
                Err(rpc_err) => {
                    let failure = ToolFailure::new(ErrorCode::InvalidArgument, rpc_err.message);
                    if atomic {
                        if !dry_run {
                            self.rollback_batch(
                                rollback_stack,
                                &created_proposals,
                                agent_changes_start,
                            );
                        }
                        return Err(failure
                            .with("failed_index", index)
                            .with("failed_command", op.command)
                            .with("rolled_back", !dry_run)
                            .with("completed_before_failure", completed));
                    }
                    all_succeeded = false;
                    results.push(json!({
                        "index": index,
                        "command": op.command,
                        "ok": false,
                        "error": failure.to_value(),
                    }));
                    continue;
                }
            };

            let pre_states = if atomic && !dry_run {
                self.snapshot_pre_op(&op.command, &args)
            } else {
                Vec::new()
            };

            let outcome = if atomic && !dry_run {
                self.execute_command_with_options(
                    client,
                    &op.command,
                    args,
                    mode_override,
                    dry_run,
                    Some(&mut pending_touches),
                )
            } else {
                self.execute_command_with_options(
                    client,
                    &op.command,
                    args,
                    mode_override,
                    dry_run,
                    None,
                )
            };

            match outcome {
                Ok(res) => {
                    if let Some(warnings) = res.get("concurrent_agents").and_then(Value::as_array) {
                        collected_warnings.extend(warnings.iter().cloned());
                    }
                    if atomic && !dry_run {
                        if let Some(pid) = res.get("proposal_id").and_then(Value::as_u64) {
                            created_proposals.push(ProposalId::new(pid));
                        }
                        rollback_stack.push(RollbackStep {
                            command: op.command.clone(),
                            pre_states,
                        });
                    }
                    completed += 1;
                    results.push(json!({
                        "index": index,
                        "command": op.command,
                        "ok": true,
                        "result": res,
                    }));
                }
                Err(failure) => {
                    if atomic {
                        if !dry_run {
                            self.rollback_batch(
                                rollback_stack,
                                &created_proposals,
                                agent_changes_start,
                            );
                        }
                        return Err(failure
                            .with("failed_index", index)
                            .with("failed_command", op.command)
                            .with("rolled_back", !dry_run)
                            .with("completed_before_failure", completed));
                    }
                    all_succeeded = false;
                    results.push(json!({
                        "index": index,
                        "command": op.command,
                        "ok": false,
                        "error": failure.to_value(),
                    }));
                }
            }
        }

        if atomic && !dry_run {
            for touch in pending_touches {
                let _ = workspace_touch(
                    self.workspace.root(),
                    self.config.collision_window_ms,
                    touch,
                    true,
                );
            }
        }

        let mut payload = json!({
            "status": if dry_run { "dry_run" } else if all_succeeded { "applied" } else { "partial" },
            "dry_run": dry_run,
            "atomic": atomic,
            "all_succeeded": all_succeeded,
            "completed": completed,
            "total": total,
            "results": results,
        });
        if !collected_warnings.is_empty()
            && let Some(obj) = payload.as_object_mut()
        {
            obj.insert(
                "concurrent_agents".to_owned(),
                Value::Array(collected_warnings),
            );
        }
        Ok(payload)
    }

    /// On-demand self-documentation for `pica_guide`.
    ///
    /// # Errors
    ///
    /// Returns [`ErrorCode::InvalidArgument`] when `command` names an unknown
    /// or unavailable command.
    pub fn command_guide(&self, command: Option<&str>) -> Result<Value, ToolFailure> {
        let available = self.available_commands();
        if let Some(name) = command {
            if !available.contains(&name) {
                return Err(ToolFailure::new(
                    ErrorCode::InvalidArgument,
                    format!("unknown or unavailable command: {name}"),
                )
                .with("available_commands", json!(available)));
            }
            let entry = command_doc(name);
            return Ok(json!({
                "command": name,
                "summary": entry.summary,
                "args": entry.args,
                "example": entry.example,
                "supports_dry_run": entry.supports_dry_run,
                "supports_block_ref": entry.supports_block_ref,
            }));
        }

        let commands: Vec<Value> = available
            .iter()
            .map(|&name| {
                let entry = command_doc(name);
                json!({
                    "command": name,
                    "summary": entry.summary,
                    "args": entry.args,
                })
            })
            .collect();
        Ok(json!({
            "mode": self.config.mode.as_str(),
            "max_response_chars": self.config.max_response_chars,
            "tools": ["pica", "pica_batch", "pica_guide"],
            "block_ref": {
                "format": "#<1-based-path>~<4-char-base32>",
                "example": "#3~k7f2 or #3.1~k7f2",
                "behavior": "Returned by doc_outline and doc_read. Accepted by doc_read, doc_apply_edits, and doc_edit_section. Auto-tracks moved blocks when the 4-char fingerprint is globally unique; returns STALE_REF with <=60-char current excerpt when content changed."
            },
            "commands": commands,
        }))
    }

    /// Returns the list of registered command names available in this server's mode.
    #[must_use]
    pub fn available_commands(&self) -> Vec<&'static str> {
        self.tools
            .iter()
            .filter(|tool| self.live || !tool.live_only())
            .map(|tool| tool.name())
            .collect()
    }

    fn effective_mcp_client(&self) -> String {
        if self.client != "unknown" && !self.client.trim().is_empty() {
            self.client.clone()
        } else {
            resolve_client_identity(None, "unknown")
        }
    }

    fn resolve_effective_client(&self, explicit: &str) -> String {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
        if self.initialized && self.client != "unknown" && !self.client.trim().is_empty() {
            return self.client.clone();
        }
        resolve_client_identity(None, "pica-cli")
    }

    fn canonical_doc_path(&self, raw: Option<String>) -> Option<String> {
        let raw = raw?;
        if let Ok(resolved) = self.workspace.resolve(&raw) {
            Some(resolved.as_str().to_owned())
        } else if !raw.trim().is_empty() {
            Some(raw)
        } else {
            None
        }
    }

    fn snapshot_pre_op(&self, command: &str, args: &Value) -> Vec<PreOpFileState> {
        let mut raw_paths: Vec<String> = Vec::new();
        for key in ["path", "from_path", "to_path", "output_path"] {
            if let Some(p) = args.get(key).and_then(Value::as_str) {
                raw_paths.push(p.to_owned());
            }
        }
        if let Some(files) = args.get("files").and_then(Value::as_array) {
            for item in files {
                if let Some(p) = item.get("path").and_then(Value::as_str) {
                    raw_paths.push(p.to_owned());
                }
            }
        }
        if command == "doc_rename"
            && let Some(from_str) = args.get("from_path").and_then(Value::as_str)
            && let Ok(from_rel) = self.workspace.resolve(from_str)
        {
            let index = self.workspace.workspace_index();
            for link in index.backlinks(&from_rel) {
                raw_paths.push(link.source.as_str().to_owned());
            }
        }

        let mut seen = HashSet::new();
        let mut snapshots = Vec::new();
        for raw in raw_paths {
            let Ok(rel) = self.workspace.resolve(&raw) else {
                continue;
            };
            if !seen.insert(rel.as_str().to_owned()) {
                continue;
            }
            let disk_path = self.workspace.root().join(rel.as_str());
            let disk_bytes = std::fs::read(&disk_path).ok();
            let existed_on_disk = disk_bytes.is_some();
            let open_id = self.workspace.find_open(&rel);
            let (was_open, was_dirty, pre_revision) =
                match open_id.and_then(|id| self.workspace.document(id)) {
                    Some(doc) => (true, doc.is_dirty(), Some(doc.revision())),
                    None => (false, false, None),
                };
            snapshots.push(PreOpFileState {
                rel,
                disk_path,
                existed_on_disk,
                disk_bytes,
                was_open,
                was_dirty,
                pre_revision,
            });
        }
        snapshots
    }

    fn rollback_batch(
        &mut self,
        rollback_stack: Vec<RollbackStep>,
        created_proposals: &[ProposalId],
        agent_changes_start: usize,
    ) {
        self.proposals.discard_pending(created_proposals);
        self.agent_changes.truncate(agent_changes_start);
        for step in rollback_stack.into_iter().rev() {
            for pre in step.pre_states {
                if !pre.existed_on_disk {
                    if let Some(id) = self.workspace.find_open(&pre.rel) {
                        let _ = self.workspace.close_document(id);
                    }
                    let _ = std::fs::remove_file(&pre.disk_path);
                    continue;
                }

                // Undo any committed in-memory transaction on open documents.
                if let Some(id) = self.workspace.find_open(&pre.rel) {
                    let changed_rev = self
                        .workspace
                        .document(id)
                        .is_some_and(|doc| pre.pre_revision != Some(doc.revision()));
                    if changed_rev && let Some(doc) = self.workspace.document_mut(id) {
                        let _ = doc.undo(None);
                    }
                    if !pre.was_dirty
                        && let Some(bytes) = &pre.disk_bytes
                    {
                        let disk_changed =
                            std::fs::read(&pre.disk_path).ok().as_deref() != Some(bytes.as_slice());
                        if disk_changed {
                            if step.command == "doc_rename" {
                                let _ = std::fs::write(&pre.disk_path, bytes);
                                let _ = self.workspace.reconcile_with_disk(id);
                            } else {
                                let _ = self.workspace.save_document(id);
                                if std::fs::read(&pre.disk_path).ok().as_deref()
                                    != Some(bytes.as_slice())
                                {
                                    let _ = std::fs::write(&pre.disk_path, bytes);
                                }
                            }
                        }
                    }
                    if !pre.was_open && !pre.was_dirty {
                        let _ = self.workspace.close_document(id);
                    }
                } else if let Some(bytes) = &pre.disk_bytes {
                    let disk_changed =
                        std::fs::read(&pre.disk_path).ok().as_deref() != Some(bytes.as_slice());
                    if disk_changed {
                        if let Some(parent) = pre.disk_path.parent() {
                            let _ = std::fs::create_dir_all(parent);
                        }
                        let _ = std::fs::write(&pre.disk_path, bytes);
                    }
                    if pre.was_open {
                        let _ = self.workspace.open_document(&pre.rel);
                    }
                }
            }
        }
        self.tidy();
    }
}

fn normalize_object_args(args: Value) -> Result<Value, RpcError> {
    match args {
        Value::Null => Ok(json!({})),
        Value::Object(_) => Ok(args),
        _ => Err(RpcError::new(INVALID_PARAMS, "args must be a JSON object")),
    }
}

fn extract_arg_path(args: &Value) -> Option<String> {
    args.get("path")
        .or_else(|| args.get("from_path"))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn extract_result_path(result: &Value) -> Option<String> {
    result
        .get("path")
        .or_else(|| result.get("to"))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn extract_arg_targets(args: &Value) -> Vec<String> {
    let mut targets = Vec::new();
    if let Some(block_ref) = args.get("block_ref").and_then(Value::as_str) {
        targets.push(block_ref.to_owned());
    }
    if let Some(edits) = args.get("edits").and_then(Value::as_array) {
        for edit in edits {
            if let Some(block_ref) = edit.get("block_ref").and_then(Value::as_str)
                && !targets.iter().any(|t| t == block_ref)
            {
                targets.push(block_ref.to_owned());
            }
        }
    }
    if let Some(slug) = args.get("section_slug").and_then(Value::as_str)
        && !targets.iter().any(|t| t == slug)
    {
        targets.push(slug.to_owned());
    }
    targets
}

fn resolve_touch_targets(result: &Value, arg_targets: Vec<String>) -> Vec<Option<String>> {
    let mut resolved: Vec<String> = Vec::new();
    if let Some(block_ref) = result.get("block_ref").and_then(Value::as_str) {
        resolved.push(block_ref.to_owned());
    }
    if let Some(tracked) = result.get("tracked_refs").and_then(Value::as_array) {
        for item in tracked {
            if let Some(r) = item.get("resolved").and_then(Value::as_str)
                && !resolved.iter().any(|existing| existing == r)
            {
                resolved.push(r.to_owned());
            }
        }
    }
    if resolved.is_empty() {
        resolved = arg_targets;
    }
    if resolved.is_empty() {
        vec![None]
    } else {
        resolved.into_iter().map(Some).collect()
    }
}

fn attach_concurrent_warnings(result: &mut Value, warnings: Vec<ConcurrentAgentWarning>) {
    if warnings.is_empty() {
        return;
    }
    let Some(obj) = result.as_object_mut() else {
        return;
    };
    let mut seen = HashSet::new();
    let mut encoded = Vec::new();
    for warning in warnings {
        let key = (
            warning.agent.clone(),
            warning.doc_path.clone(),
            warning.target.clone(),
            warning.overlap,
        );
        if seen.insert(key) {
            encoded.push(warning.to_value());
        }
    }
    if !encoded.is_empty() {
        obj.insert("concurrent_agents".to_owned(), Value::Array(encoded));
    }
}

/// Wraps a tool result in MCP's `tools/call` shape while enforcing
/// `max_response_chars` (default 40,000 chars) with pagination guidance.
fn format_tool_result(value: Value, is_error: bool, max_chars: usize) -> Value {
    let (text, structured) = cap_response(value, max_chars);
    json!({
        "content": [{ "type": "text", "text": text }],
        "structuredContent": structured,
        "isError": is_error,
    })
}

fn cap_response(value: Value, max_chars: usize) -> (String, Value) {
    let serialized = value.to_string();
    let original_chars = serialized.chars().count();
    if max_chars == 0 || original_chars <= max_chars {
        return (serialized, value);
    }

    let notice = format!(
        "Response truncated ({original_chars} chars > {max_chars} char budget). \
         Narrow with doc_outline, section_slug, block_ref, line_range, or byte_offset."
    );
    let mut envelope = Map::new();
    envelope.insert("truncated".to_owned(), Value::Bool(true));
    envelope.insert("original_chars".to_owned(), json!(original_chars));
    envelope.insert("max_response_chars".to_owned(), json!(max_chars));
    envelope.insert("notice".to_owned(), Value::String(notice));
    if let Some(obj) = value.as_object() {
        for key in [
            "path",
            "revision",
            "total_lines",
            "next_offset",
            "concurrent_agents",
        ] {
            if let Some(val) = obj.get(key) {
                envelope.insert(key.to_owned(), val.clone());
            }
        }
    }

    let base_len = Value::Object(envelope.clone()).to_string().chars().count();
    let overhead = 24;
    if max_chars > base_len + overhead {
        let mut preview_chars = max_chars - base_len - overhead;
        loop {
            let excerpt: String = serialized.chars().take(preview_chars).collect();
            let mut candidate = envelope.clone();
            candidate.insert("excerpt".to_owned(), Value::String(excerpt));
            let candidate_val = Value::Object(candidate);
            let candidate_text = candidate_val.to_string();
            let actual_len = candidate_text.chars().count();
            if actual_len <= max_chars {
                return (candidate_text, candidate_val);
            }
            if preview_chars == 0 {
                break;
            }
            let excess = actual_len - max_chars;
            preview_chars = preview_chars.saturating_sub(excess.max(preview_chars / 4).max(1));
        }
    }

    let fallback_val = Value::Object(envelope);
    let fallback_text = fallback_val.to_string();
    if fallback_text.chars().count() <= max_chars {
        return (fallback_text, fallback_val);
    }

    let minimal = json!({
        "truncated": true,
        "original_chars": original_chars,
        "max_response_chars": max_chars,
    });
    let minimal_text = minimal.to_string();
    if minimal_text.chars().count() <= max_chars {
        (minimal_text, minimal)
    } else {
        (minimal_text.chars().take(max_chars).collect(), minimal)
    }
}

struct CommandDoc {
    summary: &'static str,
    args: &'static str,
    example: &'static str,
    supports_dry_run: bool,
    supports_block_ref: bool,
}

fn command_doc(name: &str) -> CommandDoc {
    match name {
        "workspace_list" => CommandDoc {
            summary: "List files and subdirectories in the workspace.",
            args: "{ dir?: string }",
            example: r#"{"dir":"notes"}"#,
            supports_dry_run: false,
            supports_block_ref: false,
        },
        "workspace_search" => CommandDoc {
            summary: "Search Markdown files with byte ranges and line previews.",
            args: "{ query: string, regex?: bool, case_sensitive?: bool, whole_word?: bool, limit?: int }",
            example: r#"{"query":"TODO","limit":20}"#,
            supports_dry_run: false,
            supports_block_ref: false,
        },
        "workspace_search_structured" => CommandDoc {
            summary: "Search Markdown files returning heading breadcrumbs, section slugs, and nearby images.",
            args: "{ query: string, regex?: bool, case_sensitive?: bool, whole_word?: bool, limit?: int }",
            example: r#"{"query":"architecture"}"#,
            supports_dry_run: false,
            supports_block_ref: false,
        },
        "workspace_tags" => CommandDoc {
            summary: "List workspace frontmatter and inline #tags with usage frequencies.",
            args: "{ limit?: int, prefix?: string }",
            example: r#"{"prefix":"area/"}"#,
            supports_dry_run: false,
            supports_block_ref: false,
        },
        "workspace_diagnostics" => CommandDoc {
            summary: "Run CST and lint diagnostics across workspace Markdown files.",
            args: "{ path?: string, severity?: string, limit?: int }",
            example: r#"{}"#,
            supports_dry_run: false,
            supports_block_ref: false,
        },
        "workspace_apply_safe_fixes" => CommandDoc {
            summary: "Apply safe VML lint fixes across one or more workspace files.",
            args: "{ files: [{ path: string, expected_revision: int }], dry_run?: bool }",
            example: r#"{"files":[{"path":"a.md","expected_revision":1}]}"#,
            supports_dry_run: true,
            supports_block_ref: false,
        },
        "doc_read" => CommandDoc {
            summary: "Read document text (whole, line_range, section_slug, or block_ref) with revision and block fingerprints.",
            args: "{ path: string, section_slug?: string, block_ref?: string, line_range?: {start,end}, byte_offset?: int }",
            example: r##"{"path":"guide.md","block_ref":"#2~k7f2"}"##,
            supports_dry_run: false,
            supports_block_ref: true,
        },
        "doc_read_multimodal" => CommandDoc {
            summary: "Read document as document-order multimodal segments (text, image, math, table).",
            args: "{ path: string, section_slug?: string, line_range?: {start,end}, embed_images?: bool }",
            example: r#"{"path":"guide.md","embed_images":false}"#,
            supports_dry_run: false,
            supports_block_ref: false,
        },
        "doc_context" => CommandDoc {
            summary: "Return active section, surrounding CST blocks, and referenced local images.",
            args: "{ path?: string, section_slug?: string, line?: int, window?: int, embed_images?: bool }",
            example: r#"{"path":"guide.md","section_slug":"setup"}"#,
            supports_dry_run: false,
            supports_block_ref: false,
        },
        "doc_outline" => CommandDoc {
            summary: "Return headings (with slugs & block_refs) and indexed CST blocks (#path~4char).",
            args: "{ path: string }",
            example: r#"{"path":"guide.md"}"#,
            supports_dry_run: false,
            supports_block_ref: true,
        },
        "doc_apply_edits" => CommandDoc {
            summary: "Apply one or more byte/line-range or block_ref edits atomically.",
            args: "{ path: string, expected_revision?: int, edits: [{ range?: ..., block_ref?: string, position?: replace|before|after|delete, replacement?: string }], dry_run?: bool }",
            example: r##"{"path":"guide.md","edits":[{"block_ref":"#2~k7f2","replacement":"Updated text."}]}"##,
            supports_dry_run: true,
            supports_block_ref: true,
        },
        "doc_edit_section" => CommandDoc {
            summary: "Replace, append, prepend, or insert after a heading section by section_slug or heading block_ref.",
            args: "{ path: string, expected_revision?: int, section_slug?: string, block_ref?: string, mode: replace|append|prepend|insert_after, markdown: string, dry_run?: bool }",
            example: r##"{"path":"guide.md","block_ref":"#1~k7f2","mode":"append","markdown":"More details."}"##,
            supports_dry_run: true,
            supports_block_ref: true,
        },
        "doc_create" => CommandDoc {
            summary: "Create (or overwrite) a Markdown document.",
            args: "{ path: string, content: string, overwrite?: bool, expected_revision?: int, dry_run?: bool }",
            example: r##"{"path":"notes/new.md","content":"# New\n"}"##,
            supports_dry_run: true,
            supports_block_ref: false,
        },
        "doc_rename" => CommandDoc {
            summary: "Rename or move a Markdown document and optionally rewrite workspace links.",
            args: "{ from_path: string, to_path: string, update_links?: bool, allow_incomplete?: bool, dry_run?: bool }",
            example: r#"{"from_path":"old.md","to_path":"new.md","update_links":true}"#,
            supports_dry_run: true,
            supports_block_ref: false,
        },
        "doc_ast" => CommandDoc {
            summary: "Return Pandoc JSON AST built directly from Pica's CST.",
            args: "{ path: string }",
            example: r#"{"path":"guide.md"}"#,
            supports_dry_run: false,
            supports_block_ref: false,
        },
        "doc_backlinks" => CommandDoc {
            summary: "List incoming and outgoing Markdown links for a document.",
            args: "{ path: string }",
            example: r#"{"path":"guide.md"}"#,
            supports_dry_run: false,
            supports_block_ref: false,
        },
        "doc_frontmatter" => CommandDoc {
            summary: "Read leading YAML/TOML frontmatter as structured JSON.",
            args: "{ path: string }",
            example: r#"{"path":"guide.md"}"#,
            supports_dry_run: false,
            supports_block_ref: false,
        },
        "doc_metadata_suggest" => CommandDoc {
            summary: "Suggest canonical title, summary, slug, and workspace tags via CST.",
            args: "{ path: string, max_tags?: int }",
            example: r#"{"path":"guide.md","max_tags":6}"#,
            supports_dry_run: false,
            supports_block_ref: false,
        },
        "doc_update_frontmatter" => CommandDoc {
            summary: "Patch or remove YAML/TOML frontmatter keys atomically.",
            args: "{ path: string, expected_revision: int, patch?: object, remove_keys?: [string], dry_run?: bool }",
            example: r#"{"path":"guide.md","expected_revision":1,"patch":{"status":"published"}}"#,
            supports_dry_run: true,
            supports_block_ref: false,
        },
        "doc_diagnostics" => CommandDoc {
            summary: "List structural, semantic, and lint diagnostics plus quick fixes.",
            args: "{ path: string }",
            example: r#"{"path":"guide.md"}"#,
            supports_dry_run: false,
            supports_block_ref: false,
        },
        "doc_apply_quickfix" => CommandDoc {
            summary: "Apply a specific diagnostic quick fix atomically.",
            args: "{ path: string, expected_revision: int, diagnostic_code: string, span: {start,end}, action_kind: string, dry_run?: bool }",
            example: r#"{"path":"guide.md","expected_revision":1,"diagnostic_code":"VMD001","span":{"start":0,"end":4},"action_kind":"close_fence_at_end"}"#,
            supports_dry_run: true,
            supports_block_ref: false,
        },
        "doc_apply_lint_fixes" => CommandDoc {
            summary: "Apply all safe VML lint fixes to a document atomically.",
            args: "{ path: string, expected_revision: int, dry_run?: bool }",
            example: r#"{"path":"guide.md","expected_revision":1}"#,
            supports_dry_run: true,
            supports_block_ref: false,
        },
        "doc_edit_table" => CommandDoc {
            summary: "Edit a GFM table (insert/delete/update row or column) via CST.",
            args: "{ path: string, expected_revision: int, table_index: int, op: object, dry_run?: bool }",
            example: r#"{"path":"guide.md","expected_revision":1,"table_index":0,"op":{"type":"insert_row","at":1}}"#,
            supports_dry_run: true,
            supports_block_ref: false,
        },
        "doc_export" => CommandDoc {
            summary: "Export a Markdown document via Pandoc/Typst into the workspace.",
            args: "{ path: string, format: string, output_path: string, overwrite?: bool, dry_run?: bool }",
            example: r#"{"path":"guide.md","format":"html","output_path":"guide.html"}"#,
            supports_dry_run: true,
            supports_block_ref: false,
        },
        "editor_get_context" => CommandDoc {
            summary: "Read the live desktop editor's active file, cursor, selection, and surrounding blocks (live only).",
            args: "{}",
            example: r#"{}"#,
            supports_dry_run: false,
            supports_block_ref: false,
        },
        "editor_reveal" => CommandDoc {
            summary: "Open a document in the live desktop editor and scroll to a section or byte offset (live only).",
            args: "{ path: string, section_slug?: string, offset?: int }",
            example: r#"{"path":"guide.md","section_slug":"setup"}"#,
            supports_dry_run: false,
            supports_block_ref: false,
        },
        "proposal_get" => CommandDoc {
            summary: "Inspect the status and metadata of one proposal authored by this client.",
            args: "{ proposal_id: int }",
            example: r#"{"proposal_id":0}"#,
            supports_dry_run: false,
            supports_block_ref: false,
        },
        _ => CommandDoc {
            summary: "Pica control-plane command.",
            args: "{ ... }",
            example: r#"{}"#,
            supports_dry_run: false,
            supports_block_ref: false,
        },
    }
}
