//! Model-based All-Edges coverage and deterministic random-walk property tests
//! across all `G1`–`G6` state-node graphs and runtime engines (`#567`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};

use super::catalog::{
    all_host_subgraphs, g1_window_surface_spec, g3_editor_interaction_spec,
    g4_doc_persistence_spec, g5_agent_review_spec,
};
use super::g1_runtime::G1Node;
use super::g2_runtime::{
    ActiveOverlaySet, HostWriteContext, OverlayKeyInput, OverlayKeyResolution, OverlayKind,
    OverlayPaletteShortcut, check_doc_write_allowed, resolve_overlay_key,
};
use super::g3_runtime::{G3Cleanup, G3Event, G3Node, step_g3};
use super::g4_runtime::{G4Effect, G4Event, G4Node, step_g4};
use super::g5_runtime::{G5Effect, G5Event, G5Node, step_g5};
use super::{
    DEFAULT_TRACE_CAPACITY, StoreAccess, StoreId, TransitionOutcome, TransitionTrace, verify_graph,
};

struct XorShift64(u64);

impl XorShift64 {
    const fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn next_usize(&mut self, bound: usize) -> usize {
        (self.next_u64() as usize) % bound
    }

    fn next_bool(&mut self) -> bool {
        (self.next_u64() & 1) == 1
    }
}

/// Shortest path distance in an adjacency map via BFS.
fn bfs_distances<'a>(
    start: &'a str,
    adj: &BTreeMap<&'a str, Vec<&'a str>>,
) -> BTreeMap<&'a str, usize> {
    let mut dist = BTreeMap::new();
    let mut q = VecDeque::new();
    dist.insert(start, 0);
    q.push_back(start);
    while let Some(u) = q.pop_front() {
        let d = dist[u];
        if let Some(nexts) = adj.get(u) {
            for &v in nexts {
                if !dist.contains_key(v) {
                    dist.insert(v, d + 1);
                    q.push_back(v);
                }
            }
        }
    }
    dist
}

#[test]
fn all_catalog_graphs_satisfy_bfs_all_edges_bounded_return_and_store_safety() {
    for spec in all_host_subgraphs() {
        let summary =
            verify_graph(&spec).unwrap_or_else(|e| panic!("{} failed: {e:?}", spec.title));
        assert_eq!(summary.scc_count, 1, "{} must have SCC == 1", spec.title);

        let mut fwd: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        let mut rev: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for node in &spec.nodes {
            fwd.entry(node.id.as_str()).or_default();
            rev.entry(node.id.as_str()).or_default();
        }
        for edge in &spec.edges {
            fwd.entry(edge.from.as_str())
                .or_default()
                .push(edge.to.as_str());
            rev.entry(edge.to.as_str())
                .or_default()
                .push(edge.from.as_str());
        }

        let from_home = bfs_distances(&spec.initial_node, &fwd);
        let to_home = bfs_distances(&spec.initial_node, &rev);
        let max_hops = spec.nodes.len();

        for node in &spec.nodes {
            let d_out = from_home.get(node.id.as_str()).copied();
            let d_back = to_home.get(node.id.as_str()).copied();
            assert!(
                d_out.is_some_and(|d| d <= max_hops),
                "{}: node {} unreachable from initial {}",
                spec.title,
                node.id,
                spec.initial_node
            );
            assert!(
                d_back.is_some_and(|d| d <= max_hops),
                "{}: node {} cannot return to initial {} (deadlock trap)",
                spec.title,
                node.id,
                spec.initial_node
            );
            // Any node that blocks doc writes must never emit Write(S1Rope).
            if node.blocks_doc_writes {
                for edge in spec.edges.iter().filter(|e| e.from == node.id) {
                    assert!(
                        !edge.store_effects.iter().any(
                            |op| op.access == StoreAccess::Write && op.store == StoreId::S1Rope
                        ),
                        "{}: doc-blocking node {} emitted Write(S1) on edge {}",
                        spec.title,
                        node.id,
                        edge.action
                    );
                }
            }
        }
    }
}

