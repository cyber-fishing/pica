//! 3-primitive transactional host bridge (`__pica`, `__print`, `__guide`) for
//! external `rune-psychoscript` plugins (Issue #502).
//!
//! # Guarantees
//! - **Fail-closed contract gate**: every `__pica(op, args_json)` call checks
//!   `operation_spec(op)`, `validate_default_payload_budget` (`depth <= 16`,
//!   `nodes <= 4096`, `bytes <= 256 KiB`), and `is_operation_permitted`.
//! - **Single CST, zero second Markdown parser**: outline, diagnostics, sections,
//!   and workspace queries run strictly over `pica-markdown` + `pica-mcp`.
//! - **Atomic transactional staging & full rollback**: document mutations stage
//!   into [`StagedDoc`] copies inside [`TransactionBridge`] and only commit to
//!   [`WorkspaceSession`] as ONE `TransactionOrigin::Plugin` + `UndoPolicy::Boundary`
//!   step after JS returns cleanly; JS throw / timeout / OOM drops staged edits.
//! - **Hard output & log budgets**: `__pica` responses cap at `MAX_OUTPUT_BYTES`
//!   (`128 KiB`), `__print` caps at `MAX_PRINT_BYTES` (`2 MiB`), and `http.request`
//!   routes exclusively through [`execute_proxied_http_request`] (`{{secret:name}}`).

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use pica_buffer::{BufferOffset, Revision, Rope, TextEdit};
use pica_editor::DocumentSession;
use pica_markdown::{DialectFlags, SyntaxTree};
use pica_mcp::{McpServer, ServerConfig, WriteMode};
use pica_workbench::plugin_contract::{
    MAX_OUTPUT_BYTES, MAX_PRINT_BYTES, is_operation_permitted, operation_spec, render_guide_json,
};
#[cfg(test)]
use pica_workbench::plugin_host::DocumentSnapshot;
use pica_workbench::plugin_host::{PluginTransactionBatch, validate_default_payload_budget};
use pica_workbench::plugin_security::{PluginApprovalStore, SecretVault};
use pica_workspace::{DocumentId, WorkspaceConfig, WorkspaceSession};
use rune_psychoscript::Host;
use serde_json::{Value, json};

use super::bridge_ops::{
    build_diagnostics_json, build_outline_json, handle_doc_apply_edits,
    handle_doc_apply_lint_fixes, handle_doc_edit_section, handle_doc_update_frontmatter,
    handle_http_request, handle_kv_get, handle_kv_set, handle_ui_render,
    normalize_workspace_rel_path, parse_line_range, slice_line_range,
};
use super::http_proxy::PluginHttpTransport;

/// Maximum retained log lines per plugin (`__print` total bytes capped at `2 MiB`).
const MAX_PRINT_LINES: usize = 512;

/// Read-only document snapshot context shared with a plugin VM during `@rune/ui`
/// panel renders and button handlers (zero disk I/O inside `view()`).
#[derive(Clone, Debug, Default)]
pub(crate) struct PanelSnapshotContext {
    pub(crate) active_path: Option<String>,
    pub(crate) active_revision: u64,
    pub(crate) has_selection: bool,
    pub(crate) read_only: bool,
    pub(crate) active_text: Arc<str>,
    pub(crate) outline_json: Value,
    pub(crate) diagnostics_json: Value,
    pub(crate) workspace_root: Option<PathBuf>,
}

impl PanelSnapshotContext {
    /// Captures a read-only panel context directly from a live [`DocumentSession`]
    /// reusing its already-parsed lossless CST (zero reparse).
    #[must_use]
    pub(crate) fn from_document(
        path: &str,
        doc: &DocumentSession,
        has_selection: bool,
        read_only: bool,
        workspace_root: Option<PathBuf>,
    ) -> Self {
        let rev = doc.revision().get();
        let outline_json = build_outline_json(path, rev, doc.syntax(), doc.text());
        let diagnostics_json = build_diagnostics_json(path, rev, doc.syntax(), doc.text());
        Self {
            active_path: Some(path.to_owned()),
            active_revision: rev,
            has_selection,
            read_only,
            active_text: Arc::from(doc.text().to_string()),
            outline_json,
            diagnostics_json,
            workspace_root,
        }
    }

