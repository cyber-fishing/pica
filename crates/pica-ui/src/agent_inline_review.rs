//! Plan A: Live Optimistic Apply + Inline Changeset Review store.
//!
//! Instead of blocking every small Agent edit behind a separate PR-style ticket
//! queue (which fragments 20 small edits into 20 tedious approvals and stales
//! sequential edits to the same file), routine Agent text edits commit directly
//! into the canonical in-memory [`DocumentSession`] (`Rope` + lossless CST +
//! single Undo stack) and register tracked hunks here.
//!
//! Each hunk tracks its live UTF-8 range through [`DocumentSession::track`],
//! automatically shifting across subsequent Agent or human edits, coalesces
//! overlapping re-edits from the same Agent into one logical diff, and supports:
//! - One-click per-hunk `Keep` / `Undo` directly inside the editor canvas,
//! - One-click `Keep File` / `Revert File` and `Keep All` / `Revert All`,
//! - Cross-file `Prev ↑` / `Next ↓` navigation.

use std::collections::{BTreeMap, HashSet};
use std::ops::Range;

use pica_buffer::{
    BufferOffset, Selection, SelectionSet, TextEdit, TextSource as _, Timestamp, Transaction,
    TransactionOrigin, UndoPolicy,
};
use pica_editor::{DocumentSession, TrackId};
use pica_mcp::AgentChange;
use pica_workbench::review_engine::AgentAttribution;
use pica_workspace::{DocumentId, WorkspacePath, WorkspaceSession};

/// One live, tracked Agent edit hunk inside an open [`DocumentSession`].
#[derive(Clone, Debug)]
struct InlineChangeHunk {
    id: u64,
    document: DocumentId,
    path: WorkspacePath,
    client: String,
    track: TrackId,
    before_text: String,
    after_text: String,
    unsaved_in_memory: bool,
}

/// Immutable per-frame snapshot of one pending inline Agent hunk for rendering,
/// IPC queries (`ui_changes_list`), and tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct InlineHunkSnapshot {
    pub id: u64,
    pub document: DocumentId,
    pub path: WorkspacePath,
    pub client: String,
    /// Current mapped UTF-8 byte range inside the live `Rope`.
    pub range: Range<BufferOffset>,
    /// Original pre-Agent UTF-8 text replaced by this hunk.
    pub before_text: String,
    /// Post-Agent UTF-8 text currently in the document.
    pub after_text: String,
    /// Whether this edit has not yet been written to disk (`InlineReview` mode).
    pub unsaved_in_memory: bool,
}

/// Aggregated multi-file summary shown in the compact top Inline Review Bar.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct InlineReviewSummary {
    pub total_hunks: usize,
    pub total_files: usize,
    pub active_doc_hunks: usize,
    pub total_conflicts: usize,
    pub active_doc_conflicts: usize,
    pub clients: Vec<String>,
    pub files: Vec<(DocumentId, WorkspacePath, usize)>,
}

/// Presentation style for pending inline Agent diffs inside the editor canvas.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum InlineDiffViewMode {
    /// Editorial word/CJK-level inline track-changes comparison above the live editable block.
    #[default]
    Inline,
    /// Two-column side-by-side (`Before` vs `After`) comparison with word/CJK highlights.
    Split,
    /// Clean final prose preview (keeps only subtle left accent bar and Keep/Undo pills).
    Clean,
}

/// One token run in a word/CJK-level editorial diff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DiffOp {
    Equal(String),
    Delete(String),
    Insert(String),
}

/// Tokenizes prose into Latin/numeric words, whitespace runs, punctuation, and
/// individual CJK/emoji clusters so word-level diffs pinpoint exact edits in
/// both English and Chinese text without highlighting whole paragraphs.
fn tokenize_editorial(text: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    let mut chars = text.char_indices().peekable();
    while let Some((start, ch)) = chars.next() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            let mut end = start + ch.len_utf8();
            while let Some(&(idx, next)) = chars.peek() {
                if next.is_ascii_alphanumeric() || next == '_' {
                    end = idx + next.len_utf8();
                    chars.next();
                } else {
                    break;
                }
            }
            tokens.push(&text[start..end]);
        } else if ch.is_whitespace() && ch != '\n' {
            let mut end = start + ch.len_utf8();
            while let Some(&(idx, next)) = chars.peek() {
                if next.is_whitespace() && next != '\n' {
                    end = idx + next.len_utf8();
                    chars.next();
                } else {
                    break;
                }
            }
            tokens.push(&text[start..end]);
        } else {
            // Individual CJK ideographs, punctuation, newlines, and symbols each get
            // exact character-level diff precision.
            tokens.push(&text[start..start + ch.len_utf8()]);
        }
    }
    tokens
}

