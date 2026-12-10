//! The tool registry. A tool is one file implementing [`Tool`] plus one line in
//! [`registry`]; the dispatcher never changes.

use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::error::{ErrorCode, ToolError, ToolFailure};
use crate::gate::DocGate;
use crate::identity::ProposalOwner;
use crate::policy;
use crate::proposal::ProposalStore;
use crate::server::WriteMode;

/// The most text one `doc_read` page or `pica://doc/` resource returns.
pub(crate) const MAX_READ_BYTES: usize = 1 << 20;

mod doc_apply_edits;
mod doc_apply_lint_fixes;
mod doc_apply_quickfix;
mod doc_ast;
pub(crate) mod doc_backlinks;
mod doc_context;
mod doc_create;
mod doc_diagnostics;
mod doc_edit_section;
mod doc_edit_table;
pub(crate) mod doc_export;

pub(crate) use doc_export::apply_export;
mod doc_frontmatter;
mod doc_metadata_suggest;
mod doc_outline;
mod doc_read;
pub(crate) mod doc_read_multimodal;
pub(crate) mod doc_rename;
mod doc_update_frontmatter;
mod editor;
pub(crate) mod proposal_decide;
mod proposal_get;
mod proposal_review;
pub(crate) mod workspace_apply_safe_fixes;
mod workspace_diagnostics;
mod workspace_list;
mod workspace_search;
mod workspace_search_structured;
mod workspace_tags;

/// Whether a tool can change the workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToolKind {
    /// Reads only.
    Read,
    /// Writes, and therefore passes through the write gate.
    Write,
    /// May create an artifact immediately; overwriting one has its own policy.
    ArtifactWrite,
    /// Resolves an existing proposal under the Live Reviewer policy.
    Approval,
}

/// What a tool may touch while it runs.
pub(crate) struct ToolContext<'a> {
    /// The workspace and the document gate; the only way to reach documents.
    pub(crate) gate: DocGate<'a>,
    pub(crate) mode: WriteMode,
    pub(crate) client: &'a str,
    pub(crate) owner: ProposalOwner,
    pub(crate) reviewer: bool,
    pub(crate) review_reads: &'a mut crate::preview::ReviewReads,
    pub(crate) proposals: &'a mut ProposalStore,
    /// Range-only records of transactions this call actually committed.
    pub(crate) agent_changes: &'a mut Vec<crate::AgentChange>,
    /// The most text one call may carry.
    pub(crate) max_payload_bytes: usize,
    /// Live-only active pane snapshot, absent in Headless mode.
    pub(crate) editor_context: &'a Option<Value>,
    /// A UI navigation effect for the desktop to execute after the call.
    pub(crate) pending_reveal: &'a mut Option<crate::live::RevealRequest>,
    /// When `true`, write tools validate and return exact preview diffs without
    /// mutating disk, live buffers, or the proposal queue.
    pub(crate) dry_run: bool,
}

