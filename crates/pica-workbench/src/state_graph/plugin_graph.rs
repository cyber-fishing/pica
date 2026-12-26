//! Plugin state-graph compliance validator and `G6` lifecycle transition tracer.
//!
//! Enforces that third-party plugins obey the same strongly-connected node-graph
//! and store-permission discipline as Pica's native host:
//! 1. Every declared `[state_graph]` must form ONE Tarjan SCC (`scc_count == 1`).
//! 2. Every store operation (`read:S1`, `write:S1`, `write:S7`, `async:S8`, ...)
//!    must be authorized by the plugin's declared `plugin-contract.json` permissions.
//! 3. Host-internal stores (`S3` recovery drafts, `S4` history/sync, `S6` settings)
//!    are strictly forbidden for plugins.
//! 4. High-risk external store access (`S8`) requires an explicit approval gate.
//! 5. Every runtime lifecycle transition (`Dormant` -> `AwaitingApproval` ->
//!    `AwakeIdle` -> `Executing` -> `PausedCircuitBreaker` / `Disabled`) is
//!    validated against `G6` and recorded in [`TransitionTrace`].

use std::collections::BTreeSet;

use pica_settings::{ExternalPluginManifest, PluginStateGraphDecl};

use crate::plugin_contract::{permission_spec, requires_content_hash_trust, ui_slot_spec};

use super::{
    EdgeSpec, GraphSpec, GraphViolation, MAX_PLUGIN_GRAPH_EDGES, MAX_PLUGIN_GRAPH_NODES, NodeSpec,
    StoreAccess, StoreId, StoreOp, SubgraphId, TransitionEntry, TransitionOutcome, TransitionTrace,
    verify_graph,
};

/// Canonical `G6` lifecycle states tracked for every discovered external plugin.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PluginLifecycleNode {
    /// Plugin is disabled (0 VM, empty dormant queue).
    Disabled,
    /// Plugin is enabled and dormant (0 VM, passive `<= 64 KiB` queue).
    Dormant,
    /// Plugin is blocked waiting for user SHA-256 `DecisionCard` approval.
    AwaitingApproval,
    /// Plugin VM is resident and idle (subject to 300s idle reclaim).
    AwakeIdle,
    /// Plugin is executing inside a transactional `TransactionBridge`.
    Executing,
    /// Plugin is performing a live hot reload (`saveHotState`/`loadHotState`).
    HotReloading,
    /// Plugin VM was dropped by the 3-strike circuit breaker.
    PausedCircuitBreaker,
}

impl PluginLifecycleNode {
    /// All 7 `G6` plugin lifecycle node variants.
    #[cfg(test)]
    pub const ALL: [Self; 7] = [
        Self::Disabled,
        Self::Dormant,
        Self::AwaitingApproval,
        Self::AwakeIdle,
        Self::Executing,
        Self::HotReloading,
        Self::PausedCircuitBreaker,
    ];

    /// Matching node ID inside `catalog::g6_plugin_lifecycle_spec()`.
    #[must_use]
    pub const fn g6_node_id(self) -> &'static str {
        match self {
            Self::Disabled => "Disabled",
            Self::Dormant => "Dormant",
            Self::AwaitingApproval => "AwaitingApproval",
            Self::AwakeIdle => "AwakeIdle",
            Self::Executing => "Executing",
            Self::HotReloading => "HotReloading",
            Self::PausedCircuitBreaker => "PausedCircuitBreaker",
        }
    }
}

/// Validates a plugin's `[state_graph]` declaration (or synthesizes and verifies
/// its minimal canonical `G6` compliance graph when omitted) before any VM boots.
///
/// # Errors
///
/// Returns every detected [`GraphViolation`] (SCC failures, undeclared
/// permissions, forbidden host-only stores, invalid UI slots, or missing
/// high-risk approval gates).
pub fn validate_plugin_manifest_graph(
    manifest: &ExternalPluginManifest,
) -> Result<GraphSpec, Vec<GraphViolation>> {
    let mut violations = Vec::new();
    let granted: BTreeSet<&str> = manifest.permissions.iter().map(String::as_str).collect();
    let declared_slots: BTreeSet<&str> = manifest.slots.iter().map(String::as_str).collect();

    for perm in &granted {
        if permission_spec(perm).is_none() {
            violations.push(GraphViolation::PluginContractMismatch(format!(
                "plugin '{}' declares unknown permission '{perm}'",
                manifest.id
            )));
        }
    }

    let spec = if let Some(decl) = &manifest.state_graph {
        build_custom_plugin_graph(manifest, decl, &granted, &declared_slots, &mut violations)
    } else {
        synthesize_default_plugin_graph(manifest, &granted)
    };

    if let Err(graph_errs) = verify_graph(&spec) {
        violations.extend(graph_errs);
    }

    if violations.is_empty() {
        Ok(spec)
    } else {
        Err(violations)
    }
}

