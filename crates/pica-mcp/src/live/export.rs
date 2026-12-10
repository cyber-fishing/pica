//! Detached conversion and guarded publication for Live Agent exports.

use std::path::PathBuf;
use std::sync::Arc;

use pica_export::{CancelToken, ExportEnvironment};

use super::complete_tool;
use crate::error::{ErrorCode, McpError, ToolError, ToolFailure};
use crate::gate::DocGate;
use crate::history::DecisionActor;
use crate::proposal::{ProposalAction, ProposalId, ProposalOutcome};
use crate::protocol::RequestId;
use crate::server::{McpServer, WriteMode};
use crate::tools::doc_export::{ExportJob, PreparedArtifact};
use crate::tools::proposal_decide::{self, AcceptArgs};

/// A validated export request with an immutable source.
pub struct LiveExport {
    id: RequestId,
    root: PathBuf,
    title: String,
    environment: Arc<dyn ExportEnvironment>,
    job: Box<ExportJob>,
    approval: Option<AcceptArgs>,
}

impl std::fmt::Debug for LiveExport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LiveExport")
            .field("title", &self.title)
            .finish_non_exhaustive()
    }
}

/// A completed conversion awaiting publication.
pub struct LiveExportResult {
    id: RequestId,
    root: PathBuf,
    artifact: Result<PreparedArtifact, ToolFailure>,
    approval: Option<AcceptArgs>,
}

impl LiveExport {
    pub(crate) fn new(
        id: RequestId,
        root: PathBuf,
        title: String,
        environment: Arc<dyn ExportEnvironment>,
        job: ExportJob,
    ) -> Self {
        Self {
            id,
            root,
            title,
            environment,
            job: Box::new(job),
            approval: None,
        }
    }

    pub(crate) fn reviewed(mut self, approval: AcceptArgs) -> Self {
        self.approval = Some(approval);
        self
    }

    /// Whether the worker was authorized to stage a reviewed export.
    #[must_use]
    pub fn uses_review(&self) -> bool {
        self.approval.is_some()
    }

    /// The workspace-relative output path for task display.
    #[must_use]
    pub fn title(&self) -> &str {
        &self.title
    }

    /// Runs preparation and conversion, staging the result for later publication.
    #[must_use]
    pub fn run(self, cancel: &CancelToken) -> LiveExportResult {
        let artifact = self.job.run(&*self.environment, Some(cancel));
        LiveExportResult {
            id: self.id,
            root: self.root,
            artifact,
            approval: self.approval,
        }
    }
}

impl LiveExportResult {
    /// Discards the staged artifact and returns a cancellation with the original ID.
    #[must_use]
    pub fn cancel(self) -> String {
        complete_tool(self.id, Err(super::cancelled()))
    }
}

impl McpServer {
    /// Publishes the result of an authorized Live conversion.
    ///
    /// The host must check that the client remains authorized. Overwrite
    /// authorization, source revision, sandbox and target fingerprint are
    /// checked again at the point of publication.
    #[must_use]
    pub fn complete_live_export(
        &mut self,
        session: u64,
        agent: crate::LiveAgent,
        completed: LiveExportResult,
    ) -> (String, Option<String>) {
        let LiveExportResult {
            id,
            root,
            artifact,
            approval,
        } = completed;
        let outcome = self.with_live_client(session, |server| {
            if !server.initialized || agent == crate::LiveAgent::Revoked {
                return Err(ToolFailure::new(
                    ErrorCode::WriteForbidden,
                    "the Live client can no longer export",
                )
                .into());
            }
            if server.workspace.root() != root {
                return Err(ToolFailure::new(
                    ErrorCode::OutsideWorkspace,
                    "the export belongs to a different workspace",
                )
                .into());
            }
            if let Some(args) = approval {
                if !server.agent_review_enabled() {
                    return Err(ToolFailure::new(
                        ErrorCode::AgentReviewDisabled,
                        "Live Reviewer decisions are disabled by policy",
                    )
                    .into());
                }
                let previous = std::mem::replace(&mut server.live_agent, agent);
                let outcome = server.with_current_tool_context(|ctx| {
                    let (id, actor) = proposal_decide::authorize_accept(ctx, &args)?;
                    ctx.proposals
                        .accept_with(
                            &mut ctx.gate,
                            id,
                            &args.expected_plan_hash,
                            actor,
                            |gate, proposal| artifact?.publish_reviewed(gate, &proposal.action),
                        )
                        .map_err(proposal_decide::decision_error)?;
                    ctx.review_reads.finish(id);
                    proposal_decide::result(ctx, id)
                });
                server.live_agent = previous;
                return outcome;
            }
            if agent.is_reviewer() {
                return Err(crate::policy::write_forbidden().into());
            }
            let artifact = artifact?;
            if artifact.overwrites() && server.config.mode != WriteMode::AutoApply {
                return Err(crate::policy::write_forbidden().into());
            }
            artifact
                .publish(&mut DocGate {
                    workspace: &mut server.workspace,
                    ledger: &mut server.ledger,
                    cache: &mut server.cache,
                    export: &*server.export,
                })
                .map(|result| result.to_value())
                .map_err(Into::into)
        });
        self.tidy();
        let error = match &outcome {
            Ok(_) => None,
            Err(ToolError::Failed(error)) => Some(error.to_string()),
            Err(ToolError::InvalidParams(message)) => Some(message.clone()),
        };
        (complete_tool(id, outcome), error)
    }
}

