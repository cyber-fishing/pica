//! Snapshot-based undo history with exact dirty tracking (docs §3.1, §4.3).
//!
//! Every history entry is a full [`Rope`] snapshot plus a selection. Because
//! ropes share structure, a snapshot costs O(1) to take and only the bytes an
//! edit actually touched to keep. Undo and redo swap whole snapshots, each
//! with the [`Revision`] it was created with, so comparing the current
//! revision with the saved one tells exactly whether the text is back at the
//! saved state.

use std::collections::VecDeque;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::bulk::{BulkEdit, BulkPositions};
use crate::edit::{EditSpan, InputEdit};
use crate::error::TransactionError;
use crate::rope::Rope;
use crate::selection::SelectionSet;
use crate::transaction::{Transaction, UndoPolicy};

/// Identifies one distinct text state of a document.
///
/// Every change creates a fresh revision that is never reused; undo and redo
/// return to the revision of the snapshot they restore.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct Revision(u64);

impl Revision {
    /// Wraps a raw revision number, for example one received from an MCP
    /// client as `expected_revision`.
    #[must_use]
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    /// Returns the raw revision number.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// A caller-supplied point in time, in milliseconds since an arbitrary
/// epoch. This crate never reads a clock; timestamps only decide coalescing.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct Timestamp(u64);

impl Timestamp {
    /// Creates a timestamp from milliseconds.
    #[must_use]
    pub const fn from_millis(millis: u64) -> Self {
        Self(millis)
    }

    /// Returns the timestamp in milliseconds.
    #[must_use]
    pub const fn as_millis(self) -> u64 {
        self.0
    }

    /// Returns the time from `earlier` to `self`, or `None` if `earlier` is
    /// later.
    #[must_use]
    pub fn since(self, earlier: Self) -> Option<Duration> {
        self.0.checked_sub(earlier.0).map(Duration::from_millis)
    }
}

/// Tuning knobs of an [`UndoHistory`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct HistoryConfig {
    /// Maximum number of undo steps kept; the oldest are dropped first.
    pub max_depth: usize,
    /// Longest pause between two [`UndoPolicy::Coalesce`] edits that still
    /// merges them into one undo step.
    pub coalesce_window: Duration,
}

impl HistoryConfig {
    /// The default number of undo steps.
    pub const DEFAULT_MAX_DEPTH: usize = 1000;
    /// The default coalescing window.
    pub const DEFAULT_COALESCE_WINDOW: Duration = Duration::from_millis(1000);
}

impl Default for HistoryConfig {
    fn default() -> Self {
        Self {
            max_depth: Self::DEFAULT_MAX_DEPTH,
            coalesce_window: Self::DEFAULT_COALESCE_WINDOW,
        }
    }
}

/// One text state: the text, the selection to restore with it and its
/// revision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    text: Rope,
    selection: SelectionSet,
    revision: Revision,
}

impl Snapshot {
    /// Returns the text.
    #[must_use]
    pub fn text(&self) -> &Rope {
        &self.text
    }

    /// Returns the selection: right after the change that produced this
    /// state, or right before the change that followed it.
    #[must_use]
    pub fn selection(&self) -> &SelectionSet {
        &self.selection
    }

    /// Returns the revision.
    #[must_use]
    pub fn revision(&self) -> Revision {
        self.revision
    }
}

/// A stored state plus the hull and exact coordinate spans between it and its
/// neighbour: for an undo entry the neighbour is the next newer state, for a
/// redo entry the next older one, `edit` and `forward` always map the older
/// text to the newer one, and `inverse` maps the newer text back to the older
/// one.
#[derive(Clone, Debug)]
struct Step {
    snapshot: Snapshot,
    edit: InputEdit,
    forward: Vec<EditSpan>,
    inverse: Vec<EditSpan>,
    // Oriented in the direction of the original edit on the undo stack,
    // the opposite direction on the redo stack.
    bulk: Option<BulkPositions>,
}

/// What an undo or redo did.
#[derive(Clone, Copy, Debug)]
pub struct HistoryChange<'a> {
    /// The restored state, now the current one.
    pub snapshot: &'a Snapshot,
    /// The hull mapping the text before the undo or redo to the restored
    /// text.
    pub edit: InputEdit,
    /// Exact coordinate edits for regular batches. Empty for bulk edits,
    /// which carry the same coordinates in the compressed map below.
    pub edits: &'a [EditSpan],
    /// When present, use this to preserve logical boundaries within each write.
    pub bulk: Option<&'a BulkPositions>,
}

