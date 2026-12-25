//! Layer 2 cross-graph product model checking (`G1 × G2 × G3 × G4 × G5 × G6`),
//! coverage-guided multi-seed exploration, and Delta-Debugging shrinker tests (`#573`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashSet;

use super::g1_runtime::G1Node;
use super::g2_runtime::OverlayKind;
use super::g3_runtime::{G3Event, G3Node};
use super::g4_runtime::{G4Event, G4Node};
use super::g5_runtime::{G5Event, G5Node};
use super::harness::{
    CoverageGuidedScheduler, DeterministicRng, ProductEvent, ProductState,
    recover_product_to_safe_base, shrink_minimal, step_product,
};
use super::plugin_graph::PluginLifecycleNode;
use super::{DEFAULT_TRACE_CAPACITY, TransitionTrace};

const PRODUCT_ALPHABET: [ProductEvent; 42] = [
    ProductEvent::G1Switch(G1Node::WorkspaceDocLive),
    ProductEvent::G1Switch(G1Node::WorkspaceDocRaw),
    ProductEvent::G1Switch(G1Node::WorkspaceDocReadOnly),
    ProductEvent::G1Switch(G1Node::WorkspaceUtility),
    ProductEvent::G1Switch(G1Node::WorkspaceSettings),
    ProductEvent::G1Switch(G1Node::WorkspaceSyntaxStudio),
    ProductEvent::G1Switch(G1Node::WorkspaceFolderBrowser),
    ProductEvent::G1Switch(G1Node::Launcher),
    ProductEvent::G1Switch(G1Node::SingleFileDoc),
    ProductEvent::G1Switch(G1Node::QuickNoteInbox),
    ProductEvent::G2Mount(OverlayKind::CommandPalette),
    ProductEvent::G2Mount(OverlayKind::QuickOpen),
    ProductEvent::G2Mount(OverlayKind::FindBar),
    ProductEvent::G2Mount(OverlayKind::UnsavedPrompt),
    ProductEvent::G2Mount(OverlayKind::ComparisonDialog),
    ProductEvent::G2Mount(OverlayKind::NotificationCenter),
    ProductEvent::G2Mount(OverlayKind::ExportDrawer),
    ProductEvent::G2PressEscape,
    ProductEvent::UserEditDoc,
    ProductEvent::G3(G3Event::ImePreedit),
    ProductEvent::G3(G3Event::ImeCommit),
    ProductEvent::G3(G3Event::ImeCancelOrBlur),
    ProductEvent::G3(G3Event::ConsumeStaleCommit),
    ProductEvent::G3(G3Event::PointerDown),
    ProductEvent::G3(G3Event::EnterViewportEdge),
    ProductEvent::G3(G3Event::PointerUpOrCancel),
    ProductEvent::G3(G3Event::TabDragStart),
    ProductEvent::G3(G3Event::TabDropOrCancel),
    ProductEvent::G3(G3Event::EnterTableCell),
    ProductEvent::G3(G3Event::EditTableCell),
    ProductEvent::G3(G3Event::ExitTableOrToRaw),
    ProductEvent::G4(G4Event::OpenLargeDoc),
    ProductEvent::G4(G4Event::AttachComplete),
    ProductEvent::G4(G4Event::BeginSave),
    ProductEvent::G4(G4Event::SavedExact),
    ProductEvent::G4(G4Event::SavedWithNewerEdits),
    ProductEvent::G4(G4Event::DiskChanged),
    ProductEvent::G4(G4Event::IoError),
    ProductEvent::G4(G4Event::ForceOverwrite),
    ProductEvent::G4(G4Event::ReloadDisk),
    ProductEvent::G4(G4Event::RetrySave),
    ProductEvent::G4(G4Event::DiscardChanges),
];