    /// Captures a read-only panel context from a [`DocumentSnapshot`] using
    /// Pica's single `pica_markdown::SyntaxTree`.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn from_snapshot(
        snapshot: &DocumentSnapshot,
        workspace_root: Option<PathBuf>,
    ) -> Self {
        let rope = Rope::from(snapshot.text.as_ref());
        let syntax = SyntaxTree::parse(&rope, DialectFlags::default());
        let rev = snapshot.revision.get();
        let outline_json = build_outline_json(&snapshot.path, rev, &syntax, &rope);
        let diagnostics_json = build_diagnostics_json(&snapshot.path, rev, &syntax, &rope);
        Self {
            active_path: Some(snapshot.path.clone()),
            active_revision: rev,
            has_selection: false,
            read_only: false,
            active_text: Arc::clone(&snapshot.text),
            outline_json,
            diagnostics_json,
            workspace_root,
        }
    }
}

/// Staged in-memory document state accumulated during one command invocation.
#[derive(Clone, Debug)]
pub(crate) struct StagedDoc {
    pub(crate) doc_id: Option<DocumentId>,
    pub(crate) path: String,
    pub(crate) original_rope: Rope,
    pub(crate) current_rope: Rope,
    pub(crate) base_revision: Revision,
    pub(crate) first_batch_edits: Option<Vec<TextEdit>>,
    pub(crate) write_calls: usize,
    pub(crate) total_edit_count: usize,
    pub(crate) summary: Option<String>,
}

/// One commit-ready atomic transaction batch for a touched document.
#[derive(Clone, Debug)]
pub(crate) struct PendingDocCommit {
    pub(crate) doc_id: Option<DocumentId>,
    pub(crate) path: String,
    pub(crate) batch: PluginTransactionBatch,
    pub(crate) edit_count: usize,
}

/// Transactional execution context attached strictly during `invoke_command`.
pub(crate) struct TransactionBridge {
    pub(crate) active_path: Option<String>,
    pub(crate) active_revision: u64,
    pub(crate) has_selection: bool,
    pub(crate) read_only: bool,
    pub(crate) workspace_root: Option<PathBuf>,
    pub(crate) docs: BTreeMap<String, StagedDoc>,
    pub(crate) approvals: PluginApprovalStore,
    pub(crate) current_content_hash: String,
    pub(crate) vault: Arc<dyn SecretVault>,
    pub(crate) http_transport: Option<Arc<PluginHttpTransport>>,
    pub(crate) default_dry_run: bool,
    pub(crate) dry_run_edit_count: usize,
}

impl TransactionBridge {
    /// Captures all open documents from `workspace` for isolated transactional staging.
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn capture(
        workspace: &WorkspaceSession,
        active_doc_id: Option<DocumentId>,
        approvals: PluginApprovalStore,
        current_content_hash: String,
        vault: Arc<dyn SecretVault>,
        http_transport: Option<Arc<PluginHttpTransport>>,
        default_dry_run: bool,
    ) -> Self {
        let mut docs = BTreeMap::new();
        let mut active_path = None;
        let mut active_revision = 0u64;
        for (doc_id, rel_path) in workspace.open_documents() {
            if let Some(doc) = workspace.document(doc_id) {
                let path_str = rel_path.as_str().to_owned();
                let rev = doc.revision();
                if Some(doc_id) == active_doc_id {
                    active_path = Some(path_str.clone());
                    active_revision = rev.get();
                }
                let rope = doc.text().clone();
                docs.insert(
                    path_str.clone(),
                    StagedDoc {
                        doc_id: Some(doc_id),
                        path: path_str,
                        original_rope: rope.clone(),
                        current_rope: rope,
                        base_revision: rev,
                        first_batch_edits: None,
                        write_calls: 0,
                        total_edit_count: 0,
                        summary: None,
                    },
                );
            }
        }
        Self {
            active_path,
            active_revision,
            has_selection: false,
            read_only: false,
            workspace_root: Some(workspace.root().to_path_buf()),
            docs,
            approvals,
            current_content_hash,
            vault,
            http_transport,
            default_dry_run,
            dry_run_edit_count: 0,
        }
    }

