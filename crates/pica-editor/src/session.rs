//! The shared truth of one open document (docs §3, §3.1, §4.3).
//!
//! A [`DocumentSession`] owns the text history, the incremental syntax tree
//! and every attached pane. Because all mutation goes through it, the
//! multi-pane invariants are enforced in one place: after every commit, undo
//! or redo each pane's selections are valid, its block heights line up with
//! the syntax tree, and the syntax tree equals a full parse of the text.

use std::collections::BTreeMap;
use std::ops::Range;

use pica_buffer::{
    BufferMetadata, BufferOffset, DecodeError, EditSpan, InputEdit, Revision, Rope, SelectionSet,
    TextEdit, Timestamp, Transaction, TransactionError, TransactionOrigin, UndoHistory, UndoPolicy,
};
use pica_markdown::{DialectFlags, SyntaxTree};

use crate::height::{BlockHeight, HeightEstimator, HeightState, HeightSumTree};
use crate::pane::{LazyHeights, PaneId, PaneState};
use crate::sync::{Mapping, changed_blocks, estimate_blocks};

/// Why a session operation was rejected. The session is left untouched.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SessionError {
    /// The caller's `expected_revision` is not the current revision.
    #[error("revision conflict: expected {expected:?}, document is at {current:?}")]
    RevisionConflict {
        /// The revision the caller based its change on.
        expected: Revision,
        /// The revision the document is at.
        current: Revision,
    },
    /// The pane is not attached to this session.
    #[error("unknown pane {0:?}")]
    UnknownPane(PaneId),
    /// The transaction is invalid for the current text.
    #[error(transparent)]
    Transaction(#[from] TransactionError),
}

/// What a commit, undo or redo did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentChange {
    /// The revision the document is at afterwards.
    pub revision: Revision,
    /// The hull of the text change, or `None` when the text did not change.
    pub input_edit: Option<InputEdit>,
    /// Who made the change.
    pub origin: TransactionOrigin,
    /// The top-level blocks of the old tree that were replaced.
    pub old_blocks: Range<usize>,
    /// The top-level blocks of the new tree that replaced them.
    pub new_blocks: Range<usize>,
}

/// Identifies a selection set that follows the text through every change
/// (see [`DocumentSession::track`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TrackId(u64);

/// One open document: text, history, syntax tree and its panes.
#[derive(Debug)]
pub struct DocumentSession {
    history: UndoHistory,
    syntax: SyntaxTree,
    metadata: BufferMetadata,
    panes: BTreeMap<PaneId, PaneState>,
    next_pane: u64,
    tracked: BTreeMap<TrackId, SelectionSet>,
    next_track: u64,
    estimator: HeightEstimator,
}

impl DocumentSession {
    /// Opens `text`, which is considered saved.
    #[must_use]
    pub fn new(text: Rope, metadata: BufferMetadata, dialect: DialectFlags) -> Self {
        let syntax = SyntaxTree::parse(&text.reader(), dialect);
        Self {
            history: UndoHistory::new(text, SelectionSet::caret(BufferOffset::ZERO)),
            syntax,
            metadata,
            panes: BTreeMap::new(),
            next_pane: 0,
            tracked: BTreeMap::new(),
            next_track: 0,
            estimator: HeightEstimator::default(),
        }
    }

    /// Opens a document from file bytes, remembering its BOM and line ending.
    ///
    /// # Errors
    ///
    /// Returns [`DecodeError`] when `bytes` are not valid UTF-8.
    pub fn from_bytes(bytes: &[u8], dialect: DialectFlags) -> Result<Self, DecodeError> {
        let (text, metadata) = BufferMetadata::decode(bytes)?;
        Ok(Self::new(text, metadata, dialect))
    }

