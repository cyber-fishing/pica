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
use pica_mcp::{AgentChange, AgentTouch, DEFAULT_COLLISION_WINDOW_MS};
use pica_workbench::review_engine::{
    AgentAttribution, CollisionAlertSummary, detect_workspace_collisions, normalize_workspace_path,
};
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

/// Process-wide store of active inline Agent changesets across all open documents.
#[derive(Debug, Default)]
pub(crate) struct InlineReviewStore {
    next_id: u64,
    generation: u64,
    active_hunk_id: Option<u64>,
    view_mode: InlineDiffViewMode,
    hunks: Vec<InlineChangeHunk>,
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

    /// Currently focused/navigated hunk ID, if any.
    #[must_use]
    pub(crate) const fn active_hunk_id(&self) -> Option<u64> {
        self.active_hunk_id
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
        if self.hunks.len() != before {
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
            clients,
            files,
        }
    }

    /// Returns deduplicated normalized agent display names with pending hunks on `doc_id`.
    #[must_use]
    pub(crate) fn clients_for_doc(&self, doc_id: DocumentId) -> Vec<String> {
        let mut out = Vec::new();
        for hunk in &self.hunks {
            if hunk.document != doc_id {
                continue;
            }
            let name = AgentAttribution::from_client(&hunk.client).display_name;
            if !out.contains(&name) {
                out.push(name);
            }
        }
        out
    }

    /// Confirms and keeps one hunk (`id`). When that resolves the last pending hunk
    /// on a document with in-memory Agent edits, persists the document atomically.
    pub(crate) fn keep_hunk(
        &mut self,
        workspace: &mut WorkspaceSession,
        id: u64,
    ) -> Option<DocumentId> {
        let pos = self.hunks.iter().position(|h| h.id == id)?;
        let hunk = self.hunks.remove(pos);
        if let Some(doc) = workspace.document_mut(hunk.document) {
            doc.untrack(hunk.track);
        }
        if self.active_hunk_id == Some(id) {
            self.active_hunk_id = self
                .hunks
                .iter()
                .find(|h| h.document == hunk.document)
                .or_else(|| self.hunks.first())
                .map(|h| h.id);
        }
        self.flush_saved_if_resolved(workspace, hunk.document);
        self.generation = self.generation.saturating_add(1);
        Some(hunk.document)
    }

    /// Confirms and keeps every pending hunk inside `doc_id`, persisting approved edits.
    pub(crate) fn keep_file(
        &mut self,
        workspace: &mut WorkspaceSession,
        doc_id: DocumentId,
    ) -> usize {
        let mut removed = 0_usize;
        let mut remaining = Vec::with_capacity(self.hunks.len());
        for hunk in self.hunks.drain(..) {
            if hunk.document == doc_id {
                if let Some(doc) = workspace.document_mut(doc_id) {
                    doc.untrack(hunk.track);
                }
                if self.active_hunk_id == Some(hunk.id) {
                    self.active_hunk_id = None;
                }
                removed += 1;
            } else {
                remaining.push(hunk);
            }
        }
        self.hunks = remaining;
        if removed > 0 {
            self.flush_saved_if_resolved(workspace, doc_id);
            if self.active_hunk_id.is_none() {
                self.active_hunk_id = self.hunks.first().map(|h| h.id);
            }
            self.generation = self.generation.saturating_add(1);
        }
        removed
    }

    /// Confirms and keeps every pending hunk across all open documents.
    pub(crate) fn keep_all(&mut self, workspace: &mut WorkspaceSession) -> usize {
        let mut touched_docs = HashSet::new();
        let count = self.hunks.len();
        for hunk in self.hunks.drain(..) {
            touched_docs.insert(hunk.document);
            if let Some(doc) = workspace.document_mut(hunk.document) {
                doc.untrack(hunk.track);
            }
        }
        self.active_hunk_id = None;
        for doc_id in touched_docs {
            self.flush_saved_if_resolved(workspace, doc_id);
        }
        if count > 0 {
            self.generation = self.generation.saturating_add(1);
        }
        count
    }