    /// Extracts one atomic [`PendingDocCommit`] per modified document.
    #[must_use]
    pub(crate) fn into_commit_batches(self, plugin_id: &str) -> Vec<PendingDocCommit> {
        let mut commits = Vec::new();
        for staged in self.docs.into_values() {
            if staged.write_calls == 0 {
                continue;
            }
            let edits = if staged.write_calls == 1
                && let Some(exact) = staged.first_batch_edits
            {
                exact
            } else {
                vec![TextEdit::replace(
                    BufferOffset::ZERO..staged.original_rope.end(),
                    staged.current_rope.to_string(),
                )]
            };
            let batch = PluginTransactionBatch {
                plugin_id: plugin_id.to_owned(),
                base_revision: staged.base_revision,
                undo_group_label: staged.summary,
                edits,
            };
            commits.push(PendingDocCommit {
                doc_id: staged.doc_id,
                path: staged.path,
                batch,
                edit_count: staged.total_edit_count,
            });
        }
        commits
    }

    pub(super) fn resolve_staged_path(&self, raw: &str) -> Result<String, String> {
        let normalized = normalize_workspace_rel_path(raw)?;
        if let Some(root) = &self.workspace_root {
            let candidate = root.join(&normalized);
            if candidate.exists() {
                let canon_root = std::fs::canonicalize(root)
                    .map_err(|e| format!("workspace root unavailable: {e}"))?;
                let canon_target = std::fs::canonicalize(&candidate)
                    .map_err(|e| format!("cannot resolve path '{raw}': {e}"))?;
                if !canon_target.starts_with(&canon_root) {
                    return Err(format!(
                        "unauthorized path '{raw}': escapes workspace directory"
                    ));
                }
            }
        }
        Ok(normalized)
    }

    pub(super) fn ensure_doc_loaded(&mut self, rel_path: &str) -> Result<&mut StagedDoc, String> {
        if !self.docs.contains_key(rel_path) {
            let Some(root) = &self.workspace_root else {
                return Err(format!("document '{rel_path}' is not open"));
            };
            let full = root.join(rel_path);
            let canon_root = std::fs::canonicalize(root)
                .map_err(|e| format!("workspace root unavailable: {e}"))?;
            let canon_target = std::fs::canonicalize(&full)
                .map_err(|e| format!("document '{rel_path}' not found: {e}"))?;
            if !canon_target.starts_with(&canon_root) {
                return Err(format!(
                    "unauthorized path '{rel_path}': escapes workspace directory"
                ));
            }
            let text = std::fs::read_to_string(&canon_target)
                .map_err(|e| format!("failed reading '{rel_path}': {e}"))?;
            let rope = Rope::from(text.as_str());
            self.docs.insert(
                rel_path.to_owned(),
                StagedDoc {
                    doc_id: None,
                    path: rel_path.to_owned(),
                    original_rope: rope.clone(),
                    current_rope: rope,
                    base_revision: Revision::new(0),
                    first_batch_edits: None,
                    write_calls: 0,
                    total_edit_count: 0,
                    summary: None,
                },
            );
        }
        self.docs
            .get_mut(rel_path)
            .ok_or_else(|| format!("document '{rel_path}' not loaded"))
    }
}