/// The text of a document over time, with undo, redo and dirty tracking.
///
/// The history owns the current text: apply every change through
/// [`UndoHistory::apply`] and read the result from [`UndoHistory::current`].
#[derive(Clone, Debug)]
pub struct UndoHistory {
    current: Snapshot,
    /// States before `current`, oldest first.
    undo: VecDeque<Step>,
    /// States after `current`, the next one to redo last.
    redo: Vec<Step>,
    saved: Revision,
    next_revision: u64,
    config: HistoryConfig,
    /// Time of the last coalescing edit while the current step can still
    /// absorb another one.
    coalesce_from: Option<Timestamp>,
    /// Whether at least one edit was recorded since the start, the last
    /// [`UndoHistory::mark_saved`], undo or redo, so the top of `undo` is the
    /// state before the current step.
    step_open: bool,
}

impl UndoHistory {
    /// Starts a history at `text`, which is considered saved.
    #[must_use]
    pub fn new(text: Rope, selection: SelectionSet) -> Self {
        Self::with_config(text, selection, HistoryConfig::default())
    }

    /// Starts a history at `text`, which is considered saved, with custom
    /// limits.
    #[must_use]
    pub fn with_config(text: Rope, selection: SelectionSet, config: HistoryConfig) -> Self {
        let revision = Revision::default();
        Self {
            current: Snapshot {
                text,
                selection,
                revision,
            },
            undo: VecDeque::new(),
            redo: Vec::new(),
            saved: revision,
            next_revision: revision.get() + 1,
            config,
            coalesce_from: None,
            step_open: false,
        }
    }

    /// Returns the current state.
    #[must_use]
    pub fn current(&self) -> &Snapshot {
        &self.current
    }

    /// Returns the current text.
    #[must_use]
    pub fn text(&self) -> &Rope {
        &self.current.text
    }

    /// Returns the current revision.
    #[must_use]
    pub fn revision(&self) -> Revision {
        self.current.revision
    }

    /// Returns the revision that was last marked as saved.
    #[must_use]
    pub fn saved_revision(&self) -> Revision {
        self.saved
    }