const AGENT_AND_PLUGIN_EVENTS: [ProductEvent; 16] = [
    ProductEvent::G5(G5Event::EngageReadOnlyLock),
    ProductEvent::G5(G5Event::ReleaseReadOnlyLock),
    ProductEvent::G5(G5Event::AgentInlineEdit),
    ProductEvent::G5(G5Event::AgentQueueProposal),
    ProductEvent::G5(G5Event::AgentAutoApply),
    ProductEvent::G5(G5Event::KeepAll),
    ProductEvent::G5(G5Event::RevertAll),
    ProductEvent::G5(G5Event::MultiAgentCollision),
    ProductEvent::G5(G5Event::DismissOrExpire5m),
    ProductEvent::G5(G5Event::ApproveProposal),
    ProductEvent::G5(G5Event::RejectProposal),
    ProductEvent::G6RequestApproval,
    ProductEvent::G6ApprovePlugin,
    ProductEvent::G6WakeLowRisk,
    ProductEvent::G6InvokeCommand,
    ProductEvent::G6CommitDocWrite,
];

const PLUGIN_FAULT_EVENTS: [ProductEvent; 4] = [
    ProductEvent::G6DenyPlugin,
    ProductEvent::G6InjectFaultStrike,
    ProductEvent::G6ResetBreaker,
    ProductEvent::G6ToggleEnabled,
];

fn full_event_catalog() -> Vec<ProductEvent> {
    let mut all = Vec::with_capacity(
        PRODUCT_ALPHABET.len() + AGENT_AND_PLUGIN_EVENTS.len() + PLUGIN_FAULT_EVENTS.len(),
    );
    all.extend_from_slice(&PRODUCT_ALPHABET);
    all.extend_from_slice(&AGENT_AND_PLUGIN_EVENTS);
    all.extend_from_slice(&PLUGIN_FAULT_EVENTS);
    all
}