/// Shared per-plugin host bridge state installed into `ScriptOptions::setup`.
pub(crate) struct BridgeShared {
    pub(crate) plugin_id: String,
    pub(crate) granted_permissions: Vec<String>,
    pub(crate) kv: Rc<RefCell<BTreeMap<String, String>>>,
    pub(crate) print_logs: Vec<String>,
    pub(crate) print_bytes: usize,
    pub(crate) print_truncated: bool,
    pub(crate) panel_ctx: PanelSnapshotContext,
    pub(crate) active_tx: Option<TransactionBridge>,
}

impl BridgeShared {
    #[must_use]
    pub(crate) fn new(
        plugin_id: String,
        granted_permissions: Vec<String>,
        kv: Rc<RefCell<BTreeMap<String, String>>>,
    ) -> Self {
        Self {
            plugin_id,
            granted_permissions,
            kv,
            print_logs: Vec::new(),
            print_bytes: 0,
            print_truncated: false,
            panel_ctx: PanelSnapshotContext::default(),
            active_tx: None,
        }
    }

    pub(crate) fn reset_print_budget(&mut self) {
        self.print_logs.clear();
        self.print_bytes = 0;
        self.print_truncated = false;
    }

    fn record_print(&mut self, msg: &str) {
        if self.print_bytes >= MAX_PRINT_BYTES {
            self.print_truncated = true;
            return;
        }
        let remaining = MAX_PRINT_BYTES - self.print_bytes;
        let slice = if msg.len() <= remaining {
            msg
        } else {
            self.print_truncated = true;
            let mut cut = remaining;
            while cut > 0 && !msg.is_char_boundary(cut) {
                cut -= 1;
            }
            &msg[..cut]
        };
        self.print_bytes = self.print_bytes.saturating_add(slice.len());
        if self.print_logs.len() >= MAX_PRINT_LINES {
            self.print_logs.remove(0);
        }
        self.print_logs.push(slice.to_owned());
    }
}

/// Installs the 3 canonical sandbox globals (`__pica`, `__print`, `__guide`)
/// onto a fresh `rune-psychoscript` [`Host`].
pub(crate) fn install_three_primitives(
    host: &mut Host<'_>,
    shared: Rc<RefCell<BridgeShared>>,
) -> rune_psychoscript::JsResult<()> {
    let pica_shared = Rc::clone(&shared);
    let pica_fn = host.ctx().new_local_fn("__pica", move |ctx, args| {
        let op = ctx
            .as_str(args.get(0))
            .ok_or_else(|| ctx.type_error("__pica(op, argsJson): op must be a string"))?;
        let raw_args = args.get(1);
        let args_json = if raw_args.is_nullish() {
            "{}".to_owned()
        } else {
            ctx.as_str(raw_args)
                .ok_or_else(|| ctx.type_error("__pica(op, argsJson): argsJson must be a string"))?
        };
        let result = {
            let mut state = pica_shared
                .try_borrow_mut()
                .map_err(|_| ctx.error("__pica cannot be re-entered recursively"))?;
            dispatch_pica_op(&mut state, &op, &args_json)
        };
        match result {
            Ok(out_json) => Ok(ctx.new_str(&out_json)),
            Err(err_msg) => Err(ctx.error(&err_msg)),
        }
    });
    host.global("__pica", pica_fn);

    let print_shared = Rc::clone(&shared);
    let print_fn = host.ctx().new_local_fn("__print", move |ctx, args| {
        let v = args.get(0);
        let text = ctx.as_str(v).unwrap_or_else(|| ctx.format_val(v));
        if let Ok(mut state) = print_shared.try_borrow_mut() {
            state.record_print(&text);
        }
        Ok(rune_psychoscript::Val::UNDEFINED)
    });
    host.global("__print", print_fn);

    let guide_fn = host.ctx().new_local_fn("__guide", move |ctx, _| {
        let guide = render_guide_json();
        Ok(ctx.new_str(&guide))
    });
    host.global("__guide", guide_fn);
    Ok(())
}

