//! Pure Sans-IO strongly-connected state-node graph (`SCC == 1`) for `pica-sync`.
//!
//! Models the 6 macroscopic states of multi-device encrypted backup & 3-way sync,
//! including explicit fault edges (network drops, corrupt local `sync-state.json`)
//! and store-access boundaries. Zero filesystem, network, or wall-clock I/O here.

use std::collections::HashMap;

/// Macroscopic sync lifecycle nodes (6 nodes, Tarjan `SCC == 1`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SyncNode {
    /// Repository has no snapshots yet and device has no baseline.
    Uninitialized,
    /// Local workspace matches baseline and remote head.
    SyncedClean,
    /// Local workspace changed relative to baseline while remote head is unchanged.
    LocalDirty,
    /// Remote head advanced (peer device pushed) while local workspace is clean.
    RemoteAhead,
    /// Both local workspace and remote head diverged from baseline (3-way merge needed).
    Diverged,
    /// Local `sync-state.json` is corrupt on disk: 3-way sync must refuse and preserve bytes.
    CorruptLocalState,
}

impl SyncNode {
    /// Complete ordered list of all `pica-sync` lifecycle nodes.
    pub const ALL: [Self; 6] = [
        Self::Uninitialized,
        Self::SyncedClean,
        Self::LocalDirty,
        Self::RemoteAhead,
        Self::Diverged,
        Self::CorruptLocalState,
    ];
}

/// Directed transitions and explicit fault edges on the `pica-sync` graph.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SyncEdge {
    /// Local workspace note/asset edit on Device A.
    LocalEdit,
    /// Run 3-way bidirectional `SyncEngine::sync` on Device A.
    SyncNow,
    /// Run incremental `SyncEngine::backup` on Device A.
    BackupNow,
    /// Peer Device B edits and syncs a newer snapshot to the shared repository.
    PeerPush,
    /// Peer Device B runs `garbage_collect(1)` while Device A's cursor pins its baseline.
    PeerGc,
    /// Fault edge: backend drops connection / errors mid-sync; must leave local files intact.
    FaultNetworkDropSync,
    /// Fault edge: local `sync-state.json` becomes corrupted on disk.
    FaultCorruptLocalState,
    /// Recovery edge: user removes/quarantines corrupt `sync-state.json` to resume sync.
    RepairCorruptState,
    /// Administrative reset to a fresh empty repository.
    ResetRepo,
}

impl SyncEdge {
    /// Complete closed operation alphabet (legal + fault + illegal probe candidates).
    pub const ALL: [Self; 9] = [
        Self::LocalEdit,
        Self::SyncNow,
        Self::BackupNow,
        Self::PeerPush,
        Self::PeerGc,
        Self::FaultNetworkDropSync,
        Self::FaultCorruptLocalState,
        Self::RepairCorruptState,
        Self::ResetRepo,
    ];
}

/// One declared transition in [`SyncGraphSpec`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SyncEdgeSpec {
    /// Source node.
    pub from: SyncNode,
    /// Triggering action or injected fault.
    pub edge: SyncEdge,
    /// Expected destination node.
    pub to: SyncNode,
    /// Marks explicit fault-injection edges.
    pub is_fault: bool,
}

/// Declarative `pica-sync` program graph.
#[derive(Clone, Debug)]
pub struct SyncGraphSpec {
    /// Declared nodes.
    pub nodes: Vec<SyncNode>,
    /// Declared legal and fault edges.
    pub edges: Vec<SyncEdgeSpec>,
}

impl SyncGraphSpec {
    /// Returns all legal and fault outgoing edges from `from`.
    #[must_use]
    pub fn outgoing(&self, from: SyncNode) -> Vec<SyncEdgeSpec> {
        self.edges
            .iter()
            .copied()
            .filter(|e| e.from == from)
            .collect()
    }

    /// Returns the expected target node if `(from, edge)` is a declared legal/fault edge.
    #[must_use]
    pub fn expected_target(&self, from: SyncNode, edge: SyncEdge) -> Option<SyncNode> {
        self.edges
            .iter()
            .find(|e| e.from == from && e.edge == edge)
            .map(|e| e.to)
    }
}

/// Pure read-only observation projecting device/repo facts into [`SyncNode`].
#[must_use]
pub const fn observe_sync_node(
    local_state_corrupt: bool,
    has_baseline: bool,
    has_remote_head: bool,
    local_dirty: bool,
    remote_ahead: bool,
) -> SyncNode {
    if local_state_corrupt {
        return SyncNode::CorruptLocalState;
    }
    if !has_baseline && !has_remote_head {
        return SyncNode::Uninitialized;
    }
    match (local_dirty, remote_ahead) {
        (false, false) => SyncNode::SyncedClean,
        (true, false) => SyncNode::LocalDirty,
        (false, true) => SyncNode::RemoteAhead,
        (true, true) => SyncNode::Diverged,
    }
}

