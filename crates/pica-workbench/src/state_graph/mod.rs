//! Strongly-connected state-node graph kernel (`G1`–`G6` + plugin contracts).
//!
//! Every user-visible or lifecycle state is modeled as an explicit [`NodeSpec`]
//! declaring:
//! 1. **User-visible state** (`label`, `user_visible_state`)
//! 2. **Whitelisted actions** (`allowed_actions`)
//! 3. **Directed transitions & exit cleanup** ([`EdgeSpec`], `on_exit`)
//! 4. **Declared data-store effects** ([`StoreOp`] over `S1..S8`)
//!
//! All active operational subgraphs must satisfy **Tarjan strong connectivity
//! (`scc_count == 1`)** so dead-end traps, stuck pending tasks, and orphan
//! modals are caught structurally at design/CI time rather than in manual QA.

#[cfg(any(test, feature = "dev-tools"))]
pub mod catalog;
pub mod g1_runtime;
pub mod g2_runtime;
pub mod g3_runtime;
pub mod g4_runtime;
pub mod g5_runtime;
#[cfg(any(test, feature = "test-support"))]
pub mod harness;
pub mod plugin_graph;
pub mod trace;
pub mod verify;
pub mod write_gate;

use std::fmt;

pub use trace::{
    DEFAULT_TRACE_CAPACITY, PathTelemetry8020Summary, PathTelemetryCounter, TransitionEntry,
    TransitionOutcome, TransitionRecord, TransitionTrace,
};
pub use verify::{
    GraphVerificationSummary, GraphViolation, compute_sccs, render_mermaid, verify_graph,
};

/// Hard node ceiling for third-party plugin `[state_graph]` declarations.
pub const MAX_PLUGIN_GRAPH_NODES: usize = 64;

/// Hard edge ceiling for third-party plugin `[state_graph]` declarations.
pub const MAX_PLUGIN_GRAPH_EDGES: usize = 256;

/// Canonical data-truth stores owned or gated by Pica (`S1..S8`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum StoreId {
    /// `S1`: In-memory immutable CoW `Rope` & `DocumentSession` undo history.
    S1Rope,
    /// `S2`: Atomic disk file persistence (`pica-workspace` / `SaveFlow`).
    S2DiskFile,
    /// `S3`: Debounced crash-recovery drafts (`RecoveryController`).
    S3RecoveryDraft,
    /// `S4`: Local history snapshots and `pica-sync` backup store.
    S4HistorySync,
    /// `S5`: `.pica-assets` media vault, `ledger.json`, sidecar comments/meta, glossary.
    S5MediaSidecar,
    /// `S6`: `Settings` v15, `SessionState`, and persisted window geometry.
    S6SettingsSession,
    /// `S7`: Plugin-private host-managed key-value store (`storage.kv`).
    S7PluginKv,
    /// `S8`: High-risk external boundaries (proxied HTTPS, approved OS commands, external dirs).
    S8ExternalNetProc,
}

impl StoreId {
    /// Stable compact code (`"S1"`..`"S8"`).
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::S1Rope => "S1",
            Self::S2DiskFile => "S2",
            Self::S3RecoveryDraft => "S3",
            Self::S4HistorySync => "S4",
            Self::S5MediaSidecar => "S5",
            Self::S6SettingsSession => "S6",
            Self::S7PluginKv => "S7",
            Self::S8ExternalNetProc => "S8",
        }
    }

    /// Short human-readable description used in diagrams and diagnostics.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::S1Rope => "Rope/DocSession",
            Self::S2DiskFile => "DiskFile",
            Self::S3RecoveryDraft => "RecoveryDraft",
            Self::S4HistorySync => "History/Sync",
            Self::S5MediaSidecar => "Media/Sidecar",
            Self::S6SettingsSession => "Settings/Session",
            Self::S7PluginKv => "PluginKV",
            Self::S8ExternalNetProc => "ExternalNet/Proc",
        }
    }

    /// Parses `"S1"`..`"S8"` case-insensitively.
    #[must_use]
    pub fn parse_code(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "S1" => Some(Self::S1Rope),
            "S2" => Some(Self::S2DiskFile),
            "S3" => Some(Self::S3RecoveryDraft),
            "S4" => Some(Self::S4HistorySync),
            "S5" => Some(Self::S5MediaSidecar),
            "S6" => Some(Self::S6SettingsSession),
            "S7" => Some(Self::S7PluginKv),
            "S8" => Some(Self::S8ExternalNetProc),
            _ => None,
        }
    }
}

/// Kind of access performed against a [`StoreId`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum StoreAccess {
    /// Pure read without mutation.
    Read,
    /// Synchronous state mutation.
    Write,
    /// Asynchronous off-thread persistence or network commit.
    AsyncCommit,
    /// Schedules a debounced/deferred wake timer (`tx.wake_at`).
    ScheduleTimer,
    /// Explicit deletion or discard of stored data.
    Delete,
}

