//! The shared truth of one open document (docs §3, §3.1, §4.3).
//!
//! A [`DocumentSession`] owns the text history, the incremental syntax tree
//! and every attached pane. Because all mutation goes through it, the
//! multi-pane invariants are enforced in one place: after every commit, undo
//! or redo each pane's selections and marked range are valid, and the syntax
//! tree equals a full parse of the text.

use std::collections::BTreeMap;
use std::ops::Range;

use pica_buffer::{
    BufferMetadata, BufferOffset, BulkEdit, DecodeError, InputEdit, Revision, Rope, SelectionSet,
    TextEdit, Timestamp, Transaction, TransactionError, TransactionOrigin, UndoHistory, UndoPolicy,
};
use pica_markdown::{
    BlockSpellRanges, DialectFlags, DocumentSpellRanges, SpellRangeOptions, SyntaxId, SyntaxTree,
    extract_block_spell_ranges, extract_spell_ranges,
};

use crate::pane::{PaneId, PaneState};
use crate::spell_plan::{SpellCheckPlan, SpellCheckWindow};
use crate::sync::{Mapping, changed_blocks};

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
    local_edit_baseline: SyntaxId,
    metadata: BufferMetadata,
    panes: BTreeMap<PaneId, PaneState>,
    next_pane: u64,
    tracked: BTreeMap<TrackId, SelectionSet>,
    next_track: u64,
}

/// A replacement and its incremental parse, prepared on an immutable snapshot.
/// Publishing it only updates the current selection, history and attached panes.
pub struct PreparedBulk {
    change: BulkEdit,
    base: SyntaxId,
    syntax: SyntaxTree,
    blocks: (Range<usize>, Range<usize>),
}

impl PreparedBulk {
    /// Parses the prepared text. The original syntax tree and all its panes
    /// remain in use until [`DocumentSession::commit_bulk`] succeeds.
    #[must_use]
    pub fn new(original: &SyntaxTree, change: BulkEdit) -> Self {
        let syntax = original.reparse(&change.text().reader(), change.hull());
        let blocks = changed_blocks(original, &syntax);
        Self {
            change,
            base: original.id(),
            syntax,
            blocks,
        }
    }
}

