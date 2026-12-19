//! Tarjan strongly-connected-component (SCC) verifier, store-permission linter,
//! and deterministic Mermaid `flowchart TD` renderer for [`GraphSpec`].

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Write as _};

use super::{GraphSpec, NodeSpec, StoreAccess, StoreId, StoreOp};

/// One structural, connectivity, or store-permission violation found by [`verify_graph`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GraphViolation {
    /// Graph declared zero nodes.
    EmptyGraph,
    /// Graph exceeded maximum allowed nodes or edges.
    BudgetExceeded {
        /// Human-readable detail.
        detail: String,
    },
    /// Duplicate node ID declared.
    DuplicateNode(String),
    /// `initial_node` does not refer to any declared node.
    MissingInitialNode(String),
    /// Edge references a missing source or target node.
    DanglingEdge {
        /// Source node ID.
        from: String,
        /// Action name.
        action: String,
        /// Target node ID.
        to: String,
        /// Which endpoint was missing.
        missing: String,
    },
    /// Edge uses an action not whitelisted on its source node.
    UnlistedAction {
        /// Source node ID.
        node: String,
        /// Offending action name.
        action: String,
    },
    /// Edge emits a store effect not permitted (or explicitly forbidden) on its source node.
    ForbiddenStoreEffect {
        /// Source node ID.
        node: String,
        /// Triggering action.
        action: String,
        /// Offending store op.
        op: StoreOp,
        /// Explanation.
        reason: String,
    },
    /// Node marks `blocks_doc_writes = true` yet allows `Write(S1Rope)`.
    BlockingNodeAllowsDocWrite(String),
    /// Active graph is NOT a single Strongly Connected Component (`scc_count != 1`).
    NotStronglyConnected {
        /// Number of Tarjan SCCs discovered.
        scc_count: usize,
        /// Sorted list of SCC node groups for immediate diagnosis.
        components: Vec<Vec<String>>,
    },
    /// High-risk external store (`S8`) used without an approval gate or flag.
    UnapprovedHighRiskEdge {
        /// Source node ID.
        from: String,
        /// Triggering action.
        action: String,
        /// High-risk store op.
        op: StoreOp,
    },
    /// Plugin-specific contract mismatch (invalid slot, ungranted permission, malformed token).
    PluginContractMismatch(String),
}

impl fmt::Display for GraphViolation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyGraph => write!(
                f,
                "state graph must contain at least one node | remediation: declare nodes in the graph spec"
            ),
            Self::BudgetExceeded { detail } => write!(
                f,
                "graph budget exceeded: {detail} | remediation: split into smaller orthogonal subgraphs (<= 64 nodes, <= 256 edges)"
            ),
            Self::DuplicateNode(id) => write!(
                f,
                "duplicate node id '{id}' | remediation: ensure every declared node id is unique"
            ),
            Self::MissingInitialNode(id) => write!(
                f,
                "initial node '{id}' is not declared in nodes | remediation: add '{id}' to nodes or point initial to an existing node"
            ),
            Self::DanglingEdge {
                from,
                action,
                to,
                missing,
            } => write!(
                f,
                "edge {from} --({action})--> {to} references unknown node '{missing}' | remediation: declare node '{missing}' or fix the edge endpoint"
            ),
            Self::UnlistedAction { node, action } => write!(
                f,
                "edge action '{action}' is not whitelisted on node '{node}' | remediation: add '{action}' to '{node}'.allowed_actions or remove the edge"
            ),
            Self::ForbiddenStoreEffect {
                node,
                action,
                op,
                reason,
            } => write!(
                f,
                "node '{node}' action '{action}' emitted forbidden store op '{op}': {reason} | remediation: remove the disallowed store effect or route through an authorized host gate"
            ),
            Self::BlockingNodeAllowsDocWrite(node) => write!(
                f,
                "node '{node}' sets blocks_doc_writes=true but allows write:S1 | remediation: drop write:S1 from '{node}' so blocking overlays/read-only views cannot mutate Rope"
            ),
            Self::NotStronglyConnected {
                scc_count,
                components,
            } => write!(
                f,
                "graph is not strongly connected: found {scc_count} SCCs ({components:?}) | remediation: add exit/cancel/reset edges for sink or unreachable nodes so SCC == 1"
            ),
            Self::UnapprovedHighRiskEdge { from, action, op } => write!(
                f,
                "edge '{from}' --({action})--> emits high-risk '{op}' without approval gate | remediation: mark requires_approval=true or route through DecisionCard approval"
            ),
            Self::PluginContractMismatch(msg) => write!(
                f,
                "plugin contract mismatch: {msg} | remediation: align plugin.toml [state_graph] with manifest permissions/slots and crates/pica-workbench/plugin-contract.json"
            ),
        }
    }
}

