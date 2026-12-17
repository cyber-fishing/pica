//! Production Sans-IO runtime engine for `G4` (Document Persistence, Crash
//! Recovery, Disk Conflict & Staged Open — Workspace-scoped).
//!
//! Guarantees three structural invariants across all document mutation and save
//! paths (`#445`, `#472`, `#551`):
//! 1. Every `MutateDoc` transition emits both `ScheduleRecoveryTimer` and
//!    `ScheduleAutosaveTimer` (`tx.wake_at`), making silent unsaved edits impossible.
//! 2. Closing an auxiliary window during `Saving` (`CloseAuxWindow`) self-loops
//!    without dropping the workspace-wide `in_flight` write.
//! 3. `SavedWithNewerEdits` automatically returns to `Dirty` with an immediate
//!    recovery rebase and fresh autosave schedule.

use super::{
    StoreAccess, StoreId, StoreOp, SubgraphId, TransitionEntry, TransitionOutcome, TransitionTrace,
};

/// Canonical `G4` node mirroring [`super::catalog::g4_doc_persistence_spec`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum G4Node {
    /// Large file (`>= 128 KiB`) loading off-thread before tab attach.
    StagedLoading,
    /// In-memory `Rope` matches disk revision; no recovery draft pending.
    #[default]
    Clean,
    /// Unsaved edits present; recovery + autosave timers scheduled.
    Dirty,
    /// Workspace-wide atomic write in flight (survives auxiliary window close).
    Saving,
    /// External disk modification detected; autosave paused pending user choice.
    DiskConflict,
    /// Atomic write failed with IO error; recovery draft preserved for retry.
    SaveFailed,
}

impl G4Node {
    /// All 6 `G4` node variants.
    pub const ALL: [Self; 6] = [
        Self::StagedLoading,
        Self::Clean,
        Self::Dirty,
        Self::Saving,
        Self::DiskConflict,
        Self::SaveFailed,
    ];

    /// Matching node ID inside `G4` spec.
    #[must_use]
    pub const fn g4_node_id(self) -> &'static str {
        match self {
            Self::StagedLoading => "StagedLoading",
            Self::Clean => "Clean",
            Self::Dirty => "Dirty",
            Self::Saving => "Saving",
            Self::DiskConflict => "DiskConflict",
            Self::SaveFailed => "SaveFailed",
        }
    }
}

/// Input event driving one document's workspace-scoped `G4` persistence machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum G4Event {
    /// Large file (`>= 128 KiB`) queued for background staged open.
    OpenLargeDoc,
    /// Staged open finished attaching tab & view state.
    AttachComplete,
    /// Staged open cancelled before attach.
    CancelOpen,
    /// Any transaction committed to `S1` (`Rope`).
    MutateDoc,
    /// Clean document reloaded from disk watcher.
    DiskReload,
    /// Manual save or autosave timer started atomic write.
    BeginSave,
    /// Auxiliary window closed while document is saving.
    CloseAuxWindow,
    /// Atomic write finished with `S1.rev == saved_rev`.
    SavedExact,
    /// Atomic write finished while newer edits had already landed (`S1.rev > saved_rev`).
    SavedWithNewerEdits,
    /// Atomic write rejected because disk changed externally.
    DiskChanged,
    /// Atomic write failed with an IO error.
    IoError,
    /// User approved force-overwriting external disk changes (`reviewed = true`).
    ForceOverwrite,
    /// User chose to reload external disk version, discarding local edits.
    ReloadDisk,
    /// User retried a failed save.
    RetrySave,
    /// User explicitly discarded unsaved edits on close/quit.
    DiscardChanges,
}