impl DocumentSession {
    /// Opens `text`, which is considered saved.
    #[must_use]
    pub fn new(text: Rope, metadata: BufferMetadata, dialect: DialectFlags) -> Self {
        let syntax = SyntaxTree::parse(&text.reader(), dialect);
        Self {
            history: UndoHistory::new(text, SelectionSet::caret(BufferOffset::ZERO)),
            local_edit_baseline: syntax.id(),
            syntax,
            metadata,
            panes: BTreeMap::new(),
            next_pane: 0,
            tracked: BTreeMap::new(),
            next_track: 0,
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

    /// Builds a revision-stamped, visible-block-prioritized spell/grammar check
    /// plan for this document using the single lossless CST.
    #[must_use]
    pub fn spell_check_plan(
        &self,
        window: &SpellCheckWindow,
        options: &SpellRangeOptions<'_>,
    ) -> SpellCheckPlan {
        SpellCheckPlan::build(self, window, options)
    }

    /// Extracts CST spellcheck skip ranges and natural-language checkable spans
    /// for a single top-level block in `O(block_len)` time.
    #[must_use]
    pub fn block_spell_ranges(
        &self,
        block_index: usize,
        options: &SpellRangeOptions<'_>,
    ) -> Option<BlockSpellRanges> {
        extract_block_spell_ranges(
            &self.syntax,
            &self.history.text().reader(),
            block_index,
            options,
        )
    }

    /// Extracts CST spellcheck skip ranges and natural-language checkable spans
    /// for the whole document.
    #[must_use]
    pub fn document_spell_ranges(&self, options: &SpellRangeOptions<'_>) -> DocumentSpellRanges {
        extract_spell_ranges(&self.syntax, &self.history.text().reader(), options)
    }

    /// Returns the file metadata.
    #[must_use]
    pub fn metadata(&self) -> &BufferMetadata {
        &self.metadata
    }

    /// Identifies the start of an uninterrupted sequence of local edits.
    /// Loading a file, replaying history, or applying another author's
    /// transaction starts a new sequence. Saving does not. Consumers that
    /// sample document growth can compare this id without retaining a tree.
    #[must_use]
    pub fn local_edit_baseline(&self) -> SyntaxId {
        self.local_edit_baseline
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
    /// is one ordinary transaction, so every pane maps its selections and
    /// marked ranges through the same edit broadcast.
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
        self.local_edit_baseline = self.syntax.id();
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

    /// Attaches a new pane with a caret at the start and the default projection.
    pub fn attach_pane(&mut self) -> PaneId {
        let id = PaneId::new(self.next_pane);
        self.next_pane += 1;
        self.panes.insert(id, PaneState::new());
        id
    }

    /// Attaches a new pane cloned from `source`. Selection, projection, marked
    /// range and find state are copied; after insertion the two pane states
    /// evolve independently.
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

    /// Applies `transaction`, committed by `pane` (`None` for an agent or tool
    /// without a pane).
    ///
    /// Nothing changes when `expected_revision` is `Some` and differs from the
    /// current revision, when `pane` is not attached, or when the transaction
    /// is invalid. Otherwise the syntax tree is reparsed incrementally, and the
    /// other panes' selections and marked ranges are mapped through the edits.
    /// The committing pane takes the resulting history selection.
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
        let before = self.before_commit(
            pane,
            expected_revision,
            transaction
                .edits
                .first()
                .map_or(BufferOffset::ZERO, |edit| edit.range.start),
        )?;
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
        if transaction.origin != TransactionOrigin::User {
            self.local_edit_baseline = self.syntax.id();
        }
        Ok(DocumentChange {
            revision,
            input_edit: Some(hull),
            origin: transaction.origin.clone(),
            old_blocks,
            new_blocks,
        })
    }

    /// Publishes a prepared edit in one undo step against its original
    /// immutable document revision and syntax tree.
    ///
    /// # Errors
    ///
    /// Like [`Self::commit`], stale results leave the document untouched.
    pub fn commit_bulk(
        &mut self,
        pane: Option<PaneId>,
        prepared: PreparedBulk,
        expected_revision: Revision,
    ) -> Result<DocumentChange, SessionError> {
        let edit = prepared.change.hull();
        let before = self.before_commit(pane, Some(expected_revision), edit.start)?;
        if prepared.base != self.syntax.id() {
            return Err(TransactionError::SnapshotMismatch.into());
        }
        let revision = self.history.apply_bulk(&prepared.change, &before)?;
        self.syntax = prepared.syntax;
        let owner = pane.map(|id| (id, self.history.current().selection().clone()));
        self.remap(&Mapping::Bulk(prepared.change.positions()), owner);
        let (old_blocks, new_blocks) = prepared.blocks;
        Ok(DocumentChange {
            revision,
            input_edit: Some(edit),
            origin: TransactionOrigin::User,
            old_blocks,
            new_blocks,
        })
    }

    fn before_commit(
        &self,
        pane: Option<PaneId>,
        expected: Option<Revision>,
        start: BufferOffset,
    ) -> Result<SelectionSet, SessionError> {
        let current = self.history.revision();
        if let Some(expected) = expected.filter(|&expected| expected != current) {
            return Err(SessionError::RevisionConflict { expected, current });
        }
        self.check_pane(pane)?;
        Ok(match pane.and_then(|id| self.panes.get(&id)) {
            Some(state) => state.selections.clone(),
            None => SelectionSet::caret(start),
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
        self.restore(pane, false)
    }

    /// Redoes the last undone step; see [`DocumentSession::undo`].
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::UnknownPane`] for a pane that is not attached.
    pub fn redo(&mut self, pane: Option<PaneId>) -> Result<Option<DocumentChange>, SessionError> {
        self.restore(pane, true)
    }

    fn restore(
        &mut self,
        pane: Option<PaneId>,
        redo: bool,
    ) -> Result<Option<DocumentChange>, SessionError> {
        self.check_pane(pane)?;
        let change = if redo {
            self.history.redo()
        } else {
            self.history.undo()
        };
        let Some(change) = change else {
            return Ok(None);
        };
        let edit = change.edit;
        let committing =
            pane.map(|id| (id, change.snapshot.selection().clip(change.snapshot.text())));
        let bulk = change.bulk.cloned();
        let spans = change.edits.to_vec();
        let mapping = bulk.as_ref().map_or(Mapping::Spans(&spans), Mapping::Bulk);
        let (old_blocks, new_blocks) = self.integrate(&mapping, edit, committing);
        self.local_edit_baseline = self.syntax.id();
        Ok(Some(DocumentChange {
            revision: self.history.revision(),
            input_edit: Some(edit),
            origin: TransactionOrigin::User,
            old_blocks,
            new_blocks,
        }))
    }

    fn check_pane(&self, pane: Option<PaneId>) -> Result<(), SessionError> {
        match pane {
            Some(id) if !self.panes.contains_key(&id) => Err(SessionError::UnknownPane(id)),
            _ => Ok(()),
        }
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
        self.remap(mapping, committing);
        (old_blocks, new_blocks)
    }

    fn remap(&mut self, mapping: &Mapping<'_>, committing: Option<(PaneId, SelectionSet)>) {
        let text = self.history.text();
        for selections in self.tracked.values_mut() {
            *selections = mapping.selections(selections).clip(text);
        }
        for (id, pane) in &mut self.panes {
            let own = committing
                .as_ref()
                .filter(|(committing_id, _)| committing_id == id);
            mapping.remap_pane(pane, text, own.is_some());
            if let Some((_, selection)) = own {
                pane.selections = selection.clone();
            }
        }
    }
}
