//! Bounded state-graph transition trace ring buffer for deterministic bug triage.

use std::collections::{BTreeMap, VecDeque};
use std::fmt::Write as _;

use super::{StoreOp, SubgraphId};

/// De-identified structural counter for one `(action_id, surface_region)` pair (#598 M2.4).
/// Strictly zero document content, zero filenames, zero paths, and zero PII.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PathTelemetryCounter {
    /// Number of allowed executions along this action/path.
    pub hit_count: u64,
    /// Number of denied or abandoned executions along this action/path.
    pub abandon_count: u64,
    /// Originating subgraph/surface bucket (`"G1"`..`"G6"` or region slug).
    pub surface_bucket: String,
}

/// 80/20 product pruning classification derived purely from de-identified counters (#598 M2.4).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PathTelemetry8020Summary {
    /// Highest-frequency paths accounting for ~80% of observed interactions.
    pub hot_paths: Vec<(String, u64)>,
    /// Zero/low-hit paths whose click depth >= 1 (candidates for discoverability promotion).
    pub cold_hidden_paths: Vec<String>,
    /// Zero/low-hit paths occupying prominent click-depth-0 slots (candidates for pruning).
    pub cold_prominent_paths: Vec<String>,
}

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
    path_counters: BTreeMap<String, PathTelemetryCounter>,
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
            path_counters: BTreeMap::new(),
        }
    }

    /// Appends one transition record, evicting the oldest when full, and updates
    /// de-identified structural business-path counters (#598 M2.4).
    pub fn record(&mut self, entry: TransitionEntry) -> u64 {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        let counter = self
            .path_counters
            .entry(entry.action.clone())
            .or_insert_with(|| PathTelemetryCounter {
                hit_count: 0,
                abandon_count: 0,
                surface_bucket: entry.subgraph.code().to_owned(),
            });
        match entry.outcome {
            TransitionOutcome::Allowed => counter.hit_count = counter.hit_count.saturating_add(1),
            TransitionOutcome::Denied(_) => {
                counter.abandon_count = counter.abandon_count.saturating_add(1);
            }
        }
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

    /// Read-only view of de-identified structural path counters (zero text/paths/PII).
    #[must_use]
    pub fn path_telemetry(&self) -> &BTreeMap<String, PathTelemetryCounter> {
        &self.path_counters
    }

    /// Classifies observed de-identified counters alongside `ui_mirror::CANONICAL_UI_MIRROR`
    /// into an 80/20 decision summary (`hot_paths`, `cold_hidden_paths`, `cold_prominent_paths`).
    #[must_use]
    pub fn classify_80_20(&self) -> PathTelemetry8020Summary {
        let mut ranked: Vec<(String, u64)> = self
            .path_counters
            .iter()
            .filter(|(_, c)| c.hit_count > 0)
            .map(|(k, c)| (k.clone(), c.hit_count))
            .collect();
        ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let total: u64 = ranked.iter().map(|(_, n)| *n).sum();
        let target_80 = (total.saturating_mul(4)).div_ceil(5);
        let mut acc = 0u64;
        let mut hot_paths = Vec::new();
        for (id, count) in ranked {
            if acc < target_80 || hot_paths.is_empty() {
                acc = acc.saturating_add(count);
                hot_paths.push((id, count));
            }
        }
        #[cfg(any(test, feature = "dev-tools"))]
        let (cold_hidden_paths, cold_prominent_paths) = {
            let mut cold_hidden = Vec::new();
            let mut cold_prominent = Vec::new();
            for spec in crate::ui_mirror::CANONICAL_UI_MIRROR {
                let hits = self
                    .path_counters
                    .get(spec.action_id)
                    .map_or(0, |c| c.hit_count);
                if hits == 0 {
                    if spec.click_depth == 0 {
                        cold_prominent.push(spec.action_id.to_owned());
                    } else {
                        cold_hidden.push(spec.action_id.to_owned());
                    }
                }
            }
            (cold_hidden, cold_prominent)
        };
        #[cfg(not(any(test, feature = "dev-tools")))]
        let (cold_hidden_paths, cold_prominent_paths) = (Vec::new(), Vec::new());
        PathTelemetry8020Summary {
            hot_paths,
            cold_hidden_paths,
            cold_prominent_paths,
        }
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