/// Computes a merged word/CJK-level editorial diff between `before` and `after`
/// using `similar`'s Myers algorithm (no DP table size ceiling).
#[must_use]
pub(crate) fn diff_editorial_tokens(before: &str, after: &str) -> Vec<DiffOp> {
    if before == after {
        return if before.is_empty() {
            Vec::new()
        } else {
            vec![DiffOp::Equal(before.to_owned())]
        };
    }
    if before.is_empty() {
        return vec![DiffOp::Insert(after.to_owned())];
    }
    if after.is_empty() {
        return vec![DiffOp::Delete(before.to_owned())];
    }

    let a = tokenize_editorial(before);
    let b = tokenize_editorial(after);
    let mut ops: Vec<DiffOp> = Vec::new();
    let push_slice = |ops: &mut Vec<DiffOp>, kind: u8, slice: &[&str]| {
        if slice.is_empty() {
            return;
        }
        let joined: String = slice.iter().copied().collect();
        match (ops.last_mut(), kind) {
            (Some(DiffOp::Equal(s)), 0) => s.push_str(&joined),
            (Some(DiffOp::Delete(s)), 1) => s.push_str(&joined),
            (Some(DiffOp::Insert(s)), 2) => s.push_str(&joined),
            (_, 0) => ops.push(DiffOp::Equal(joined)),
            (_, 1) => ops.push(DiffOp::Delete(joined)),
            _ => ops.push(DiffOp::Insert(joined)),
        }
    };

    for op in similar::capture_diff_slices(similar::Algorithm::Myers, &a, &b) {
        match op {
            similar::DiffOp::Equal { old_index, len, .. } => {
                push_slice(&mut ops, 0, &a[old_index..old_index + len]);
            }
            similar::DiffOp::Delete {
                old_index, old_len, ..
            } => {
                push_slice(&mut ops, 1, &a[old_index..old_index + old_len]);
            }
            similar::DiffOp::Insert {
                new_index, new_len, ..
            } => {
                push_slice(&mut ops, 2, &b[new_index..new_index + new_len]);
            }
            similar::DiffOp::Replace {
                old_index,
                old_len,
                new_index,
                new_len,
            } => {
                push_slice(&mut ops, 1, &a[old_index..old_index + old_len]);
                push_slice(&mut ops, 2, &b[new_index..new_index + new_len]);
            }
        }
    }
    ops
}

/// Unified target address cycled by the editor review bar's `↑` / `↓` controls.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ReviewNavTarget {
    /// One tracked inline Agent diff hunk (`agent-hunk-card-*`).
    Hunk(u64),
    /// One unresolved multi-agent CoW merge conflict (`agent-conflict-card-*`).
    Conflict(u64),
    /// One staged `review-required` text edit (`agent-proposal-card-{proposal_id}-{edit_index}`).
    ProposalEdit { proposal_id: u64, edit_index: usize },
    /// One staged file-level proposal (`Create` / `Rename` / `Export`).
    ProposalFile(u64),
}

/// Concrete document location returned by [`InlineReviewStore::navigate`].
#[derive(Clone, Debug)]
pub(crate) struct ReviewNavDestination {
    pub target: ReviewNavTarget,
    /// Open `DocumentId` when the target file is already loaded (`None` for unopened or new files).
    pub document: Option<DocumentId>,
    pub path: WorkspacePath,
    pub range: Range<BufferOffset>,
}