#[test]
fn g1_nodes_match_catalog_doc_write_permissions_exhaustively() {
    let g1 = g1_window_surface_spec();
    assert_eq!(G1Node::ALL.len(), g1.nodes.len());
    for node in G1Node::ALL {
        let spec_node = g1
            .nodes
            .iter()
            .find(|n| n.id == node.g1_node_id())
            .unwrap_or_else(|| panic!("missing spec node for {node:?}"));
        assert_eq!(
            node.allows_doc_write(),
            !spec_node.blocks_doc_writes,
            "G1Node::{node:?} allows_doc_write disagrees with catalog blocks_doc_writes"
        );
    }
}

const ALL_G3_EVENTS: [G3Event; 14] = [
    G3Event::ImePreedit,
    G3Event::ImeCommit,
    G3Event::ImeCancelOrBlur,
    G3Event::ConsumeStaleCommit,
    G3Event::NextCleanInput,
    G3Event::PointerDown,
    G3Event::EnterViewportEdge,
    G3Event::ReturnInsideViewport,
    G3Event::PointerUpOrCancel,
    G3Event::TabDragStart,
    G3Event::TabDropOrCancel,
    G3Event::EnterTableCell,
    G3Event::EditTableCell,
    G3Event::ExitTableOrToRaw,
];

#[test]
fn g3_runtime_all_edges_and_randomized_walk_never_violate_invariants() {
    let g3 = g3_editor_interaction_spec();
    let mut covered_edges = BTreeSet::new();

    // 1. Exhaustive (node, event, read_only) transition matrix.
    for node in G3Node::ALL {
        for event in ALL_G3_EVENTS {
            for read_only in [false, true] {
                let res = step_g3(node, event, read_only, None);
                if read_only {
                    assert!(
                        !res.store_ops.iter().any(
                            |op| op.access == StoreAccess::Write && op.store == StoreId::S1Rope
                        ),
                        "G3 read_only emitted Write(S1) on ({node:?}, {event:?})"
                    );
                }
                if res.allowed {
                    let key = (
                        node.g3_node_id().to_owned(),
                        event.action_name().to_owned(),
                        res.next.g3_node_id().to_owned(),
                    );
                    assert!(
                        g3.edges
                            .iter()
                            .any(|e| e.from == key.0 && e.action == key.1 && e.to == key.2),
                        "runtime G3 allowed edge missing from catalog: {key:?}"
                    );
                    covered_edges.insert(key);
                }
                if node == G3Node::ImeComposing && res.next == G3Node::ImeCancelledDrain {
                    assert!(res.cleanups.contains(&G3Cleanup::ClearMarkedRange));
                    assert!(
                        res.cleanups
                            .contains(&G3Cleanup::ArmZombieCommitSuppression)
                    );
                }
                if node == G3Node::DragAutoscrolling && res.next == G3Node::Idle {
                    assert!(res.cleanups.contains(&G3Cleanup::StopAutoscroll));
                    assert!(
                        res.cleanups
                            .contains(&G3Cleanup::ClearPointerGestureAndUnfreezeReveal)
                    );
                }
            }
        }
    }

    // Every catalog edge in G3 must be hit by step_g3 (100% All-Edges coverage).
    for edge in &g3.edges {
        let key = (edge.from.clone(), edge.action.clone(), edge.to.clone());
        assert!(
            covered_edges.contains(&key),
            "catalog G3 edge never hit by runtime step_g3: {key:?}"
        );
    }

    // 2. 5,000-step deterministic random walk + bounded return-to-Idle proof.
    let mut rng = XorShift64::new(0x5EED_6300_CAFE_BABEu64);
    let mut cur = G3Node::Idle;
    let mut trace = TransitionTrace::default();
    let mut visited = HashSet::new();
    visited.insert(cur);

    for step_idx in 0..5_000 {
        let ev = ALL_G3_EVENTS[rng.next_usize(ALL_G3_EVENTS.len())];
        let ro = rng.next_bool();
        let res = step_g3(cur, ev, ro, Some(&mut trace));
        cur = res.next;
        visited.insert(cur);
        assert!(trace.len() <= DEFAULT_TRACE_CAPACITY);

        if step_idx % 50 == 49 {
            // Bounded recovery to Idle (<= 2 steps from any G3 state).
            cur = recover_g3_to_idle(cur);
            assert_eq!(cur, G3Node::Idle);
        }
    }
    assert_eq!(
        visited.len(),
        G3Node::ALL.len(),
        "random walk should reach all G3 nodes"
    );
}

