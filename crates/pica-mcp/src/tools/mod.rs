//! The tool registry. A tool is one file implementing [`Tool`] plus one line in
//! [`registry`]; the dispatcher never changes.

use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::cow::CowSessionStore;
use crate::error::{ErrorCode, ToolError, ToolFailure};
use crate::gate::DocGate;
use crate::identity::ProposalOwner;
use crate::policy;
use crate::proposal::ProposalStore;
use crate::revision::RevisionToken;
use crate::server::WriteMode;
use pica_workspace::WorkspacePath;

/// The most text one `doc_read` page returns.
pub(crate) const MAX_READ_BYTES: usize = 1 << 20;

mod cow_ops;
mod doc_apply_edits;
mod doc_apply_lint_fixes;
mod doc_apply_quickfix;
mod doc_ast;
mod doc_backlinks;
mod doc_context;
mod doc_create;
mod doc_diagnostics;
mod doc_edit_section;
mod doc_edit_table;
pub(crate) mod doc_export;
mod doc_format;

pub(crate) use doc_export::apply_export;
mod doc_frontmatter;
mod doc_metadata_suggest;
mod doc_outline;
mod doc_read;
pub(crate) mod doc_read_multimodal;
mod doc_rename;
mod doc_update_frontmatter;
mod doc_verify;
mod editor;
mod proposal_get;
mod workspace_apply_safe_fixes;
mod workspace_diagnostics;
mod workspace_list;
mod workspace_search;
pub(crate) mod workspace_search_structured;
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
}

/// What a tool may touch while it runs.
pub(crate) struct ToolContext<'a> {
    /// The workspace and the document gate; the only way to reach documents.
    pub(crate) gate: DocGate<'a>,
    pub(crate) mode: WriteMode,
    pub(crate) client: &'a str,
    pub(crate) owner: ProposalOwner,
    pub(crate) proposals: &'a mut ProposalStore,
    /// Copy-on-Write multi-agent branch store.
    pub(crate) cow: &'a mut CowSessionStore,
    /// Pre-Agent canonical snapshots recorded during this call for concurrent 3-way merge.
    pub(crate) new_base_snapshots: &'a mut Vec<(WorkspacePath, RevisionToken, String)>,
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
    /// When `true`, write tools stage into the caller's isolated CoW branch.
    pub(crate) cow_requested: bool,
    /// When `true`, `WriteMode::AutoApply` defers disk persistence to the host's
    /// async save pipeline instead of blocking on synchronous `fsync`.
    pub(crate) defer_auto_apply_save: bool,
}

/// One control-plane semantic command.
pub(crate) trait Tool {
    /// The command name clients call.
    fn name(&self) -> &'static str;
    /// Whether the tool reads or writes.
    fn kind(&self) -> ToolKind;
    /// Whether only a desktop host may advertise and execute this tool.
    fn live_only(&self) -> bool {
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
        Box::new(doc_verify::DocVerify),
        Box::new(doc_format::DocFormat),
        Box::new(doc_apply_quickfix::DocApplyQuickfix),
        Box::new(doc_apply_lint_fixes::DocApplyLintFixes),
        Box::new(doc_edit_table::DocEditTable),
        Box::new(editor::EditorGetContext),
        Box::new(editor::EditorReveal),
        Box::new(proposal_get::ProposalGet),
        Box::new(cow_ops::CowBegin),
        Box::new(cow_ops::CowStatus),
        Box::new(cow_ops::CowRead),
        Box::new(cow_ops::CowMerge),
        Box::new(cow_ops::CowDiscard),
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
    let mut cow_requested = ctx.cow_requested;
    if tool.kind() != ToolKind::Read
        && let Some(obj) = args.as_object_mut()
    {
        if let Some(flag) = obj.remove("dry_run") {
            let requested = flag
                .as_bool()
                .ok_or_else(|| ToolError::InvalidParams("dry_run must be a boolean".to_owned()))?;
            dry_run = dry_run || requested;
        }
        if let Some(flag) = obj.remove("cow") {
            let requested = flag
                .as_bool()
                .ok_or_else(|| ToolError::InvalidParams("cow must be a boolean".to_owned()))?;
            cow_requested = cow_requested || requested;
        }
    }
    if tool.kind() == ToolKind::Write && ctx.mode == WriteMode::ReadOnly && !dry_run {
        return Err(policy::write_forbidden().into());
    }
    validate_payload(&args, ctx.max_payload_bytes)?;
    let previous_dry_run = ctx.dry_run;
    let previous_cow = ctx.cow_requested;
    ctx.dry_run = dry_run;
    ctx.cow_requested = cow_requested;
    let outcome = tool.call(ctx, args);
    ctx.dry_run = previous_dry_run;
    ctx.cow_requested = previous_cow;
    outcome
}

fn validate_payload(args: &Value, max_payload_bytes: usize) -> Result<(), ToolError> {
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

/// Deserialises a tool's arguments, mapping failure to invalid params.
pub(crate) fn parse_args<T: DeserializeOwned>(args: Value) -> Result<T, ToolError> {
    serde_json::from_value(args).map_err(|error| ToolError::InvalidParams(error.to_string()))
}

#[cfg(test)]
mod tests {
    use pica_workspace::{WorkspaceConfig, WorkspaceSession};
    use serde_json::json;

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
            | "doc_verify"
            | "doc_ast"
            | "doc_backlinks"
            | "doc_frontmatter"
            | "doc_metadata_suggest" => {
                json!({ "path": "a.md" })
            }
            "doc_format" => json!({ "path": "a.md", "expected_revision": 0, "level": 1 }),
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
            "proposal_get" => json!({ "proposal_id": 0 }),
            "cow_begin" | "cow_status" | "cow_merge" | "cow_discard" => json!({}),
            "cow_read" => json!({ "path": "a.md" }),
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
        cow: CowSessionStore,
    }

    impl Parts {
        fn new() -> Self {
            Self {
                ledger: RevisionLedger::default(),
                cache: DocumentCache::default(),
                proposals: ProposalStore::new(8),
                cow: CowSessionStore::default(),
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
        let mut snapshots = Vec::new();
        let mut ctx = ToolContext {
            gate: DocGate::new(workspace, &mut parts.ledger, &mut parts.cache, &export),
            mode,
            client: "test",
            owner: ProposalOwner::default(),
            proposals: &mut parts.proposals,
            cow: &mut parts.cow,
            new_base_snapshots: &mut snapshots,
            agent_changes: &mut Vec::new(),
            max_payload_bytes: 1 << 20,
            editor_context: &None,
            pending_reveal: &mut None,
            dry_run: false,
            cow_requested: false,
            defer_auto_apply_save: false,
        };
        run(tool, &mut ctx, valid_args(tool.name()))
    }

    #[test]
    fn artifact_export_has_artifact_write_kind() {
        let export = registry()
            .into_iter()
            .find(|tool| tool.name() == "doc_export")
            .expect("doc_export registration");
        assert_eq!(export.kind(), ToolKind::ArtifactWrite);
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
            let expected_miss = tool.name() == "proposal_get"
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
