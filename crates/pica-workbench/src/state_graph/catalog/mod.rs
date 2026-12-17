//! Canonical declarative specifications for Pica's 6 orthogonal strongly-connected
//! host state subgraphs (`G1`–`G6`).
//!
//! Each subgraph satisfies Tarjan strong connectivity (`scc_count == 1`) and
//! serves as the single source of truth for both automated verification tests
//! and the Mermaid diagrams embedded in `docs/state-graph-design.zh-CN.md`.

mod g1_g2;
mod g3_g4;
mod g5_g6;

use super::{EdgeSpec, GraphSpec, NodeSpec, StoreAccess, StoreId, StoreOp};

pub use g1_g2::{g1_window_surface_spec, g2_overlay_focus_spec};
pub use g3_g4::{g3_editor_interaction_spec, g4_doc_persistence_spec};
pub use g5_g6::{g5_agent_review_spec, g6_plugin_lifecycle_spec};

/// Returns all 6 canonical host subgraphs (`G1`–`G6`) in order.
#[must_use]
pub fn all_host_subgraphs() -> Vec<GraphSpec> {
    vec![
        g1_window_surface_spec(),
        g2_overlay_focus_spec(),
        g3_editor_interaction_spec(),
        g4_doc_persistence_spec(),
        g5_agent_review_spec(),
        g6_plugin_lifecycle_spec(),
    ]
}

pub(super) const fn rd(store: StoreId) -> StoreOp {
    StoreOp::new(StoreAccess::Read, store)
}

pub(super) const fn wr(store: StoreId) -> StoreOp {
    StoreOp::new(StoreAccess::Write, store)
}

pub(super) const fn ac(store: StoreId) -> StoreOp {
    StoreOp::new(StoreAccess::AsyncCommit, store)
}

pub(super) const fn tm(store: StoreId) -> StoreOp {
    StoreOp::new(StoreAccess::ScheduleTimer, store)
}

pub(super) const fn del(store: StoreId) -> StoreOp {
    StoreOp::new(StoreAccess::Delete, store)
}

pub(super) struct NodeArgs<'a> {
    pub id: &'a str,
    pub label: &'a str,
    pub visible: &'a str,
    pub actions: &'a [&'a str],
    pub allowed: &'a [StoreOp],
    pub forbidden: &'a [StoreOp],
    pub on_exit: &'a str,
    pub blocks_doc_writes: bool,
    pub is_approval_gate: bool,
}

pub(super) fn node(a: NodeArgs<'_>) -> NodeSpec {
    NodeSpec {
        id: a.id.to_owned(),
        label: a.label.to_owned(),
        user_visible_state: a.visible.to_owned(),
        allowed_actions: a.actions.iter().map(|s| (*s).to_owned()).collect(),
        allowed_stores: a.allowed.to_vec(),
        forbidden_stores: a.forbidden.to_vec(),
        on_exit: a.on_exit.to_owned(),
        blocks_doc_writes: a.blocks_doc_writes,
        is_approval_gate: a.is_approval_gate,
    }
}

pub(super) fn edge(
    from: &str,
    action: &str,
    guard: &str,
    to: &str,
    effects: &[StoreOp],
) -> EdgeSpec {
    EdgeSpec {
        from: from.to_owned(),
        action: action.to_owned(),
        guard: guard.to_owned(),
        to: to.to_owned(),
        store_effects: effects.to_vec(),
        requires_approval: false,
    }
}

pub(super) fn approval_edge(
    from: &str,
    action: &str,
    guard: &str,
    to: &str,
    effects: &[StoreOp],
) -> EdgeSpec {
    EdgeSpec {
        from: from.to_owned(),
        action: action.to_owned(),
        guard: guard.to_owned(),
        to: to.to_owned(),
        store_effects: effects.to_vec(),
        requires_approval: true,
    }
}