/// One MCP tool.
pub(crate) trait Tool {
    /// The tool name clients call.
    fn name(&self) -> &'static str;
    /// A description for the model.
    fn description(&self) -> &'static str;
    /// The JSON Schema of the arguments; see [`object_schema`].
    fn input_schema(&self) -> Value;
    /// Whether the tool reads or writes.
    fn kind(&self) -> ToolKind;
    /// Whether only a desktop host may advertise and execute this tool.
    fn live_only(&self) -> bool {
        false
    }
    /// Whether the tool is restricted to an authenticated Live Reviewer.
    fn reviewer_only(&self) -> bool {
        false
    }
    /// Runs the tool. `args` is the raw `arguments` object.
    fn call(&self, ctx: &mut ToolContext<'_>, args: Value) -> Result<Value, ToolError>;
}

/// Every tool, in listing order. Adding a tool is one line here.
pub(crate) fn registry() -> Vec<Box<dyn Tool>> {
    vec![
        Box::new(workspace_search::WorkspaceSearch),
        Box::new(workspace_search_structured::WorkspaceSearchStructured),
        Box::new(workspace_tags::WorkspaceTags),
        Box::new(workspace_diagnostics::WorkspaceDiagnostics),
        Box::new(workspace_apply_safe_fixes::WorkspaceApplySafeFixes),
        Box::new(workspace_list::WorkspaceList),
        Box::new(doc_read::DocRead),
        Box::new(doc_read_multimodal::DocReadMultimodal),
        Box::new(doc_context::DocContext),
        Box::new(doc_apply_edits::DocApplyEdits),
        Box::new(doc_create::DocCreate),
        Box::new(doc_rename::DocRename),
        Box::new(doc_ast::DocAst),
        Box::new(doc_backlinks::DocBacklinks),
        Box::new(doc_frontmatter::DocFrontmatter),
        Box::new(doc_metadata_suggest::DocMetadataSuggest),
        Box::new(doc_export::DocExport),
        Box::new(doc_update_frontmatter::DocUpdateFrontmatter),
        Box::new(doc_outline::DocOutline),
        Box::new(doc_edit_section::DocEditSection),
        Box::new(doc_diagnostics::DocDiagnostics),
        Box::new(doc_apply_quickfix::DocApplyQuickfix),
        Box::new(doc_apply_lint_fixes::DocApplyLintFixes),
        Box::new(doc_edit_table::DocEditTable),
        Box::new(editor::EditorGetContext),
        Box::new(editor::EditorReveal),
        Box::new(proposal_get::ProposalGet),
        Box::new(proposal_review::ProposalList),
        Box::new(proposal_review::ProposalRead),
        Box::new(proposal_decide::ProposalAccept),
        Box::new(proposal_decide::ProposalReject),
    ]
}

/// Runs `tool`, refusing a document `Write` tool in `read_only` mode before its
/// code executes, and a call whose text arguments exceed the payload limit.
/// [`crate::policy::submit`] enforces the document read-only rule again.
/// `ArtifactWrite` performs its own target-dependent create/overwrite gate.
pub(crate) fn run(
    tool: &dyn Tool,
    ctx: &mut ToolContext<'_>,
    mut args: Value,
) -> Result<Value, ToolError> {
    let mut dry_run = ctx.dry_run;
    if tool.kind() == ToolKind::Write
        && let Some(obj) = args.as_object_mut()
        && let Some(flag) = obj.remove("dry_run")
    {
        dry_run = flag
            .as_bool()
            .ok_or_else(|| ToolError::InvalidParams("dry_run must be a boolean".to_owned()))?;
    }
    if tool.kind() == ToolKind::Write && ctx.mode == WriteMode::ReadOnly && !dry_run {
        return Err(policy::write_forbidden().into());
    }
    validate_payload(&args, ctx.max_payload_bytes)?;
    let previous_dry_run = ctx.dry_run;
    ctx.dry_run = dry_run;
    let outcome = tool.call(ctx, args);
    ctx.dry_run = previous_dry_run;
    outcome
}

/// Validates the common payload bound before a read job leaves the foreground.
pub(crate) fn validate_payload(args: &Value, max_payload_bytes: usize) -> Result<(), ToolError> {
    let payload = text_bytes(args);
    if payload > max_payload_bytes {
        return Err(ToolFailure::new(
            ErrorCode::InvalidArgument,
            format!("the text arguments total {payload} bytes; the limit is {max_payload_bytes}"),
        )
        .into());
    }
    Ok(())
}

/// Parses the search arguments without touching the disk.
pub(crate) fn prepare_workspace_search(
    args: Value,
) -> Result<pica_workspace::SearchQuery, ToolError> {
    workspace_search::WorkspaceSearch::query(args)
}

/// Formats the results of the shared workspace search.
pub(crate) fn workspace_search_result(results: pica_workspace::SearchResults) -> Value {
    workspace_search::WorkspaceSearch::result(results)
}

/// Validates the empty diagnostics argument object before a Live disk scan.
pub(crate) fn prepare_workspace_diagnostics(args: Value) -> Result<(), ToolError> {
    workspace_diagnostics::validate_args(args)
}

/// Executes a completed diagnostics scan through the current foreground gate.
pub(crate) fn publish_workspace_diagnostics(
    gate: &mut DocGate<'_>,
    report: pica_workspace::WorkspaceDiagnosticReport,
    stale: std::collections::BTreeSet<pica_workspace::WorkspacePath>,
) -> Result<Value, ToolError> {
    workspace_diagnostics::publish_report(gate, report, &stale)
}

/// The total size of all strings in `value`: content, replacements, cell
/// text and also paths.
fn text_bytes(value: &Value) -> usize {
    match value {
        Value::String(text) => text.len(),
        Value::Array(items) => items.iter().map(text_bytes).sum(),
        Value::Object(fields) => fields.values().map(text_bytes).sum(),
        Value::Null | Value::Bool(_) | Value::Number(_) => 0,
    }
}

/// The `tools/list` entry of a tool.
pub(crate) fn describe(tool: &dyn Tool) -> Value {
    json!({
        "name": tool.name(),
        "description": tool.description(),
        "inputSchema": tool.input_schema(),
        "annotations": { "readOnlyHint": tool.kind() == ToolKind::Read },
    })
}

/// A closed object schema: `properties` and `required`, nothing else allowed.
pub(crate) fn object_schema(properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false,
    })
}