fn build_custom_plugin_graph(
    manifest: &ExternalPluginManifest,
    decl: &PluginStateGraphDecl,
    granted: &BTreeSet<&str>,
    declared_slots: &BTreeSet<&str>,
    violations: &mut Vec<GraphViolation>,
) -> GraphSpec {
    if decl.nodes.len() > MAX_PLUGIN_GRAPH_NODES {
        violations.push(GraphViolation::BudgetExceeded {
            detail: format!(
                "plugin '{}' declared {} nodes (max {MAX_PLUGIN_GRAPH_NODES})",
                manifest.id,
                decl.nodes.len()
            ),
        });
    }
    if decl.edges.len() > MAX_PLUGIN_GRAPH_EDGES {
        violations.push(GraphViolation::BudgetExceeded {
            detail: format!(
                "plugin '{}' declared {} edges (max {MAX_PLUGIN_GRAPH_EDGES})",
                manifest.id,
                decl.edges.len()
            ),
        });
    }

    let host_only_forbidden = vec![
        StoreOp::new(StoreAccess::Write, StoreId::S3RecoveryDraft),
        StoreOp::new(StoreAccess::Delete, StoreId::S3RecoveryDraft),
        StoreOp::new(StoreAccess::Write, StoreId::S4HistorySync),
        StoreOp::new(StoreAccess::Write, StoreId::S6SettingsSession),
    ];

    let mut nodes = Vec::with_capacity(decl.nodes.len());
    for n in &decl.nodes {
        if !n.host_slot.is_empty() {
            if ui_slot_spec(&n.host_slot).is_none() {
                violations.push(GraphViolation::PluginContractMismatch(format!(
                    "node '{}' references unknown contract ui_slot '{}'",
                    n.id, n.host_slot
                )));
            } else if !declared_slots.contains(n.host_slot.as_str()) {
                violations.push(GraphViolation::PluginContractMismatch(format!(
                    "node '{}' attaches to ui_slot '{}' not declared in manifest.slots",
                    n.id, n.host_slot
                )));
            }
        }
        let mut allowed_stores = Vec::with_capacity(n.stores.len());
        for raw in &n.stores {
            match StoreOp::parse_token(raw) {
                Some(op) => {
                    check_plugin_store_permission(&manifest.id, &n.id, op, granted, violations);
                    allowed_stores.push(op);
                }
                None => violations.push(GraphViolation::PluginContractMismatch(format!(
                    "node '{}' has invalid store token '{raw}' (expected '<access>:<S1..S8>')",
                    n.id
                ))),
            }
        }
        let is_approval_gate = n.id.to_ascii_lowercase().contains("approval");
        nodes.push(NodeSpec {
            id: n.id.clone(),
            label: n.label.clone(),
            user_visible_state: if n.host_slot.is_empty() {
                n.label.clone()
            } else {
                format!("{} @ {}", n.label, n.host_slot)
            },
            allowed_actions: n.allowed_actions.clone(),
            allowed_stores,
            forbidden_stores: host_only_forbidden.clone(),
            on_exit: n.on_exit.clone(),
            blocks_doc_writes: false,
            is_approval_gate,
        });
    }

    let mut edges = Vec::with_capacity(decl.edges.len());
    for e in &decl.edges {
        let mut store_effects = Vec::with_capacity(e.effects.len());
        for raw in &e.effects {
            match StoreOp::parse_token(raw) {
                Some(op) => {
                    check_plugin_store_permission(&manifest.id, &e.from, op, granted, violations);
                    store_effects.push(op);
                }
                None => violations.push(GraphViolation::PluginContractMismatch(format!(
                    "edge '{}'--({})--> has invalid store token '{raw}'",
                    e.from, e.action
                ))),
            }
        }
        edges.push(EdgeSpec {
            from: e.from.clone(),
            action: e.action.clone(),
            guard: e.guard.clone(),
            to: e.to.clone(),
            store_effects,
            requires_approval: e.requires_approval,
        });
    }

    GraphSpec {
        subgraph: SubgraphId::PluginCustom,
        title: format!("Plugin {} State Graph", manifest.id),
        initial_node: decl.initial.clone(),
        nodes,
        edges,
    }
}

