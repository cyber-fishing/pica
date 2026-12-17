//! Declarative `[state_graph]` schema parsed from external `plugin.toml` manifests.
//!
//! Plugins declare their user-visible state nodes, allowed actions, transitions,
//! and store effects (`S1..S8`) statically so the host can verify strong
//! connectivity (Tarjan SCC = 1) and permission boundaries before booting any VM.

use serde::{Deserialize, Serialize};

/// Static strongly-connected state-graph declaration inside `plugin.toml`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginStateGraphDecl {
    /// Entry node identifier (must exist in `nodes`).
    pub initial: String,
    /// Declared interactive/lifecycle state nodes.
    #[serde(default)]
    pub nodes: Vec<PluginGraphNodeDecl>,
    /// Declared state transitions with store effects and approval flags.
    #[serde(default)]
    pub edges: Vec<PluginGraphEdgeDecl>,
}

/// One user-visible or lifecycle node declared by a plugin.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginGraphNodeDecl {
    /// Unique stable node identifier within this plugin graph.
    pub id: String,
    /// Human-readable label rendered in Mermaid diagrams and diagnostics.
    pub label: String,
    /// Optional host UI slot attachment (must match a contract `ui_slot` declared in `slots`).
    #[serde(default)]
    pub host_slot: String,
    /// Whitelisted action names accepted while in this node.
    #[serde(default)]
    pub allowed_actions: Vec<String>,
    /// Store operations permitted while in this node (e.g. `"read:S1"`, `"write:S7"`).
    #[serde(default)]
    pub stores: Vec<String>,
    /// Required cleanup performed whenever leaving this node.
    #[serde(default)]
    pub on_exit: String,
}

/// One directed transition declared between two plugin graph nodes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginGraphEdgeDecl {
    /// Source node identifier.
    pub from: String,
    /// Triggering action (must appear in `from.allowed_actions`).
    pub action: String,
    /// Destination node identifier.
    pub to: String,
    /// Optional guard expression shown in diagrams and traces.
    #[serde(default)]
    pub guard: String,
    /// Store operations emitted along this transition (e.g. `"write:S1"`, `"async:S8"`).
    #[serde(default)]
    pub effects: Vec<String>,
    /// Whether this transition requires host content-hash `DecisionCard` approval.
    #[serde(default)]
    pub requires_approval: bool,
}