fn recover_g3_to_idle(mut cur: G3Node) -> G3Node {
    for _ in 0..2 {
        cur = match cur {
            G3Node::Idle => return G3Node::Idle,
            G3Node::ImeComposing => step_g3(cur, G3Event::ImeCancelOrBlur, false, None).next,
            G3Node::ImeCancelledDrain => {
                step_g3(cur, G3Event::ConsumeStaleCommit, false, None).next
            }
            G3Node::PointerSelecting | G3Node::DragAutoscrolling => {
                step_g3(cur, G3Event::PointerUpOrCancel, false, None).next
            }
            G3Node::TabDragging => step_g3(cur, G3Event::TabDropOrCancel, false, None).next,
            G3Node::TableCellEditing => step_g3(cur, G3Event::ExitTableOrToRaw, false, None).next,
        };
    }
    cur
}

const ALL_G4_EVENTS: [G4Event; 15] = [
    G4Event::OpenLargeDoc,
    G4Event::AttachComplete,
    G4Event::CancelOpen,
    G4Event::MutateDoc,
    G4Event::DiskReload,
    G4Event::BeginSave,
    G4Event::CloseAuxWindow,
    G4Event::SavedExact,
    G4Event::SavedWithNewerEdits,
    G4Event::DiskChanged,
    G4Event::IoError,
    G4Event::ForceOverwrite,
    G4Event::ReloadDisk,
    G4Event::RetrySave,
    G4Event::DiscardChanges,
];

#[test]
fn g4_runtime_all_edges_and_randomized_walk_never_drop_saves_or_timers() {
    let g4 = g4_doc_persistence_spec();
    let mut covered_edges = BTreeSet::new();

    for node in G4Node::ALL {
        for event in ALL_G4_EVENTS {
            let res = step_g4(node, event, "doc.md", None);
            if res.allowed {
                let key = (
                    node.g4_node_id().to_owned(),
                    event.action_name().to_owned(),
                    res.next.g4_node_id().to_owned(),
                );
                assert!(
                    g4.edges
                        .iter()
                        .any(|e| e.from == key.0 && e.action == key.1 && e.to == key.2),
                    "runtime G4 allowed edge missing from catalog: {key:?}"
                );
                covered_edges.insert(key);

                if event == G4Event::MutateDoc {
                    assert!(res.effects.contains(&G4Effect::ScheduleRecoveryTimer));
                    assert!(res.effects.contains(&G4Effect::ScheduleAutosaveTimer));
                }
                if node == G4Node::Saving && event == G4Event::CloseAuxWindow {
                    assert_eq!(res.next, G4Node::Saving);
                }
                if event == G4Event::SavedWithNewerEdits {
                    assert_eq!(res.next, G4Node::Dirty);
                    assert!(res.effects.contains(&G4Effect::ImmediateRecoveryRebase));
                    assert!(res.effects.contains(&G4Effect::ScheduleAutosaveTimer));
                    assert!(res.effects.contains(&G4Effect::RecordLocalHistory));
                }
            }
        }
    }

    for edge in &g4.edges {
        let key = (edge.from.clone(), edge.action.clone(), edge.to.clone());
        assert!(
            covered_edges.contains(&key),
            "catalog G4 edge never hit by runtime step_g4: {key:?}"
        );
    }

    let mut rng = XorShift64::new(0x5EED_6400_DEAD_BEEFu64);
    let mut cur = G4Node::Clean;
    let mut trace = TransitionTrace::default();
    let mut visited = HashSet::new();
    visited.insert(cur);

    for step_idx in 0..5_000 {
        let ev = ALL_G4_EVENTS[rng.next_usize(ALL_G4_EVENTS.len())];
        let res = step_g4(cur, ev, "walk.md", Some(&mut trace));
        cur = res.next;
        visited.insert(cur);
        assert!(trace.len() <= DEFAULT_TRACE_CAPACITY);

        if step_idx % 50 == 49 {
            cur = recover_g4_to_clean(cur);
            assert_eq!(cur, G4Node::Clean);
        }
    }
    assert_eq!(
        visited.len(),
        G4Node::ALL.len(),
        "random walk should reach all G4 nodes"
    );
}