/// Summary returned when [`verify_graph`] proves all invariants hold.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraphVerificationSummary {
    /// Total verified nodes.
    pub node_count: usize,
    /// Total verified directed edges.
    pub edge_count: usize,
    /// Strongly connected component count (always `1` on success).
    pub scc_count: usize,
}

/// Computes Strongly Connected Components (SCCs) of `spec` via Tarjan's algorithm.
///
/// Output components and node IDs within each component are deterministically sorted.
#[must_use]
pub fn compute_sccs(spec: &GraphSpec) -> Vec<Vec<String>> {
    let n = spec.nodes.len();
    if n == 0 {
        return Vec::new();
    }
    let mut id_to_idx: BTreeMap<&str, usize> = BTreeMap::new();
    for (idx, node) in spec.nodes.iter().enumerate() {
        id_to_idx.entry(node.id.as_str()).or_insert(idx);
    }
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    for edge in &spec.edges {
        if let (Some(&u), Some(&v)) = (
            id_to_idx.get(edge.from.as_str()),
            id_to_idx.get(edge.to.as_str()),
        ) {
            adj[u].push(v);
        }
    }
    for neighbors in &mut adj {
        neighbors.sort_unstable();
        neighbors.dedup();
    }

    struct Tarjan<'a> {
        adj: &'a [Vec<usize>],
        index: usize,
        indices: Vec<Option<usize>>,
        lowlink: Vec<usize>,
        on_stack: Vec<bool>,
        stack: Vec<usize>,
        sccs: Vec<Vec<usize>>,
    }

    impl Tarjan<'_> {
        fn strongconnect(&mut self, v: usize) {
            self.indices[v] = Some(self.index);
            self.lowlink[v] = self.index;
            self.index += 1;
            self.stack.push(v);
            self.on_stack[v] = true;

            for &w in &self.adj[v] {
                if self.indices[w].is_none() {
                    self.strongconnect(w);
                    self.lowlink[v] = self.lowlink[v].min(self.lowlink[w]);
                } else if self.on_stack[w]
                    && let Some(w_idx) = self.indices[w]
                {
                    self.lowlink[v] = self.lowlink[v].min(w_idx);
                }
            }

            if Some(self.lowlink[v]) == self.indices[v] {
                let mut component = Vec::new();
                while let Some(w) = self.stack.pop() {
                    self.on_stack[w] = false;
                    component.push(w);
                    if w == v {
                        break;
                    }
                }
                self.sccs.push(component);
            }
        }
    }

    let mut state = Tarjan {
        adj: &adj,
        index: 0,
        indices: vec![None; n],
        lowlink: vec![0; n],
        on_stack: vec![false; n],
        stack: Vec::new(),
        sccs: Vec::new(),
    };
    for v in 0..n {
        if state.indices[v].is_none() {
            state.strongconnect(v);
        }
    }

    let mut named: Vec<Vec<String>> = state
        .sccs
        .into_iter()
        .map(|comp| {
            let mut ids: Vec<String> = comp
                .into_iter()
                .filter_map(|i| spec.nodes.get(i).map(|node| node.id.clone()))
                .collect();
            ids.sort();
            ids
        })
        .collect();
    named.sort();
    named
}

