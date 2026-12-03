//! Cancellable reference planning for the Live document move tool.

use std::path::PathBuf;

use pica_workspace::{
    RenameReferences, ScanCancel, ScanProgress, WorkspacePath, WorkspaceSession, WorkspaceSnapshot,
};

use super::{cancelled, complete_tool};
use crate::error::{ErrorCode, ToolFailure};
use crate::gate::Opened;
use crate::protocol::RequestId;
use crate::server::McpServer;
use crate::tools::doc_rename::accept_plan;

/// A move staged against an immutable workspace on the foreground.
#[derive(Debug)]
pub struct LiveRename {
    id: RequestId,
    root: PathBuf,
    snapshot: WorkspaceSnapshot,
    opened: Opened,
    target: WorkspacePath,
    allow_incomplete: bool,
}

/// A reference plan awaiting the Live write and revision gates.
pub struct LiveRenameResult {
    id: RequestId,
    root: PathBuf,
    opened: Opened,
    plan: Result<RenameReferences, ToolFailure>,
}

impl LiveRename {
    pub(crate) fn new(
        id: RequestId,
        workspace: &WorkspaceSession,
        opened: Opened,
        target: WorkspacePath,
        allow_incomplete: bool,
    ) -> Self {
        Self {
            id,
            root: workspace.root().to_owned(),
            snapshot: workspace.snapshot(),
            opened,
            target,
            allow_incomplete,
        }
    }

    /// Scans linked documents without modifying the workspace.
    #[must_use]
    pub fn run(self, cancel: &ScanCancel, progress: impl FnMut(ScanProgress)) -> LiveRenameResult {
        let plan = self
            .snapshot
            .plan_rename_references(&self.opened.path, &self.target, cancel, progress)
            .map_err(ToolFailure::from)
            .and_then(|plan| accept_plan(plan, self.allow_incomplete));
        LiveRenameResult {
            id: self.id,
            root: self.root,
            opened: self.opened,
            plan,
        }
    }
}

impl LiveRenameResult {
    /// Finishes a cancelled request while retaining its original RPC ID.
    #[must_use]
    pub fn cancel(self) -> String {
        complete_tool(self.id, Err(cancelled()))
    }
}

impl McpServer {
    /// Submits the move through current authorization, revision and review gates.
    #[must_use]
    pub fn complete_live_rename(
        &mut self,
        session: u64,
        agent: &crate::LiveAgent,
        completed: LiveRenameResult,
    ) -> (String, bool) {
        let LiveRenameResult {
            id,
            root,
            opened,
            plan,
        } = completed;
        let outcome = self.submit_live_worker_write(session, agent, move |gate| {
            if gate.workspace.root() != root {
                return Err(ToolFailure::new(
                    ErrorCode::OutsideWorkspace,
                    "the move belongs to a different workspace",
                ));
            }
            let plan = plan?;
            gate.open_expecting(opened.path.as_str(), opened.revision)?;
            gate.check_new_target(&plan.to)?;
            Ok(crate::ProposalAction::Rename {
                from: plan.from.clone(),
                to: plan.to.clone(),
                references: Some(plan),
            })
        });
        let succeeded = outcome.is_ok();
        (complete_tool(id, outcome), succeeded)
    }
}