    /// Reverts one hunk (`id`) cleanly back to its exact `before_text` through a
    /// canonical undoable `Transaction` on `DocumentSession`.
    pub(crate) fn revert_hunk(
        &mut self,
        workspace: &mut WorkspaceSession,
        id: u64,
        timestamp: Timestamp,
    ) -> Result<Option<DocumentId>, String> {
        let Some(pos) = self.hunks.iter().position(|h| h.id == id) else {
            return Ok(None);
        };
        let hunk = self.hunks.remove(pos);
        let Some(doc) = workspace.document_mut(hunk.document) else {
            self.generation = self.generation.saturating_add(1);
            return Ok(Some(hunk.document));
        };
        if let Some(range) = doc.tracked(hunk.track).map(|s| s.primary().range()) {
            let tx = Transaction::new(vec![TextEdit::replace(range, hunk.before_text)])
                .with_undo_policy(UndoPolicy::Boundary)
                .with_origin(TransactionOrigin::User);
            doc.commit(None, &tx, None, timestamp)
                .map_err(|err| err.to_string())?;
        }
        doc.untrack(hunk.track);
        if self.active_hunk_id == Some(id) {
            self.active_hunk_id = self
                .hunks
                .iter()
                .find(|h| h.document == hunk.document)
                .or_else(|| self.hunks.first())
                .map(|h| h.id);
        }
        let had_user_draft = self.docs_had_user_draft.contains(&hunk.document);
        let still_has_hunks = self.hunks.iter().any(|h| h.document == hunk.document);
        if !still_has_hunks {
            self.docs_pending_save.remove(&hunk.document);
            self.docs_had_user_draft.remove(&hunk.document);
        }
        // Only write to disk on revert if the Agent's edit had already been written to disk
        // (`AutoApply`, `!hunk.unsaved_in_memory`), OR if all hunks on this doc were reverted
        // AND the user did NOT have unsaved hand-written draft edits in the buffer!
        if !hunk.unsaved_in_memory || (!still_has_hunks && !had_user_draft) {
            self.try_save_document(workspace, hunk.document);
        }
        self.generation = self.generation.saturating_add(1);
        Ok(Some(hunk.document))
    }

    /// Reverts every pending hunk inside `doc_id` back to pre-Agent text.
    ///
    /// When all hunks in `doc_id` are disjoint (the common case for 20+ section/paragraph
    /// edits), commits ONE atomic undoable `Transaction` so even reverting a whole batch
    /// can be undone in a single `Cmd+Z`. Overlapping hunks revert in exact reverse ID order.
    pub(crate) fn revert_file(
        &mut self,
        workspace: &mut WorkspaceSession,
        doc_id: DocumentId,
        timestamp: Timestamp,
    ) -> Result<usize, String> {
        let mut target_hunks = Vec::new();
        let mut remaining = Vec::with_capacity(self.hunks.len());
        for hunk in self.hunks.drain(..) {
            if hunk.document == doc_id {
                if self.active_hunk_id == Some(hunk.id) {
                    self.active_hunk_id = None;
                }
                target_hunks.push(hunk);
            } else {
                remaining.push(hunk);
            }
        }
        self.hunks = remaining;
        if target_hunks.is_empty() {
            return Ok(0);
        }
        let count = target_hunks.len();
        let any_saved_on_disk = target_hunks.iter().any(|h| !h.unsaved_in_memory);
        let had_user_draft = self.docs_had_user_draft.remove(&doc_id);
        let reverted = self.apply_reverts_for_doc(workspace, doc_id, target_hunks, timestamp);
        self.docs_pending_save.remove(&doc_id);
        if reverted.is_ok()
            && (any_saved_on_disk || (!had_user_draft && workspace.document(doc_id).is_some()))
        {
            self.try_save_document(workspace, doc_id);
        }
        if self.active_hunk_id.is_none() {
            self.active_hunk_id = self.hunks.first().map(|h| h.id);
        }
        self.generation = self.generation.saturating_add(1);
        reverted.map(|()| count)
    }

