#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::catalog::{
    g1_window_surface_spec, g3_editor_interaction_spec, g4_doc_persistence_spec,
    g5_agent_review_spec, g6_plugin_lifecycle_spec,
};
use super::g1_runtime::{
    G1Node, is_legal_g1_edge, projection_switch_action, record_g1_transition, surface_switch_action,
};
use super::g3_runtime::{G3Cleanup, G3Event, G3Node, step_g3};
use super::g4_runtime::{G4Effect, G4Event, G4Node, step_g4};
use super::g5_runtime::{G5Effect, G5Event, G5Node, step_g5};
use super::plugin_graph::{PluginLifecycleNode, is_legal_g6_edge};
use super::{TransitionOutcome, TransitionTrace};

#[test]
fn g1_runtime_nodes_and_projection_edges_match_canonical_spec() {
    let g1 = g1_window_surface_spec();
    for node in G1Node::ALL {
        assert!(
            g1.nodes.iter().any(|n| n.id == node.g1_node_id()),
            "G1Node::{node:?} missing from canonical spec"
        );
    }
    assert!(!G1Node::WorkspaceDocReadOnly.allows_doc_write());
    assert!(!G1Node::WorkspaceSettings.allows_doc_write());
    assert!(G1Node::WorkspaceDocLive.allows_doc_write());
    assert!(!G1Node::SingleFileDoc.allows_workspace_session_write());
    assert!(!G1Node::SingleFileDoc.allows_sidecar_write());

    let mut trace = TransitionTrace::default();
    let act =
        projection_switch_action(G1Node::WorkspaceDocLive, G1Node::WorkspaceDocReadOnly).unwrap();
    assert!(record_g1_transition(
        &mut trace,
        G1Node::WorkspaceDocLive,
        act,
        G1Node::WorkspaceDocReadOnly,
        Vec::new(),
    ));
    assert!(!record_g1_transition(
        &mut trace,
        G1Node::Launcher,
        "edit_doc",
        G1Node::WorkspaceDocLive,
        Vec::new(),
    ));
    assert!(matches!(
        trace.latest().unwrap().outcome,
        TransitionOutcome::Denied(_)
    ));

    // Every surface/session transition resolved by surface_switch_action must exist in catalog::g1.
    let mut mapped_count = 0usize;
    for from in G1Node::ALL {
        for to in G1Node::ALL {
            if let Some(action) = surface_switch_action(from, to) {
                mapped_count += 1;
                assert!(
                    record_g1_transition(&mut trace, from, action, to, Vec::new()),
                    "surface_switch_action({from:?}, {to:?}) -> {action} missing from catalog::g1"
                );
            }
        }
    }
    assert!(
        mapped_count >= 20,
        "expected >= 20 G1 surface/projection edges"
    );
}

