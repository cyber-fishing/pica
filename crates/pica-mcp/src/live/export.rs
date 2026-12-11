//! Detached conversion and guarded publication for human-approved export proposals.

use std::path::PathBuf;
use std::sync::Arc;

use pica_export::{CancelToken, ExportEnvironment};

use crate::error::{ErrorCode, McpError, ToolFailure};
use crate::gate::DocGate;
use crate::history::DecisionActor;
use crate::proposal::{ProposalAction, ProposalId, ProposalOutcome};
use crate::server::McpServer;
use crate::tools::doc_export::{ExportJob, PreparedArtifact};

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
        self.tidy();
        result
    }
}
