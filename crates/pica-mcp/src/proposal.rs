//! Pending agent proposals: write requests held for human review (docs §6.1).

use pica_buffer::{Rope, TextEdit};
use pica_export::{ExportFormat, ExportTheme};
use pica_workspace::{RenameReferences, WorkspacePath};
use serde_json::{Value, json};

use crate::error::{ErrorCode, McpError, ToolFailure};
use crate::gate::DocGate;
use crate::history::{DecisionActor, ProposalHistory, ProposalRecord, ProposalState};
use crate::identity::ProposalOwner;
use crate::revision::RevisionToken;

/// Identifies a pending proposal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProposalId(u64);

impl ProposalId {
    /// Wraps a raw identifier used by the local review host.
    #[must_use]
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    /// The raw id, as sent to the agent in `proposal_id`.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// An artifact export and the output state it is allowed to replace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportAction {
    /// The source Markdown document.
    pub path: WorkspacePath,
    /// The source revision whose in-memory CST and Rope are exported.
    pub base_revision: RevisionToken,
    /// The artifact destination inside the workspace.
    pub output_path: WorkspacePath,
    /// The requested output format.
    pub format: ExportFormat,
    /// The generated resource theme.
    pub theme: ExportTheme,
    /// SHA-256 of the exact existing output bytes, or `None` for create-new.
    pub expected_output_fingerprint: Option<String>,
}

/// What an accepted proposal will do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProposalAction {
    /// Replace ranges of a document (a whole-text replacement included), in
    /// the coordinates of `base_revision`.
    Edits {
        /// The document.
        path: WorkspacePath,
        /// The revision token the edits were written against.
        base_revision: RevisionToken,
        /// The edits, sorted and non-overlapping.
        edits: Vec<TextEdit>,
    },
    /// Create a new Markdown file; an existing one is never replaced this way.
    Create {
        /// Where to create it.
        path: WorkspacePath,
        /// The file content.
        content: String,
    },
    /// Export one source revision, replacing only the fingerprinted artifact.
    Export(ExportAction),
    /// Move a Markdown file.
    Rename {
        /// The current path.
        from: WorkspacePath,
        /// The new path.
        to: WorkspacePath,
        /// Complete CST reference plan when link updating was requested.
        references: Option<RenameReferences>,
    },
}

impl ProposalAction {
    pub(crate) fn review_details(&self) -> Value {
        match self {
            Self::Edits { path, .. } => json!({ "kind": "edits", "path": path.as_str() }),
            Self::Create { path, .. } => json!({ "kind": "create", "path": path.as_str() }),
            Self::Export(action) => json!({
                "kind": "export",
                "source_path": action.path.as_str(),
                "output_path": action.output_path.as_str(),
                "format": action.format.as_pandoc_writer(),
                "theme": match action.theme {
                    ExportTheme::Light => "light",
                    ExportTheme::Dark => "dark",
                },
                "expected_output_fingerprint": action.expected_output_fingerprint,
            }),
            Self::Rename {
                from,
                to,
                references,
            } => json!({
                "kind": "rename",
                "from_path": from.as_str(),
                "to_path": to.as_str(),
                "updates_only": references.as_ref().is_some_and(RenameReferences::is_resumed),
                "allow_incomplete": references.as_ref().is_some_and(RenameReferences::incomplete_allowed),
            }),
        }
    }

    /// The revision token the plan was written against, if it has one.
    pub(crate) fn base_revision(&self) -> Option<u64> {
        match self {
            Self::Edits { base_revision, .. } => Some(base_revision.get()),
            Self::Export(action) => Some(action.base_revision.get()),
            Self::Create { .. } | Self::Rename { .. } => None,
        }
    }

    /// Whether the action is addressed to the document at `path`.
    pub(crate) fn touches(&self, path: &WorkspacePath) -> bool {
        match self {
            Self::Edits { path: target, .. } | Self::Create { path: target, .. } => target == path,
            Self::Export(action) => action.path == *path || action.output_path == *path,
            Self::Rename {
                from,
                to,
                references,
            } => {
                from == path
                    || to == path
                    || references.as_ref().is_some_and(|plan| {
                        plan.updates().iter().any(|update| {
                            update.path == *path
                                || update.path.rebase(from, to).as_ref() == Some(path)
                        })
                    })
            }
        }
    }
}