/// Process-wide store of active inline Agent changesets across all open documents.
#[derive(Debug, Default)]
pub(crate) struct InlineReviewStore {
    next_id: u64,
    generation: u64,
    active_hunk_id: Option<u64>,
    active_conflict_id: Option<u64>,
    active_proposal_target: Option<ReviewNavTarget>,
    nav_cursor_visited: bool,
    view_mode: InlineDiffViewMode,
    hunks: Vec<InlineChangeHunk>,
    conflicts: conflicts::InlineConflictStore,
    /// Documents that had at least one `in_memory_only` Agent edit kept or pending
    /// and should be persisted when the user confirms Keep / Keep All.
    docs_pending_save: HashSet<DocumentId>,
    /// Documents that already had unsaved user draft edits (or received manual user
    /// edits while hunks were pending), so reverting Agent hunks never force-saves
    /// the user's unsaved hand-written draft when autosave is off.
    docs_had_user_draft: HashSet<DocumentId>,
    /// Any disk-conflict or I/O errors encountered when persisting resolved documents,
    /// drained by the workbench host so conflicts are surfaced rather than swallowed.
    pending_save_errors: Vec<(DocumentId, pica_workspace::WorkspaceError)>,
}

impl InlineReviewStore {
    /// Active inline diff comparison style (`Inline`, `Split`, or `Clean`).
    #[must_use]
    pub(crate) const fn view_mode(&self) -> InlineDiffViewMode {
        self.view_mode
    }

    /// Switches how pending inline Agent diffs render in the editor canvas.
    pub(crate) fn set_view_mode(&mut self, mode: InlineDiffViewMode) {
        if self.view_mode != mode {
            self.view_mode = mode;
            self.generation = self.generation.saturating_add(1);
        }
    }
    /// Monotonic generation bumped on every hunk record, keep, or revert.
    #[must_use]
    pub(crate) const fn generation(&self) -> u64 {
        self.generation
    }

    /// Whether there are zero pending inline hunks across the workspace.
    #[must_use]
    pub(crate) fn is_empty(&self) -> bool {
        self.hunks.is_empty()
    }

    pub(crate) fn has_pending_for(&self, id: DocumentId) -> bool {
        self.docs_pending_save.contains(&id) || self.hunks.iter().any(|h| h.document == id)
    }

    /// Total number of pending hunks across all files.
    #[must_use]
    pub(crate) fn total_count(&self) -> usize {
        self.hunks.len()
    }

    /// Total number of unresolved multi-agent merge conflicts across all files.
    #[must_use]
    pub(crate) fn total_conflicts(&self) -> usize {
        self.conflicts.total_count()
    }

    /// Whether there are any pending inline hunks OR unresolved merge conflicts.
    #[must_use]
    pub(crate) fn has_any_pending(&self) -> bool {
        !self.hunks.is_empty() || !self.conflicts.is_empty()
    }

    /// Records structured multi-agent CoW merge conflicts directly into tracked
    /// live ranges for unified in-editor resolution.
    pub(crate) fn record_conflicts(
        &mut self,
        workspace: &mut WorkspaceSession,
        conflicts: &[pica_mcp::PendingMergeConflict],
    ) {
        if self.conflicts.record_conflicts(workspace, conflicts) {
            self.nav_cursor_visited = false;
            self.generation = self.generation.saturating_add(1);
        }
    }

    /// Resolves one in-editor merge conflict with `choice`.
    pub(crate) fn resolve_conflict(
        &mut self,
        workspace: &mut WorkspaceSession,
        conflict_id: u64,
        choice: pica_mcp::MergeChoice,
        ts: Timestamp,
    ) -> Result<Option<DocumentId>, String> {
        let doc = self.conflicts.resolve(workspace, conflict_id, choice, ts)?;
        if let Some(doc_id) = doc {
            if self.active_conflict_id == Some(conflict_id) {
                self.active_conflict_id = None;
                self.nav_cursor_visited = false;
            }
            self.docs_pending_save.insert(doc_id);
            self.generation = self.generation.saturating_add(1);
        }
        Ok(doc)
    }

    /// Snapshots pending multi-agent merge conflicts for `doc_id`.
    #[must_use]
    pub(crate) fn conflict_snapshots_for_doc(
        &self,
        doc_id: DocumentId,
        document: &DocumentSession,
    ) -> Vec<InlineConflictSnapshot> {
        self.conflicts.snapshots_for_doc(doc_id, document)
    }