fn recover_g4_to_clean(cur: G4Node) -> G4Node {
    match cur {
        G4Node::Clean => G4Node::Clean,
        G4Node::StagedLoading => step_g4(cur, G4Event::CancelOpen, "r.md", None).next,
        G4Node::Dirty | G4Node::SaveFailed => {
            step_g4(cur, G4Event::DiscardChanges, "r.md", None).next
        }
        G4Node::Saving => step_g4(cur, G4Event::SavedExact, "r.md", None).next,
        G4Node::DiskConflict => step_g4(cur, G4Event::ReloadDisk, "r.md", None).next,
    }
}

const ALL_G5_EVENTS: [G5Event; 11] = [
    G5Event::EngageReadOnlyLock,
    G5Event::ReleaseReadOnlyLock,
    G5Event::AgentInlineEdit,
    G5Event::AgentQueueProposal,
    G5Event::AgentAutoApply,
    G5Event::KeepAll,
    G5Event::RevertAll,
    G5Event::MultiAgentCollision,
    G5Event::DismissOrExpire5m,
    G5Event::ApproveProposal,
    G5Event::RejectProposal,
];

#[test]
fn g5_runtime_all_edges_and_randomized_walk_enforce_readonly_lock_and_expiry() {
    let g5 = g5_agent_review_spec();
    let mut covered_edges = BTreeSet::new();

    for node in G5Node::ALL {
        for event in ALL_G5_EVENTS {
            let res = step_g5(node, event, "agent:test", None);
            if node == G5Node::ReadOnlyLocked
                && matches!(
                    event,
                    G5Event::AgentInlineEdit
                        | G5Event::AgentQueueProposal
                        | G5Event::AgentAutoApply
                )
            {
                assert!(!res.allowed, "ReadOnlyLocked must reject {event:?}");
                assert!(res.store_ops.is_empty());
                assert_eq!(res.next, G5Node::ReadOnlyLocked);
            }
            if res.allowed {
                let key = (
                    node.g5_node_id().to_owned(),
                    event.action_name().to_owned(),
                    res.next.g5_node_id().to_owned(),
                );
                assert!(
                    g5.edges
                        .iter()
                        .any(|e| e.from == key.0 && e.action == key.1 && e.to == key.2),
                    "runtime G5 allowed edge missing from catalog: {key:?}"
                );
                covered_edges.insert(key);

                if res.next == G5Node::CollisionAlertActive {
                    assert!(
                        res.effects
                            .contains(&G5Effect::ScheduleCollisionExpiryWake5m)
                    );
                }
            }
        }
    }

    for edge in &g5.edges {
        let key = (edge.from.clone(), edge.action.clone(), edge.to.clone());
        assert!(
            covered_edges.contains(&key),
            "catalog G5 edge never hit by runtime step_g5: {key:?}"
        );
    }

    let mut rng = XorShift64::new(0x5EED_6500_1234_5678u64);
    let mut cur = G5Node::IdleWritable;
    let mut trace = TransitionTrace::default();
    let mut visited = HashSet::new();
    visited.insert(cur);

    for step_idx in 0..5_000 {
        let ev = ALL_G5_EVENTS[rng.next_usize(ALL_G5_EVENTS.len())];
        let res = step_g5(cur, ev, "agent:walk", Some(&mut trace));
        cur = res.next;
        visited.insert(cur);
        assert!(trace.len() <= DEFAULT_TRACE_CAPACITY);

        if step_idx % 50 == 49 {
            cur = recover_g5_to_idle(cur);
            assert_eq!(cur, G5Node::IdleWritable);
        }
    }
    assert_eq!(
        visited.len(),
        G5Node::ALL.len(),
        "random walk should reach all G5 nodes"
    );
}

