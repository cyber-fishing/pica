//! Production runtime engine for `G3` (Editor Micro-Interaction Lifecycle).
//!
//! Governs IME composition & zombie-commit suppression, pointer drag selection,
//! viewport-edge autoscroll, tab drag, and Live 2D table editing, guaranteeing
//! every exit path emits its mandatory [`G3Cleanup`] checklist (`#550`, `#552`).

use super::{
    StoreAccess, StoreId, StoreOp, SubgraphId, TransitionEntry, TransitionOutcome, TransitionTrace,
};

/// Canonical `G3` node mirroring [`super::catalog::g3_editor_interaction_spec`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum G3Node {
    /// Resting editor state with no active gesture or IME composition.
    #[default]
    Idle,
    /// Active IME preedit; smart-pair auto-close and autosave are frozen.
    ImeComposing,
    /// Internally cancelled IME composition awaiting one stale `Ime::Commit` drain.
    ImeCancelledDrain,
    /// Primary pointer press/drag selection inside the editor column.
    PointerSelecting,
    /// Pointer drag moved outside the document viewport; timer drives autoscroll.
    DragAutoscrolling,
    /// Active tab drag across dock slots.
    TabDragging,
    /// Active Live WYSIWYG 2D table cell editing.
    TableCellEditing,
}

impl G3Node {
    /// All 7 `G3` node variants.
    pub const ALL: [Self; 7] = [
        Self::Idle,
        Self::ImeComposing,
        Self::ImeCancelledDrain,
        Self::PointerSelecting,
        Self::DragAutoscrolling,
        Self::TabDragging,
        Self::TableCellEditing,
    ];

    /// Matching node ID inside `G3` spec.
    #[must_use]
    pub const fn g3_node_id(self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::ImeComposing => "ImeComposing",
            Self::ImeCancelledDrain => "ImeCancelledDrain",
            Self::PointerSelecting => "PointerSelecting",
            Self::DragAutoscrolling => "DragAutoscrolling",
            Self::TabDragging => "TabDragging",
            Self::TableCellEditing => "TableCellEditing",
        }
    }
}

/// Input event driving `G3` micro-interaction transitions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum G3Event {
    /// Non-empty IME preedit update arrived.
    ImePreedit,
    /// Platform IME committed composed text.
    ImeCommit,
    /// Host internally cancelled composition (blur, tab/split switch, Esc, read-only).
    ImeCancelOrBlur,
    /// Stale `Ime::Commit` flushed after internal cancellation was swallowed.
    ConsumeStaleCommit,
    /// Next clean input cleared pending zombie-commit suppression.
    NextCleanInput,
    /// Primary pointer press started inside editor column.
    PointerDown,
    /// Dragged pointer crossed outside document scroll viewport.
    EnterViewportEdge,
    /// Dragged pointer returned inside document scroll viewport.
    ReturnInsideViewport,
    /// Pointer released, cancelled, blurred, or interrupted by modal/keyboard.
    PointerUpOrCancel,
    /// Tab drag initiated.
    TabDragStart,
    /// Tab dropped or drag cancelled (`Phase::Up` / `.cancelled()`).
    TabDropOrCancel,
    /// Caret entered a Live 2D table cell.
    EnterTableCell,
    /// User edited inside a Live 2D table cell.
    EditTableCell,
    /// Caret left table or document switched out of Live mode.
    ExitTableOrToRaw,
}

impl G3Event {
    /// Canonical action name matching `catalog::g3_editor_interaction_spec()`.
    #[must_use]
    pub const fn action_name(self) -> &'static str {
        match self {
            Self::ImePreedit => "ime_preedit",
            Self::ImeCommit => "ime_commit",
            Self::ImeCancelOrBlur => "ime_cancel_or_blur",
            Self::ConsumeStaleCommit => "consume_stale_commit",
            Self::NextCleanInput => "next_clean_input",
            Self::PointerDown => "pointer_down",
            Self::EnterViewportEdge => "enter_viewport_edge",
            Self::ReturnInsideViewport => "return_inside_viewport",
            Self::PointerUpOrCancel => "pointer_up_or_cancel",
            Self::TabDragStart => "tab_drag_start",
            Self::TabDropOrCancel => "drop_or_cancel",
            Self::EnterTableCell => "enter_table_cell",
            Self::EditTableCell => "edit_cell",
            Self::ExitTableOrToRaw => "exit_table_or_to_raw",
        }
    }
}

/// Mandatory `OnExit` cleanup effect emitted by [`step_g3`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum G3Cleanup {
    /// Clear `PaneState::marked_range`.
    ClearMarkedRange,
    /// Arm `ime_cancelled_waiting_reset` to swallow one stale `Ime::Commit`.
    ArmZombieCommitSuppression,
    /// Clear `ime_cancelled_waiting_reset`.
    ClearZombieSuppression,
    /// Clear `pointer_pressing`, `pointer_anchor`, and `pointer_reveal_frozen`.
    ClearPointerGestureAndUnfreezeReveal,
    /// Stop `pointer_drag_scroll` autoscroll timer.
    StopAutoscroll,
    /// Clear `dragging_tab`.
    ClearDraggingTab,
    /// Close floating table operations menu.
    CloseTableMenu,
}

/// Outcome returned by [`step_g3`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct G3StepResult {
    /// Resulting `G3` state node.
    pub next: G3Node,
    /// Required `OnExit` cleanups that the UI host must ensure ran.
    pub cleanups: Vec<G3Cleanup>,
    /// Store operations emitted on this transition.
    pub store_ops: Vec<StoreOp>,
    /// Whether the transition was accepted (`false` when rejected by guard).
    pub allowed: bool,
}

