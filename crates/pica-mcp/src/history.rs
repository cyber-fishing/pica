//! A bounded, in-memory record of what happened to each review proposal, so
//! the agent that made one can ask how it ended (`proposal_get`).

use std::collections::VecDeque;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::clock;
use crate::error::ToolFailure;
use crate::identity::ProposalOwner;
use crate::proposal::ProposalId;

/// How many records are kept; the oldest resolved ones are dropped first.
const HISTORY_LIMIT: usize = 1024;
/// Full path lists are included in the selected proposal's exact manifest.
const SUMMARY_PATH_LIMIT: usize = 20;

/// Where a proposal stands.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProposalState {
    /// Waiting for a decision.
    Pending,
    /// Applied completely.
    Accepted,
    /// Applied, but part of it failed and was queued again as a new proposal.
    PartiallyApplied,
    /// Discarded by a decision actor.
    Rejected,
}

impl ProposalState {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Accepted => "accepted",
            Self::PartiallyApplied => "partially_applied",
            Self::Rejected => "rejected",
        }
    }
}

/// Who made the decision that ended a proposal. Agent authorship remains
/// part of the proposal and of the applied text transaction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DecisionActor {
    /// A person used the desktop review controls.
    Human,
    /// A registered Live Reviewer made the decision.
    Reviewer {
        /// Stable host-issued identity.
        principal: String,
        /// The client display name at the moment of the decision.
        client: String,
    },
}

impl DecisionActor {
    fn to_value(&self) -> Value {
        match self {
            Self::Human => json!({ "kind": "human" }),
            Self::Reviewer { principal, client } => {
                json!({ "kind": "agent", "principal": principal, "client": client })
            }
        }
    }
}

/// A compact resolved proposal for the local Review Center.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewDecision {
    /// The proposal that ended.
    pub id: ProposalId,
    /// Display name of the client that proposed the edit.
    pub author: String,
    /// Decision actor, separate from the author of any edits.
    pub actor: DecisionActor,
    /// Applied, partially applied or rejected.
    pub state: ProposalState,
    /// First affected path, if any.
    pub path: Option<String>,
    /// Present when a Reviewer gave a reason for rejection.
    pub reason: Option<String>,
    /// A committed transaction could not be persisted to disk.
    pub save_failed: bool,
}

/// What the author may learn about one proposal. It never carries the diff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProposalRecord {
    id: ProposalId,
    client: String,
    owner: ProposalOwner,
    base_revision: Option<u64>,
    plan_hash: String,
    paths: Vec<String>,
    state: ProposalState,
    created_ms: u64,
    resolved_ms: Option<u64>,
    resolved_sequence: Option<u64>,
    resolved_by: Option<DecisionActor>,
    outcome: Option<Value>,
    last_error: Option<Value>,
}

impl ProposalRecord {
    pub(crate) fn belongs_to(&self, owner: &ProposalOwner) -> bool {
        self.owner.matches(owner)
    }

    pub(crate) fn can_be_reviewed_by(&self, reviewer: &ProposalOwner) -> bool {
        self.owner.can_be_reviewed_by(reviewer)
    }

    pub(crate) fn id(&self) -> ProposalId {
        self.id
    }

    pub(crate) fn author_principal(&self) -> Option<&str> {
        self.owner.principal.as_deref()
    }

    pub(crate) fn state(&self) -> ProposalState {
        self.state
    }

    pub(crate) fn touches(&self, path: &pica_workspace::WorkspacePath) -> bool {
        self.paths
            .binary_search_by(|entry| entry.as_str().cmp(path.as_str()))
            .is_ok()
    }

    fn decision(&self) -> Option<ReviewDecision> {
        let outcome = self.outcome.as_ref();
        let reason = outcome
            .and_then(|outcome| outcome["reason"].as_str())
            .map(str::to_owned);
        let save_failed = outcome.is_some_and(|outcome| {
            outcome["saved"].as_bool() == Some(false)
                || outcome["save_failures"]
                    .as_u64()
                    .is_some_and(|failures| failures > 0)
        });
        Some(ReviewDecision {
            id: self.id,
            author: self.client.clone(),
            actor: self.resolved_by.clone()?,
            state: self.state,
            path: self.paths.first().cloned(),
            reason,
            save_failed,
        })
    }

    pub(crate) fn last_error_message(&self) -> Option<&str> {
        self.last_error.as_ref()?.get("message")?.as_str()
    }

    /// The tool result: author, base revision, plan hash, outcome, timestamps.
    pub(crate) fn to_value(&self) -> Value {
        json!({
            "proposal_id": self.id.get(),
            "client": self.client,
            "author_principal": self.owner.principal,
            "base_revision": self.base_revision,
            "paths": &self.paths[..self.paths.len().min(SUMMARY_PATH_LIMIT)],
            "path_count": self.paths.len(),
            "plan_hash": self.plan_hash,
            "state": self.state.as_str(),
            "created_at_ms": self.created_ms,
            "resolved_at_ms": self.resolved_ms,
            "decision_sequence": self.resolved_sequence,
            "resolved_by": self.resolved_by.as_ref().map(DecisionActor::to_value),
            "outcome": self.outcome,
            "last_error": self.last_error,
        })
    }
}