fn dispatch_pica_op(state: &mut BridgeShared, op: &str, args_json: &str) -> Result<String, String> {
    let spec = operation_spec(op).ok_or_else(|| format!("unknown __pica operation '{op}'"))?;
    validate_default_payload_budget(args_json).map_err(|err| err.to_string())?;
    if !is_operation_permitted(op, &state.granted_permissions) {
        return Err(format!(
            "permission denied for '{op}': requires '{}'",
            spec.required_permission
        ));
    }

    let args: Value =
        serde_json::from_str(args_json).map_err(|e| format!("invalid JSON for '{op}': {e}"))?;

    let response = match op {
        "editor.get_context" => handle_editor_context(state),
        "doc.read" => handle_doc_read(state, &args)?,
        "doc.outline" => handle_doc_outline(state, &args)?,
        "doc.diagnostics" => handle_doc_diagnostics(state, &args)?,
        "doc.frontmatter" => handle_mcp_read(state, "doc_frontmatter", args)?,
        "doc.backlinks" => handle_mcp_read(state, "doc_backlinks", args)?,
        "doc.ast" => handle_mcp_read(state, "doc_ast", args)?,
        "workspace.list" => handle_mcp_read(state, "workspace_list", args)?,
        "workspace.search" => handle_mcp_read(state, "workspace_search", args)?,
        "workspace.tags" => handle_mcp_read(state, "workspace_tags", args)?,
        "doc.apply_edits" | "doc.propose_edit" => handle_doc_apply_edits(state, &args)?,
        "doc.edit_section" => handle_doc_edit_section(state, &args)?,
        "doc.update_frontmatter" => handle_doc_update_frontmatter(state, &args)?,
        "doc.apply_lint_fixes" => handle_doc_apply_lint_fixes(state, &args)?,
        "kv.get" => handle_kv_get(state, &args)?,
        "kv.set" => handle_kv_set(state, &args)?,
        "http.request" => handle_http_request(state, &args)?,
        "ui.render" => handle_ui_render(&args)?,
        other => return Err(format!("unsupported __pica operation '{other}'")),
    };

    let serialized =
        serde_json::to_string(&response).map_err(|e| format!("response encode failed: {e}"))?;
    if serialized.len() > MAX_OUTPUT_BYTES {
        return Err(format!(
            "__pica('{op}') output exceeded MAX_OUTPUT_BYTES ({} > {MAX_OUTPUT_BYTES})",
            serialized.len()
        ));
    }
    Ok(serialized)
}

fn handle_editor_context(state: &BridgeShared) -> Value {
    if let Some(tx) = &state.active_tx {
        json!({
            "path": tx.active_path,
            "revision": tx.active_revision,
            "has_selection": tx.has_selection,
            "read_only": tx.read_only,
        })
    } else {
        json!({
            "path": state.panel_ctx.active_path,
            "revision": state.panel_ctx.active_revision,
            "has_selection": state.panel_ctx.has_selection,
            "read_only": state.panel_ctx.read_only,
        })
    }
}

fn handle_doc_read(state: &mut BridgeShared, args: &Value) -> Result<Value, String> {
    let raw_path = args
        .get("path")
        .and_then(Value::as_str)
        .ok_or_else(|| "doc.read requires 'path'".to_owned())?;
    let line_range = parse_line_range(args.get("line_range"));

    if let Some(tx) = state.active_tx.as_mut() {
        let rel = tx.resolve_staged_path(raw_path)?;
        let staged = tx.ensure_doc_loaded(&rel)?;
        let text = slice_line_range(&staged.current_rope.to_string(), line_range);
        return Ok(json!({
            "path": staged.path,
            "revision": staged.base_revision.get(),
            "text": text,
        }));
    }

    let rel = normalize_workspace_rel_path(raw_path)?;
    if state.panel_ctx.active_path.as_deref() == Some(rel.as_str()) {
        let text = slice_line_range(&state.panel_ctx.active_text, line_range);
        return Ok(json!({
            "path": rel,
            "revision": state.panel_ctx.active_revision,
            "text": text,
        }));
    }
    handle_mcp_read(state, "doc_read", args.clone())
}