impl G4Event {
    /// Canonical action name matching `catalog::g4_doc_persistence_spec()`.
    #[must_use]
    pub const fn action_name(self) -> &'static str {
        match self {
            Self::OpenLargeDoc => "open_large_doc",
            Self::AttachComplete => "attach_complete",
            Self::CancelOpen => "cancel_open",
            Self::MutateDoc => "mutate_doc",
            Self::DiskReload => "disk_reload",
            Self::BeginSave => "begin_save",
            Self::CloseAuxWindow => "close_aux_window",
            Self::SavedExact => "saved_exact",
            Self::SavedWithNewerEdits => "saved_with_newer_edits",
            Self::DiskChanged => "disk_changed",
            Self::IoError => "io_error",
            Self::ForceOverwrite => "force_overwrite",
            Self::ReloadDisk => "reload_disk",
            Self::RetrySave => "retry_save",
            Self::DiscardChanges => "discard_changes",
        }
    }
}

/// Declarative side effect emitted by [`step_g4`] for the UI host to execute.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum G4Effect {
    /// Schedule debounced crash-recovery draft write (`tx.wake_at`).
    ScheduleRecoveryTimer,
    /// Schedule autosave deadline (`tx.wake_at`).
    ScheduleAutosaveTimer,
    /// Immediately rebase crash-recovery draft onto newly saved disk baseline.
    ImmediateRecoveryRebase,
    /// Delete obsolete crash-recovery draft for this document.
    DiscardRecoveryDraft,
    /// Record saved snapshot into local history (`S4`) off-thread.
    RecordLocalHistory,
    /// Start non-blocking atomic disk write (`S2`).
    BeginAsyncSave,
    /// Mark document conflicted in `AutosaveController` and show conflict banner.
    MarkDiskConflict,
    /// Clear conflict/failure flags and save error banners.
    ClearConflictAndError,
    /// Record save error and keep crash-recovery draft intact.
    NotifySaveError,
    /// Apply deferred `PendingTabRestore` strictly after tab attach (`#472`).
    ApplyPendingTabRestore,
}

/// Outcome returned by [`step_g4`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct G4StepResult {
    /// Next workspace-scoped persistence state for this document.
    pub next: G4Node,
    /// Host effects that must be executed for this transition.
    pub effects: Vec<G4Effect>,
    /// Data-store operations declared by this transition.
    pub store_ops: Vec<StoreOp>,
    /// `true` when `(current, event)` is a legal `G4` transition.
    pub allowed: bool,
}