/// Deserialises a tool's arguments, mapping failure to invalid params.
pub(crate) fn parse_args<T: DeserializeOwned>(args: Value) -> Result<T, ToolError> {
    serde_json::from_value(args).map_err(|error| ToolError::InvalidParams(error.to_string()))
}

/// Builds the `tools/call` result. `Err` carries the message of arguments
/// that violate the schema, which is a JSON-RPC error rather than a result.
pub(crate) fn call_result(outcome: Result<Value, ToolError>) -> Result<Value, String> {
    let (structured, is_error) = match outcome {
        Ok(value) => (value, false),
        Err(ToolError::Failed(failure)) => (failure.to_value(), true),
        Err(ToolError::InvalidParams(message)) => return Err(message),
    };
    let text = serde_json::to_string_pretty(&structured).unwrap_or_else(|_| structured.to_string());
    Ok(json!({
        "content": [{ "type": "text", "text": text }],
        "structuredContent": structured,
        "isError": is_error,
    }))
}

#[cfg(test)]
mod tests {
    use pica_workspace::{WorkspaceConfig, WorkspaceSession};

    use super::*;
    use crate::cache::DocumentCache;
    use crate::revision::RevisionLedger;

    const DOC: &str = "# A\n\ntext\n\n| h | i |\n|---|---|\n| 1 | 2 |\n\n## B\n\n```\nopen\n";

    /// Valid arguments for every registered tool against `a.md`. A tool
    /// without an entry fails the test, so a new tool must be covered here.
    fn valid_args(name: &str) -> Value {
        match name {
            "workspace_search" | "workspace_search_structured" => json!({ "query": "text" }),
            "workspace_tags" => json!({}),
            "workspace_diagnostics" => json!({}),
            "workspace_apply_safe_fixes" => json!({
                "files": [{ "path": "a.md", "expected_revision": 0 }]
            }),
            "workspace_list" => json!({}),
            "doc_read" | "doc_read_multimodal" | "doc_context" => json!({ "path": "a.md" }),
            "doc_apply_edits" => json!({ "path": "a.md", "expected_revision": 0,
                "edits": [{ "range": { "start": 0, "end": 1 }, "replacement": "X" }] }),
            "doc_create" => json!({ "path": "new.md", "content": "hi" }),
            "doc_rename" => json!({ "from_path": "a.md", "to_path": "b.md" }),
            "doc_outline"
            | "doc_diagnostics"
            | "doc_ast"
            | "doc_backlinks"
            | "doc_frontmatter"
            | "doc_metadata_suggest" => {
                json!({ "path": "a.md" })
            }
            "doc_export" => json!({ "path": "a.md", "format": "html", "output_path": "a.html" }),
            "doc_update_frontmatter" => json!({ "path": "a.md", "expected_revision": 0,
                "patch": { "title": "Updated" } }),
            "doc_edit_section" => json!({ "path": "a.md", "expected_revision": 0,
                "section_slug": "b", "mode": "append", "markdown": "more" }),
            "doc_apply_quickfix" => json!({ "path": "a.md", "expected_revision": 0,
                "diagnostic_code": "VMD001", "span": { "start": 0, "end": 1 },
                "action_kind": "close_fence_at_end" }),
            "doc_apply_lint_fixes" => json!({ "path": "a.md", "expected_revision": 0 }),
            "doc_edit_table" => json!({ "path": "a.md", "expected_revision": 0,
                "table_index": 0, "op": { "type": "insert_row", "at": 1 } }),
            "editor_get_context" => json!({}),
            "editor_reveal" => json!({"path": "a.md"}),
            "proposal_get" | "proposal_read" => json!({ "proposal_id": 0 }),
            "proposal_list" => json!({}),
            other => panic!("no valid arguments for tool {other}; add them to valid_args"),
        }
    }