/// Worker-side conversion for a human-approved export proposal.
pub struct ExportApprovalJob {
    id: ProposalId,
    expected_plan_hash: String,
    root: PathBuf,
    title: String,
    environment: Arc<dyn ExportEnvironment>,
    job: ExportJob,
}

/// A staged human-approved artifact awaiting the proposal and output gates.
pub struct ExportApprovalResult {
    id: ProposalId,
    expected_plan_hash: String,
    root: PathBuf,
    artifact: Result<PreparedArtifact, ToolFailure>,
}

impl ExportApprovalJob {
    /// The workspace-relative artifact path for task display.
    #[must_use]
    pub fn title(&self) -> &str {
        &self.title
    }

    /// Stages an artifact without consuming the approval.
    #[must_use]
    pub fn run(self, cancel: &CancelToken) -> ExportApprovalResult {
        ExportApprovalResult {
            id: self.id,
            expected_plan_hash: self.expected_plan_hash,
            root: self.root,
            artifact: self.job.run(&*self.environment, Some(cancel)),
        }
    }
}

impl McpServer {
    /// Captures a pending export with the caller's exact reviewed plan hash.
    ///
    /// # Errors
    ///
    /// Returns the proposal, hash, revision, disk or output validation failure.
    pub fn prepare_export_approval(
        &mut self,
        id: ProposalId,
        expected_plan_hash: &str,
    ) -> Result<Option<ExportApprovalJob>, McpError> {
        let proposal = self
            .proposals
            .get(id)
            .ok_or(McpError::ProposalNotFound(id))?;
        if proposal.plan_hash() != expected_plan_hash {
            return Err(McpError::PlanHashMismatch(id));
        }
        let ProposalAction::Export(action) = &proposal.action else {
            return Ok(None);
        };
        let title = action.output_path.as_str().to_owned();
        let root = self.workspace.root().to_owned();
        let environment = self.export.clone();
        let job = ExportJob::capture(
            &mut DocGate {
                workspace: &mut self.workspace,
                ledger: &mut self.ledger,
                cache: &mut self.cache,
                export: &*self.export,
            },
            action.clone(),
        )?;
        Ok(Some(ExportApprovalJob {
            id,
            expected_plan_hash: expected_plan_hash.to_owned(),
            root,
            title,
            environment,
            job,
        }))
    }

    /// Publishes a reviewed artifact only if its exact proposal is still pending.
    ///
    /// # Errors
    ///
    /// Returns the proposal, hash or export failure. A failed conversion keeps the
    /// proposal pending and a cancelled artifact is discarded by its owner.
    pub fn complete_export_approval(
        &mut self,
        prepared: ExportApprovalResult,
    ) -> Result<ProposalOutcome, McpError> {
        let ExportApprovalResult {
            id,
            expected_plan_hash,
            root,
            artifact,
        } = prepared;
        if self.workspace.root() != root {
            return Err(ToolFailure::new(
                ErrorCode::OutsideWorkspace,
                "the approval belongs to a different workspace",
            )
            .into());
        }
        let result = self.proposals.accept_with(
            &mut DocGate {
                workspace: &mut self.workspace,
                ledger: &mut self.ledger,
                cache: &mut self.cache,
                export: &*self.export,
            },
            id,
            &expected_plan_hash,
            DecisionActor::Human,
            |gate, proposal| artifact?.publish_reviewed(gate, &proposal.action),
        );
        if result.is_ok() {
            self.review_reads.finish(id);
        }
        self.tidy();
        result
    }
}