#[test]
fn g3_runtime_enforces_mandatory_cleanups_and_matches_spec_edges() {
    let g3 = g3_editor_interaction_spec();
    for node in G3Node::ALL {
        assert!(g3.nodes.iter().any(|n| n.id == node.g3_node_id()));
    }

    let mut trace = TransitionTrace::default();
    // Read-only denies IME preedit.
    let denied = step_g3(G3Node::Idle, G3Event::ImePreedit, true, Some(&mut trace));
    assert!(!denied.allowed);
    assert_eq!(denied.next, G3Node::Idle);

    // Writable IME preedit -> cancel -> zombie drain -> Idle.
    let s1 = step_g3(G3Node::Idle, G3Event::ImePreedit, false, Some(&mut trace));
    assert!(s1.allowed && s1.next == G3Node::ImeComposing);
    let s2 = step_g3(s1.next, G3Event::ImeCancelOrBlur, false, Some(&mut trace));
    assert!(s2.allowed && s2.next == G3Node::ImeCancelledDrain);
    assert!(s2.cleanups.contains(&G3Cleanup::ClearMarkedRange));
    assert!(s2.cleanups.contains(&G3Cleanup::ArmZombieCommitSuppression));
    let s3 = step_g3(
        s2.next,
        G3Event::ConsumeStaleCommit,
        false,
        Some(&mut trace),
    );
    assert!(s3.allowed && s3.next == G3Node::Idle);
    assert!(s3.cleanups.contains(&G3Cleanup::ClearZombieSuppression));

    // PointerSelecting -> DragAutoscrolling -> PointerUpOrCancel must emit both cleanups.
    let p1 = step_g3(G3Node::Idle, G3Event::PointerDown, false, Some(&mut trace));
    let p2 = step_g3(p1.next, G3Event::EnterViewportEdge, false, Some(&mut trace));
    assert_eq!(p2.next, G3Node::DragAutoscrolling);
    let p3 = step_g3(p2.next, G3Event::PointerUpOrCancel, false, Some(&mut trace));
    assert_eq!(p3.next, G3Node::Idle);
    assert!(p3.cleanups.contains(&G3Cleanup::StopAutoscroll));
    assert!(
        p3.cleanups
            .contains(&G3Cleanup::ClearPointerGestureAndUnfreezeReveal)
    );

    // Every allowed edge executed by step_g3 must exist in catalog::g3.
    for rec in trace.iter() {
        if rec.outcome == TransitionOutcome::Allowed {
            assert!(
                g3.edges.iter().any(|e| {
                    e.from == rec.from_node && e.action == rec.action && e.to == rec.to_node
                }),
                "runtime G3 edge not in spec: {rec:?}"
            );
        }
    }
}

#[test]
fn g4_runtime_guarantees_recovery_timers_and_aux_window_save_safety() {
    let g4 = g4_doc_persistence_spec();
    for node in G4Node::ALL {
        assert!(g4.nodes.iter().any(|n| n.id == node.g4_node_id()));
    }

    let mut trace = TransitionTrace::default();
    let d = step_g4(
        G4Node::Clean,
        G4Event::MutateDoc,
        "note.md",
        Some(&mut trace),
    );
    assert!(d.allowed && d.next == G4Node::Dirty);
    assert!(d.effects.contains(&G4Effect::ScheduleRecoveryTimer));
    assert!(d.effects.contains(&G4Effect::ScheduleAutosaveTimer));

    let s = step_g4(d.next, G4Event::BeginSave, "note.md", Some(&mut trace));
    assert_eq!(s.next, G4Node::Saving);
    // Closing auxiliary window during Saving MUST keep Saving intact (#551).
    let aux = step_g4(s.next, G4Event::CloseAuxWindow, "note.md", Some(&mut trace));
    assert!(aux.allowed && aux.next == G4Node::Saving);

    // Newer edits during Saving -> Dirty with immediate recovery rebase + local history.
    let newer = step_g4(
        aux.next,
        G4Event::SavedWithNewerEdits,
        "note.md",
        Some(&mut trace),
    );
    assert_eq!(newer.next, G4Node::Dirty);
    assert!(newer.effects.contains(&G4Effect::ImmediateRecoveryRebase));
    assert!(newer.effects.contains(&G4Effect::ScheduleAutosaveTimer));
    assert!(newer.effects.contains(&G4Effect::RecordLocalHistory));

    // Save -> DiskConflict -> ReloadDisk -> Clean.
    let s2 = step_g4(newer.next, G4Event::BeginSave, "note.md", Some(&mut trace));
    let c = step_g4(s2.next, G4Event::DiskChanged, "note.md", Some(&mut trace));
    assert_eq!(c.next, G4Node::DiskConflict);
    let r = step_g4(c.next, G4Event::ReloadDisk, "note.md", Some(&mut trace));
    assert_eq!(r.next, G4Node::Clean);

    for rec in trace.iter() {
        assert_eq!(rec.outcome, TransitionOutcome::Allowed);
        assert!(
            g4.edges
                .iter()
                .any(|e| e.from == rec.from_node && e.action == rec.action && e.to == rec.to_node),
            "runtime G4 edge not in spec: {rec:?}"
        );
    }
}