    /// Snapshots every pending merge conflict across the workspace.
    #[must_use]
    pub(crate) fn all_conflict_snapshots(
        &self,
        workspace: &WorkspaceSession,
    ) -> Vec<InlineConflictSnapshot> {
        self.conflicts.all_snapshots(workspace)
    }

    /// Currently focused/navigated hunk ID, if any.
    #[must_use]
    pub(crate) const fn active_hunk_id(&self) -> Option<u64> {
        self.active_hunk_id
    }

    /// Currently focused/navigated proposal target, if any.
    #[must_use]
    pub(crate) const fn active_proposal_target(&self) -> Option<ReviewNavTarget> {
        self.active_proposal_target
    }

    /// Clears navigation focus if a resolved proposal was selected.
    pub(crate) fn note_proposal_resolved(&mut self, proposal_id: Option<u64>) {
        let should_clear = match (self.active_proposal_target, proposal_id) {
            (Some(_), None) => true,
            (
                Some(
                    ReviewNavTarget::ProposalEdit {
                        proposal_id: pid, ..
                    }
                    | ReviewNavTarget::ProposalFile(pid),
                ),
                Some(target),
            ) => pid == target,
            _ => false,
        };
        if should_clear {
            self.active_proposal_target = None;
            self.nav_cursor_visited = false;
        }
        self.generation = self.generation.saturating_add(1);
    }

    /// Marks `doc_id` as having manual user edits alongside pending Agent hunks so
    /// reverting an Agent hunk never auto-saves the user's unsaved draft without consent.
    pub(crate) fn note_user_edit(&mut self, doc_id: DocumentId) {
        if self.hunks.iter().any(|h| h.document == doc_id) {
            self.docs_had_user_draft.insert(doc_id);
        }
    }

    /// Drains any post-review disk save errors (such as `WorkspaceError::DiskChanged`)
    /// so the UI host can surface conflict banners and error toasts cleanly.
    pub(crate) fn take_save_errors(&mut self) -> Vec<(DocumentId, pica_workspace::WorkspaceError)> {
        std::mem::take(&mut self.pending_save_errors)
    }

