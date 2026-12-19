//! Coupled 6-subgraph (`G1 × G2 × G3 × G4 × G5 × G6`) Sans-IO oracle enforcing
//! all cross-graph write-gate, cleanup, persistence, lock, and circuit-breaker
//! laws (`#573`).

use super::super::g1_runtime::{G1Node, record_g1_transition, surface_switch_action};
use super::super::g2_runtime::{
    ActiveOverlaySet, HostWriteContext, OverlayKeyInput, OverlayKeyResolution, OverlayKind,
    check_doc_write_allowed, resolve_overlay_key,
};
use super::super::g3_runtime::{G3Cleanup, G3Event, G3Node, step_g3};
use super::super::g4_runtime::{G4Effect, G4Event, G4Node, step_g4};
use super::super::g5_runtime::{G5Event, G5Node, step_g5};
use super::super::plugin_graph::{PluginLifecycleNode, record_plugin_transition};
use super::super::{StoreAccess, StoreId, TransitionTrace};
use super::product_laws::{step_g6_product, verify_product_invariants};

/// Coupled 6-subgraph (`G1 × G2 × G3 × G4 × G5 × G6`) Sans-IO state + abstract
/// data-store truth (`S1..S8`) for L2 cross-graph product verification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProductState {
    /// Active window session / primary surface / projection (`G1`).
    pub g1: G1Node,
    /// Mounted overlay bitset (`G2`).
    pub g2: ActiveOverlaySet,
    /// Editor micro-interaction lifecycle (`G3`).
    pub g3: G3Node,
    /// Active document persistence & conflict lifecycle (`G4`).
    pub g4: G4Node,
    /// Agent collaboration, read-only lock, and review lifecycle (`G5`).
    pub g5: G5Node,
    /// Representative external plugin lifecycle (`G6`).
    pub g6: PluginLifecycleNode,
    /// Whether `G3::ImeComposing` currently has an active `marked_range`.
    pub marked_range_active: bool,
    /// Whether `G3::ImeCancelledDrain` armed zombie-commit suppression.
    pub zombie_commit_armed: bool,
    /// Whether `G3` pointer drag gesture is active.
    pub pointer_gesture_active: bool,
    /// Whether `G3` edge autoscroll timer is active.
    pub autoscroll_active: bool,
    /// Monotonic `S1` (`Rope`) revision counter.
    pub s1_rev: u64,
    /// Last persisted `S2` (`DiskFile`) revision counter.
    pub s2_disk_rev: u64,
    /// Whether an `S3` crash-recovery draft exists for unsaved edits.
    pub s3_draft_active: bool,
    /// Count of committed `S4` local history snapshots.
    pub s4_history_commits: u64,
    /// Monotonic `S5` sidecar/verdict revision counter.
    pub s5_sidecar_rev: u64,
    /// Monotonic `S6` settings/session revision counter.
    pub s6_session_rev: u64,
    /// Monotonic `S7` plugin KV store revision counter.
    pub s7_plugin_kv_rev: u64,
    /// Consecutive plugin failures leading to the 3-strike circuit breaker.
    pub plugin_strikes: u8,
}

impl Default for ProductState {
    fn default() -> Self {
        Self {
            g1: G1Node::WorkspaceDocLive,
            g2: ActiveOverlaySet::empty(),
            g3: G3Node::Idle,
            g4: G4Node::Clean,
            g5: G5Node::IdleWritable,
            g6: PluginLifecycleNode::Dormant,
            marked_range_active: false,
            zombie_commit_armed: false,
            pointer_gesture_active: false,
            autoscroll_active: false,
            s1_rev: 1,
            s2_disk_rev: 1,
            s3_draft_active: false,
            s4_history_commits: 0,
            s5_sidecar_rev: 0,
            s6_session_rev: 0,
            s7_plugin_kv_rev: 0,
            plugin_strikes: 0,
        }
    }
}

impl ProductState {
    /// Returns the unified `G1 + G2` write context for `S1` (`Rope`) gating.
    #[must_use]
    pub const fn write_context(&self) -> HostWriteContext {
        let surface_is_document = matches!(
            self.g1,
            G1Node::WorkspaceDocLive
                | G1Node::WorkspaceDocRaw
                | G1Node::WorkspaceDocReadOnly
                | G1Node::SingleFileDoc
                | G1Node::QuickNoteInbox
        );
        HostWriteContext {
            surface_is_document,
            projection_read_only: matches!(self.g1, G1Node::WorkspaceDocReadOnly),
            overlays: self.g2,
        }
    }

    /// Returns `true` when `G1 + G2` currently permit `Write(S1Rope)`.
    #[must_use]
    pub fn doc_write_allowed(&self) -> bool {
        self.g1.allows_doc_write() && !self.g2.blocks_editor_input()
    }