/// Immutable data captured only for a proposal awaiting human review.
#[derive(Clone, Debug)]
pub(crate) struct ProposalReview {
    /// Stable SHA-256 hash of the complete plan and its exact diff base.
    pub(crate) plan_hash: String,
    /// Opaque MCP revisions of every open document the exact plan depends on.
    pub(crate) base_revisions: std::collections::BTreeMap<String, u64>,
    /// Cheap source handle for ordinary edits; rename plans carry their own.
    pub(crate) base: ReviewBase,
}

#[derive(Clone, Debug)]
pub(crate) enum ReviewBase {
    Edits(Rope),
    FileOperation,
}

impl PartialEq for ReviewBase {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Edits(left), Self::Edits(right)) => {
                left.len() == right.len()
                    && left
                        .chunks()
                        .flat_map(str::bytes)
                        .eq(right.chunks().flat_map(str::bytes))
            }
            (Self::FileOperation, Self::FileOperation) => true,
            _ => false,
        }
    }
}

impl Eq for ReviewBase {}

/// A write request waiting for the user to accept or reject it.
#[derive(Clone, Debug)]
pub struct PendingAgentProposal {
    /// The proposal's id.
    pub id: ProposalId,
    /// The agent client that made it.
    pub client: String,
    /// What it would do.
    pub action: ProposalAction,
    pub(crate) owner: ProposalOwner,
    pub(crate) review: ProposalReview,
}

impl PartialEq for PendingAgentProposal {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
            && self.client == other.client
            && self.owner == other.owner
            && self.action == other.action
            && self.review.plan_hash == other.review.plan_hash
            && self.review.base == other.review.base
    }
}

impl Eq for PendingAgentProposal {}

impl PendingAgentProposal {
    /// The stable SHA-256 plan hash that a human acceptance must return.
    #[must_use]
    pub fn plan_hash(&self) -> &str {
        &self.review.plan_hash
    }
}

/// What an applied write did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProposalOutcome {
    /// The edits were committed. The commit stands even when saving failed:
    /// then the document is dirty in memory and `save_error` says why.
    Edited {
        /// The edited document.
        path: WorkspacePath,
        /// The revision token after the commit.
        revision: RevisionToken,
        /// Why the save failed, or `None` when the document was saved.
        save_error: Option<ToolFailure>,
    },
    /// The file was created.
    Created {
        /// The new file.
        path: WorkspacePath,
    },
    /// The artifact was exported and published.
    Exported {
        /// The source document.
        path: WorkspacePath,
        /// The exported source revision.
        revision: RevisionToken,
        /// The published artifact.
        output_path: WorkspacePath,
        /// The artifact format.
        format: ExportFormat,
        /// The generated resource theme.
        theme: ExportTheme,
        /// The probed Pandoc version.
        pandoc_version: String,
        /// Published byte length.
        bytes: u64,
    },
    /// The file was moved.
    Renamed {
        /// The old path.
        from: WorkspacePath,
        /// The new path.
        to: WorkspacePath,
        /// Every planned referencing document, with its own result.
        updates: Vec<RenameUpdateOutcome>,
        /// The updates that failed after the move, as a plan that does not
        /// rename again. `None` when everything landed.
        remaining: Option<RenameReferences>,
        /// The pending proposal holding `remaining`, once it was queued for
        /// review.
        retry: Option<ProposalId>,
    },
}

/// The committed and saved state of one referencing document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenameUpdateOutcome {
    /// Its path after the rename.
    pub path: WorkspacePath,
    /// Its new opaque revision token, or `None` for a disk-only document.
    pub revision: Option<RevisionToken>,
    /// Why saving failed; a successful commit is not rolled back.
    pub save_error: Option<ToolFailure>,
    /// Why the update was not applied; the document is unchanged then.
    pub apply_error: Option<ToolFailure>,
}

impl RenameUpdateOutcome {
    fn to_value(&self) -> Value {
        let mut value = json!({
            "path": self.path.as_str(),
            "revision": self.revision.map(RevisionToken::get),
            "applied": self.apply_error.is_none(),
            "saved": self.apply_error.is_none() && self.save_error.is_none(),
        });
        if let Some(object) = value.as_object_mut() {
            for (key, error) in [
                ("apply_error", &self.apply_error),
                ("save_error", &self.save_error),
            ] {
                if let Some(error) = error {
                    object.insert(
                        key.to_owned(),
                        json!({ "code": error.code.as_str(), "message": error.message }),
                    );
                }
            }
        }
        value
    }
}

