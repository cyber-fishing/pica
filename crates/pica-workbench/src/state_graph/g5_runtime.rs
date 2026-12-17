//! Production Sans-IO runtime engine for `G5` (Agent Collaboration, Read-Only
//! Safety Lock, Inline Review & 5-Minute Collision Expiry).
//!
//! Guarantees that `ReadOnlyLocked` rejects all Agent write events and that
//! entering `CollisionAlertActive` always emits `ScheduleCollisionExpiryWake5m`
//! (`#535`).

use super::{
    StoreAccess, StoreId, StoreOp, SubgraphId, TransitionEntry, TransitionOutcome, TransitionTrace,
};

/// Canonical `G5` node mirroring [`super::catalog::g5_agent_review_spec`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum G5Node {
    /// Agent collaboration writable according to configured MCP write mode.
    #[default]
    IdleWritable,
    /// Agent Read-Only Safety Lock engaged (all CLI/MCP mutations rejected).
    ReadOnlyLocked,
    /// Live in-memory `inline-review` hunks awaiting Keep / Revert.
    InlineReviewPending,
    /// Risk-ranked proposals queued in Review Center (`review-required`).
    ReviewRequiredQueued,
    /// Multi-agent collision banner visible with 5-minute auto-expiry wake.
    CollisionAlertActive,
}

impl G5Node {
    /// All 5 `G5` node variants.
    pub const ALL: [Self; 5] = [
        Self::IdleWritable,
        Self::ReadOnlyLocked,
        Self::InlineReviewPending,
        Self::ReviewRequiredQueued,
        Self::CollisionAlertActive,
    ];

    /// Matching node ID inside `G5` spec.
    #[must_use]
    pub const fn g5_node_id(self) -> &'static str {
        match self {
            Self::IdleWritable => "IdleWritable",
            Self::ReadOnlyLocked => "ReadOnlyLocked",
            Self::InlineReviewPending => "InlineReviewPending",
            Self::ReviewRequiredQueued => "ReviewRequiredQueued",
            Self::CollisionAlertActive => "CollisionAlertActive",
        }
    }
}

/// Event driving `G5` Agent collaboration & review transitions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum G5Event {
    /// User engaged Agent Read-Only Safety Lock.
    EngageReadOnlyLock,
    /// User released Agent Read-Only Safety Lock (restoring prior writable mode).
    ReleaseReadOnlyLock,
    /// Agent committed a live `inline-review` edit hunk.
    AgentInlineEdit,
    /// Agent queued a proposal in `review-required` mode.
    AgentQueueProposal,
    /// Agent committed directly in `auto-apply` mode.
    AgentAutoApply,
    /// User kept all pending inline-review hunks.
    KeepAll,
    /// User reverted all pending inline-review hunks.
    RevertAll,
    /// Multiple distinct agents touched the active document within the collision window.
    MultiAgentCollision,
    /// Collision banner manually dismissed or auto-expired after 5 minutes (`#535`).
    DismissOrExpire5m,
    /// User approved a queued proposal in Review Center.
    ApproveProposal,
    /// User rejected a queued proposal in Review Center.
    RejectProposal,
}

impl G5Event {
    /// Canonical action name matching `catalog::g5_agent_review_spec()`.
    #[must_use]
    pub const fn action_name(self) -> &'static str {
        match self {
            Self::EngageReadOnlyLock => "engage_readonly_lock",
            Self::ReleaseReadOnlyLock => "release_readonly_lock",
            Self::AgentInlineEdit => "agent_inline_edit",
            Self::AgentQueueProposal => "agent_queue_proposal",
            Self::AgentAutoApply => "agent_auto_apply",
            Self::KeepAll => "keep_all",
            Self::RevertAll => "revert_all",
            Self::MultiAgentCollision => "multi_agent_collision",
            Self::DismissOrExpire5m => "dismiss_or_expire_5m",
            Self::ApproveProposal => "approve_proposal",
            Self::RejectProposal => "reject_proposal",
        }
    }
}

/// Declarative host side effect emitted by [`step_g5`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum G5Effect {
    /// Persist `settings.mcp.write_mode` (`S6`) and sync live `McpServer`.
    PersistAndSyncMcpMode,
    /// Schedule 5-minute `tx.wake_at` timer for collision auto-expiry (`#535`).
    ScheduleCollisionExpiryWake5m,
    /// Clear collision banner and pending expiry timer.
    ClearCollisionBanner,
    /// Clear inline review decorations once queue drains.
    ClearInlineDecorations,
    /// Persist verdict pin update into sidecar store (`S5`).
    UpdateVerdictPinStore,
}

/// Outcome returned by [`step_g5`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct G5StepResult {
    /// Resulting `G5` state node.
    pub next: G5Node,
    /// Host side effects to run.
    pub effects: Vec<G5Effect>,
    /// Data-store operations emitted by this transition.
    pub store_ops: Vec<StoreOp>,
    /// Whether the event was accepted.
    pub allowed: bool,
}

