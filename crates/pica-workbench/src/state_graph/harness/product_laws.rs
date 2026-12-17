//! Cross-graph invariant verification and `G6` plugin transitions for
//! [`super::product::ProductState`] (`#573`).

use super::super::g2_runtime::{OverlayKind, check_doc_write_allowed};
use super::super::g3_runtime::G3Node;
use super::super::g4_runtime::G4Node;
use super::super::g5_runtime::{G5Event, G5Node};
use super::super::plugin_graph::{PluginLifecycleNode, record_plugin_transition};
use super::super::{StoreAccess, StoreId, StoreOp, TransitionTrace};
use super::product::{
    ProductEvent, ProductState, ProductStepOutcome, bump_g4_on_s1_mutation,
    cancel_active_g3_on_interruption,
};

pub(super) fn verify_product_invariants(
    before: &ProductState,
    after: &ProductState,
    event: ProductEvent,
) -> Result<(), String> {
    let is_user_or_plugin_write = matches!(
        event,
        ProductEvent::UserEditDoc
            | ProductEvent::G3(
                super::super::g3_runtime::G3Event::ImeCommit
                    | super::super::g3_runtime::G3Event::EditTableCell
            )
            | ProductEvent::G6CommitDocWrite
    );
    if is_user_or_plugin_write && !before.doc_write_allowed() && after.s1_rev != before.s1_rev {
        return Err(format!(
            "Law 1 violated: S1 mutated under blocked write context {:?} on {event:?}",
            before.write_context()
        ));
    }
    if after.g3 != G3Node::ImeComposing && after.marked_range_active {
        return Err(format!(
            "Law 2 violated: marked_range_active leaked in g3={:?}",
            after.g3
        ));
    }
    if after.g3 != G3Node::DragAutoscrolling && after.autoscroll_active {
        return Err(format!(
            "Law 2 violated: autoscroll_active leaked in g3={:?}",
            after.g3
        ));
    }
    if !matches!(
        after.g3,
        G3Node::PointerSelecting | G3Node::DragAutoscrolling
    ) && after.pointer_gesture_active
    {
        return Err(format!(
            "Law 2 violated: pointer_gesture_active leaked in g3={:?}",
            after.g3
        ));
    }
    if !after.doc_write_allowed()
        && matches!(after.g3, G3Node::ImeComposing | G3Node::TableCellEditing)
    {
        return Err(format!(
            "Law 2 violated: edit gesture {:?} survived blocked state (g1={:?}, g2={})",
            after.g3,
            after.g1,
            after.g2.active_g2_node()
        ));
    }
    if before.g5 == G5Node::ReadOnlyLocked
        && matches!(
            event,
            ProductEvent::G5(
                G5Event::AgentInlineEdit | G5Event::AgentQueueProposal | G5Event::AgentAutoApply
            )
        )
        && (after.s1_rev != before.s1_rev || after.s5_sidecar_rev != before.s5_sidecar_rev)
    {
        return Err(format!(
            "Law 3 violated: Agent mutated S1/S5 while G5::ReadOnlyLocked on {event:?}"
        ));
    }
    if matches!(after.g4, G4Node::DiskConflict | G4Node::SaveFailed) && !after.s3_draft_active {
        return Err(format!(
            "Law 4 violated: recovery draft missing while G4={:?}",
            after.g4
        ));
    }
    if after.g6 == PluginLifecycleNode::AwaitingApproval
        && !after.g2.is_active(OverlayKind::PluginApprovalModal)
    {
        return Err(
            "Law 5 violated: G6::AwaitingApproval active without G2::PluginApprovalModal"
                .to_owned(),
        );
    }
    if after.g6 == PluginLifecycleNode::PausedCircuitBreaker && after.plugin_strikes < 3 {
        return Err("Law 5 violated: PausedCircuitBreaker entered with < 3 strikes".to_owned());
    }
    Ok(())
}