    /// Records every non-noop edit from a committed [`AgentChange`], coalescing
    /// nested or enclosing re-edits from the same Agent on the same document so
    /// repeated rewrites collapse into one clean diff hunk.
    pub(crate) fn record_change(&mut self, workspace: &mut WorkspaceSession, change: &AgentChange) {
        if change.edits.is_empty() {
            return;
        }
        let had_existing_for_doc = self.hunks.iter().any(|h| h.document == change.document);
        if !had_existing_for_doc {
            if change.was_dirty_before {
                self.docs_had_user_draft.insert(change.document);
            } else {
                self.docs_had_user_draft.remove(&change.document);
            }
        } else if change.was_dirty_before && !change.in_memory_only {
            self.docs_had_user_draft.remove(&change.document);
        }
        let Some(doc) = workspace.document_mut(change.document) else {
            return;
        };
        let client_attr = match change.client() {
            Some(raw) => AgentAttribution::from_client(raw),
            None => AgentAttribution::unknown(),
        };
        let client = client_attr.display_name;
        let mut recorded_any = false;

        for edit in &change.edits {
            // Try to coalesce with an existing hunk for the same `(document, client)`
            // whose tracked range encloses or is enclosed by this edit's post-edit span.
            let mut merged = false;
            for existing in &mut self.hunks {
                if existing.document != change.document || existing.client != client {
                    continue;
                }
                let Some(cur) = doc.tracked(existing.track).map(|s| s.primary().range()) else {
                    continue;
                };
                if cur.start <= edit.after.start && edit.after.end <= cur.end {
                    // Case 1: New edit sits strictly inside the existing hunk.
                    // The original `before_text` remains exact; refresh `after_text` from live Rope.
                    existing.after_text = doc.text().slice(cur).into_owned();
                    existing.unsaved_in_memory |= change.in_memory_only;
                    existing.path = change.path.clone();
                    merged = true;
                    break;
                }
                if edit.after.start <= cur.start
                    && cur.end <= edit.after.end
                    && !existing.after_text.is_empty()
                    && let Some(pos) = edit.before_text.find(&existing.after_text)
                {
                    // Case 2: New edit completely encloses the existing hunk.
                    // Splice `existing.before_text` back in place of `existing.after_text` inside
                    // `edit.before_text` to recover the exact original pre-Agent text.
                    let mut original = String::with_capacity(
                        edit.before_text.len() - existing.after_text.len()
                            + existing.before_text.len(),
                    );
                    original.push_str(&edit.before_text[..pos]);
                    original.push_str(&existing.before_text);
                    original.push_str(&edit.before_text[pos + existing.after_text.len()..]);

                    doc.untrack(existing.track);
                    existing.track = doc.track(SelectionSet::single(Selection::new(
                        edit.after.start,
                        edit.after.end,
                    )));
                    existing.before_text = original;
                    existing.after_text = edit.after_text.clone();
                    existing.unsaved_in_memory |= change.in_memory_only;
                    existing.path = change.path.clone();
                    merged = true;
                    break;
                }
            }

            if !merged {
                self.next_id = self.next_id.saturating_add(1);
                let id = self.next_id;
                let track = doc.track(SelectionSet::single(Selection::new(
                    edit.after.start,
                    edit.after.end,
                )));
                self.hunks.push(InlineChangeHunk {
                    id,
                    document: change.document,
                    path: change.path.clone(),
                    client: client.clone(),
                    track,
                    before_text: edit.before_text.clone(),
                    after_text: edit.after_text.clone(),
                    unsaved_in_memory: change.in_memory_only,
                });
                if self.active_hunk_id.is_none() {
                    self.active_hunk_id = Some(id);
                }
            }
            if change.in_memory_only {
                self.docs_pending_save.insert(change.document);
            }
            recorded_any = true;
        }

        // Prune any hunk whose `before_text` now equals its live `after_text` (no-op round trip).
        let mut kept = Vec::with_capacity(self.hunks.len());
        for hunk in self.hunks.drain(..) {
            if hunk.document == change.document
                && let Some(cur) = doc.tracked(hunk.track).map(|s| s.primary().range())
                && doc.text().slice(cur) == hunk.before_text
            {
                doc.untrack(hunk.track);
                if self.active_hunk_id == Some(hunk.id) {
                    self.active_hunk_id = None;
                }
                continue;
            }
            kept.push(hunk);
        }
        self.hunks = kept;
        if recorded_any {
            self.nav_cursor_visited = false;
            self.generation = self.generation.saturating_add(1);
            if self.active_hunk_id.is_none() {
                self.active_hunk_id = self.hunks.first().map(|h| h.id);
            }
        }
    }

    /// Releases tracks for a document that is being closed.
    pub(crate) fn clear_document(&mut self, workspace: &mut WorkspaceSession, doc_id: DocumentId) {
        let before = self.hunks.len();
        let mut remaining = Vec::with_capacity(self.hunks.len());
        for hunk in self.hunks.drain(..) {
            if hunk.document == doc_id {
                if let Some(doc) = workspace.document_mut(doc_id) {
                    doc.untrack(hunk.track);
                }
                if self.active_hunk_id == Some(hunk.id) {
                    self.active_hunk_id = None;
                }
            } else {
                remaining.push(hunk);
            }
        }
        self.hunks = remaining;
        self.docs_pending_save.remove(&doc_id);
        self.docs_had_user_draft.remove(&doc_id);
        let cleared_conflicts = self.conflicts.clear_document(workspace, doc_id);
        if self.hunks.len() != before || cleared_conflicts {
            self.generation = self.generation.saturating_add(1);
            if self.active_hunk_id.is_none() {
                self.active_hunk_id = self.hunks.first().map(|h| h.id);
            }
        }
    }