#[test]
fn layer2_multi_seed_20k_step_coverage_guided_product_walk_proves_cross_graph_laws() {
    let events = full_event_catalog();
    let mut scheduler = CoverageGuidedScheduler::default();

    let mut seen_g1 = HashSet::new();
    let mut seen_g2 = HashSet::new();
    let mut seen_g3 = HashSet::new();
    let mut seen_g4 = HashSet::new();
    let mut seen_g5 = HashSet::new();
    let mut seen_g6 = HashSet::new();
    let mut recovery_runs = 0usize;

    let mut illegal_probes = 0usize;
    let mut legal_steps = 0usize;

    for seed in [0x573_0001u64, 0x573_0002u64, 0x573_0003u64, 0x573_0004u64] {
        let mut rng = DeterministicRng::new(seed ^ env_seed_salt());
        let mut state = ProductState::default();
        let mut trace = TransitionTrace::default();

        for step in 0..5_000 {
            let fp = state.fingerprint();
            scheduler.observe_state(&fp, state.compound_depth());
            // Per `graph-harness` 02-program-as-graph: pick an orthogonal subgraph first,
            // then run a pure 90% legal / 10% illegal novelty-weighted step (zero magic weights).
            let target_graph = rng.next_usize(6);
            let belongs_to = |ev: ProductEvent, g: usize| match g {
                0 => matches!(ev, ProductEvent::G1Switch(_) | ProductEvent::UserEditDoc),
                1 => matches!(ev, ProductEvent::G2Mount(_) | ProductEvent::G2PressEscape),
                2 => matches!(ev, ProductEvent::G3(_)),
                3 => matches!(ev, ProductEvent::G4(_)),
                4 => matches!(ev, ProductEvent::G5(_)),
                _ => matches!(
                    ev,
                    ProductEvent::G6RequestApproval
                        | ProductEvent::G6ApprovePlugin
                        | ProductEvent::G6DenyPlugin
                        | ProductEvent::G6WakeLowRisk
                        | ProductEvent::G6InvokeCommand
                        | ProductEvent::G6CommitDocWrite
                        | ProductEvent::G6InjectFaultStrike
                        | ProductEvent::G6ResetBreaker
                        | ProductEvent::G6ToggleEnabled
                ),
            };
            // Inside G2, choose symmetrically between mounting vs peeling when both are legal
            // so the overlay stack depth executes an unbiased walk instead of saturating.
            let g2_peel_turn =
                target_graph == 1 && state.g2.topmost_floating().is_some() && rng.next_bool();
            let mut legal_mask = Vec::with_capacity(events.len());
            let mut illegal_mask = Vec::with_capacity(events.len());
            let mut has_legal = false;
            let mut has_illegal = false;
            for &ev in &events {
                if !belongs_to(ev, target_graph) {
                    legal_mask.push(0u64);
                    illegal_mask.push(0u64);
                    continue;
                }
                let is_legal = match ev {
                    ProductEvent::G2Mount(k) => {
                        !g2_peel_turn
                            && k != OverlayKind::PluginApprovalModal
                            && !state.g2.is_active(k)
                    }
                    ProductEvent::G2PressEscape => {
                        state.g2.topmost_floating().is_some()
                            && (g2_peel_turn || state.g2.active_count() >= 6)
                    }
                    _ => {
                        let mut probe = state;
                        step_product(&mut probe, ev, None).is_ok_and(|out| out.allowed)
                    }
                };
                if is_legal {
                    has_legal = true;
                    legal_mask.push(1u64);
                    illegal_mask.push(0u64);
                } else {
                    has_illegal = true;
                    legal_mask.push(0u64);
                    illegal_mask.push(1u64);
                }
            }
            let do_illegal = has_illegal && ((rng.next_u64() % 100) < 10 || !has_legal);
            let weights = if do_illegal {
                illegal_probes += 1;
                &illegal_mask
            } else {
                legal_steps += 1;
                &legal_mask
            };
            let idx = scheduler.pick_op(&fp, weights, &mut rng);
            let ev = events[idx];
            step_product(&mut state, ev, Some(&mut trace)).unwrap_or_else(|err| {
                panic!("seed={seed:#x} step={step} ev={ev:?}: {err}");
            });
            assert!(trace.len() <= DEFAULT_TRACE_CAPACITY);

            seen_g1.insert(state.g1);
            seen_g2.insert(state.g2.active_g2_node());
            seen_g3.insert(state.g3);
            seen_g4.insert(state.g4);
            seen_g5.insert(state.g5);
            seen_g6.insert(state.g6);

            // Periodically test bounded global recovery from deep compound states.
            if step % 125 == 124 {
                let mut probe = state;
                let hops = recover_product_to_safe_base(&mut probe, None).unwrap_or_else(|err| {
                    panic!("seed={seed:#x} step={step} recovery failed from {state:?}: {err}");
                });
                assert!(hops <= 32, "recovery exceeded bound: {hops}");
                recovery_runs += 1;
            }
        }
    }

    let report = scheduler.report();
    assert_eq!(report.total_steps, 20_000);
    assert!(legal_steps > 15_000 && illegal_probes >= 1_500);
    assert!(
        report.max_compound_depth >= 5,
        "coverage-guided walk should reach deep >=5-way compound states, got {}",
        report.max_compound_depth
    );
    assert!(
        report.unique_states >= 400,
        "coverage-guided walk should explore broad product space (>=400 states), got {}",
        report.unique_states
    );
    assert!(recovery_runs >= 160);

    // Exhaustive per-subgraph coverage inside the coupled product walk.
    assert!(
        seen_g1.len() >= 9,
        "expected >= 9 G1 nodes, saw {seen_g1:?}"
    );
    assert!(
        seen_g2.len() >= 7,
        "expected >= 7 G2 nodes, saw {seen_g2:?}"
    );
    assert_eq!(
        seen_g3.len(),
        G3Node::ALL.len(),
        "must hit all 7 G3 nodes, saw {seen_g3:?}"
    );
    assert_eq!(
        seen_g4.len(),
        G4Node::ALL.len(),
        "must hit all 6 G4 nodes, saw {seen_g4:?}"
    );
    assert_eq!(
        seen_g5.len(),
        G5Node::ALL.len(),
        "must hit all 5 G5 nodes, saw {seen_g5:?}"
    );
    for expected in [
        PluginLifecycleNode::Disabled,
        PluginLifecycleNode::Dormant,
        PluginLifecycleNode::AwaitingApproval,
        PluginLifecycleNode::AwakeIdle,
        PluginLifecycleNode::Executing,
        PluginLifecycleNode::PausedCircuitBreaker,
    ] {
        assert!(
            seen_g6.contains(&expected),
            "must hit G6::{expected:?}, saw {seen_g6:?}"
        );
    }
}