    /// Counts how many subgraphs are simultaneously in non-resting states.
    #[must_use]
    pub fn compound_depth(&self) -> u8 {
        u8::from(self.g1 != G1Node::WorkspaceDocLive)
            + u8::from(self.g2.topmost_floating().is_some())
            + u8::from(self.g3 != G3Node::Idle)
            + u8::from(self.g4 != G4Node::Clean)
            + u8::from(self.g5 != G5Node::IdleWritable)
            + u8::from(self.g6 != PluginLifecycleNode::Dormant)
    }

    /// Sub-stage-enriched state fingerprint used by [`super::CoverageGuidedScheduler`]
    /// so deep multi-step preconditions explore naturally without magic op weights.
    #[must_use]
    pub fn fingerprint(&self) -> String {
        format!(
            "{}|{}|{}|{}|{}|{}|ov={}|st={}|s3={}",
            self.g1.g1_node_id(),
            self.g2.active_g2_node(),
            self.g3.g3_node_id(),
            self.g4.g4_node_id(),
            self.g5.g5_node_id(),
            self.g6.g6_node_id(),
            self.g2.active_count().min(3),
            self.plugin_strikes.min(3),
            u8::from(self.s3_draft_active),
        )
    }
}

/// Closed event alphabet for coupled 6-graph (`G1`–`G6`) product verification.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ProductEvent {
    /// Switch `G1` window mode / surface / projection.
    G1Switch(G1Node),
    /// Mount a `G2` floating overlay.
    G2Mount(OverlayKind),
    /// Press unmodified `Escape` routed through `G2::resolve_overlay_key`.
    G2PressEscape,
    /// Attempt direct user document edit (`Write(S1)`).
    UserEditDoc,
    /// Drive a `G3` micro-interaction event.
    G3(G3Event),
    /// Drive a `G4` persistence/conflict/failure event.
    G4(G4Event),
    /// Drive a `G5` Agent lock / review / collision event.
    G5(G5Event),
    /// Request high-risk plugin approval (`Dormant -> AwaitingApproval` + `PluginApprovalModal`).
    G6RequestApproval,
    /// Approve plugin hash (`AwaitingApproval -> AwakeIdle`).
    G6ApprovePlugin,
    /// Deny plugin approval (`AwaitingApproval -> Dormant`).
    G6DenyPlugin,
    /// Wake low-risk plugin (`Dormant -> AwakeIdle`).
    G6WakeLowRisk,
    /// Invoke plugin command (`AwakeIdle -> Executing`).
    G6InvokeCommand,
    /// Commit plugin `Write(S1) + Write(S7)` transaction (must obey `G1 + G2` write gate).
    G6CommitDocWrite,
    /// Inject a plugin fault/timeout (rolls back; 3rd strike trips circuit breaker).
    G6InjectFaultStrike,
    /// Reset 3-strike circuit breaker (`PausedCircuitBreaker -> Dormant`).
    G6ResetBreaker,
    /// Toggle plugin enabled/disabled state.
    G6ToggleEnabled,
}

/// Outcome of one coupled [`step_product`] transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProductStepOutcome {
    /// Whether the requested action was accepted by its guard.
    pub allowed: bool,
    /// Whether `S1` (`Rope`) was mutated on this step.
    pub mutated_s1: bool,
}

pub(super) fn cancel_active_g3_on_interruption(
    state: &mut ProductState,
    trace: Option<&mut TransitionTrace>,
) {
    let cancel_ev = match state.g3 {
        G3Node::ImeComposing => Some(G3Event::ImeCancelOrBlur),
        G3Node::PointerSelecting | G3Node::DragAutoscrolling => Some(G3Event::PointerUpOrCancel),
        G3Node::TabDragging => Some(G3Event::TabDropOrCancel),
        G3Node::TableCellEditing => Some(G3Event::ExitTableOrToRaw),
        G3Node::Idle | G3Node::ImeCancelledDrain => None,
    };
    if let Some(ev) = cancel_ev {
        let res = step_g3(state.g3, ev, !state.doc_write_allowed(), trace);
        state.g3 = res.next;
        apply_g3_cleanups(state, &res.cleanups);
    }
}

fn apply_g3_cleanups(state: &mut ProductState, cleanups: &[G3Cleanup]) {
    for &c in cleanups {
        match c {
            G3Cleanup::ClearMarkedRange => state.marked_range_active = false,
            G3Cleanup::ArmZombieCommitSuppression => state.zombie_commit_armed = true,
            G3Cleanup::ClearZombieSuppression => state.zombie_commit_armed = false,
            G3Cleanup::ClearPointerGestureAndUnfreezeReveal => state.pointer_gesture_active = false,
            G3Cleanup::StopAutoscroll => state.autoscroll_active = false,
            G3Cleanup::ClearDraggingTab | G3Cleanup::CloseTableMenu => {}
        }
    }
}