fn check_plugin_store_permission(
    plugin_id: &str,
    node_id: &str,
    op: StoreOp,
    granted: &BTreeSet<&str>,
    violations: &mut Vec<GraphViolation>,
) {
    let ok = match (op.store, op.access) {
        (StoreId::S1Rope, StoreAccess::Read) => {
            granted.contains("doc.read") || granted.contains("workspace.read")
        }
        (StoreId::S1Rope, StoreAccess::Write) => {
            granted.contains("doc.write_tx") || granted.contains("doc.propose_edit")
        }
        (StoreId::S1Rope, _) => false,
        (StoreId::S2DiskFile, StoreAccess::Read) => {
            granted.contains("workspace.read") || granted.contains("fs.read_dir")
        }
        (StoreId::S2DiskFile, _) => granted.contains("fs.write_dir"),
        (StoreId::S5MediaSidecar, StoreAccess::Read) => {
            granted.contains("doc.read") || granted.contains("workspace.read")
        }
        (StoreId::S7PluginKv, _) => granted.contains("storage.kv"),
        (StoreId::S8ExternalNetProc, _) => {
            granted.contains("net.http")
                || granted.contains("process.exec")
                || granted.contains("secrets.proxy")
        }
        (
            StoreId::S3RecoveryDraft
            | StoreId::S4HistorySync
            | StoreId::S5MediaSidecar
            | StoreId::S6SettingsSession,
            _,
        ) => false,
    };
    if !ok {
        violations.push(GraphViolation::PluginContractMismatch(format!(
            "plugin '{plugin_id}' node '{node_id}' declares '{op}' without matching contract permission"
        )));
    }
}

fn synthesize_default_plugin_graph(
    manifest: &ExternalPluginManifest,
    granted: &BTreeSet<&str>,
) -> GraphSpec {
    let needs_approval = granted.iter().any(|p| requires_content_hash_trust(p))
        || !manifest.allowed_domains.is_empty()
        || !manifest.allowed_dirs.is_empty()
        || !manifest.allowed_commands.is_empty()
        || !manifest.secrets.is_empty();

    let mut exec_stores = Vec::new();
    if granted.contains("doc.read") || granted.contains("workspace.read") {
        exec_stores.push(StoreOp::new(StoreAccess::Read, StoreId::S1Rope));
    }
    if granted.contains("doc.write_tx") || granted.contains("doc.propose_edit") {
        exec_stores.push(StoreOp::new(StoreAccess::Write, StoreId::S1Rope));
    }
    if granted.contains("storage.kv") {
        exec_stores.push(StoreOp::new(StoreAccess::Read, StoreId::S7PluginKv));
        exec_stores.push(StoreOp::new(StoreAccess::Write, StoreId::S7PluginKv));
    }
    if needs_approval
        && (granted.contains("net.http")
            || granted.contains("process.exec")
            || granted.contains("secrets.proxy"))
    {
        exec_stores.push(StoreOp::new(
            StoreAccess::AsyncCommit,
            StoreId::S8ExternalNetProc,
        ));
    }

    let mut nodes = vec![
        NodeSpec {
            id: "dormant".to_owned(),
            label: "Dormant".to_owned(),
            user_visible_state: "Dormant (0 VM)".to_owned(),
            allowed_actions: if needs_approval {
                vec!["request_approval".to_owned()]
            } else {
                vec!["invoke".to_owned()]
            },
            allowed_stores: Vec::new(),
            forbidden_stores: Vec::new(),
            on_exit: "hash_and_boot".to_owned(),
            blocks_doc_writes: true,
            is_approval_gate: false,
        },
        NodeSpec {
            id: "executing".to_owned(),
            label: "Executing".to_owned(),
            user_visible_state: "Transactional Sandbox".to_owned(),
            allowed_actions: vec!["complete".to_owned(), "rollback".to_owned()],
            allowed_stores: exec_stores.clone(),
            forbidden_stores: Vec::new(),
            on_exit: "drop_uncommitted_staging".to_owned(),
            blocks_doc_writes: false,
            is_approval_gate: false,
        },
    ];
    let mut edges = vec![
        EdgeSpec {
            from: "executing".to_owned(),
            action: "complete".to_owned(),
            guard: String::new(),
            to: "dormant".to_owned(),
            store_effects: exec_stores,
            requires_approval: needs_approval,
        },
        EdgeSpec {
            from: "executing".to_owned(),
            action: "rollback".to_owned(),
            guard: String::new(),
            to: "dormant".to_owned(),
            store_effects: Vec::new(),
            requires_approval: false,
        },
    ];

    if needs_approval {
        nodes.push(NodeSpec {
            id: "awaiting_approval".to_owned(),
            label: "AwaitingApproval".to_owned(),
            user_visible_state: "DecisionCard + SettleGuard".to_owned(),
            allowed_actions: vec!["approve".to_owned(), "deny".to_owned()],
            allowed_stores: Vec::new(),
            forbidden_stores: Vec::new(),
            on_exit: "close_approval_modal".to_owned(),
            blocks_doc_writes: true,
            is_approval_gate: true,
        });
        edges.push(EdgeSpec {
            from: "dormant".to_owned(),
            action: "request_approval".to_owned(),
            guard: String::new(),
            to: "awaiting_approval".to_owned(),
            store_effects: Vec::new(),
            requires_approval: false,
        });
        edges.push(EdgeSpec {
            from: "awaiting_approval".to_owned(),
            action: "approve".to_owned(),
            guard: "SettleGuard>=450ms".to_owned(),
            to: "executing".to_owned(),
            store_effects: Vec::new(),
            requires_approval: true,
        });
        edges.push(EdgeSpec {
            from: "awaiting_approval".to_owned(),
            action: "deny".to_owned(),
            guard: String::new(),
            to: "dormant".to_owned(),
            store_effects: Vec::new(),
            requires_approval: false,
        });
    } else {
        edges.push(EdgeSpec {
            from: "dormant".to_owned(),
            action: "invoke".to_owned(),
            guard: String::new(),
            to: "executing".to_owned(),
            store_effects: Vec::new(),
            requires_approval: false,
        });
    }

    GraphSpec {
        subgraph: SubgraphId::PluginCustom,
        title: format!("Plugin {} Canonical Graph", manifest.id),
        initial_node: "dormant".to_owned(),
        nodes,
        edges,
    }
}