    /// Reverts every pending hunk across all files in one action.
    pub(crate) fn revert_all(
        &mut self,
        workspace: &mut WorkspaceSession,
        timestamp: Timestamp,
    ) -> Result<usize, String> {
        let doc_ids: Vec<DocumentId> = {
            let mut set = Vec::new();
            for h in &self.hunks {
                if !set.contains(&h.document) {
                    set.push(h.document);
                }
            }
            set
        };
        let mut total = 0_usize;
        for doc_id in doc_ids {
            total += self.revert_file(workspace, doc_id, timestamp)?;
        }
        Ok(total)
    }

    /// Advances (`forward = true`) or rewinds (`forward = false`) across all pending
    /// hunks across open documents, returning `(hunk_id, document, path, offset)` to reveal.
    pub(crate) fn navigate(
        &mut self,
        workspace: &WorkspaceSession,
        active_doc: Option<DocumentId>,
        forward: bool,
    ) -> Option<(u64, DocumentId, WorkspacePath, BufferOffset)> {
        let mut all = self.all_snapshots(workspace);
        if all.is_empty() {
            self.active_hunk_id = None;
            return None;
        }
        // Keep current document's hunks grouped first so cycling stays local before jumping files.
        if let Some(cur_doc) = active_doc {
            all.sort_by(|a, b| {
                let a_cur = a.document != cur_doc;
                let b_cur = b.document != cur_doc;
                a_cur
                    .cmp(&b_cur)
                    .then_with(|| a.path.as_str().cmp(b.path.as_str()))
                    .then_with(|| a.range.start.cmp(&b.range.start))
                    .then_with(|| a.id.cmp(&b.id))
            });
        }
        let next_idx = match self
            .active_hunk_id
            .and_then(|cur| all.iter().position(|h| h.id == cur))
        {
            Some(idx) if forward => (idx + 1) % all.len(),
            Some(idx) => (idx + all.len() - 1) % all.len(),
            None => 0,
        };
        let target = &all[next_idx];
        self.active_hunk_id = Some(target.id);
        self.generation = self.generation.saturating_add(1);
        Some((
            target.id,
            target.document,
            target.path.clone(),
            target.range.start,
        ))
    }

    /// Resolves the currently active hunk inside `active_doc` (falling back to the
    /// first pending hunk in `active_doc`), returning `(hunk_id, range)`.
    #[must_use]
    pub(crate) fn active_hunk_in_doc(
        &self,
        workspace: &WorkspaceSession,
        doc_id: DocumentId,
    ) -> Option<(u64, Range<BufferOffset>)> {
        let doc = workspace.document(doc_id)?;
        let snaps = self.snapshots_for_doc(doc_id, doc);
        if snaps.is_empty() {
            return None;
        }
        let target = self
            .active_hunk_id
            .and_then(|aid| snaps.iter().find(|s| s.id == aid))
            .unwrap_or(&snaps[0]);
        Some((target.id, target.range.clone()))
    }

    fn flush_saved_if_resolved(&mut self, workspace: &mut WorkspaceSession, doc_id: DocumentId) {
        let still_pending = self.hunks.iter().any(|h| h.document == doc_id);
        if !still_pending {
            let had_user_draft = self.docs_had_user_draft.remove(&doc_id);
            if self.docs_pending_save.remove(&doc_id) && !had_user_draft {
                self.try_save_document(workspace, doc_id);
            }
        }
    }

    fn try_save_document(&mut self, workspace: &mut WorkspaceSession, doc_id: DocumentId) {
        if let Err(err) = workspace.save_document(doc_id) {
            self.pending_save_errors.push((doc_id, err));
        }
    }