fn handle_doc_outline(state: &mut BridgeShared, args: &Value) -> Result<Value, String> {
    let raw_path = args
        .get("path")
        .and_then(Value::as_str)
        .ok_or_else(|| "doc.outline requires 'path'".to_owned())?;
    if let Some(tx) = state.active_tx.as_mut() {
        let rel = tx.resolve_staged_path(raw_path)?;
        let staged = tx.ensure_doc_loaded(&rel)?;
        let syntax = SyntaxTree::parse(&staged.current_rope, DialectFlags::default());
        return Ok(build_outline_json(
            &staged.path,
            staged.base_revision.get(),
            &syntax,
            &staged.current_rope,
        ));
    }
    let rel = normalize_workspace_rel_path(raw_path)?;
    if state.panel_ctx.active_path.as_deref() == Some(rel.as_str()) {
        return Ok(state.panel_ctx.outline_json.clone());
    }
    handle_mcp_read(state, "doc_outline", args.clone())
}

fn handle_doc_diagnostics(state: &mut BridgeShared, args: &Value) -> Result<Value, String> {
    let raw_path = args
        .get("path")
        .and_then(Value::as_str)
        .ok_or_else(|| "doc.diagnostics requires 'path'".to_owned())?;
    if let Some(tx) = state.active_tx.as_mut() {
        let rel = tx.resolve_staged_path(raw_path)?;
        let staged = tx.ensure_doc_loaded(&rel)?;
        let syntax = SyntaxTree::parse(&staged.current_rope, DialectFlags::default());
        return Ok(build_diagnostics_json(
            &staged.path,
            staged.base_revision.get(),
            &syntax,
            &staged.current_rope,
        ));
    }
    let rel = normalize_workspace_rel_path(raw_path)?;
    if state.panel_ctx.active_path.as_deref() == Some(rel.as_str()) {
        return Ok(state.panel_ctx.diagnostics_json.clone());
    }
    handle_mcp_read(state, "doc_diagnostics", args.clone())
}

fn handle_mcp_read(
    state: &BridgeShared,
    tool_name: &str,
    mut args: Value,
) -> Result<Value, String> {
    if let Some(path_str) = args.get("path").and_then(Value::as_str) {
        let rel = normalize_workspace_rel_path(path_str)?;
        if let Some(obj) = args.as_object_mut() {
            obj.insert("path".to_owned(), Value::String(rel));
        }
    }
    if let Some(dir_str) = args.get("dir").and_then(Value::as_str)
        && !dir_str.is_empty()
    {
        let rel = normalize_workspace_rel_path(dir_str)?;
        if let Some(obj) = args.as_object_mut() {
            obj.insert("dir".to_owned(), Value::String(rel));
        }
    }
    let root = state
        .active_tx
        .as_ref()
        .and_then(|t| t.workspace_root.as_ref())
        .or(state.panel_ctx.workspace_root.as_ref())
        .ok_or_else(|| format!("'{tool_name}' requires an open workspace"))?;
    let ws = WorkspaceSession::open(root, WorkspaceConfig::default())
        .map_err(|err| format!("failed opening workspace for '{tool_name}': {err}"))?;
    let mut server = McpServer::new(
        ws,
        ServerConfig {
            mode: WriteMode::ReadOnly,
            ..ServerConfig::default()
        },
    );
    server
        .execute_command(&state.plugin_id, tool_name, args, Some(WriteMode::ReadOnly))
        .map_err(|failure| failure.message)
}