fn apply_g4_effects(state: &mut ProductState, effects: &[G4Effect], saved_exact: bool) {
    for &eff in effects {
        match eff {
            G4Effect::ScheduleRecoveryTimer | G4Effect::ImmediateRecoveryRebase => {
                state.s3_draft_active = true;
            }
            G4Effect::DiscardRecoveryDraft => state.s3_draft_active = false,
            G4Effect::RecordLocalHistory => {
                state.s4_history_commits += 1;
                if saved_exact {
                    state.s2_disk_rev = state.s1_rev;
                }
            }
            _ => {}
        }
    }
}

pub(super) fn bump_g4_on_s1_mutation(
    state: &mut ProductState,
    trace: Option<&mut TransitionTrace>,
) {
    if matches!(state.g4, G4Node::Clean | G4Node::Dirty) {
        let g4 = step_g4(state.g4, G4Event::MutateDoc, "doc.md", trace);
        state.g4 = g4.next;
        apply_g4_effects(state, &g4.effects, false);
    }
}

/// Executes one coupled 6-graph transition and immediately verifies all 5
/// cross-graph safety laws.
///
/// # Errors
///
/// Returns a diagnostic message if any cross-graph invariant is violated.
pub fn step_product(
    state: &mut ProductState,
    event: ProductEvent,
    mut trace: Option<&mut TransitionTrace>,
) -> Result<ProductStepOutcome, String> {
    let before = *state;
    let mut allowed = false;
    let mut mutated_s1 = false;

    match event {
        ProductEvent::G1Switch(target) => {
            if target != state.g1
                && let Some(action) = surface_switch_action(state.g1, target)
            {
                if let Some(t) = trace.as_deref_mut() {
                    let _ = record_g1_transition(t, state.g1, action, target, Vec::new());
                }
                state.g1 = target;
                allowed = true;
                if !state.doc_write_allowed() {
                    cancel_active_g3_on_interruption(state, trace);
                }
            }
        }
        ProductEvent::G2Mount(kind) => {
            if kind != OverlayKind::PluginApprovalModal {
                state.g2.set(kind, true);
                allowed = true;
                if kind.blocks_editor_input() {
                    cancel_active_g3_on_interruption(state, trace);
                }
            }
        }
        ProductEvent::G2PressEscape => {
            let input = OverlayKeyInput {
                is_escape: true,
                is_plain_escape: true,
                ..OverlayKeyInput::default()
            };
            let dismissed = match resolve_overlay_key(state.g2, input) {
                OverlayKeyResolution::CloseOverlay { kind, .. } => Some(kind),
                OverlayKeyResolution::DelegateToMountedOverlay { owner } => Some(owner),
                _ => None,
            };
            if let Some(kind) = dismissed {
                state.g2.set(kind, false);
                allowed = true;
                if kind == OverlayKind::PluginApprovalModal
                    && state.g6 == PluginLifecycleNode::AwaitingApproval
                {
                    if let Some(t) = trace.as_deref_mut() {
                        let _ = record_plugin_transition(
                            t,
                            "ext.test",
                            PluginLifecycleNode::AwaitingApproval,
                            "deny_or_cancel",
                            PluginLifecycleNode::Dormant,
                            Vec::new(),
                            None,
                        );
                    }
                    state.g6 = PluginLifecycleNode::Dormant;
                }
            }
        }
        ProductEvent::UserEditDoc => {
            if check_doc_write_allowed(
                state.write_context(),
                "user",
                "edit_doc",
                trace.as_deref_mut(),
            )
            .is_ok()
            {
                state.s1_rev += 1;
                mutated_s1 = true;
                allowed = true;
                bump_g4_on_s1_mutation(state, trace);
            }
        }
        ProductEvent::G3(g3_ev) => {
            let res = step_g3(
                state.g3,
                g3_ev,
                !state.doc_write_allowed(),
                trace.as_deref_mut(),
            );
            state.g3 = res.next;
            apply_g3_cleanups(state, &res.cleanups);
            if res.allowed {
                match state.g3 {
                    G3Node::ImeComposing => state.marked_range_active = true,
                    G3Node::PointerSelecting => state.pointer_gesture_active = true,
                    G3Node::DragAutoscrolling => {
                        state.pointer_gesture_active = true;
                        state.autoscroll_active = true;
                    }
                    _ => {}
                }
            }
            allowed = res.allowed;
            if res
                .store_ops
                .iter()
                .any(|op| op.access == StoreAccess::Write && op.store == StoreId::S1Rope)
            {
                state.s1_rev += 1;
                mutated_s1 = true;
                bump_g4_on_s1_mutation(state, trace);
            }
        }
        ProductEvent::G4(g4_ev) => {
            if g4_ev == G4Event::MutateDoc && !state.doc_write_allowed() {
                let _ = check_doc_write_allowed(state.write_context(), "user", "mutate_doc", trace);
            } else {
                let res = step_g4(state.g4, g4_ev, "doc.md", trace);
                allowed = res.allowed;
                if res.allowed {
                    state.g4 = res.next;
                    apply_g4_effects(state, &res.effects, g4_ev == G4Event::SavedExact);
                    if g4_ev == G4Event::MutateDoc {
                        state.s1_rev += 1;
                        mutated_s1 = true;
                    } else if matches!(g4_ev, G4Event::DiskReload | G4Event::ReloadDisk) {
                        state.s1_rev = state.s2_disk_rev;
                        mutated_s1 = true;
                    } else if g4_ev == G4Event::DiscardChanges {
                        state.s1_rev = state.s2_disk_rev;
                    } else if matches!(g4_ev, G4Event::DiskChanged | G4Event::IoError) {
                        state.s3_draft_active = true;
                    }
                }
            }
        }
        ProductEvent::G5(g5_ev) => {
            let res = step_g5(state.g5, g5_ev, "agent", trace.as_deref_mut());
            allowed = res.allowed;
            if res.allowed {
                state.g5 = res.next;
                for op in &res.store_ops {
                    if op.access == StoreAccess::Write {
                        match op.store {
                            StoreId::S1Rope => {
                                state.s1_rev += 1;
                                mutated_s1 = true;
                                bump_g4_on_s1_mutation(state, trace.as_deref_mut());
                            }
                            StoreId::S5MediaSidecar => state.s5_sidecar_rev += 1,
                            StoreId::S6SettingsSession => state.s6_session_rev += 1,
                            _ => {}
                        }
                    }
                }
            }
        }
        _ => {
            let out = step_g6_product(state, event, trace);
            allowed = out.allowed;
            mutated_s1 = out.mutated_s1;
        }
    }

    verify_product_invariants(&before, state, event)?;
    Ok(ProductStepOutcome {
        allowed,
        mutated_s1,
    })
}