    fn apply_reverts_for_doc(
        &self,
        workspace: &mut WorkspaceSession,
        doc_id: DocumentId,
        mut hunks: Vec<InlineChangeHunk>,
        timestamp: Timestamp,
    ) -> Result<(), String> {
        let Some(doc) = workspace.document_mut(doc_id) else {
            return Ok(());
        };
        // Check whether all live tracked ranges are strictly disjoint.
        let mut indexed: Vec<(Range<BufferOffset>, usize)> = hunks
            .iter()
            .enumerate()
            .filter_map(|(idx, h)| {
                let r = doc.tracked(h.track)?.primary().range();
                Some((r, idx))
            })
            .collect();
        indexed.sort_by_key(|(r, idx)| (r.start, r.end, *idx));
        let all_disjoint = indexed
            .windows(2)
            .all(|pair| pair[0].0.end <= pair[1].0.start);

        if all_disjoint && !indexed.is_empty() {
            let edits: Vec<TextEdit> = indexed
                .into_iter()
                .map(|(range, idx)| TextEdit::replace(range, hunks[idx].before_text.clone()))
                .collect();
            let tx = Transaction::new(edits)
                .with_undo_policy(UndoPolicy::Boundary)
                .with_origin(TransactionOrigin::User);
            doc.commit(None, &tx, None, timestamp)
                .map_err(|err| err.to_string())?;
            for hunk in hunks {
                doc.untrack(hunk.track);
            }
            return Ok(());
        }

        // Fallback for overlapping hunks: revert in strict reverse chronological order.
        hunks.sort_by_key(|a| std::cmp::Reverse(a.id));
        for hunk in hunks {
            if let Some(range) = doc.tracked(hunk.track).map(|s| s.primary().range()) {
                let tx = Transaction::new(vec![TextEdit::replace(range, hunk.before_text)])
                    .with_undo_policy(UndoPolicy::Boundary)
                    .with_origin(TransactionOrigin::User);
                doc.commit(None, &tx, None, timestamp)
                    .map_err(|err| err.to_string())?;
            }
            doc.untrack(hunk.track);
        }
        Ok(())
    }
}

/// Evaluates whether two or more distinct normalized agents recently touched `doc_path`
/// across `recent_touches` (from `McpServer::recent_agent_touches()`) and active
/// inline-review hunks on the same document.
#[must_use]
pub(crate) fn collision_alert_for_doc(
    doc_path: &str,
    recent_touches: &[AgentTouch],
    inline_clients: &[String],
) -> Option<CollisionAlertSummary> {
    let target_doc = normalize_workspace_path(doc_path);
    let mut matching: Vec<AgentTouch> = recent_touches
        .iter()
        .filter(|touch| normalize_workspace_path(&touch.doc_path) == target_doc)
        .cloned()
        .collect();

    let base_ts = matching
        .iter()
        .map(|touch| touch.timestamp_ms)
        .max()
        .unwrap_or(1_000);
    for (idx, raw_client) in inline_clients.iter().enumerate() {
        let normalized = AgentAttribution::from_client(raw_client).display_name;
        let already_present = matching.iter().any(|touch| {
            AgentAttribution::from_client(&touch.agent_name).display_name == normalized
        });
        if !already_present {
            matching.push(AgentTouch {
                doc_path: target_doc.clone(),
                target: None,
                agent_name: normalized,
                timestamp_ms: base_ts.saturating_add(idx as u64 + 1),
                command: "doc_apply_edits".to_owned(),
                is_write: true,
            });
        }
    }

    let latest = matching.iter().max_by_key(|touch| touch.timestamp_ms)?;
    detect_workspace_collisions(
        &latest.agent_name,
        &target_doc,
        latest.target.as_deref(),
        &matching,
        latest.timestamp_ms,
        DEFAULT_COLLISION_WINDOW_MS,
    )
}

#[cfg(test)]
#[path = "agent_inline_review_tests.rs"]
mod tests;