/// Canonical 6-node strongly-connected graph (`SCC == 1`) for `pica-sync`.
#[must_use]
pub fn sync_lifecycle_graph() -> SyncGraphSpec {
    let e = |from, edge, to, is_fault| SyncEdgeSpec {
        from,
        edge,
        to,
        is_fault,
    };
    SyncGraphSpec {
        nodes: SyncNode::ALL.to_vec(),
        edges: vec![
            // Uninitialized
            e(
                SyncNode::Uninitialized,
                SyncEdge::LocalEdit,
                SyncNode::Uninitialized,
                false,
            ),
            e(
                SyncNode::Uninitialized,
                SyncEdge::SyncNow,
                SyncNode::SyncedClean,
                false,
            ),
            e(
                SyncNode::Uninitialized,
                SyncEdge::BackupNow,
                SyncNode::SyncedClean,
                false,
            ),
            e(
                SyncNode::Uninitialized,
                SyncEdge::PeerPush,
                SyncNode::Diverged,
                false,
            ),
            e(
                SyncNode::Uninitialized,
                SyncEdge::FaultNetworkDropSync,
                SyncNode::Uninitialized,
                true,
            ),
            e(
                SyncNode::Uninitialized,
                SyncEdge::FaultCorruptLocalState,
                SyncNode::CorruptLocalState,
                true,
            ),
            // SyncedClean
            e(
                SyncNode::SyncedClean,
                SyncEdge::LocalEdit,
                SyncNode::LocalDirty,
                false,
            ),
            e(
                SyncNode::SyncedClean,
                SyncEdge::SyncNow,
                SyncNode::SyncedClean,
                false,
            ),
            e(
                SyncNode::SyncedClean,
                SyncEdge::BackupNow,
                SyncNode::SyncedClean,
                false,
            ),
            e(
                SyncNode::SyncedClean,
                SyncEdge::PeerPush,
                SyncNode::RemoteAhead,
                false,
            ),
            e(
                SyncNode::SyncedClean,
                SyncEdge::PeerGc,
                SyncNode::SyncedClean,
                false,
            ),
            e(
                SyncNode::SyncedClean,
                SyncEdge::FaultNetworkDropSync,
                SyncNode::SyncedClean,
                true,
            ),
            e(
                SyncNode::SyncedClean,
                SyncEdge::FaultCorruptLocalState,
                SyncNode::CorruptLocalState,
                true,
            ),
            e(
                SyncNode::SyncedClean,
                SyncEdge::ResetRepo,
                SyncNode::Uninitialized,
                false,
            ),
            // LocalDirty
            e(
                SyncNode::LocalDirty,
                SyncEdge::LocalEdit,
                SyncNode::LocalDirty,
                false,
            ),
            e(
                SyncNode::LocalDirty,
                SyncEdge::SyncNow,
                SyncNode::SyncedClean,
                false,
            ),
            e(
                SyncNode::LocalDirty,
                SyncEdge::BackupNow,
                SyncNode::SyncedClean,
                false,
            ),
            e(
                SyncNode::LocalDirty,
                SyncEdge::PeerPush,
                SyncNode::Diverged,
                false,
            ),
            e(
                SyncNode::LocalDirty,
                SyncEdge::PeerGc,
                SyncNode::LocalDirty,
                false,
            ),
            e(
                SyncNode::LocalDirty,
                SyncEdge::FaultNetworkDropSync,
                SyncNode::LocalDirty,
                true,
            ),
            e(
                SyncNode::LocalDirty,
                SyncEdge::FaultCorruptLocalState,
                SyncNode::CorruptLocalState,
                true,
            ),
            // RemoteAhead
            e(
                SyncNode::RemoteAhead,
                SyncEdge::LocalEdit,
                SyncNode::Diverged,
                false,
            ),
            e(
                SyncNode::RemoteAhead,
                SyncEdge::SyncNow,
                SyncNode::SyncedClean,
                false,
            ),
            e(
                SyncNode::RemoteAhead,
                SyncEdge::PeerPush,
                SyncNode::RemoteAhead,
                false,
            ),
            e(
                SyncNode::RemoteAhead,
                SyncEdge::PeerGc,
                SyncNode::RemoteAhead,
                false,
            ),
            e(
                SyncNode::RemoteAhead,
                SyncEdge::FaultNetworkDropSync,
                SyncNode::RemoteAhead,
                true,
            ),
            e(
                SyncNode::RemoteAhead,
                SyncEdge::FaultCorruptLocalState,
                SyncNode::CorruptLocalState,
                true,
            ),
            // Diverged
            e(
                SyncNode::Diverged,
                SyncEdge::LocalEdit,
                SyncNode::Diverged,
                false,
            ),
            e(
                SyncNode::Diverged,
                SyncEdge::SyncNow,
                SyncNode::SyncedClean,
                false,
            ),
            e(
                SyncNode::Diverged,
                SyncEdge::PeerPush,
                SyncNode::Diverged,
                false,
            ),
            e(
                SyncNode::Diverged,
                SyncEdge::PeerGc,
                SyncNode::Diverged,
                false,
            ),
            e(
                SyncNode::Diverged,
                SyncEdge::FaultNetworkDropSync,
                SyncNode::Diverged,
                true,
            ),
            e(
                SyncNode::Diverged,
                SyncEdge::FaultCorruptLocalState,
                SyncNode::CorruptLocalState,
                true,
            ),
            // CorruptLocalState: SyncNow is ILLEGAL (must refuse & preserve bytes)
            e(
                SyncNode::CorruptLocalState,
                SyncEdge::RepairCorruptState,
                SyncNode::SyncedClean,
                false,
            ),
            e(
                SyncNode::CorruptLocalState,
                SyncEdge::ResetRepo,
                SyncNode::Uninitialized,
                false,
            ),
        ],
    }
}

