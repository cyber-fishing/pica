//! Semantic command execution: direct `execute_command`, transactional
//! `execute_batch` (with `dry_run`, `atomic` rollback, and response budgeting),
//! on-demand `command_guide`, and multi-agent collision tracking.

use std::collections::HashSet;
use std::path::PathBuf;

use pica_buffer::Revision;
use pica_workspace::WorkspacePath;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::activity::{AgentTouch, ConcurrentAgentWarning, workspace_touch};
use crate::clock;
use crate::command_docs::command_doc;
use crate::error::{ErrorCode, ToolFailure};
use crate::gate::DocGate;
use crate::identity::{ProposalOwner, resolve_client_identity};
use crate::proposal::ProposalId;
use crate::server::{McpServer, WriteMode};
use crate::tools::{self, ToolContext, ToolKind};

/// Maximum operations permitted in one `execute_batch` call.
const MAX_BATCH_OPERATIONS: usize = 64;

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

/// Pre-operation snapshot of one file touched during an atomic batch.
struct PreOpFileState {
    rel: WorkspacePath,
    disk_path: PathBuf,
    existed_on_disk: bool,
    disk_bytes: Option<Vec<u8>>,
    was_open: bool,
    was_dirty: bool,
    pre_revision: Option<Revision>,
    pre_saved_revision: Option<Revision>,
}

/// One completed step recorded for reverse-order atomic rollback.
struct RollbackStep {
    command: String,
    rename_pair: Option<(WorkspacePath, WorkspacePath)>,
    pre_states: Vec<PreOpFileState>,
}

impl McpServer {
    /// Executes a registered control-plane command directly in-process for the
    /// `pica` CLI, daemon, and Live desktop control plane.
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
        let effective_client = Self::resolve_effective_client(client);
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

    /// Executes a sequence of commands with optional `dry_run` preview,
    /// `atomic` all-or-nothing rollback on failure, and response capping to
    /// [`ServerConfig::max_response_chars`](crate::ServerConfig::max_response_chars).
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
        let pre_batch_proposals: HashSet<ProposalId> =
            self.proposals.iter().map(|p| p.id).collect();
        let mut pending_touches: Vec<AgentTouch> = Vec::new();
        let mut collected_warnings: Vec<Value> = Vec::new();
        let agent_changes_start = self.agent_changes.len();
        let mut completed = 0usize;
        let mut all_succeeded = true;

        for (index, op) in operations.into_iter().enumerate() {
            let args = match normalize_object_args(op.args) {
                Ok(args) => args,
                Err(failure) => {
                    if atomic {
                        if !dry_run {
                            let created_proposals: Vec<ProposalId> = self
                                .proposals
                                .iter()
                                .map(|p| p.id)
                                .filter(|id| !pre_batch_proposals.contains(id))
                                .collect();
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

            let (pre_states, rename_pair) = if atomic && !dry_run {
                let rename_pair = if op.command == "doc_rename" {
                    args.get("from_path")
                        .and_then(Value::as_str)
                        .and_then(|from| self.workspace.resolve(from).ok())
                        .zip(
                            args.get("to_path")
                                .and_then(Value::as_str)
                                .and_then(|to| self.workspace.resolve(to).ok()),
                        )
                } else {
                    None
                };
                (self.snapshot_pre_op(&op.command, &args), rename_pair)
            } else {
                (Vec::new(), None)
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
                        rollback_stack.push(RollbackStep {
                            command: op.command.clone(),
                            rename_pair,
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
                            let created_proposals: Vec<ProposalId> = self
                                .proposals
                                .iter()
                                .map(|p| p.id)
                                .filter(|id| !pre_batch_proposals.contains(id))
                                .collect();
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
        Ok(self.cap_response(payload))
    }

    /// Caps a command or batch response to this server's configured
    /// `max_response_chars` character budget, preserving key metadata and
    /// attaching pagination/narrowing guidance when truncated.
    #[must_use]
    pub fn cap_response(&self, value: Value) -> Value {
        cap_response_value(value, self.config.max_response_chars)
    }

    /// On-demand self-documentation of available Pica CLI/control-plane commands.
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

    fn resolve_effective_client(explicit: &str) -> String {
        resolve_client_identity(Some(explicit), "pica-cli")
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
            let (was_open, was_dirty, pre_revision, pre_saved_revision) =
                match open_id.and_then(|id| self.workspace.document(id)) {
                    Some(doc) => (
                        true,
                        doc.is_dirty(),
                        Some(doc.revision()),
                        Some(doc.saved_revision()),
                    ),
                    None => (false, false, None, None),
                };
            snapshots.push(PreOpFileState {
                rel,
                disk_path,
                existed_on_disk,
                disk_bytes,
                was_open,
                was_dirty,
                pre_revision,
                pre_saved_revision,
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
            // If this step renamed `from -> to`, reverse the rename through
            // `WorkspaceSession::rename` first so any open (and possibly dirty)
            // document retains its live buffer, undo history, and `DocumentId`.
            if let Some((from_rel, to_rel)) = &step.rename_pair {
                let from_disk = self.workspace.root().join(from_rel.as_str());
                let to_disk = self.workspace.root().join(to_rel.as_str());
                if to_disk.exists() && !from_disk.exists() {
                    let _ = self.workspace.rename(to_rel, from_rel);
                }
            }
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
                    if let Some(saved_rev) = pre.pre_saved_revision
                        && let Some(doc) = self.workspace.document_mut(id)
                    {
                        doc.mark_saved_at(saved_rev);
                    }
                    if let Some(bytes) = &pre.disk_bytes {
                        let disk_changed =
                            std::fs::read(&pre.disk_path).ok().as_deref() != Some(bytes.as_slice());
                        if disk_changed {
                            if self
                                .workspace
                                .restore_document_disk_bytes(id, bytes)
                                .is_err()
                            {
                                let _ = std::fs::write(&pre.disk_path, bytes);
                            }
                            if !pre.was_dirty && step.command == "doc_rename" {
                                let _ = self.workspace.reconcile_with_disk(id);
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

fn normalize_object_args(args: Value) -> Result<Value, ToolFailure> {
    match args {
        Value::Null => Ok(json!({})),
        Value::Object(_) => Ok(args),
        _ => Err(ToolFailure::new(
            ErrorCode::InvalidArgument,
            "args must be a JSON object",
        )),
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

/// Caps a JSON response payload to `max_chars` characters, preserving key
/// metadata fields and returning a valid JSON truncation envelope on UTF-8
/// character boundaries.
fn cap_response_value(value: Value, max_chars: usize) -> Value {
    let serialized = value.to_string();
    let original_chars = serialized.chars().count();
    if max_chars == 0 || original_chars <= max_chars {
        return value;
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
            "status",
            "dry_run",
            "atomic",
            "all_succeeded",
            "completed",
            "total",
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
            let actual_len = candidate_val.to_string().chars().count();
            if actual_len <= max_chars {
                return candidate_val;
            }
            if preview_chars == 0 {
                break;
            }
            let excess = actual_len - max_chars;
            preview_chars = preview_chars.saturating_sub(excess.max(preview_chars / 4).max(1));
        }
    }

    let fallback_val = Value::Object(envelope);
    if fallback_val.to_string().chars().count() <= max_chars {
        return fallback_val;
    }

    json!({
        "truncated": true,
        "original_chars": original_chars,
        "max_response_chars": max_chars,
    })
}