impl ProposalOutcome {
    /// The compact receipt for the proposal history. A rename can touch
    /// the whole workspace, so the history keeps counts and the retry ID.
    pub(crate) fn review_summary(&self) -> Value {
        if let Self::Renamed {
            from,
            to,
            updates,
            retry,
            ..
        } = self
        {
            return json!({
                "from": from.as_str(),
                "to": to.as_str(),
                "updated_documents": updates.len(),
                "apply_failures": updates.iter().filter(|update| update.apply_error.is_some()).count(),
                "save_failures": updates.iter().filter(|update| update.save_error.is_some()).count(),
                "retry_proposal_id": retry.map(ProposalId::get),
            });
        }
        self.to_value()
    }

    /// The tool result for an applied write.
    pub(crate) fn to_value(&self) -> Value {
        match self {
            Self::Edited {
                path,
                revision,
                save_error,
            } => {
                let mut value = json!({
                    "status": "applied",
                    "path": path.as_str(),
                    "revision": revision.get(),
                    "saved": save_error.is_none(),
                });
                if let (Some(error), Some(object)) = (save_error, value.as_object_mut()) {
                    object.insert(
                        "save_error".to_owned(),
                        json!({ "code": error.code.as_str(), "message": error.message }),
                    );
                }
                value
            }
            Self::Created { path } => json!({ "status": "applied", "path": path.as_str() }),
            Self::Exported {
                path,
                revision,
                output_path,
                format,
                theme,
                pandoc_version,
                bytes,
            } => json!({
                "status": "exported",
                "path": path.as_str(),
                "revision": revision.get(),
                "output_path": output_path.as_str(),
                "format": format.as_pandoc_writer(),
                "theme": match theme {
                    ExportTheme::Light => "light",
                    ExportTheme::Dark => "dark",
                },
                "pandoc_version": pandoc_version,
                "bytes": bytes,
            }),
            Self::Renamed {
                from,
                to,
                updates,
                remaining,
                retry,
            } => {
                let status = if remaining.is_some() {
                    "partial_applied"
                } else {
                    "applied"
                };
                let mut value =
                    json!({ "status": status, "from": from.as_str(), "to": to.as_str() });
                if let (Some(retry), Some(object)) = (retry, value.as_object_mut()) {
                    object.insert("retry_proposal_id".to_owned(), json!(retry.get()));
                }
                if !updates.is_empty()
                    && let Some(object) = value.as_object_mut()
                {
                    object.insert(
                        "updated_documents".to_owned(),
                        updates.iter().map(RenameUpdateOutcome::to_value).collect(),
                    );
                }
                value
            }
        }
    }
}

/// The proposals awaiting review, oldest first.
#[derive(Debug)]
pub(crate) struct ProposalStore {
    next: u64,
    limit: usize,
    pending: Vec<PendingAgentProposal>,
    history: ProposalHistory,
    generation: u64,
}