/// Advances a document's `G4` persistence machine and optionally records the
/// transition into the workspace [`TransitionTrace`].
pub fn step_g4(
    current: G4Node,
    event: G4Event,
    doc_label: &str,
    trace: Option<&mut TransitionTrace>,
) -> G4StepResult {
    use StoreAccess::{AsyncCommit, Delete, Read, ScheduleTimer, Write};
    use StoreId::{S1Rope, S2DiskFile, S3RecoveryDraft, S4HistorySync};

    let mut_ops = || {
        vec![
            StoreOp::new(Write, S1Rope),
            StoreOp::new(ScheduleTimer, S3RecoveryDraft),
            StoreOp::new(ScheduleTimer, S2DiskFile),
        ]
    };

    let (next, effects, store_ops, denial): (G4Node, Vec<G4Effect>, Vec<StoreOp>, Option<&str>) =
        match (current, event) {
            (G4Node::Clean, G4Event::OpenLargeDoc) => (
                G4Node::StagedLoading,
                Vec::new(),
                vec![StoreOp::new(Read, S2DiskFile)],
                None,
            ),
            (G4Node::StagedLoading, G4Event::AttachComplete) => (
                G4Node::Clean,
                vec![G4Effect::ApplyPendingTabRestore],
                vec![StoreOp::new(Write, S1Rope)],
                None,
            ),
            (G4Node::StagedLoading, G4Event::CancelOpen) => {
                (G4Node::Clean, Vec::new(), Vec::new(), None)
            }
            (G4Node::Clean | G4Node::Dirty, G4Event::MutateDoc) => (
                G4Node::Dirty,
                vec![
                    G4Effect::ScheduleRecoveryTimer,
                    G4Effect::ScheduleAutosaveTimer,
                ],
                mut_ops(),
                None,
            ),
            (G4Node::Clean, G4Event::DiskReload) => (
                G4Node::Clean,
                Vec::new(),
                vec![StoreOp::new(Read, S2DiskFile), StoreOp::new(Write, S1Rope)],
                None,
            ),
            (G4Node::Dirty, G4Event::BeginSave) => (
                G4Node::Saving,
                vec![G4Effect::BeginAsyncSave],
                vec![StoreOp::new(AsyncCommit, S2DiskFile)],
                None,
            ),
            (G4Node::Dirty | G4Node::SaveFailed, G4Event::DiscardChanges) => (
                G4Node::Clean,
                vec![
                    G4Effect::DiscardRecoveryDraft,
                    G4Effect::ClearConflictAndError,
                ],
                vec![StoreOp::new(Delete, S3RecoveryDraft)],
                None,
            ),
            (G4Node::Saving, G4Event::CloseAuxWindow) => {
                (G4Node::Saving, Vec::new(), Vec::new(), None)
            }
            (G4Node::Saving, G4Event::SavedExact) => (
                G4Node::Clean,
                vec![
                    G4Effect::ClearConflictAndError,
                    G4Effect::DiscardRecoveryDraft,
                    G4Effect::RecordLocalHistory,
                ],
                vec![
                    StoreOp::new(Delete, S3RecoveryDraft),
                    StoreOp::new(AsyncCommit, S4HistorySync),
                ],
                None,
            ),
            (G4Node::Saving, G4Event::SavedWithNewerEdits) => (
                G4Node::Dirty,
                vec![
                    G4Effect::ClearConflictAndError,
                    G4Effect::ImmediateRecoveryRebase,
                    G4Effect::ScheduleAutosaveTimer,
                    G4Effect::RecordLocalHistory,
                ],
                vec![
                    StoreOp::new(ScheduleTimer, S3RecoveryDraft),
                    StoreOp::new(ScheduleTimer, S2DiskFile),
                    StoreOp::new(AsyncCommit, S4HistorySync),
                ],
                None,
            ),
            (G4Node::Saving, G4Event::DiskChanged) => (
                G4Node::DiskConflict,
                vec![G4Effect::MarkDiskConflict],
                Vec::new(),
                None,
            ),
            (G4Node::Saving, G4Event::IoError) => (
                G4Node::SaveFailed,
                vec![G4Effect::NotifySaveError],
                Vec::new(),
                None,
            ),
            (G4Node::DiskConflict, G4Event::ForceOverwrite) => (
                G4Node::Saving,
                vec![G4Effect::BeginAsyncSave],
                vec![StoreOp::new(AsyncCommit, S2DiskFile)],
                None,
            ),
            (G4Node::DiskConflict, G4Event::ReloadDisk) => (
                G4Node::Clean,
                vec![
                    G4Effect::ClearConflictAndError,
                    G4Effect::DiscardRecoveryDraft,
                ],
                vec![
                    StoreOp::new(Read, S2DiskFile),
                    StoreOp::new(Write, S1Rope),
                    StoreOp::new(Delete, S3RecoveryDraft),
                ],
                None,
            ),
            (G4Node::SaveFailed, G4Event::RetrySave) => (
                G4Node::Saving,
                vec![G4Effect::BeginAsyncSave],
                vec![StoreOp::new(AsyncCommit, S2DiskFile)],
                None,
            ),
            _ => (
                current,
                Vec::new(),
                Vec::new(),
                Some("event not permitted in current G4 node"),
            ),
        };

    let allowed = denial.is_none();
    if let Some(t) = trace {
        t.record(TransitionEntry {
            subgraph: SubgraphId::G4DocPersistence,
            actor: format!("doc:{doc_label}"),
            from_node: current.g4_node_id().to_owned(),
            action: event.action_name().to_owned(),
            to_node: next.g4_node_id().to_owned(),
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

    G4StepResult {
        next,
        effects,
        store_ops,
        allowed,
    }
}