impl StoreAccess {
    /// Canonical lowercase prefix used in manifest tokens and Mermaid labels.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
            Self::AsyncCommit => "async",
            Self::ScheduleTimer => "timer",
            Self::Delete => "delete",
        }
    }

    /// Returns `true` for any non-read store effect.
    #[must_use]
    pub const fn is_mutating(self) -> bool {
        !matches!(self, Self::Read)
    }

    /// Parses a store-access prefix (`read`, `write`, `async`, `timer`, `delete`).
    #[must_use]
    pub fn parse_slug(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "read" => Some(Self::Read),
            "write" => Some(Self::Write),
            "async" | "async_commit" => Some(Self::AsyncCommit),
            "timer" | "schedule_timer" => Some(Self::ScheduleTimer),
            "delete" => Some(Self::Delete),
            _ => None,
        }
    }
}

/// One typed data-store operation declared on a node or transition edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StoreOp {
    /// Access kind (`read` / `write` / `async` / `timer` / `delete`).
    pub access: StoreAccess,
    /// Target store (`S1`..`S8`).
    pub store: StoreId,
}

impl StoreOp {
    /// Constructs a new [`StoreOp`].
    #[must_use]
    pub const fn new(access: StoreAccess, store: StoreId) -> Self {
        Self { access, store }
    }

    /// Formats as `"<access>:<store>"` (e.g. `"write:S1"`).
    #[must_use]
    pub fn token(self) -> String {
        format!("{}:{}", self.access.slug(), self.store.code())
    }

    /// Parses `"<access>:<store>"` (e.g. `"read:S1"`, `"async:S8"`).
    #[must_use]
    pub fn parse_token(raw: &str) -> Option<Self> {
        let (acc, st) = raw.split_once(':')?;
        Some(Self {
            access: StoreAccess::parse_slug(acc)?,
            store: StoreId::parse_code(st)?,
        })
    }
}

impl fmt::Display for StoreOp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.access.slug(), self.store.code())
    }
}

/// Identifies one orthogonal host subgraph or a third-party plugin subgraph.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SubgraphId {
    /// `G1`: Window session mode & active primary surface.
    G1WindowSurface,
    /// `G2`: Overlay stack z-order & focus arbitration.
    G2OverlayFocus,
    /// `G3`: Editor micro-interactions (IME, pointer selection, drag, table).
    G3EditorInteraction,
    /// `G4`: Document persistence, crash recovery, conflict & staged open.
    G4DocPersistence,
    /// `G5`: Agent collaboration, write modes, inline review & collision expiry.
    G5AgentReview,
    /// `G6`: Plugin dormant/approval/execution/circuit-breaker lifecycle.
    G6PluginLifecycle,
    /// Third-party plugin declared `[state_graph]`.
    PluginCustom,
}

impl SubgraphId {
    /// Stable short identifier (`"G1"`..`"G6"`, `"PLUGIN"`).
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::G1WindowSurface => "G1",
            Self::G2OverlayFocus => "G2",
            Self::G3EditorInteraction => "G3",
            Self::G4DocPersistence => "G4",
            Self::G5AgentReview => "G5",
            Self::G6PluginLifecycle => "G6",
            Self::PluginCustom => "PLUGIN",
        }
    }
}

/// Declarative specification of one state node in a [`GraphSpec`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeSpec {
    /// Unique stable node identifier within its subgraph.
    pub id: String,
    /// Concise human-readable title.
    pub label: String,
    /// Summary of what the user sees in this state.
    pub user_visible_state: String,
    /// Whitelisted actions accepted while in this node (default-deny).
    pub allowed_actions: Vec<String>,
    /// Data-store operations permitted while in this node.
    pub allowed_stores: Vec<StoreOp>,
    /// Data-store operations explicitly forbidden while in this node.
    pub forbidden_stores: Vec<StoreOp>,
    /// Mandatory cleanup invariant executed whenever leaving this node.
    pub on_exit: String,
    /// Whether this node blocks background document text writes (`Write(S1)`).
    pub blocks_doc_writes: bool,
    /// Whether this node represents a user-approval security gate.
    pub is_approval_gate: bool,
}

/// Declarative specification of one directed transition between two [`NodeSpec`]s.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EdgeSpec {
    /// Source node ID.
    pub from: String,
    /// Triggering action (must appear in `from.allowed_actions`).
    pub action: String,
    /// Optional guard condition.
    pub guard: String,
    /// Target node ID.
    pub to: String,
    /// Store operations executed as effects of this transition.
    pub store_effects: Vec<StoreOp>,
    /// Whether this transition requires host content-hash approval.
    pub requires_approval: bool,
}

/// Complete declarative state-node graph specification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraphSpec {
    /// Subgraph category (`G1`..`G6` or `PluginCustom`).
    pub subgraph: SubgraphId,
    /// Human-readable graph title.
    pub title: String,
    /// Entry node ID (must exist in `nodes`).
    pub initial_node: String,
    /// All state nodes belonging to this subgraph.
    pub nodes: Vec<NodeSpec>,
    /// All directed transitions belonging to this subgraph.
    pub edges: Vec<EdgeSpec>,
}

#[cfg(test)]
mod coverage_tests;
#[cfg(test)]
mod model_tests;
#[cfg(test)]
mod product_tests;
#[cfg(test)]
mod runtime_tests;
#[cfg(test)]
mod tests;