    /// Returns `true` when the current text differs from the saved one.
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.current.revision != self.saved
    }

    /// Records that the current text has been saved. The next edit starts a
    /// new undo step, so undo can always return to the saved state.
    pub fn mark_saved(&mut self) {
        self.saved = self.current.revision;
        self.break_step();
    }

    /// Ends the open undo step: the next edit starts a new one, so undo can
    /// return exactly to the current text. Call it when the current text is
    /// captured for a write that records [`UndoHistory::mark_saved_at`] later.
    pub fn break_step(&mut self) {
        self.coalesce_from = None;
        self.step_open = false;
    }

    /// Records that the text of `revision` (not necessarily the current one)
    /// has been written to disk. Revisions are never reused, so edits made
    /// since stay unsaved, and returning to `revision` by undo is clean again.
    /// An unknown future revision is ignored.
    pub fn mark_saved_at(&mut self, revision: Revision) {
        if revision == self.current.revision {
            self.mark_saved();
        } else if revision.get() < self.next_revision {
            self.saved = revision;
        }
    }

    /// Returns the number of steps that can be undone.
    #[must_use]
    pub fn undo_depth(&self) -> usize {
        self.undo.len()
    }

    /// Returns the number of steps that can be redone.
    #[must_use]
    pub fn redo_depth(&self) -> usize {
        self.redo.len()
    }

    /// Applies `transaction` to the current text.
    ///
    /// `selection_before` is the committing pane's selection right before the
    /// change; it is what undo restores. A transaction whose edits are all
    /// no-ops only updates the selection. Otherwise the change gets a fresh
    /// revision and discards the redo branch, and its
    /// [`UndoPolicy`] decides whether it starts a new undo step. An
    /// [`UndoPolicy::Ignore`] change only folds into the current step when one
    /// is open, that is, when an edit was recorded since the start of the
    /// history, the last [`UndoHistory::mark_saved`], undo or redo; otherwise
    /// it behaves like [`UndoPolicy::Boundary`], so no state is ever lost. `at`
    /// is only used for coalescing.
    ///
    /// # Errors
    ///
    /// Returns a [`TransactionError`], leaving the history untouched, when
    /// `selection_before` is invalid for the current text or the transaction
    /// cannot be applied.
    pub fn apply(
        &mut self,
        transaction: &Transaction,
        selection_before: &SelectionSet,
        at: Timestamp,
    ) -> Result<Revision, TransactionError> {
        selection_before.check(&self.current.text)?;
        let (text, selection) = transaction.apply(&self.current.text, selection_before)?;
        let Some(hull) = InputEdit::covering(&transaction.edits) else {
            self.current.selection = selection;
            return Ok(self.current.revision);
        };

        let previous = self.publish(text, selection, selection_before);
        let merges = match transaction.undo_policy {
            UndoPolicy::Boundary => false,
            UndoPolicy::Coalesce => self.coalesce_from.is_some_and(|last| {
                at.since(last)
                    .is_some_and(|pause| pause <= self.config.coalesce_window)
            }),
            UndoPolicy::Ignore => self.step_open,
        };
        let spans = EditSpan::from_batch(&transaction.edits);
        if merges {
            if let Some(step) = self.undo.back_mut() {
                step.edit = step.edit.then(hull);
                // Only Ignore can merge into a bulk boundary. Compose the
                // logical edits in that case, never the coalesced writes.
                if let Some(map) = step.bulk.take() {
                    step.forward = map.expanded();
                }
                step.forward = EditSpan::compose_batches(&step.forward, &spans);
                step.inverse = EditSpan::invert_batch(&step.forward);
            }
        } else {
            let inverse = EditSpan::invert_batch(&spans);
            self.push_undo(Step {
                snapshot: previous,
                edit: hull,
                forward: spans,
                inverse,
                bulk: None,
            });
        }
        self.step_open = true;
        match transaction.undo_policy {
            UndoPolicy::Boundary => self.coalesce_from = None,
            UndoPolicy::Coalesce => self.coalesce_from = Some(at),
            UndoPolicy::Ignore => {}
        }
        Ok(self.current.revision)
    }

    /// Commits a precomputed bulk edit as one new undo boundary.
    ///
    /// # Errors
    ///
    /// Rejects results for a different immutable snapshot or an invalid
    /// selection before publishing any text.
    pub fn apply_bulk(
        &mut self,
        batch: &BulkEdit,
        selection_before: &SelectionSet,
    ) -> Result<Revision, TransactionError> {
        if !self.current.text.same_snapshot(&batch.base) {
            return Err(TransactionError::SnapshotMismatch);
        }
        selection_before.check(&self.current.text)?;
        let selection = selection_before.transform_bulk(batch.positions());
        selection.check(batch.text())?;
        let snapshot = self.publish(batch.text().clone(), selection, selection_before);
        self.push_undo(Step {
            snapshot,
            edit: batch.hull(),
            forward: Vec::new(),
            inverse: Vec::new(),
            bulk: Some(batch.positions().clone()),
        });
        self.step_open = true;
        self.coalesce_from = None;
        Ok(self.current.revision)
    }

    fn publish(
        &mut self,
        text: Rope,
        selection: SelectionSet,
        selection_before: &SelectionSet,
    ) -> Snapshot {
        let revision = Revision::new(self.next_revision);
        self.next_revision += 1;
        let next = Snapshot {
            text,
            selection,
            revision,
        };
        self.redo.clear();
        self.current.selection = selection_before.clone();
        std::mem::replace(&mut self.current, next)
    }

    /// Returns to the previous state, with its original revision and
    /// selection. Returns `None` when there is nothing to undo.
    pub fn undo(&mut self) -> Option<HistoryChange<'_>> {
        let Step {
            snapshot,
            edit,
            forward,
            inverse,
            mut bulk,
        } = self.undo.pop_back()?;
        if let Some(map) = &mut bulk {
            map.invert();
        }
        let current = std::mem::replace(&mut self.current, snapshot);
        self.redo.push(Step {
            snapshot: current,
            edit,
            forward,
            inverse,
            bulk,
        });
        self.coalesce_from = None;
        self.step_open = false;
        let step = self.redo.last();
        let edits = step.map_or(&[][..], |step| step.inverse.as_slice());
        Some(HistoryChange {
            snapshot: &self.current,
            edit: edit.inverse(),
            edits,
            bulk: step.and_then(|step| step.bulk.as_ref()),
        })
    }

    /// Re-applies the most recently undone state, with its original revision
    /// and selection. Returns `None` when there is nothing to redo.
    pub fn redo(&mut self) -> Option<HistoryChange<'_>> {
        let Step {
            snapshot,
            edit,
            forward,
            inverse,
            mut bulk,
        } = self.redo.pop()?;
        if let Some(map) = &mut bulk {
            map.invert();
        }
        let current = std::mem::replace(&mut self.current, snapshot);
        self.undo.push_back(Step {
            snapshot: current,
            edit,
            forward,
            inverse,
            bulk,
        });
        self.coalesce_from = None;
        self.step_open = false;
        let step = self.undo.back();
        let edits = step.map_or(&[][..], |step| step.forward.as_slice());
        Some(HistoryChange {
            snapshot: &self.current,
            edit,
            edits,
            bulk: step.and_then(|step| step.bulk.as_ref()),
        })
    }

    fn push_undo(&mut self, step: Step) {
        self.undo.push_back(step);
        while self.undo.len() > self.config.max_depth {
            self.undo.pop_front();
        }
    }
}