/// Executes one deterministic `G3` micro-interaction transition and optionally
/// appends a structured trace entry.
pub fn step_g3(
    current: G3Node,
    event: G3Event,
    read_only: bool,
    trace: Option<&mut TransitionTrace>,
) -> G3StepResult {
    let write_doc_ops = || {
        vec![
            StoreOp::new(StoreAccess::Write, StoreId::S1Rope),
            StoreOp::new(StoreAccess::ScheduleTimer, StoreId::S3RecoveryDraft),
            StoreOp::new(StoreAccess::ScheduleTimer, StoreId::S2DiskFile),
        ]
    };

    let (next, cleanups, store_ops, denial): (G3Node, Vec<G3Cleanup>, Vec<StoreOp>, Option<&str>) =
        match (current, event) {
            (G3Node::Idle, G3Event::ImePreedit) if read_only => (
                current,
                Vec::new(),
                Vec::new(),
                Some("read-only forbids IME preedit"),
            ),
            (G3Node::Idle, G3Event::ImePreedit) => {
                (G3Node::ImeComposing, Vec::new(), Vec::new(), None)
            }
            (G3Node::ImeComposing, G3Event::ImeCommit) if read_only => (
                G3Node::ImeCancelledDrain,
                vec![
                    G3Cleanup::ClearMarkedRange,
                    G3Cleanup::ArmZombieCommitSuppression,
                ],
                Vec::new(),
                Some("read-only forbids IME commit"),
            ),
            (G3Node::ImeComposing, G3Event::ImeCommit) => (
                G3Node::Idle,
                vec![G3Cleanup::ClearMarkedRange],
                write_doc_ops(),
                None,
            ),
            (G3Node::ImeComposing, G3Event::ImeCancelOrBlur) => (
                G3Node::ImeCancelledDrain,
                vec![
                    G3Cleanup::ClearMarkedRange,
                    G3Cleanup::ArmZombieCommitSuppression,
                ],
                Vec::new(),
                None,
            ),
            (G3Node::ImeCancelledDrain, G3Event::ConsumeStaleCommit)
            | (G3Node::ImeCancelledDrain, G3Event::NextCleanInput) => (
                G3Node::Idle,
                vec![G3Cleanup::ClearZombieSuppression],
                Vec::new(),
                None,
            ),
            (G3Node::Idle, G3Event::PointerDown) => {
                (G3Node::PointerSelecting, Vec::new(), Vec::new(), None)
            }
            (G3Node::PointerSelecting, G3Event::EnterViewportEdge) => {
                (G3Node::DragAutoscrolling, Vec::new(), Vec::new(), None)
            }
            (G3Node::PointerSelecting, G3Event::PointerUpOrCancel) => (
                G3Node::Idle,
                vec![G3Cleanup::ClearPointerGestureAndUnfreezeReveal],
                Vec::new(),
                None,
            ),
            (G3Node::DragAutoscrolling, G3Event::ReturnInsideViewport) => (
                G3Node::PointerSelecting,
                vec![G3Cleanup::StopAutoscroll],
                Vec::new(),
                None,
            ),
            (G3Node::DragAutoscrolling, G3Event::PointerUpOrCancel) => (
                G3Node::Idle,
                vec![
                    G3Cleanup::StopAutoscroll,
                    G3Cleanup::ClearPointerGestureAndUnfreezeReveal,
                ],
                Vec::new(),
                None,
            ),
            (G3Node::Idle, G3Event::TabDragStart) => {
                (G3Node::TabDragging, Vec::new(), Vec::new(), None)
            }
            (G3Node::TabDragging, G3Event::TabDropOrCancel) => (
                G3Node::Idle,
                vec![G3Cleanup::ClearDraggingTab],
                Vec::new(),
                None,
            ),
            (G3Node::Idle, G3Event::EnterTableCell) if read_only => (
                current,
                Vec::new(),
                Vec::new(),
                Some("read-only forbids table editing"),
            ),
            (G3Node::Idle, G3Event::EnterTableCell) => {
                (G3Node::TableCellEditing, Vec::new(), Vec::new(), None)
            }
            (G3Node::TableCellEditing, G3Event::EditTableCell) if read_only => (
                G3Node::Idle,
                vec![G3Cleanup::CloseTableMenu],
                Vec::new(),
                Some("read-only forbids table cell edit"),
            ),
            (G3Node::TableCellEditing, G3Event::EditTableCell) => {
                (G3Node::TableCellEditing, Vec::new(), write_doc_ops(), None)
            }
            (G3Node::TableCellEditing, G3Event::ExitTableOrToRaw) => (
                G3Node::Idle,
                vec![G3Cleanup::CloseTableMenu],
                Vec::new(),
                None,
            ),
            _ => (
                current,
                Vec::new(),
                Vec::new(),
                Some("event not permitted in current G3 node"),
            ),
        };

    let allowed = denial.is_none();
    if let Some(t) = trace {
        t.record(TransitionEntry {
            subgraph: SubgraphId::G3EditorInteraction,
            actor: "user".to_owned(),
            from_node: current.g3_node_id().to_owned(),
            action: event.action_name().to_owned(),
            to_node: next.g3_node_id().to_owned(),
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

    G3StepResult {
        next,
        cleanups,
        store_ops,
        allowed,
    }
}
