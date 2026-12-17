//! Bounded state-graph transition trace ring buffer for deterministic bug triage.

use std::collections::VecDeque;
use std::fmt::Write as _;

use super::{StoreOp, SubgraphId};

/// Default bounded capacity of [`TransitionTrace`].
pub const DEFAULT_TRACE_CAPACITY: usize = 128;

/// Outcome recorded for one runtime state-graph transition attempt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TransitionOutcome {
    /// Transition or routing decision succeeded.
    Allowed,
    /// Transition or mutation was rejected by a graph guard with an explicit reason.
    Denied(String),
}

/// One structured state-transition event stored in [`TransitionTrace`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransitionRecord {
    /// Monotonic sequence number within this trace ring.
    pub seq: u64,
    /// Subgraph where the transition occurred.
    pub subgraph: SubgraphId,
    /// Actor responsible (`"user"`, `"host"`, `"agent:<name>"`, `"plugin:<id>"`).
    pub actor: String,
    /// Source node ID.
    pub from_node: String,
    /// Triggered action name.
    pub action: String,
    /// Resulting node ID (`from_node` when denied or self-loop).
    pub to_node: String,
    /// Whether allowed or denied with reason.
    pub outcome: TransitionOutcome,
    /// Declared store operations executed (empty when denied).
    pub effects: Vec<StoreOp>,
}

/// Unsequenced transition event passed to [`TransitionTrace::record`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransitionEntry {
    /// Subgraph where the transition occurred.
    pub subgraph: SubgraphId,
    /// Actor responsible (`"user"`, `"host"`, `"agent:<name>"`, `"plugin:<id>"`).
    pub actor: String,
    /// Source node ID.
    pub from_node: String,
    /// Triggered action name.
    pub action: String,
    /// Resulting node ID (`from_node` when denied or self-loop).
    pub to_node: String,
    /// Whether allowed or denied with reason.
    pub outcome: TransitionOutcome,
    /// Declared store operations executed (empty when denied).
    pub effects: Vec<StoreOp>,
}

/// Bounded ring buffer of recent host and plugin state-graph transitions for bug triage.
#[derive(Clone, Debug)]
pub struct TransitionTrace {
    cap: usize,
    next_seq: u64,
    records: VecDeque<TransitionRecord>,
}

impl Default for TransitionTrace {
    fn default() -> Self {
        Self::with_capacity(DEFAULT_TRACE_CAPACITY)
    }
}

impl TransitionTrace {
    /// Creates a trace ring retaining at most `cap` most-recent entries.
    #[must_use]
    pub fn with_capacity(cap: usize) -> Self {
        let cap = cap.max(1);
        Self {
            cap,
            next_seq: 1,
            records: VecDeque::with_capacity(cap.min(256)),
        }
    }

    /// Appends one transition record, evicting the oldest when full.
    pub fn record(&mut self, entry: TransitionEntry) -> u64 {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        if self.records.len() >= self.cap {
            self.records.pop_front();
        }
        self.records.push_back(TransitionRecord {
            seq,
            subgraph: entry.subgraph,
            actor: entry.actor,
            from_node: entry.from_node,
            action: entry.action,
            to_node: entry.to_node,
            outcome: entry.outcome,
            effects: entry.effects,
        });
        seq
    }

    /// Iterates over retained records from oldest to newest.
    pub fn iter(&self) -> impl Iterator<Item = &TransitionRecord> {
        self.records.iter()
    }

    /// Returns the most recent record, if any.
    #[must_use]
    pub fn latest(&self) -> Option<&TransitionRecord> {
        self.records.back()
    }

    /// Number of retained records.
    #[must_use]
    pub fn len(&self) -> usize {
        self.records.len()
    }

    /// Whether no transitions have been recorded yet.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// Formats the latest `limit` transitions as a compact diagnostic report for bug triage.
    #[must_use]
    pub fn format_diagnostics(&self, limit: usize) -> String {
        let skip = self.records.len().saturating_sub(limit);
        let mut out = String::new();
        for rec in self.records.iter().skip(skip) {
            let status = match &rec.outcome {
                TransitionOutcome::Allowed => "OK".to_owned(),
                TransitionOutcome::Denied(reason) => format!("DENIED({reason})"),
            };
            let eff = if rec.effects.is_empty() {
                "-".to_owned()
            } else {
                rec.effects
                    .iter()
                    .map(|op| op.token())
                    .collect::<Vec<_>>()
                    .join(",")
            };
            let _ = writeln!(
                out,
                "#{} [{}] {} | {} --({})--> {} | {} | stores: {}",
                rec.seq,
                rec.subgraph.code(),
                rec.actor,
                rec.from_node,
                rec.action,
                rec.to_node,
                status,
                eff
            );
        }
        out
    }
}