#[test]
fn layer2_exhaustive_cross_graph_write_gate_and_interruption_matrix() {
    let g1_modes = [
        G1Node::WorkspaceDocLive,
        G1Node::WorkspaceDocRaw,
        G1Node::WorkspaceDocReadOnly,
        G1Node::WorkspaceUtility,
        G1Node::WorkspaceSettings,
    ];
    let overlays = [
        None,
        Some(OverlayKind::FindBar),
        Some(OverlayKind::CommandPalette),
        Some(OverlayKind::UnsavedPrompt),
    ];

    for g1 in g1_modes {
        for overlay in overlays {
            for agent_locked in [false, true] {
                let mut state = ProductState {
                    g1,
                    g5: if agent_locked {
                        G5Node::ReadOnlyLocked
                    } else {
                        G5Node::IdleWritable
                    },
                    g6: PluginLifecycleNode::Executing,
                    ..ProductState::default()
                };
                if let Some(kind) = overlay {
                    state.g2.set(kind, true);
                }

                // User edit and plugin commit MUST obey identical G1 + G2 write gate.
                let expected_writable = state.doc_write_allowed();
                let mut s_user = state;
                let u_out = step_product(&mut s_user, ProductEvent::UserEditDoc, None).unwrap();
                assert_eq!(u_out.allowed, expected_writable);
                assert_eq!(u_out.mutated_s1, expected_writable);

                let mut s_plugin = state;
                let p_out =
                    step_product(&mut s_plugin, ProductEvent::G6CommitDocWrite, None).unwrap();
                assert_eq!(p_out.allowed, expected_writable);
                assert_eq!(p_out.mutated_s1, expected_writable);

                // Agent write MUST obey G5::ReadOnlyLocked independently of G1/G2.
                let mut s_agent = state;
                let a_out = step_product(
                    &mut s_agent,
                    ProductEvent::G5(G5Event::AgentAutoApply),
                    None,
                )
                .unwrap();
                assert_eq!(a_out.allowed, !agent_locked);
                assert_eq!(a_out.mutated_s1, !agent_locked);
            }
        }
    }

    // Mounting a blocking overlay during active IME or drag autoscroll MUST clean up G3.
    for g3_setup in [
        vec![ProductEvent::G3(G3Event::ImePreedit)],
        vec![
            ProductEvent::G3(G3Event::PointerDown),
            ProductEvent::G3(G3Event::EnterViewportEdge),
        ],
    ] {
        let mut state = ProductState::default();
        for ev in g3_setup {
            step_product(&mut state, ev, None).unwrap();
        }
        step_product(
            &mut state,
            ProductEvent::G2Mount(OverlayKind::UnsavedPrompt),
            None,
        )
        .unwrap();
        assert!(!state.marked_range_active);
        assert!(!state.autoscroll_active);
        assert!(!state.pointer_gesture_active);
        assert!(matches!(state.g3, G3Node::Idle | G3Node::ImeCancelledDrain));
    }
}

#[test]
fn layer4_delta_debugging_shrinker_minimizes_noisy_240_step_failure_to_exact_trigger() {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Op {
        Noise(u8),
        Arm,
        Mutate,
        Crash,
    }

    // Build a 240-step trace hiding the 3-step ordered fault trigger [Arm, Mutate, Crash].
    let mut trace = Vec::with_capacity(240);
    for i in 0..240u16 {
        let op = match i {
            42 => Op::Arm,
            119 => Op::Mutate,
            197 => Op::Crash,
            _ => Op::Noise((i % 13) as u8),
        };
        trace.push(op);
    }

    let reproduces = |seq: &[Op]| -> bool {
        let mut stage = 0u8;
        for &op in seq {
            match (stage, op) {
                (0, Op::Arm) => stage = 1,
                (1, Op::Mutate) => stage = 2,
                (2, Op::Crash) => return true,
                _ => {}
            }
        }
        false
    };

    assert!(reproduces(&trace));
    let minimal = shrink_minimal(&trace, 200, reproduces);
    assert_eq!(minimal, vec![Op::Arm, Op::Mutate, Op::Crash]);
}

fn env_seed_salt() -> u64 {
    std::env::var("PICA_SEED")
        .ok()
        .and_then(|s| {
            let t = s.trim();
            t.strip_prefix("0x")
                .or_else(|| t.strip_prefix("0X"))
                .and_then(|h| u64::from_str_radix(h, 16).ok())
                .or_else(|| t.parse::<u64>().ok())
        })
        .unwrap_or(0)
}