/// Executes one deterministic `G5` transition and optionally logs to `trace`.
pub fn step_g5(
    current: G5Node,
    event: G5Event,
    actor: &str,
    trace: Option<&mut TransitionTrace>,
) -> G5StepResult {
    use StoreAccess::{ScheduleTimer, Write};
    use StoreId::{S1Rope, S2DiskFile, S3RecoveryDraft, S5MediaSidecar, S6SettingsSession};

    let doc_mut_ops = || {
        vec![
            StoreOp::new(Write, S1Rope),
            StoreOp::new(ScheduleTimer, S3RecoveryDraft),
            StoreOp::new(ScheduleTimer, S2DiskFile),
        ]
    };

    let (next, effects, store_ops, denial): (G5Node, Vec<G5Effect>, Vec<StoreOp>, Option<&str>) =
        match (current, event) {
            (G5Node::IdleWritable, G5Event::EngageReadOnlyLock) => (
                G5Node::ReadOnlyLocked,
                vec![G5Effect::PersistAndSyncMcpMode],
                vec![StoreOp::new(Write, S6SettingsSession)],
                None,
            ),
            (G5Node::ReadOnlyLocked, G5Event::ReleaseReadOnlyLock) => (
                G5Node::IdleWritable,
                vec![G5Effect::PersistAndSyncMcpMode],
                vec![StoreOp::new(Write, S6SettingsSession)],
                None,
            ),
            (
                G5Node::ReadOnlyLocked,
                G5Event::AgentInlineEdit | G5Event::AgentQueueProposal | G5Event::AgentAutoApply,
            ) => (
                G5Node::ReadOnlyLocked,
                Vec::new(),
                Vec::new(),
                Some("agent read-only safety lock is engaged"),
            ),
            (G5Node::IdleWritable, G5Event::AgentInlineEdit) => {
                (G5Node::InlineReviewPending, Vec::new(), doc_mut_ops(), None)
            }
            (G5Node::IdleWritable, G5Event::AgentQueueProposal) => (
                G5Node::ReviewRequiredQueued,
                vec![G5Effect::UpdateVerdictPinStore],
                vec![StoreOp::new(Write, S5MediaSidecar)],
                None,
            ),
            (G5Node::IdleWritable, G5Event::AgentAutoApply) => {
                (G5Node::IdleWritable, Vec::new(), doc_mut_ops(), None)
            }
            (G5Node::InlineReviewPending, G5Event::KeepAll) => (
                G5Node::IdleWritable,
                vec![G5Effect::ClearInlineDecorations],
                Vec::new(),
                None,
            ),
            (G5Node::InlineReviewPending, G5Event::RevertAll) => (
                G5Node::IdleWritable,
                vec![G5Effect::ClearInlineDecorations],
                doc_mut_ops(),
                None,
            ),
            (G5Node::InlineReviewPending, G5Event::MultiAgentCollision) => (
                G5Node::CollisionAlertActive,
                vec![G5Effect::ScheduleCollisionExpiryWake5m],
                Vec::new(),
                None,
            ),
            (G5Node::CollisionAlertActive, G5Event::DismissOrExpire5m) => (
                G5Node::InlineReviewPending,
                vec![G5Effect::ClearCollisionBanner],
                Vec::new(),
                None,
            ),
            (G5Node::ReviewRequiredQueued, G5Event::ApproveProposal) => (
                G5Node::IdleWritable,
                vec![G5Effect::UpdateVerdictPinStore],
                vec![
                    StoreOp::new(Write, S1Rope),
                    StoreOp::new(Write, S5MediaSidecar),
                ],
                None,
            ),
            (G5Node::ReviewRequiredQueued, G5Event::RejectProposal) => (
                G5Node::IdleWritable,
                vec![G5Effect::UpdateVerdictPinStore],
                vec![StoreOp::new(Write, S5MediaSidecar)],
                None,
            ),
            _ => (
                current,
                Vec::new(),
                Vec::new(),
                Some("event not permitted in current G5 node"),
            ),
        };

    let allowed = denial.is_none();
    if let Some(t) = trace {
        t.record(TransitionEntry {
            subgraph: SubgraphId::G5AgentReview,
            actor: actor.to_owned(),
            from_node: current.g5_node_id().to_owned(),
            action: event.action_name().to_owned(),
            to_node: next.g5_node_id().to_owned(),
            outcome: match denial {
                None => TransitionOutcome::Allowed,
                Some(reason) => TransitionOutcome::Denied(reason.to_owned()),
            },
            effects: if allowed {
                store_ops.clone()
            } else {
                Vec::new()
            },
        });
    }

    G5StepResult {
        next,
        effects,
        store_ops,
        allowed,
    }
}