#[test]
fn g5_runtime_enforces_readonly_lock_and_5min_collision_expiry() {
    let g5 = g5_agent_review_spec();
    for node in G5Node::ALL {
        assert!(g5.nodes.iter().any(|n| n.id == node.g5_node_id()));
    }

    let mut trace = TransitionTrace::default();
    let locked = step_g5(
        G5Node::IdleWritable,
        G5Event::EngageReadOnlyLock,
        "user",
        Some(&mut trace),
    );
    assert_eq!(locked.next, G5Node::ReadOnlyLocked);

    let blocked = step_g5(
        locked.next,
        G5Event::AgentInlineEdit,
        "agent:claude",
        Some(&mut trace),
    );
    assert!(!blocked.allowed);
    assert_eq!(blocked.next, G5Node::ReadOnlyLocked);

    let unlocked = step_g5(
        locked.next,
        G5Event::ReleaseReadOnlyLock,
        "user",
        Some(&mut trace),
    );
    assert_eq!(unlocked.next, G5Node::IdleWritable);

    let edited = step_g5(
        unlocked.next,
        G5Event::AgentInlineEdit,
        "agent:claude",
        Some(&mut trace),
    );
    assert_eq!(edited.next, G5Node::InlineReviewPending);

    let collided = step_g5(
        edited.next,
        G5Event::MultiAgentCollision,
        "host",
        Some(&mut trace),
    );
    assert_eq!(collided.next, G5Node::CollisionAlertActive);
    assert!(
        collided
            .effects
            .contains(&G5Effect::ScheduleCollisionExpiryWake5m)
    );

    let expired = step_g5(
        collided.next,
        G5Event::DismissOrExpire5m,
        "host",
        Some(&mut trace),
    );
    assert_eq!(expired.next, G5Node::InlineReviewPending);

    let kept = step_g5(expired.next, G5Event::KeepAll, "user", Some(&mut trace));
    assert_eq!(kept.next, G5Node::IdleWritable);

    for rec in trace.iter() {
        if rec.outcome == TransitionOutcome::Allowed {
            assert!(
                g5.edges.iter().any(|e| {
                    e.from == rec.from_node && e.action == rec.action && e.to == rec.to_node
                }),
                "runtime G5 edge not in spec: {rec:?}"
            );
        }
    }
}

#[test]
fn static_g1_edge_matcher_matches_catalog_exhaustively() {
    let g1 = g1_window_surface_spec();
    let mut actions: Vec<&str> = g1.edges.iter().map(|e| e.action.as_str()).collect();
    actions.push("__unknown_action__");
    actions.sort_unstable();
    actions.dedup();
    let mut matched = 0usize;
    for from in G1Node::ALL {
        for to in G1Node::ALL {
            for action in &actions {
                let expected = g1.edges.iter().any(|e| {
                    e.from == from.g1_node_id() && e.action == *action && e.to == to.g1_node_id()
                });
                let actual = is_legal_g1_edge(from, action, to);
                assert_eq!(
                    actual, expected,
                    "is_legal_g1_edge mismatch for ({from:?}, {action:?}, {to:?})"
                );
                if actual {
                    matched += 1;
                }
            }
        }
    }
    assert_eq!(matched, g1.edges.len());
}

#[test]
fn static_g6_edge_matcher_matches_catalog_exhaustively() {
    let g6 = g6_plugin_lifecycle_spec();
    let mut actions: Vec<&str> = g6.edges.iter().map(|e| e.action.as_str()).collect();
    actions.push("__unknown_action__");
    actions.sort_unstable();
    actions.dedup();
    let mut matched = 0usize;
    for from in PluginLifecycleNode::ALL {
        for to in PluginLifecycleNode::ALL {
            for action in &actions {
                let expected = g6.edges.iter().any(|e| {
                    e.from == from.g6_node_id() && e.action == *action && e.to == to.g6_node_id()
                });
                let actual = is_legal_g6_edge(from, action, to);
                assert_eq!(
                    actual, expected,
                    "is_legal_g6_edge mismatch for ({from:?}, {action:?}, {to:?})"
                );
                if actual {
                    matched += 1;
                }
            }
        }
    }
    assert_eq!(matched, g6.edges.len());
}