    /// Returns the byte-exact payload to save: the BOM if the file had one,
    /// then the text verbatim.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        self.metadata.encode(self.history.text())
    }

    /// Returns the text.
    #[must_use]
    pub fn text(&self) -> &Rope {
        self.history.text()
    }

    /// Returns the syntax tree of the current text.
    #[must_use]
    pub fn syntax(&self) -> &SyntaxTree {
        &self.syntax
    }

    /// Returns the file metadata.
    #[must_use]
    pub fn metadata(&self) -> &BufferMetadata {
        &self.metadata
    }

    /// Returns the current revision.
    #[must_use]
    pub fn revision(&self) -> Revision {
        self.history.revision()
    }

    /// Returns the revision last marked as saved.
    #[must_use]
    pub fn saved_revision(&self) -> Revision {
        self.history.saved_revision()
    }

    /// Returns `true` when the text differs from the saved one.
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.history.is_dirty()
    }

    /// Records that the current text was written to disk.
    pub fn mark_saved(&mut self) {
        self.history.mark_saved();
    }

    /// Ends the open undo step, so edits made after this call can be undone
    /// back to exactly the text as it is now.
    pub fn break_undo_step(&mut self) {
        self.history.break_step();
    }

    /// Records that the text of `revision`, captured earlier, was written to
    /// disk. Edits made since stay unsaved.
    pub fn mark_saved_at(&mut self, revision: Revision) {
        self.history.mark_saved_at(revision);
    }

    /// Replaces the whole buffer with bytes already decoded from disk while
    /// preserving this session, its panes and its undo history. The replacement
    /// is one ordinary transaction, so every pane maps its selections, marked
    /// ranges, scroll anchors and heights through the same edit broadcast.
    /// Afterwards the new revision is the saved revision; undoing the reload
    /// therefore restores the old text as an unsaved edit.
    ///
    /// The caller remains responsible for checking dirty state and for deciding
    /// whether replacing the buffer is authorized.
    ///
    /// # Errors
    ///
    /// Returns a transaction error if the full-range replacement cannot be
    /// applied. Text, metadata, history and panes are unchanged in that case.
    pub fn replace_from_disk(
        &mut self,
        text: Rope,
        metadata: BufferMetadata,
    ) -> Result<DocumentChange, SessionError> {
        let end = BufferOffset::new(self.text().len());
        let transaction = Transaction::new(vec![TextEdit::replace(
            BufferOffset::ZERO..end,
            text.to_string(),
        )])
        .with_undo_policy(UndoPolicy::Boundary);
        let change = self.commit(None, &transaction, None, Timestamp::from_millis(0))?;
        self.metadata = metadata;
        self.history.mark_saved();
        // A whole-text replacement leaves nothing meaningful to follow.
        self.tracked.clear();
        Ok(change)
    }

    /// Starts following `selections` through every commit (by any pane or
    /// tool), undo and redo, so asynchronous work can later insert at the
    /// place the user meant even if the text moved meanwhile. A whole-text
    /// replacement ([`Self::replace_from_disk`]) drops every tracked set.
    pub fn track(&mut self, selections: SelectionSet) -> TrackId {
        let id = TrackId(self.next_track);
        self.next_track += 1;
        self.tracked.insert(id, selections);
        id
    }

    /// The current position of a tracked selection set, or `None` once it was
    /// untracked or dropped.
    #[must_use]
    pub fn tracked(&self, id: TrackId) -> Option<&SelectionSet> {
        self.tracked.get(&id)
    }

    /// Stops following a selection set.
    pub fn untrack(&mut self, id: TrackId) {
        self.tracked.remove(&id);
    }

    /// Returns `true` when there is something to undo.
    #[must_use]
    pub fn can_undo(&self) -> bool {
        self.history.undo_depth() > 0
    }

    /// Returns `true` when there is something to redo.
    #[must_use]
    pub fn can_redo(&self) -> bool {
        self.history.redo_depth() > 0
    }

    /// Attaches a new pane with a caret at the start, the default projection
    /// and a lazily initialized height tree.
    pub fn attach_pane(&mut self) -> PaneId {
        let id = PaneId::new(self.next_pane);
        self.next_pane += 1;
        let heights = LazyHeights::lazy(
            self.history.text().clone(),
            self.syntax.clone(),
            self.estimator,
        );
        self.panes.insert(id, PaneState::new(heights));
        id
    }

    /// Attaches a new pane cloned from `source`. The persistent height tree and
    /// selection/projection/scroll values are shared or copied lazily; after
    /// insertion the two pane states evolve independently.
    pub fn attach_pane_from(&mut self, source: PaneId) -> Option<PaneId> {
        let state = self.panes.get(&source)?.clone();
        let id = PaneId::new(self.next_pane);
        self.next_pane += 1;
        self.panes.insert(id, state);
        Some(id)
    }

    /// Detaches a pane and returns its state.
    pub fn detach_pane(&mut self, pane: PaneId) -> Option<PaneState> {
        self.panes.remove(&pane)
    }

    /// Returns an attached pane.
    #[must_use]
    pub fn pane(&self, pane: PaneId) -> Option<&PaneState> {
        self.panes.get(&pane)
    }

    /// Returns an attached pane for modification.
    pub fn pane_mut(&mut self, pane: PaneId) -> Option<&mut PaneState> {
        self.panes.get_mut(&pane)
    }

    /// Iterates over the attached panes' ids.
    pub fn pane_ids(&self) -> impl Iterator<Item = PaneId> + '_ {
        self.panes.keys().copied()
    }

    /// Returns the estimator used for blocks that were not measured yet.
    #[must_use]
    pub fn height_estimator(&self) -> HeightEstimator {
        self.estimator
    }

    /// Replaces the estimator and re-estimates every initialized pane's entries
    /// that are not [`HeightState::Measured`]. Uninitialized panes record the
    /// new estimator in `O(1)` without building a height tree.
    pub fn set_height_estimator(&mut self, estimator: HeightEstimator) {
        if self.estimator == estimator {
            return;
        }
        self.estimator = estimator;
        if self.panes.is_empty() {
            return;
        }
        let mut any_initialized = false;
        for pane in self.panes.values_mut() {
            if !pane.heights.set_estimator_if_uninitialized(estimator) {
                any_initialized = true;
            }
        }
        if !any_initialized {
            return;
        }
        let fresh = self.estimate(0..self.syntax.top_level_count());
        for pane in self.panes.values_mut() {
            let Some(heights) = pane.heights.get_mut_if_initialized() else {
                continue;
            };
            let rebuilt: Vec<BlockHeight> = heights
                .iter()
                .zip(&fresh)
                .map(|(old, estimate)| match old.state {
                    HeightState::Measured => old,
                    HeightState::Estimated | HeightState::Stale => BlockHeight {
                        height: estimate.height,
                        state: HeightState::Estimated,
                        ..old
                    },
                })
                .collect();
            *heights = HeightSumTree::from_blocks(rebuilt);
        }
    }

    /// Applies `transaction`, committed by `pane` (`None` for an agent or tool
    /// without a pane).
    ///
    /// Nothing changes when `expected_revision` is `Some` and differs from the
    /// current revision, when `pane` is not attached, or when the transaction
    /// is invalid. Otherwise the syntax tree is reparsed incrementally, every
    /// pane's block heights are spliced for the changed blocks, and the other
    /// panes' selections, marked ranges and scroll anchors are mapped through
    /// the edits. The committing pane takes the resulting history selection.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::RevisionConflict`], [`SessionError::UnknownPane`]
    /// or [`SessionError::Transaction`].
    pub fn commit(
        &mut self,
        pane: Option<PaneId>,
        transaction: &Transaction,
        expected_revision: Option<Revision>,
        at: Timestamp,
    ) -> Result<DocumentChange, SessionError> {
        let current = self.history.revision();
        if let Some(expected) = expected_revision.filter(|&expected| expected != current) {
            return Err(SessionError::RevisionConflict { expected, current });
        }
        self.check_pane(pane)?;
        let before = match pane.and_then(|id| self.panes.get(&id)) {
            Some(state) => state.selections.clone(),
            None => SelectionSet::caret(
                transaction
                    .edits
                    .first()
                    .map_or(BufferOffset::ZERO, |edit| edit.range.start),
            ),
        };
        let revision = self.history.apply(transaction, &before, at)?;
        let selection = self.history.current().selection().clone();
        let committing = pane.map(|id| (id, selection));
        let Some(hull) = InputEdit::covering(&transaction.edits) else {
            if let Some((id, selection)) = committing
                && let Some(state) = self.panes.get_mut(&id)
            {
                state.selections = selection;
            }
            return Ok(DocumentChange {
                revision,
                input_edit: None,
                origin: transaction.origin.clone(),
                old_blocks: 0..0,
                new_blocks: 0..0,
            });
        };
        let (old_blocks, new_blocks) =
            self.integrate(&Mapping::Edits(&transaction.edits), hull, committing);
        Ok(DocumentChange {
            revision,
            input_edit: Some(hull),
            origin: transaction.origin.clone(),
            old_blocks,
            new_blocks,
        })
    }

    /// Undoes the last step. `pane` takes the restored selection; every other
    /// pane maps its positions through the change. `Ok(None)` when there is
    /// nothing to undo.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::UnknownPane`] for a pane that is not attached.
    pub fn undo(&mut self, pane: Option<PaneId>) -> Result<Option<DocumentChange>, SessionError> {
        self.check_pane(pane)?;
        let Some(change) = self.history.undo() else {
            return Ok(None);
        };
        let (edit, spans, selection) = (
            change.edit,
            change.edits.to_vec(),
            change.snapshot.selection().clone(),
        );
        Ok(Some(
            self.finish_history_change(pane, edit, &spans, selection),
        ))
    }

    /// Redoes the last undone step; see [`DocumentSession::undo`].
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::UnknownPane`] for a pane that is not attached.
    pub fn redo(&mut self, pane: Option<PaneId>) -> Result<Option<DocumentChange>, SessionError> {
        self.check_pane(pane)?;
        let Some(change) = self.history.redo() else {
            return Ok(None);
        };
        let (edit, spans, selection) = (
            change.edit,
            change.edits.to_vec(),
            change.snapshot.selection().clone(),
        );
        Ok(Some(
            self.finish_history_change(pane, edit, &spans, selection),
        ))
    }

    fn finish_history_change(
        &mut self,
        pane: Option<PaneId>,
        edit: InputEdit,
        spans: &[EditSpan],
        selection: SelectionSet,
    ) -> DocumentChange {
        let committing = pane.map(|id| (id, selection.clip(self.history.text())));
        let (old_blocks, new_blocks) = self.integrate(&Mapping::Spans(spans), edit, committing);
        DocumentChange {
            revision: self.history.revision(),
            input_edit: Some(edit),
            origin: TransactionOrigin::User,
            old_blocks,
            new_blocks,
        }
    }

    fn check_pane(&self, pane: Option<PaneId>) -> Result<(), SessionError> {
        match pane {
            Some(id) if !self.panes.contains_key(&id) => Err(SessionError::UnknownPane(id)),
            _ => Ok(()),
        }
    }

    fn estimate(&self, blocks: Range<usize>) -> Vec<BlockHeight> {
        estimate_blocks(self.history.text(), &self.syntax, self.estimator, blocks)
    }

    /// Brings the syntax tree and every pane in step with a text change that
    /// the history already applied, and returns the replaced block ranges.
    fn integrate(
        &mut self,
        mapping: &Mapping<'_>,
        hull: InputEdit,
        committing: Option<(PaneId, SelectionSet)>,
    ) -> (Range<usize>, Range<usize>) {
        let reparsed = self.syntax.reparse(&self.history.text().reader(), hull);
        let (old_blocks, new_blocks) = changed_blocks(&self.syntax, &reparsed);
        self.syntax = reparsed;
        let any_heights = self
            .panes
            .values()
            .any(|pane| pane.heights.is_initialized());
        let fresh = any_heights.then(|| self.estimate(new_blocks.clone()));
        let text = self.history.text();
        for selections in self.tracked.values_mut() {
            *selections = mapping.selections(selections).clip(text);
        }
        for (id, pane) in &mut self.panes {
            if let Some(heights) = pane.heights.get_mut_if_initialized() {
                if let Some(fresh) = &fresh {
                    heights.splice(old_blocks.clone(), fresh.iter().copied());
                }
            } else {
                pane.heights
                    .update_source(text.clone(), self.syntax.clone(), self.estimator);
            }
            let own = committing
                .as_ref()
                .filter(|(committing_id, _)| committing_id == id);
            mapping.remap_pane(pane, text, own.is_some());
            if let Some((_, selection)) = own {
                pane.selections = selection.clone();
            }
        }
        (old_blocks, new_blocks)
    }
}