pub(super) fn step_g6_product(
    state: &mut ProductState,
    event: ProductEvent,
    mut trace: Option<&mut TransitionTrace>,
) -> ProductStepOutcome {
    let mut allowed = false;
    let mut mutated_s1 = false;
    let log_g6 = |trace: &mut Option<&mut TransitionTrace>,
                  from: PluginLifecycleNode,
                  action: &str,
                  to: PluginLifecycleNode,
                  effects: Vec<StoreOp>,
                  denial: Option<String>| {
        if let Some(t) = trace.as_deref_mut() {
            let _ = record_plugin_transition(t, "ext.test", from, action, to, effects, denial);
        }
    };

    match event {
        ProductEvent::G6RequestApproval if state.g6 == PluginLifecycleNode::Dormant => {
            log_g6(
                &mut trace,
                PluginLifecycleNode::Dormant,
                "request_high_risk",
                PluginLifecycleNode::AwaitingApproval,
                Vec::new(),
                None,
            );
            state.g6 = PluginLifecycleNode::AwaitingApproval;
            state.g2.set(OverlayKind::PluginApprovalModal, true);
            cancel_active_g3_on_interruption(state, trace);
            allowed = true;
        }
        ProductEvent::G6ApprovePlugin if state.g6 == PluginLifecycleNode::AwaitingApproval => {
            log_g6(
                &mut trace,
                PluginLifecycleNode::AwaitingApproval,
                "approve_hash",
                PluginLifecycleNode::AwakeIdle,
                vec![StoreOp::new(StoreAccess::Write, StoreId::S6SettingsSession)],
                None,
            );
            state.g6 = PluginLifecycleNode::AwakeIdle;
            state.g2.set(OverlayKind::PluginApprovalModal, false);
            state.s6_session_rev += 1;
            allowed = true;
        }
        ProductEvent::G6DenyPlugin if state.g6 == PluginLifecycleNode::AwaitingApproval => {
            log_g6(
                &mut trace,
                PluginLifecycleNode::AwaitingApproval,
                "deny_or_cancel",
                PluginLifecycleNode::Dormant,
                Vec::new(),
                None,
            );
            state.g6 = PluginLifecycleNode::Dormant;
            state.g2.set(OverlayKind::PluginApprovalModal, false);
            allowed = true;
        }
        ProductEvent::G6WakeLowRisk if state.g6 == PluginLifecycleNode::Dormant => {
            log_g6(
                &mut trace,
                PluginLifecycleNode::Dormant,
                "wake_low_risk",
                PluginLifecycleNode::AwakeIdle,
                Vec::new(),
                None,
            );
            state.g6 = PluginLifecycleNode::AwakeIdle;
            allowed = true;
        }
        ProductEvent::G6InvokeCommand if state.g6 == PluginLifecycleNode::AwakeIdle => {
            log_g6(
                &mut trace,
                PluginLifecycleNode::AwakeIdle,
                "invoke_command",
                PluginLifecycleNode::Executing,
                Vec::new(),
                None,
            );
            state.g6 = PluginLifecycleNode::Executing;
            allowed = true;
        }
        ProductEvent::G6CommitDocWrite if state.g6 == PluginLifecycleNode::Executing => {
            match check_doc_write_allowed(
                state.write_context(),
                "plugin:ext.test",
                "commit_tx",
                trace.as_deref_mut(),
            ) {
                Ok(()) => {
                    log_g6(
                        &mut trace,
                        PluginLifecycleNode::Executing,
                        "commit_tx",
                        PluginLifecycleNode::AwakeIdle,
                        vec![
                            StoreOp::new(StoreAccess::Write, StoreId::S1Rope),
                            StoreOp::new(StoreAccess::Write, StoreId::S7PluginKv),
                        ],
                        None,
                    );
                    state.g6 = PluginLifecycleNode::AwakeIdle;
                    state.s1_rev += 1;
                    state.s7_plugin_kv_rev += 1;
                    state.plugin_strikes = 0;
                    mutated_s1 = true;
                    allowed = true;
                    bump_g4_on_s1_mutation(state, trace);
                }
                Err(reason) => {
                    log_g6(
                        &mut trace,
                        PluginLifecycleNode::Executing,
                        "commit_tx",
                        PluginLifecycleNode::AwakeIdle,
                        Vec::new(),
                        Some(reason.to_owned()),
                    );
                    state.g6 = PluginLifecycleNode::AwakeIdle;
                }
            }
        }
        ProductEvent::G6InjectFaultStrike if state.g6 == PluginLifecycleNode::Executing => {
            state.plugin_strikes = state.plugin_strikes.saturating_add(1);
            let (action, next) = if state.plugin_strikes >= 3 {
                (
                    "trip_3_strike_breaker",
                    PluginLifecycleNode::PausedCircuitBreaker,
                )
            } else {
                ("fail_and_rollback", PluginLifecycleNode::AwakeIdle)
            };
            log_g6(
                &mut trace,
                PluginLifecycleNode::Executing,
                action,
                next,
                Vec::new(),
                None,
            );
            state.g6 = next;
            allowed = true;
        }
        ProductEvent::G6ResetBreaker if state.g6 == PluginLifecycleNode::PausedCircuitBreaker => {
            log_g6(
                &mut trace,
                PluginLifecycleNode::PausedCircuitBreaker,
                "reset_breaker",
                PluginLifecycleNode::Dormant,
                Vec::new(),
                None,
            );
            state.g6 = PluginLifecycleNode::Dormant;
            state.plugin_strikes = 0;
            allowed = true;
        }
        ProductEvent::G6ToggleEnabled => match state.g6 {
            PluginLifecycleNode::Disabled => {
                log_g6(
                    &mut trace,
                    PluginLifecycleNode::Disabled,
                    "enable_plugin",
                    PluginLifecycleNode::Dormant,
                    vec![StoreOp::new(StoreAccess::Write, StoreId::S6SettingsSession)],
                    None,
                );
                state.g6 = PluginLifecycleNode::Dormant;
                state.s6_session_rev += 1;
                allowed = true;
            }
            PluginLifecycleNode::Dormant
            | PluginLifecycleNode::AwakeIdle
            | PluginLifecycleNode::PausedCircuitBreaker => {
                log_g6(
                    &mut trace,
                    state.g6,
                    "disable_plugin",
                    PluginLifecycleNode::Disabled,
                    Vec::new(),
                    None,
                );
                state.g6 = PluginLifecycleNode::Disabled;
                state.plugin_strikes = 0;
                allowed = true;
            }
            _ => {}
        },
        _ => {}
    }

    ProductStepOutcome {
        allowed,
        mutated_s1,
    }
}
