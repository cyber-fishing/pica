//! Pending agent proposals: write requests held for human review (docs §6.1).

use pica_buffer::{Revision, TextEdit};
use pica_workspace::WorkspacePath;
use serde_json::{Value, json};

/// Identifies a pending proposal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProposalId(u64);

impl ProposalId {
    /// The raw id, as sent to the agent in `proposal_id`.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// What an accepted proposal will do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProposalAction {
    /// Replace ranges of an open document, in the coordinates of
    /// `base_revision`.
    Edits {
        /// The document.
        path: WorkspacePath,
        /// The revision the edits were written against.
        base_revision: Revision,
        /// The edits, sorted and non-overlapping.
        edits: Vec<TextEdit>,
    },
    /// Create a Markdown file.
    Create {
        /// Where to create it.
        path: WorkspacePath,
        /// The file content.
        content: String,
        /// Whether an existing closed file may be replaced.
        overwrite: bool,
    },
    /// Move a Markdown file.
    Rename {
        /// The current path.
        from: WorkspacePath,
        /// The new path.
        to: WorkspacePath,
    },
}

/// A write request waiting for the user to accept or reject it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingAgentProposal {
    /// The proposal's id.
    pub id: ProposalId,
    /// The agent client that made it.
    pub client: String,
    /// What it would do.
    pub action: ProposalAction,
}

/// What an applied write did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProposalOutcome {
    /// The edits were committed and saved.
    Edited {
        /// The edited document.
        path: WorkspacePath,
        /// The revision after the commit.
        revision: Revision,
    },
    /// The file was created.
    Created {
        /// The new file.
        path: WorkspacePath,
    },
    /// The file was moved.
    Renamed {
        /// The old path.
        from: WorkspacePath,
        /// The new path.
        to: WorkspacePath,
    },
}

impl ProposalOutcome {
    /// The tool result for an applied write.
    pub(crate) fn to_value(&self) -> Value {
        match self {
            Self::Edited { path, revision } => {
                json!({ "status": "applied", "path": path.as_str(), "revision": revision.get() })
            }
            Self::Created { path } => json!({ "status": "applied", "path": path.as_str() }),
            Self::Renamed { from, to } => {
                json!({ "status": "applied", "from": from.as_str(), "to": to.as_str() })
            }
        }
    }
}

/// The proposals awaiting review, oldest first.
#[derive(Debug, Default)]
pub(crate) struct ProposalStore {
    next: u64,
    pending: Vec<PendingAgentProposal>,
}

impl ProposalStore {
    /// Stores a proposal and returns its id.
    pub(crate) fn add(&mut self, client: &str, action: ProposalAction) -> ProposalId {
        let id = ProposalId(self.next);
        self.next = self.next.saturating_add(1);
        self.pending.push(PendingAgentProposal {
            id,
            client: client.to_owned(),
            action,
        });
        id
    }

    /// The pending proposals, oldest first.
    pub(crate) fn iter(&self) -> impl Iterator<Item = &PendingAgentProposal> + '_ {
        self.pending.iter()
    }

    /// One pending proposal.
    pub(crate) fn get(&self, id: ProposalId) -> Option<&PendingAgentProposal> {
        self.pending.iter().find(|proposal| proposal.id == id)
    }

    /// Removes and returns a proposal.
    pub(crate) fn remove(&mut self, id: ProposalId) -> Option<PendingAgentProposal> {
        let index = self.pending.iter().position(|proposal| proposal.id == id)?;
        Some(self.pending.remove(index))
    }
}