    /// Returns live mapped hunks for `doc_id` sorted in document offset order.
    #[must_use]
    pub(crate) fn snapshots_for_doc(
        &self,
        doc_id: DocumentId,
        document: &DocumentSession,
    ) -> Vec<InlineHunkSnapshot> {
        let mut out: Vec<InlineHunkSnapshot> = self
            .hunks
            .iter()
            .filter(|h| h.document == doc_id)
            .filter_map(|h| {
                let range = document.tracked(h.track)?.primary().range();
                let after_text = document.text().slice(range.clone()).into_owned();
                Some(InlineHunkSnapshot {
                    id: h.id,
                    document: h.document,
                    path: h.path.clone(),
                    client: h.client.clone(),
                    range,
                    before_text: h.before_text.clone(),
                    after_text,
                    unsaved_in_memory: h.unsaved_in_memory,
                })
            })
            .collect();
        out.sort_by_key(|h| (h.range.start, h.id));
        out
    }

    /// Returns all live pending hunks across the workspace, sorted by path then offset.
    #[must_use]
    pub(crate) fn all_snapshots(&self, workspace: &WorkspaceSession) -> Vec<InlineHunkSnapshot> {
        let mut out: Vec<InlineHunkSnapshot> = self
            .hunks
            .iter()
            .filter_map(|h| {
                let doc = workspace.document(h.document)?;
                let range = doc.tracked(h.track)?.primary().range();
                let after_text = doc.text().slice(range.clone()).into_owned();
                Some(InlineHunkSnapshot {
                    id: h.id,
                    document: h.document,
                    path: workspace
                        .document_path(h.document)
                        .cloned()
                        .unwrap_or_else(|| h.path.clone()),
                    client: h.client.clone(),
                    range,
                    before_text: h.before_text.clone(),
                    after_text,
                    unsaved_in_memory: h.unsaved_in_memory,
                })
            })
            .collect();
        out.sort_by(|a, b| {
            a.path
                .as_str()
                .cmp(b.path.as_str())
                .then_with(|| a.range.start.cmp(&b.range.start))
                .then_with(|| a.id.cmp(&b.id))
        });
        out
    }

    /// Builds the compact multi-file summary displayed in the editor's Inline Review Bar.
    #[must_use]
    pub(crate) fn summary(
        &self,
        workspace: &WorkspaceSession,
        active_doc: Option<DocumentId>,
    ) -> InlineReviewSummary {
        let mut by_doc: BTreeMap<DocumentId, (WorkspacePath, usize)> = BTreeMap::new();
        let mut clients_seen: HashSet<&str> = HashSet::new();
        let mut clients = Vec::new();
        let mut active_doc_hunks = 0_usize;

        for hunk in &self.hunks {
            if workspace.document(hunk.document).is_none() {
                continue;
            }
            if active_doc == Some(hunk.document) {
                active_doc_hunks += 1;
            }
            if clients_seen.insert(hunk.client.as_str()) {
                clients.push(hunk.client.clone());
            }
            let entry = by_doc.entry(hunk.document).or_insert_with(|| {
                let path = workspace
                    .document_path(hunk.document)
                    .cloned()
                    .unwrap_or_else(|| hunk.path.clone());
                (path, 0)
            });
            entry.1 += 1;
        }
        let total_hunks: usize = by_doc.values().map(|(_, count)| *count).sum();
        let mut files: Vec<(DocumentId, WorkspacePath, usize)> = by_doc
            .into_iter()
            .map(|(id, (path, count))| (id, path, count))
            .collect();
        files.sort_by(|a, b| a.1.as_str().cmp(b.1.as_str()));

        InlineReviewSummary {
            total_hunks,
            total_files: files.len(),
            active_doc_hunks,
            total_conflicts: self.conflicts.total_count(),
            active_doc_conflicts: active_doc.map_or(0, |id| self.conflicts.count_for_doc(id)),
            clients,
            files,
        }
    }
}

mod collision;
mod conflicts;
mod proposals;
mod resolution;

#[cfg(test)]
pub(crate) use collision::collision_alert_for_doc_at;
pub(crate) use collision::{
    ActiveCollisionAlert, CollisionUiState, PASSIVE_COLLISION_DISPLAY_TTL_MS, current_epoch_ms,
    evaluate_collision_alert_at,
};
pub(crate) use conflicts::InlineConflictSnapshot;
pub(crate) use proposals::{
    InlineProposalHunkSnapshot, clamp_offset_range, proposal_hunks_for_doc,
    proposals_signature_for_doc, staged_file_proposals,
};

#[cfg(test)]
#[path = "agent_inline_review_tests.rs"]
mod tests;
