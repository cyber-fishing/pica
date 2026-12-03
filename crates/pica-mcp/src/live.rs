//! Live-only editor context and navigation effects. This module is GPUI-free:
//! the desktop captures plain buffer state and executes the returned reveal.

use std::collections::BTreeSet;
use std::ops::Range;

use pica_buffer::{BufferOffset, SelectionSet, TextSource};
use pica_markdown::outline;
use pica_workspace::{
    DocumentId, ScanCancel, ScanProgress, SearchQuery, WorkspaceDiagnosticReport,
    WorkspaceDiagnosticsSnapshot, WorkspacePath, WorkspaceSnapshot,
};
use serde_json::{Value, json};

use crate::error::{ErrorCode, ToolError, ToolFailure};
use crate::gate::Opened;
use crate::protocol::{INVALID_PARAMS, RequestId, RpcError, SERVER_ERROR};
use crate::server::McpServer;
use crate::tools;

mod fixes;
mod rename;
pub use fixes::{LiveFixBatch, LiveFixFile, LiveFixJob, LivePreparedFix};
pub use rename::{LiveRename, LiveRenameResult};

/// A Live message either completed in the shared foreground session or captured
/// an immutable read job for background execution.
#[derive(Debug)]
pub enum LiveMessage {
    /// A normal JSON-RPC response, or `None` for a notification.
    Response(Option<String>),
    /// A disk-scanning workspace search over a stable snapshot.
    Search(LiveSearch),
    /// A whole-workspace diagnostics scan whose result must be published
    /// through the foreground document/revision gate.
    Diagnostics(LiveDiagnostics),
    /// A link query that requires building the workspace index.
    Index(LiveIndex),
    /// A validated batch of per-document safe fixes.
    Fixes(LiveFixBatch),
    /// A file move whose workspace reference plan runs on a worker.
    Rename(LiveRename),
}

/// An immutable diagnostics job. Only the background scan runs off the UI
/// thread; freshness checks and opaque revision tokens are foreground work.
#[derive(Debug)]
pub struct LiveDiagnostics {
    id: RequestId,
    snapshot: WorkspaceDiagnosticsSnapshot,
}

impl LiveDiagnostics {
    pub(crate) fn new(id: RequestId, snapshot: WorkspaceDiagnosticsSnapshot) -> Self {
        Self { id, snapshot }
    }

    /// Reads and parses all listed Markdown files without touching shared state.
    #[must_use]
    pub fn run(self) -> LiveDiagnosticsReport {
        self.run_cancellable(&ScanCancel::new(), |_| {})
    }

    /// Runs the scan and disk verification with cooperative cancellation.
    #[must_use]
    pub fn run_cancellable(
        self,
        cancel: &ScanCancel,
        progress: impl FnMut(ScanProgress),
    ) -> LiveDiagnosticsReport {
        let report = self.snapshot.scan_with_progress(cancel, progress);
        let stale = self
            .snapshot
            .stale_disk_sources_cancellable(&report, cancel)
            .into_iter()
            .collect();
        LiveDiagnosticsReport {
            id: self.id,
            report,
            stale,
        }
    }
}

/// A completed background scan awaiting foreground revision-token publication.
#[derive(Debug)]
pub struct LiveDiagnosticsReport {
    pub(crate) id: RequestId,
    pub(crate) report: WorkspaceDiagnosticReport,
    pub(crate) stale: BTreeSet<WorkspacePath>,
}

/// A prepared search. Capturing it clones only CoW document state; [`Self::run`]
/// performs all directory traversal, disk reads, matching and result formatting.
#[derive(Debug)]
pub struct LiveSearch {
    id: RequestId,
    snapshot: WorkspaceSnapshot,
    query: SearchQuery,
}

impl LiveSearch {
    pub(crate) fn new(id: RequestId, snapshot: WorkspaceSnapshot, query: SearchQuery) -> Self {
        Self {
            id,
            snapshot,
            query,
        }
    }

    /// Runs the immutable job and returns its JSON-RPC response.
    #[must_use]
    pub fn run(self) -> String {
        let result = self.run_cancellable(&ScanCancel::new(), |_| {});
        result.complete(false)
    }