/// Proves bounded global recovery (`No-Trap`) from any reachable 6-graph
/// [`ProductState`] back to `G2 == BaseSurface`, `G3 == Idle`, and
/// `G5 != CollisionAlertActive` within `<= 32` steps.
///
/// # Errors
///
/// Returns an error if any step violates cross-graph invariants or if the
/// product state fails to unwind within the step bound.
pub fn recover_product_to_safe_base(
    state: &mut ProductState,
    mut trace: Option<&mut TransitionTrace>,
) -> Result<usize, String> {
    let mut steps = 0usize;

    for _ in 0..32 {
        if state.g2.topmost_floating().is_none() {
            break;
        }
        let outcome = step_product(state, ProductEvent::G2PressEscape, trace.as_deref_mut())?;
        steps += 1;
        if !outcome.allowed {
            break;
        }
    }

    for _ in 0..2 {
        let ev = match state.g3 {
            G3Node::Idle => break,
            G3Node::ImeComposing => ProductEvent::G3(G3Event::ImeCancelOrBlur),
            G3Node::ImeCancelledDrain => ProductEvent::G3(G3Event::ConsumeStaleCommit),
            G3Node::PointerSelecting | G3Node::DragAutoscrolling => {
                ProductEvent::G3(G3Event::PointerUpOrCancel)
            }
            G3Node::TabDragging => ProductEvent::G3(G3Event::TabDropOrCancel),
            G3Node::TableCellEditing => ProductEvent::G3(G3Event::ExitTableOrToRaw),
        };
        let _ = step_product(state, ev, trace.as_deref_mut())?;
        steps += 1;
    }

    if state.g5 == G5Node::CollisionAlertActive {
        let _ = step_product(state, ProductEvent::G5(G5Event::DismissOrExpire5m), trace)?;
        steps += 1;
    }

    if state.g2.active_g2_node() != "BaseSurface" {
        return Err(format!(
            "bounded recovery failed to unwind G2 (stuck at {})",
            state.g2.active_g2_node()
        ));
    }
    if state.g3 != G3Node::Idle {
        return Err(format!(
            "bounded recovery failed to unwind G3 (stuck at {:?})",
            state.g3
        ));
    }
    if state.g5 == G5Node::CollisionAlertActive {
        return Err("bounded recovery failed to clear G5 CollisionAlertActive".to_owned());
    }
    Ok(steps)
}
