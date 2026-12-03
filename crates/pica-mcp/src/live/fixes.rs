//! Live-only safe fixes with worker-side diagnostics and a foreground commit gate.

use std::path::PathBuf;
use std::vec::IntoIter;

use pica_buffer::TextEdit;
use pica_markdown::LintConfig;
use pica_workspace::{AnalysisSnapshot, ScanCancel, safe_workspace_fix_edits};
use serde_json::{Value, json};

use super::complete_tool;
use crate::error::{ErrorCode, ToolFailure};
use crate::gate::{DocGate, missing_document, revision_conflict};
use crate::identity::LiveAgent;
use crate::policy;
use crate::protocol::RequestId;
use crate::revision::RevisionToken;
use crate::server::{McpServer, WriteMode};
use crate::tools::workspace_apply_safe_fixes::{FileArgs, file_result};

/// The validated requests of a Live tool call and its completed file results.
#[derive(Debug)]
pub struct LiveFixBatch {
    id: RequestId,
    requests: IntoIter<FileArgs>,
    results: Vec<Value>,
}

impl LiveFixBatch {
    pub(crate) fn new(id: RequestId, files: Vec<FileArgs>) -> Self {
        Self {
            id,
            requests: files.into_iter(),
            results: Vec::new(),
        }
    }

    /// Number of files in the batch, including any already reported.
    #[must_use]
    pub fn file_count(&self) -> usize {
        self.requests.len() + self.results.len()
    }

    /// Takes the next file to check against the current workspace.
    pub fn next_file(&mut self) -> Option<LiveFixFile> {
        self.requests.next().map(LiveFixFile)
    }

    /// Records one file's result in request order.
    pub fn report(&mut self, result: Value) {
        self.results.push(result);
    }

    /// Completes the call, preserving per-file results for any committed work.
    #[must_use]
    pub fn complete(self, cancelled: bool) -> String {
        let mut result = json!({ "files": self.results });
        if cancelled {
            result["cancelled"] = json!(true);
        }
        complete_tool(self.id, Ok(result))
    }
}

/// One file and the revision supplied by the Live client.
pub struct LiveFixFile(FileArgs);

/// Captured input for diagnosing and preparing one file on a worker.
pub struct LiveFixJob {
    request: FileArgs,
    snapshot: AnalysisSnapshot,
    root: PathBuf,
    config: pica_workspace::WorkspaceConfig,
    lint: LintConfig,
}

/// The worker's candidate edits, tied to the original request and rule set.
pub struct LivePreparedFix {
    request: FileArgs,
    root: PathBuf,
    config: pica_workspace::WorkspaceConfig,
    lint: LintConfig,
    edits: Result<Vec<TextEdit>, ToolFailure>,
}

impl LiveFixJob {
    /// Recomputes safe edits while the worker is allowed to proceed.
    #[must_use]
    pub fn run(self, cancel: &ScanCancel) -> Option<LivePreparedFix> {
        let diagnostics = self
            .snapshot
            .check_cancellable(&self.lint, cancel)?
            .diagnostics;
        let edits = safe_workspace_fix_edits(&diagnostics)
            .map_err(|error| ToolFailure::new(ErrorCode::InvalidEdit, error.to_string()))
            .and_then(|edits| {
                if edits.is_empty() {
                    return Err(ToolFailure::new(
                        ErrorCode::QuickfixNotFound,
                        "the document has no stable safe fixes at this revision",
                    ));
                }
                Ok(edits)
            });
        Some(LivePreparedFix {
            request: self.request,
            root: self.root,
            config: self.config,
            lint: self.lint,
            edits,
        })
    }
}

impl McpServer {
    /// Gates the next file and captures immutable state for the background check.
    ///
    /// # Errors
    ///
    /// Returns a file result if the current write policy or source gate rejects it.
    pub fn capture_live_fix(&mut self, file: LiveFixFile) -> Result<LiveFixJob, Value> {
        let request = file.0;
        let result = (|| {
            if self.config.mode == WriteMode::ReadOnly {
                return Err(policy::write_forbidden().into());
            }
            let opened = DocGate {
                workspace: &mut self.workspace,
                ledger: &mut self.ledger,
                cache: &mut self.cache,
                export: &*self.export,
            }
            .open_expecting(&request.path, RevisionToken::new(request.expected_revision))?;
            let snapshot = self
                .workspace
                .analysis_snapshot(opened.id)
                .ok_or_else(missing_document)?;
            Ok(snapshot)
        })();
        match result {
            Ok(snapshot) => Ok(LiveFixJob {
                request,
                snapshot,
                root: self.workspace.root().to_owned(),
                config: *self.workspace.config(),
                lint: self.workspace.lint_config().clone(),
            }),
            Err(error) => Err(file_result(&request.path, Err(error))),
        }
    }

    /// Revalidates the client, current revision and rule set before applying or
    /// creating a review proposal for a background-prepared change.
    #[must_use]
    pub fn complete_live_fix(
        &mut self,
        session: u64,
        agent: &LiveAgent,
        prepared: LivePreparedFix,
    ) -> Value {
        let LivePreparedFix {
            request,
            root,
            config,
            lint,
            edits,
        } = prepared;
        let outcome = self.submit_live_worker_write(session, agent, |gate| {
            if gate.workspace.root() != root {
                return Err(ToolFailure::new(
                    ErrorCode::OutsideWorkspace,
                    "the prepared fix belongs to a different workspace",
                ));
            }
            let opened =
                gate.open_expecting(&request.path, RevisionToken::new(request.expected_revision))?;
            if gate.workspace.lint_config() != &lint || *gate.workspace.config() != config {
                return Err(revision_conflict(opened.revision));
            }
            gate.edits_action(&opened, edits?)
        });
        file_result(&request.path, outcome)
    }
}