/// Zero-allocation edge check mirroring `catalog::g6_plugin_lifecycle_spec()`.
#[must_use]
pub(crate) fn is_legal_g6_edge(
    from: PluginLifecycleNode,
    action: &str,
    to: PluginLifecycleNode,
) -> bool {
    use PluginLifecycleNode as N;
    matches!(
        (from, action, to),
        (N::Disabled, "enable_plugin", N::Dormant)
            | (N::Dormant, "queue_event", N::Dormant)
            | (N::Dormant, "request_high_risk", N::AwaitingApproval)
            | (N::Dormant, "wake_low_risk", N::AwakeIdle)
            | (N::Dormant, "disable_plugin", N::Disabled)
            | (N::AwaitingApproval, "approve_hash", N::AwakeIdle)
            | (N::AwaitingApproval, "deny_or_cancel", N::Dormant)
            | (N::AwakeIdle, "invoke_command", N::Executing)
            | (N::AwakeIdle, "start_hot_reload", N::HotReloading)
            | (N::AwakeIdle, "idle_reclaim_300s", N::Dormant)
            | (N::AwakeIdle, "disable_plugin", N::Disabled)
            | (
                N::Executing,
                "commit_tx" | "commit_high_risk_io" | "fail_and_rollback",
                N::AwakeIdle
            )
            | (
                N::Executing,
                "trip_3_strike_breaker",
                N::PausedCircuitBreaker
            )
            | (
                N::HotReloading,
                "reload_ok" | "reload_failed_keep_last_good",
                N::AwakeIdle
            )
            | (N::PausedCircuitBreaker, "reset_breaker", N::Dormant)
            | (N::PausedCircuitBreaker, "disable_plugin", N::Disabled)
    )
}

/// Validates and records one `G6` lifecycle transition for `plugin_id` in `trace`.
///
/// Returns `true` when `(from, action, to)` matches a declared edge in
/// `catalog::g6_plugin_lifecycle_spec()`. Unexpected transitions are still recorded with
/// a `Denied` annotation so bug triage sees the exact divergence immediately.
pub fn record_plugin_transition(
    trace: &mut TransitionTrace,
    plugin_id: &str,
    from: PluginLifecycleNode,
    action: &str,
    to: PluginLifecycleNode,
    effects: Vec<StoreOp>,
    explicit_denial: Option<String>,
) -> bool {
    let actor = format!("plugin:{plugin_id}");
    if let Some(reason) = explicit_denial {
        trace.record(TransitionEntry {
            subgraph: SubgraphId::G6PluginLifecycle,
            actor,
            from_node: from.g6_node_id().to_owned(),
            action: action.to_owned(),
            to_node: to.g6_node_id().to_owned(),
            outcome: TransitionOutcome::Denied(reason),
            effects: Vec::new(),
        });
        return false;
    }

    let legal = is_legal_g6_edge(from, action, to);
    let outcome = if legal {
        TransitionOutcome::Allowed
    } else {
        TransitionOutcome::Denied(format!(
            "undeclared G6 edge {} --({})--> {}",
            from.g6_node_id(),
            action,
            to.g6_node_id()
        ))
    };
    trace.record(TransitionEntry {
        subgraph: SubgraphId::G6PluginLifecycle,
        actor,
        from_node: from.g6_node_id().to_owned(),
        action: action.to_owned(),
        to_node: to.g6_node_id().to_owned(),
        outcome,
        effects: if legal { effects } else { Vec::new() },
    });
    legal
}