    fn workspace(dir: &std::path::Path) -> WorkspaceSession {
        std::fs::write(dir.join("a.md"), DOC).unwrap();
        let root = dir.canonicalize().unwrap();
        WorkspaceSession::open(&root, WorkspaceConfig::default()).unwrap()
    }

    /// Everything a tool context borrows.
    struct Parts {
        ledger: RevisionLedger,
        cache: DocumentCache,
        proposals: ProposalStore,
    }

    impl Parts {
        fn new() -> Self {
            Self {
                ledger: RevisionLedger::default(),
                cache: DocumentCache::default(),
                proposals: ProposalStore::new(8),
            }
        }
    }

    fn call(
        tool: &dyn Tool,
        workspace: &mut WorkspaceSession,
        mode: WriteMode,
        parts: &mut Parts,
    ) -> Result<Value, ToolError> {
        let export = pica_export::BundledEnvironment::installed();
        let mut ctx = ToolContext {
            gate: DocGate {
                workspace,
                ledger: &mut parts.ledger,
                cache: &mut parts.cache,
                export: &export,
            },
            mode,
            client: "test",
            owner: ProposalOwner::default(),
            reviewer: tool.reviewer_only(),
            review_reads: &mut crate::preview::ReviewReads::default(),
            proposals: &mut parts.proposals,
            agent_changes: &mut Vec::new(),
            max_payload_bytes: 1 << 20,
            editor_context: &None,
            pending_reveal: &mut None,
            dry_run: false,
        };
        run(tool, &mut ctx, valid_args(tool.name()))
    }

    #[test]
    fn artifact_export_is_not_advertised_as_read_only() {
        let export = registry()
            .into_iter()
            .find(|tool| tool.name() == "doc_export")
            .expect("doc_export registration");
        assert_eq!(export.kind(), ToolKind::ArtifactWrite);
        assert_eq!(describe(&*export)["annotations"]["readOnlyHint"], false);
    }

    #[test]
    fn read_only_mode_refuses_every_write_tool_before_it_runs() {
        let dir = tempfile::tempdir().unwrap();
        let mut workspace = workspace(dir.path());
        let mut parts = Parts::new();
        let mut writers = 0;
        for tool in registry().iter().filter(|t| t.kind() == ToolKind::Write) {
            writers += 1;
            let outcome = call(&**tool, &mut workspace, WriteMode::ReadOnly, &mut parts);
            assert!(
                matches!(&outcome, Err(ToolError::Failed(f)) if f.code == crate::error::ErrorCode::WriteForbidden),
                "{} was not refused: {outcome:?}",
                tool.name()
            );
        }
        assert!(writers >= 7, "the registry lost write tools");
        assert_eq!(parts.proposals.iter().count(), 0);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.md")).unwrap(),
            DOC
        );
    }

    #[test]
    fn declared_read_tools_change_nothing_even_in_review_mode() {
        let dir = tempfile::tempdir().unwrap();
        let mut workspace = workspace(dir.path());
        let mut parts = Parts::new();
        let id = workspace
            .open_document(&workspace.resolve("a.md").unwrap())
            .unwrap();
        let revision = workspace.document(id).unwrap().revision();
        let mut readers = 0;
        for tool in registry()
            .iter()
            .filter(|tool| tool.kind() == ToolKind::Read)
        {
            readers += 1;
            let outcome = call(
                &**tool,
                &mut workspace,
                WriteMode::ReviewRequired,
                &mut parts,
            );
            // No proposal exists here, so a lookup legitimately finds nothing.
            let expected_miss = matches!(tool.name(), "proposal_get" | "proposal_read")
                && matches!(&outcome, Err(ToolError::Failed(f)) if f.code == ErrorCode::NotFound);
            assert!(
                outcome.is_ok() || expected_miss,
                "{} failed: {outcome:?}",
                tool.name()
            );
            assert_eq!(
                parts.proposals.iter().count(),
                0,
                "{} made a proposal",
                tool.name()
            );
            assert_eq!(workspace.document(id).unwrap().revision(), revision);
            assert!(!workspace.document(id).unwrap().is_dirty());
            assert_eq!(
                std::fs::read_to_string(dir.path().join("a.md")).unwrap(),
                DOC
            );
        }
        assert!(readers >= 8, "the registry lost read tools");
    }
}