/// The records of recent proposals, oldest first.
#[derive(Debug, Default)]
pub(crate) struct ProposalHistory {
    records: VecDeque<ProposalRecord>,
    next_decision: u64,
}

impl ProposalHistory {
    /// Starts a pending record.
    pub(crate) fn begin(
        &mut self,
        id: ProposalId,
        client: &str,
        owner: ProposalOwner,
        base_revision: Option<u64>,
        plan_hash: &str,
        paths: Vec<String>,
    ) {
        if self.records.len() >= HISTORY_LIMIT
            && let Some(index) = self
                .records
                .iter()
                .position(|record| record.state != ProposalState::Pending)
        {
            self.records.remove(index);
        }
        self.records.push_back(ProposalRecord {
            id,
            client: client.to_owned(),
            owner,
            base_revision,
            plan_hash: plan_hash.to_owned(),
            paths,
            state: ProposalState::Pending,
            created_ms: clock::now().as_millis(),
            resolved_ms: None,
            resolved_sequence: None,
            resolved_by: None,
            outcome: None,
            last_error: None,
        });
    }

    /// Records how a pending proposal ended.
    pub(crate) fn resolve(
        &mut self,
        id: ProposalId,
        state: ProposalState,
        actor: DecisionActor,
        outcome: Option<Value>,
    ) {
        let sequence = self.next_decision;
        if let Some(record) = self.pending_mut(id) {
            record.state = state;
            record.resolved_sequence = Some(sequence);
            record.resolved_ms = Some(clock::now().as_millis());
            record.resolved_by = Some(actor);
            record.outcome = outcome;
            record.last_error = None;
            self.next_decision = sequence.saturating_add(1);
        }
    }

    pub(crate) fn recent_decisions(&self, count: usize) -> Vec<ReviewDecision> {
        let mut resolved: Vec<_> = self
            .records
            .iter()
            .filter(|record| record.resolved_sequence.is_some())
            .collect();
        resolved.sort_unstable_by_key(|record| std::cmp::Reverse(record.resolved_sequence));
        resolved
            .into_iter()
            .take(count)
            .filter_map(ProposalRecord::decision)
            .collect()
    }

    pub(crate) fn record_error(&mut self, id: ProposalId, error: &ToolFailure) {
        if let Some(record) = self.pending_mut(id) {
            record.last_error =
                Some(json!({ "code": error.code.as_str(), "message": error.message }));
        }
    }

    fn pending_mut(&mut self, id: ProposalId) -> Option<&mut ProposalRecord> {
        self.records
            .iter_mut()
            .find(|record| record.id == id && record.state == ProposalState::Pending)
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &ProposalRecord> {
        self.records.iter()
    }

    /// The record of `id`, if it is still kept.
    pub(crate) fn get(&self, id: ProposalId) -> Option<&ProposalRecord> {
        self.records.iter().find(|record| record.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eviction_drops_the_oldest_resolved_record_and_keeps_pending_ones() {
        let mut history = ProposalHistory::default();
        for raw in 0..u64::try_from(HISTORY_LIMIT).unwrap() {
            history.begin(
                ProposalId::new(raw),
                "c",
                ProposalOwner::default(),
                Some(raw),
                "h",
                Vec::new(),
            );
        }
        history.resolve(
            ProposalId::new(3),
            ProposalState::Rejected,
            DecisionActor::Human,
            None,
        );
        history.begin(
            ProposalId::new(9999),
            "c",
            ProposalOwner::default(),
            None,
            "h",
            Vec::new(),
        );
        assert_eq!(history.records.len(), HISTORY_LIMIT);
        assert!(history.get(ProposalId::new(3)).is_none());
        assert!(history.get(ProposalId::new(0)).is_some());
        assert!(history.get(ProposalId::new(9999)).is_some());
    }

    #[test]
    fn resolving_stamps_the_outcome() {
        let mut history = ProposalHistory::default();
        history.begin(
            ProposalId::new(1),
            "agent",
            ProposalOwner::default(),
            Some(7),
            "abc",
            Vec::new(),
        );
        assert_eq!(
            history.get(ProposalId::new(1)).unwrap().to_value()["state"],
            "pending"
        );
        history.resolve(
            ProposalId::new(1),
            ProposalState::Accepted,
            DecisionActor::Human,
            Some(json!({"saved": false})),
        );
        let value = history.get(ProposalId::new(1)).unwrap().to_value();
        assert_eq!(value["state"], "accepted");
        assert_eq!(value["base_revision"], 7);
        assert!(value["resolved_at_ms"].is_u64());
        assert_eq!(value["resolved_by"]["kind"], "human");
        history.resolve(
            ProposalId::new(1),
            ProposalState::Rejected,
            DecisionActor::Human,
            None,
        );
        assert_eq!(history.get(ProposalId::new(1)).unwrap().to_value(), value);
    }
}