/// Tarjan strongly-connected components check: verifies `SCC == 1` (no dead ends).
///
/// # Errors
///
/// Returns a three-part remediation diagnostic if `SCC != 1` or an edge references
/// an undeclared node.
pub fn verify_sync_graph_scc(graph: &SyncGraphSpec) -> Result<(), String> {
    let n = graph.nodes.len();
    if n == 0 {
        return Err("[SYNC-GRAPH FAIL] empty node set\n\
             - actual: 0 nodes\n\
             - remediation: declare all macroscopic SyncNode states in sync_lifecycle_graph()."
            .to_owned());
    }
    let idx_of: HashMap<SyncNode, usize> = graph
        .nodes
        .iter()
        .enumerate()
        .map(|(i, &node)| (node, i))
        .collect();
    let mut adj = vec![Vec::new(); n];
    for edge in &graph.edges {
        let Some(&u) = idx_of.get(&edge.from) else {
            return Err(format!("undeclared edge source {:?}", edge.from));
        };
        let Some(&v) = idx_of.get(&edge.to) else {
            return Err(format!("undeclared edge target {:?}", edge.to));
        };
        adj[u].push(v);
    }

    struct Tarjan<'a> {
        adj: &'a [Vec<usize>],
        index: usize,
        indices: Vec<Option<usize>>,
        lowlink: Vec<usize>,
        stack: Vec<usize>,
        on_stack: Vec<bool>,
        sccs: Vec<Vec<usize>>,
    }

    impl Tarjan<'_> {
        fn dfs(&mut self, v: usize) {
            self.indices[v] = Some(self.index);
            self.lowlink[v] = self.index;
            self.index += 1;
            self.stack.push(v);
            self.on_stack[v] = true;
            for &w in &self.adj[v] {
                if self.indices[w].is_none() {
                    self.dfs(w);
                    self.lowlink[v] = self.lowlink[v].min(self.lowlink[w]);
                } else if self.on_stack[w]
                    && let Some(idx_w) = self.indices[w]
                {
                    self.lowlink[v] = self.lowlink[v].min(idx_w);
                }
            }
            if self.indices[v] == Some(self.lowlink[v]) {
                let mut comp = Vec::new();
                while let Some(w) = self.stack.pop() {
                    self.on_stack[w] = false;
                    comp.push(w);
                    if w == v {
                        break;
                    }
                }
                self.sccs.push(comp);
            }
        }
    }

    let mut t = Tarjan {
        adj: &adj,
        index: 0,
        indices: vec![None; n],
        lowlink: vec![0; n],
        stack: Vec::new(),
        on_stack: vec![false; n],
        sccs: Vec::new(),
    };
    for v in 0..n {
        if t.indices[v].is_none() {
            t.dfs(v);
        }
    }
    if t.sccs.len() == 1 {
        Ok(())
    } else {
        let groups: Vec<Vec<SyncNode>> = t
            .sccs
            .iter()
            .map(|c| c.iter().map(|&i| graph.nodes[i]).collect())
            .collect();
        Err(format!(
            "[SYNC-GRAPH FAIL] crates/pica-sync/src/state_graph.rs\n\
             - actual: {} strongly connected components (expected 1): {groups:?}\n\
             - remediation: add recovery/reset edges for sink or unreachable SyncNode states so SCC == 1.",
            groups.len()
        ))
    }
}

#[cfg(test)]
#[path = "state_graph_tests.rs"]
mod tests;