impl ProposalStore {
    /// An empty store that holds at most `limit` proposals.
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            next: 0,
            limit,
            pending: Vec::new(),
            history: ProposalHistory::default(),
            generation: 0,
        }
    }

    /// Stores a proposal and returns its id.
    ///
    /// # Errors
    ///
    /// Returns [`ErrorCode::TooManyProposals`] when the store is full.
    pub(crate) fn add(
        &mut self,
        client: &str,
        owner: ProposalOwner,
        action: ProposalAction,
        review: ProposalReview,
    ) -> Result<ProposalId, ToolFailure> {
        if self.pending.len() >= self.limit {
            return Err(ToolFailure::new(
                ErrorCode::TooManyProposals,
                format!(
                    "{} proposals are pending review; wait for the user to accept or reject some",
                    self.pending.len()
                ),
            ));
        }
        let id = ProposalId(self.next);
        self.next = self.next.saturating_add(1);
        let proposal = PendingAgentProposal {
            id,
            client: client.to_owned(),
            owner,
            action,
            review,
        };
        let paths =
            crate::preview::ProposalManifest::build(&proposal, crate::PreviewStatus::FileOperation)
                .paths;
        self.history.begin(
            id,
            client,
            proposal.owner.clone(),
            proposal.action.base_revision(),
            proposal.plan_hash(),
            paths,
        );
        self.pending.push(proposal);
        self.generation = self.generation.wrapping_add(1);
        Ok(id)
    }

    /// Applies either decision actor's acceptance through the same document gate.
    pub(crate) fn accept(
        &mut self,
        gate: &mut DocGate<'_>,
        id: ProposalId,
        expected_plan_hash: &str,
        actor: DecisionActor,
        changes: &mut Vec<crate::AgentChange>,
    ) -> Result<ProposalOutcome, McpError> {
        self.accept_with(gate, id, expected_plan_hash, actor, |gate, proposal| {
            crate::policy::apply(gate, &proposal.client, &proposal.action, changes)
        })
    }

    pub(crate) fn accept_with(
        &mut self,
        gate: &mut DocGate<'_>,
        id: ProposalId,
        expected_plan_hash: &str,
        actor: DecisionActor,
        apply: impl FnOnce(
            &mut DocGate<'_>,
            &PendingAgentProposal,
        ) -> Result<ProposalOutcome, ToolFailure>,
    ) -> Result<ProposalOutcome, McpError> {
        let proposal = self.get(id).ok_or(McpError::ProposalNotFound(id))?;
        if proposal.plan_hash() != expected_plan_hash {
            return Err(McpError::PlanHashMismatch(id));
        }
        let result = apply(gate, proposal);
        let mut outcome = result.inspect_err(|error| self.record_error(id, error))?;
        let state = match &outcome {
            ProposalOutcome::Renamed {
                remaining: Some(_), ..
            } => ProposalState::PartiallyApplied,
            _ => ProposalState::Accepted,
        };
        if let Some(proposal) = self.remove(id) {
            self.queue_rename_remainder(gate, &proposal.client, proposal.owner, &mut outcome);
        }
        self.resolve(id, state, actor, Some(outcome.review_summary()));
        Ok(outcome)
    }

    /// A partially applied rename is already moved. A retry only contains its failed updates.
    fn queue_rename_remainder(
        &mut self,
        gate: &mut DocGate<'_>,
        client: &str,
        owner: ProposalOwner,
        outcome: &mut ProposalOutcome,
    ) {
        let ProposalOutcome::Renamed {
            from,
            to,
            remaining: Some(plan),
            retry,
            ..
        } = outcome
        else {
            return;
        };
        let action = ProposalAction::Rename {
            from: from.clone(),
            to: to.clone(),
            references: Some(plan.clone()),
        };
        *retry = ProposalReview::capture(gate, &action)
            .ok()
            .and_then(|review| self.add(client, owner, action, review).ok());
    }

    pub(crate) fn reject(
        &mut self,
        id: ProposalId,
        actor: DecisionActor,
        outcome: Option<Value>,
    ) -> Result<(), McpError> {
        self.remove(id).ok_or(McpError::ProposalNotFound(id))?;
        self.resolve(id, ProposalState::Rejected, actor, outcome);
        Ok(())
    }

    /// The pending proposals, oldest first.
    pub(crate) fn iter(&self) -> impl Iterator<Item = &PendingAgentProposal> + '_ {
        self.pending.iter()
    }

    /// One pending proposal.
    pub(crate) fn get(&self, id: ProposalId) -> Option<&PendingAgentProposal> {
        self.pending.iter().find(|proposal| proposal.id == id)
    }

    /// One mutable pending proposal for partial per-block / per-edit acceptance or rejection.
    pub(crate) fn get_mut(&mut self, id: ProposalId) -> Option<&mut PendingAgentProposal> {
        self.pending.iter_mut().find(|proposal| proposal.id == id)
    }

    /// Bumps the store generation after an in-place edit update.
    pub(crate) fn bump_generation(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    /// Removes pending proposals created during an aborted atomic batch.
    pub(crate) fn discard_pending(&mut self, ids: &[ProposalId]) {
        let mut changed = false;
        for &id in ids {
            if self.remove(id).is_some() {
                self.history.discard_pending(id);
                changed = true;
            }
        }
        if changed {
            self.generation = self.generation.wrapping_add(1);
        }
    }

    pub(crate) fn remove(&mut self, id: ProposalId) -> Option<PendingAgentProposal> {
        let index = self.pending.iter().position(|proposal| proposal.id == id)?;
        Some(self.pending.remove(index))
    }

    pub(crate) fn resolve(
        &mut self,
        id: ProposalId,
        state: ProposalState,
        actor: DecisionActor,
        outcome: Option<Value>,
    ) {
        self.history.resolve(id, state, actor, outcome);
        self.generation = self.generation.wrapping_add(1);
    }

    pub(crate) fn record_error(&mut self, id: ProposalId, error: &ToolFailure) {
        self.history.record_error(id, error);
        self.generation = self.generation.wrapping_add(1);
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    pub(crate) fn recent_decisions(&self, count: usize) -> Vec<crate::ReviewDecision> {
        self.history.recent_decisions(count)
    }

    /// What is remembered about a proposal, pending or already resolved.
    pub(crate) fn record(&self, id: ProposalId) -> Option<&ProposalRecord> {
        self.history.get(id)
    }
}
