//! Live-only editor context and navigation effects. This module is GPUI-free:
//! the desktop captures plain buffer state and executes the returned reveal.

use std::collections::BTreeSet;
use std::ops::Range;

use pica_buffer::{BufferOffset, SelectionSet, TextSource};
use pica_markdown::outline;
use pica_workspace::{
    DocumentId, SearchQuery, WorkspaceDiagnosticReport, WorkspaceDiagnosticsCancel,
    WorkspaceDiagnosticsSnapshot, WorkspacePath, WorkspaceSnapshot,
};
use serde_json::{Value, json};

use crate::error::ToolError;
use crate::protocol::{INVALID_PARAMS, RequestId, RpcError};
use crate::server::McpServer;
use crate::tools;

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
        let report = self.snapshot.scan(&WorkspaceDiagnosticsCancel::new());
        let stale = self
            .snapshot
            .stale_disk_sources(&report)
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
        complete_tool(
            self.id,
            tools::run_workspace_search(&self.snapshot, &self.query),
        )
    }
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