    /// Runs the search with cooperative cancellation and file progress.
    #[must_use]
    pub fn run_cancellable(
        self,
        cancel: &ScanCancel,
        progress: impl FnMut(ScanProgress),
    ) -> LiveReadResponse {
        let result = self
            .snapshot
            .search_with_progress(&self.query, cancel, progress);
        LiveReadResponse {
            id: self.id,
            tool: true,
            result: result
                .map(tools::workspace_search_result)
                .map_err(ToolError::from),
        }
    }
}

/// An index operation for a gated document on an immutable workspace.
#[derive(Debug)]
pub struct LiveIndex {
    pub(crate) id: RequestId,
    pub(crate) snapshot: WorkspaceSnapshot,
    pub(crate) opened: Opened,
    pub(crate) resource: Option<String>,
}

impl LiveIndex {
    /// Builds the index and prepares the tool or resource response.
    #[must_use]
    pub fn run_cancellable(
        self,
        cancel: &ScanCancel,
        progress: impl FnMut(ScanProgress),
    ) -> LiveReadResponse {
        let value = self
            .snapshot
            .index_cancellable(cancel, progress)
            .map(|index| {
                crate::views::backlinks_value(&self.opened.path, self.opened.revision, &index)
            });
        let tool = self.resource.is_none();
        let result = match (self.resource, value) {
            (Some(uri), Some(value)) => Ok(json!({
                "contents": [{ "uri": uri, "mimeType": "application/json", "text": value.to_string() }],
            })),
            (None, Some(value)) => Ok(value),
            (_, None) => Err(cancelled()),
        };
        LiveReadResponse {
            id: self.id,
            tool,
            result,
        }
    }
}

/// A completed background read retaining the original request ID.
#[derive(Debug)]
pub struct LiveReadResponse {
    id: RequestId,
    tool: bool,
    result: Result<Value, ToolError>,
}

impl LiveReadResponse {
    /// Whether the worker prepared a successful response.
    #[must_use]
    pub fn succeeded(&self) -> bool {
        self.result.is_ok()
    }

    /// Encodes the result at the point where the host publishes it.
    #[must_use]
    pub fn complete(self, was_cancelled: bool) -> String {
        if self.tool {
            return complete_tool(
                self.id,
                if was_cancelled {
                    Err(cancelled())
                } else {
                    self.result
                },
            );
        }
        if let Ok(result) = self.result
            && !was_cancelled
        {
            return crate::protocol::success(&self.id, result);
        }
        crate::protocol::failure(
            Some(&self.id),
            &RpcError::new(SERVER_ERROR, "task cancelled")
                .with_data(json!({ "code": ErrorCode::Cancelled.as_str() })),
        )
    }
}

fn cancelled() -> ToolError {
    ToolFailure::new(ErrorCode::Cancelled, "task cancelled").into()
}

/// Preserves the exact `tools/call` result/error envelope for deferred tools.
pub(crate) fn complete_tool(id: RequestId, outcome: Result<Value, ToolError>) -> String {
    match tools::call_result(outcome) {
        Ok(result) => crate::protocol::success(&id, result),
        Err(message) => crate::protocol::failure(
            Some(&id),
            &RpcError::new(INVALID_PARAMS, format!("invalid arguments: {message}")),
        ),
    }
}

/// The active-editor resource, available only on a Live desktop.
pub(crate) const ACTIVE_URI: &str = "pica://editor/active";

/// A validated navigation request returned to the desktop host. It contains no
/// GPUI entity and never changes the document or its revision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RevealRequest {
    /// The sandboxed document path, already opened through the document gate.
    pub path: WorkspacePath,
    /// A valid UTF-8 buffer boundary to select and reveal.
    pub offset: BufferOffset,
}