fn recover_g5_to_idle(mut cur: G5Node) -> G5Node {
    for _ in 0..2 {
        cur = match cur {
            G5Node::IdleWritable => return G5Node::IdleWritable,
            G5Node::ReadOnlyLocked => step_g5(cur, G5Event::ReleaseReadOnlyLock, "user", None).next,
            G5Node::InlineReviewPending => step_g5(cur, G5Event::KeepAll, "user", None).next,
            G5Node::ReviewRequiredQueued => {
                step_g5(cur, G5Event::RejectProposal, "user", None).next
            }
            G5Node::CollisionAlertActive => {
                step_g5(cur, G5Event::DismissOrExpire5m, "host", None).next
            }
        };
    }
    cur
}

#[test]
fn g1_g2_overlay_z_order_and_write_gate_randomized_property_walk() {
    let mut rng = XorShift64::new(0x5EED_6162_FACE_FEEDu64);
    let mut trace = TransitionTrace::default();

    for _ in 0..2_000 {
        let mut overlays = ActiveOverlaySet::default();
        let mut expected_top: Option<OverlayKind> = None;
        for kind in OverlayKind::ALL_BY_Z_DESC {
            if rng.next_usize(6) == 0 {
                overlays.set(kind, true);
                if expected_top.is_none()
                    && !matches!(
                        kind,
                        OverlayKind::SettingsOverlay | OverlayKind::SyntaxStudioOverlay
                    )
                {
                    expected_top = Some(kind);
                }
            }
        }
        assert_eq!(overlays.topmost_floating(), expected_top);

        let surface_is_document = rng.next_bool();
        let projection_read_only = rng.next_bool();
        let ctx = HostWriteContext {
            surface_is_document,
            projection_read_only,
            overlays,
        };
        let gate = check_doc_write_allowed(ctx, "model-walk", "write_doc", Some(&mut trace));
        let expected_ok =
            surface_is_document && !projection_read_only && !overlays.blocks_editor_input();
        assert_eq!(gate.is_ok(), expected_ok);
        if !expected_ok {
            assert!(matches!(
                trace.latest().unwrap().outcome,
                TransitionOutcome::Denied(_)
            ));
        }

        // Pressing Escape (with Dismiss for palettes) must monotonically peel
        // every floating overlay until BaseSurface is reached (no stuck overlay).
        let mut peel = overlays;
        let mut steps = 0usize;
        while let Some(top) = peel.topmost_floating() {
            steps += 1;
            assert!(steps <= OverlayKind::ALL_BY_Z_DESC.len() + 2);
            let esc = OverlayKeyInput {
                is_escape: true,
                is_plain_escape: true,
                palette_shortcut: if matches!(
                    top,
                    OverlayKind::QuickOpen | OverlayKind::CommandPalette
                ) {
                    OverlayPaletteShortcut::Dismiss
                } else {
                    OverlayPaletteShortcut::None
                },
                ..Default::default()
            };
            match resolve_overlay_key(peel, esc) {
                OverlayKeyResolution::CloseOverlay { kind, .. } => {
                    assert_eq!(kind, top, "Escape must dismiss highest-z overlay first");
                    peel.set(kind, false);
                }
                OverlayKeyResolution::DelegateToMountedOverlay { owner } => {
                    assert_eq!(
                        owner, top,
                        "Delegated modal must still be the highest-z overlay"
                    );
                    peel.set(owner, false);
                }
                other => panic!("unexpected Escape resolution for topmost {top:?}: {other:?}"),
            }
        }
        assert_eq!(peel.active_g2_node(), "BaseSurface");
    }
}