/// Verifies referential integrity, whitelist actions, store permissions,
/// high-risk approval gating, and **Tarjan strong connectivity (`scc_count == 1`)**.
///
/// # Errors
///
/// Returns every detected [`GraphViolation`] when any invariant fails.
pub fn verify_graph(spec: &GraphSpec) -> Result<GraphVerificationSummary, Vec<GraphViolation>> {
    let mut violations = Vec::new();
    if spec.nodes.is_empty() {
        violations.push(GraphViolation::EmptyGraph);
        return Err(violations);
    }

    let mut nodes_by_id: BTreeMap<&str, &NodeSpec> = BTreeMap::new();
    let mut has_approval_node = false;
    for node in &spec.nodes {
        if nodes_by_id.insert(node.id.as_str(), node).is_some() {
            violations.push(GraphViolation::DuplicateNode(node.id.clone()));
        }
        if node.is_approval_gate {
            has_approval_node = true;
        }
        let doc_write = StoreOp::new(StoreAccess::Write, StoreId::S1Rope);
        if node.blocks_doc_writes && node.allowed_stores.contains(&doc_write) {
            violations.push(GraphViolation::BlockingNodeAllowsDocWrite(node.id.clone()));
        }
    }

    if !nodes_by_id.contains_key(spec.initial_node.as_str()) {
        violations.push(GraphViolation::MissingInitialNode(
            spec.initial_node.clone(),
        ));
    }

    for edge in &spec.edges {
        let Some(src) = nodes_by_id.get(edge.from.as_str()).copied() else {
            violations.push(GraphViolation::DanglingEdge {
                from: edge.from.clone(),
                action: edge.action.clone(),
                to: edge.to.clone(),
                missing: edge.from.clone(),
            });
            continue;
        };
        if !nodes_by_id.contains_key(edge.to.as_str()) {
            violations.push(GraphViolation::DanglingEdge {
                from: edge.from.clone(),
                action: edge.action.clone(),
                to: edge.to.clone(),
                missing: edge.to.clone(),
            });
        }
        if !src.allowed_actions.iter().any(|a| a == &edge.action) {
            violations.push(GraphViolation::UnlistedAction {
                node: src.id.clone(),
                action: edge.action.clone(),
            });
        }
        let allowed_set: BTreeSet<StoreOp> = src.allowed_stores.iter().copied().collect();
        let forbidden_set: BTreeSet<StoreOp> = src.forbidden_stores.iter().copied().collect();
        for &op in &edge.store_effects {
            if forbidden_set.contains(&op) {
                violations.push(GraphViolation::ForbiddenStoreEffect {
                    node: src.id.clone(),
                    action: edge.action.clone(),
                    op,
                    reason: "explicitly listed in node.forbidden_stores".to_owned(),
                });
            } else if !allowed_set.contains(&op) {
                violations.push(GraphViolation::ForbiddenStoreEffect {
                    node: src.id.clone(),
                    action: edge.action.clone(),
                    op,
                    reason: "not declared in node.allowed_stores".to_owned(),
                });
            }
            if src.blocks_doc_writes && op == StoreOp::new(StoreAccess::Write, StoreId::S1Rope) {
                violations.push(GraphViolation::ForbiddenStoreEffect {
                    node: src.id.clone(),
                    action: edge.action.clone(),
                    op,
                    reason: "source node blocks document writes".to_owned(),
                });
            }
            if op.store == StoreId::S8ExternalNetProc
                && !edge.requires_approval
                && !has_approval_node
            {
                violations.push(GraphViolation::UnapprovedHighRiskEdge {
                    from: edge.from.clone(),
                    action: edge.action.clone(),
                    op,
                });
            }
        }
    }

    let sccs = compute_sccs(spec);
    if sccs.len() != 1 {
        violations.push(GraphViolation::NotStronglyConnected {
            scc_count: sccs.len(),
            components: sccs,
        });
    }

    if violations.is_empty() {
        Ok(GraphVerificationSummary {
            node_count: spec.nodes.len(),
            edge_count: spec.edges.len(),
            scc_count: 1,
        })
    } else {
        Err(violations)
    }
}

/// Renders a deterministic Mermaid `flowchart TD` diagram directly from `spec`.
///
/// Labels are double-quoted and contain no HTML tags so every diagram renders
/// reliably in GitHub, Retty Scratchpad, and `rune-mermaid`.
#[must_use]
pub fn render_mermaid(spec: &GraphSpec) -> String {
    let mut out = String::with_capacity(1024);
    out.push_str("flowchart TD\n");
    for node in &spec.nodes {
        let stores = if node.allowed_stores.is_empty() {
            "none".to_owned()
        } else {
            node.allowed_stores
                .iter()
                .map(|op| op.token())
                .collect::<Vec<_>>()
                .join(", ")
        };
        let node_id = sanitize_mermaid_id(&node.id);
        let label = escape_mermaid_text(&node.label);
        let state = escape_mermaid_text(&node.user_visible_state);
        let _ = writeln!(
            out,
            "    {node_id}[\"{} ({label})\\n状态: {state}\\n数据: {stores}\"]",
            escape_mermaid_text(&node.id),
        );
    }
    for edge in &spec.edges {
        let from_id = sanitize_mermaid_id(&edge.from);
        let to_id = sanitize_mermaid_id(&edge.to);
        let mut caption = escape_mermaid_text(&edge.action);
        if !edge.guard.is_empty() {
            let _ = write!(caption, " [{}]", escape_mermaid_text(&edge.guard));
        }
        if !edge.store_effects.is_empty() {
            let eff = edge
                .store_effects
                .iter()
                .map(|op| op.token())
                .collect::<Vec<_>>()
                .join(", ");
            let _ = write!(caption, " / {eff}");
        }
        let _ = writeln!(out, "    {from_id} -->|\"{caption}\"| {to_id}");
    }
    out
}

fn sanitize_mermaid_id(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() || out.as_bytes()[0].is_ascii_digit() {
        out.insert(0, 'N');
    }
    out
}

fn escape_mermaid_text(raw: &str) -> String {
    raw.replace('"', "'").replace('\n', " ")
}