impl McpServer {
    pub(crate) fn submit_live_worker_write(
        &mut self,
        session: u64,
        agent: &crate::LiveAgent,
        prepare: impl FnOnce(
            &mut crate::gate::DocGate<'_>,
        ) -> Result<crate::ProposalAction, ToolFailure>,
    ) -> Result<Value, ToolError> {
        self.with_live_client(session, |server| {
            if !server.initialized || agent.is_reviewer() || *agent == crate::LiveAgent::Revoked {
                return Err(ToolFailure::new(
                    ErrorCode::WriteForbidden,
                    "the Live client can no longer write",
                )
                .into());
            }
            let mut agent_changes = Vec::new();
            let mut context = tools::ToolContext {
                gate: crate::gate::DocGate {
                    workspace: &mut server.workspace,
                    ledger: &mut server.ledger,
                    cache: &mut server.cache,
                    export: &*server.export,
                },
                mode: server.config.mode,
                client: &server.client,
                owner: crate::identity::ProposalOwner {
                    session: Some(session),
                    principal: agent.principal().map(str::to_owned),
                },
                reviewer: false,
                review_reads: &mut server.review_reads,
                proposals: &mut server.proposals,
                agent_changes: &mut agent_changes,
                max_payload_bytes: server.config.max_payload_bytes,
                editor_context: &server.editor_context,
                pending_reveal: &mut server.pending_reveal,
            };
            let outcome = crate::policy::submit(&mut context, prepare);
            server.record_agent_changes(agent_changes);
            server.tidy();
            outcome
        })
    }

    /// Discards a completed scan after the desktop user cancelled it.
    #[must_use]
    pub fn cancel_live_diagnostics(completed: LiveDiagnosticsReport) -> String {
        complete_tool(completed.id, Err(cancelled()))
    }

    /// Publishes a background diagnostics scan at current document revisions.
    /// Stale rows are returned explicitly rather than presented as current.
    #[must_use]
    pub fn complete_live_diagnostics(&mut self, completed: LiveDiagnosticsReport) -> String {
        let outcome = {
            let mut gate = crate::gate::DocGate {
                workspace: &mut self.workspace,
                ledger: &mut self.ledger,
                cache: &mut self.cache,
                export: &*self.export,
            };
            tools::publish_workspace_diagnostics(&mut gate, completed.report, completed.stale)
        };
        self.tidy();
        complete_tool(completed.id, outcome)
    }

    /// Marks this server as hosted by a desktop. A headless server never calls
    /// this, so Live-only tools and resources are not advertised there.
    pub fn enable_live(&mut self) {
        self.live = true;
    }

    /// Captures the active pane's plain buffer state for the next Live calls.
    /// The text remains in the document `Rope`; only selected slices and small
    /// JSON metadata are copied into this context snapshot.
    pub fn set_live_editor(
        &mut self,
        document: DocumentId,
        selections: &SelectionSet,
        visible_lines: Option<Range<u64>>,
    ) {
        let Some(session) = self.workspace.document(document) else {
            self.editor_context = None;
            return;
        };
        let Some(path) = self.workspace.document_path(document).cloned() else {
            self.editor_context = None;
            return;
        };
        let primary = selections.primary();
        let selected_text = session.text().slice(primary.range()).to_string();
        let headings = outline(session.syntax(), session.text());
        let sections = crate::sections::sections(&headings, session.text().end());
        let section_slug = headings
            .iter()
            .zip(&sections)
            .filter(|(heading, section)| {
                heading.range.start <= primary.head && primary.head < section.range.end
            })
            .map(|(heading, _)| heading.slug.clone())
            .next_back();
        let revision = self.ledger.token(document, session.revision());
        let range = primary.range();
        self.editor_context = Some(json!({
            "path": path.to_string(),
            "revision": revision.get(),
            "cursor": primary.head.get(),
            "selection": {
                "start": range.start.get(),
                "end": range.end.get(),
            },
            "selected_text": selected_text,
            "section_slug": section_slug,
            "visible_lines": visible_lines.map(|range| json!({
                "start": range.start,
                "end": range.end,
                "basis": "1-based, half-open",
            })),
        }));
    }

    /// Clears the active context when the workbench has no active editor.
    pub fn clear_live_editor(&mut self) {
        self.editor_context = None;
    }

    /// Takes the navigation effect produced by `editor_reveal`.
    pub fn take_reveal(&mut self) -> Option<RevealRequest> {
        self.pending_reveal.take()
    }
}
