//! Keep, revert and navigate pending inline changes.
use super::*;

impl InlineReviewStore {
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
            self.nav_cursor_visited = false;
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
                    self.nav_cursor_visited = false;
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
        self.nav_cursor_visited = false;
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
            self.nav_cursor_visited = false;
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
                    self.nav_cursor_visited = false;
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

    /// Lightweight navigation list collecting ONLY `(target, doc, path, range)`
    /// without cloning full `before_text` / `after_text` strings on every frame (#599 L3).
    fn collect_nav_entries(
        &self,
        workspace: &crate::ipc_mcp_host::LiveWorkspace,
        active_doc: Option<DocumentId>,
    ) -> Vec<ReviewNavDestination> {
        let conflicts = self.all_conflict_snapshots(workspace);
        let mut all: Vec<ReviewNavDestination> = self
            .hunks
            .iter()
            .filter_map(|h| {
                let doc = workspace.document(h.document)?;
                let range = doc.tracked(h.track)?.primary().range();
                if conflicts.iter().any(|c| {
                    c.document == h.document
                        && range.start <= c.range.end
                        && range.end >= c.range.start
                }) {
                    return None;
                }
                let path = workspace
                    .document_path(h.document)
                    .cloned()
                    .unwrap_or_else(|| h.path.clone());
                Some(ReviewNavDestination {
                    target: ReviewNavTarget::Hunk(h.id),
                    document: Some(h.document),
                    path,
                    range,
                })
            })
            .collect();
        all.extend(conflicts.into_iter().map(|c| ReviewNavDestination {
            target: ReviewNavTarget::Conflict(c.id),
            document: Some(c.document),
            path: c.path,
            range: c.range,
        }));
        all.extend(proposals::collect_proposal_nav_entries_with_tracks(
            workspace,
            &self.tracked_proposals,
        ));
        all.sort_by(|a, b| {
            let a_cur = active_doc.is_some_and(|cur| a.document != Some(cur));
            let b_cur = active_doc.is_some_and(|cur| b.document != Some(cur));
            let kind_id = |t: ReviewNavTarget| match t {
                ReviewNavTarget::Conflict(id) => (0u8, id, 0usize),
                ReviewNavTarget::Hunk(id) => (1u8, id, 0usize),
                ReviewNavTarget::ProposalEdit {
                    proposal_id,
                    edit_index,
                } => (2u8, proposal_id, edit_index),
                ReviewNavTarget::ProposalFile(id) => (3u8, id, 0usize),
            };
            a_cur
                .cmp(&b_cur)
                .then_with(|| a.path.as_str().cmp(b.path.as_str()))
                .then_with(|| a.range.start.cmp(&b.range.start))
                .then_with(|| kind_id(a.target).cmp(&kind_id(b.target)))
        });
        all
    }

    /// Active navigation target currently focused in the unified review flow.
    #[must_use]
    pub(crate) fn active_target(&self) -> Option<ReviewNavTarget> {
        self.active_nav_target()
    }

    /// Returns `true` when the user is actively focusing a review target.
    #[must_use]
    pub(crate) const fn has_active_nav_focus(&self) -> bool {
        self.nav_cursor_visited
            && (self.active_hunk_id.is_some()
                || self.active_conflict_id.is_some()
                || self.active_proposal_target.is_some())
    }

    /// Explicitly focuses one review target (e.g. clicking a pending block or
    /// selecting a file from the Change List dropdown).
    pub(crate) fn focus_target(&mut self, target: ReviewNavTarget) {
        match target {
            ReviewNavTarget::Hunk(id) => {
                self.active_hunk_id = Some(id);
                self.active_conflict_id = None;
                self.active_proposal_target = None;
            }
            ReviewNavTarget::Conflict(id) => {
                self.active_conflict_id = Some(id);
                self.active_hunk_id = None;
                self.active_proposal_target = None;
            }
            prop @ (ReviewNavTarget::ProposalEdit { .. } | ReviewNavTarget::ProposalFile(_)) => {
                self.active_proposal_target = Some(prop);
                self.active_hunk_id = None;
                self.active_conflict_id = None;
            }
        }
        self.nav_cursor_visited = true;
        self.generation = self.generation.saturating_add(1);
    }

    /// Exits review navigation focus (`Esc`) while preserving all pending items (#585 §5.2).
    pub(crate) fn exit_nav_focus(&mut self) -> bool {
        let had = self.has_active_nav_focus();
        self.nav_cursor_visited = false;
        self.active_hunk_id = None;
        self.active_conflict_id = None;
        self.active_proposal_target = None;
        if had {
            self.generation = self.generation.saturating_add(1);
        }
        had
    }

    /// Picks the next remaining pending review target after one item was decided,
    /// staying inside `active_doc` first and rolling into the next pending file
    /// when `active_doc` has no remaining changes (#585 §5.1).
    pub(crate) fn advance_to_next_remaining(
        &mut self,
        workspace: &crate::ipc_mcp_host::LiveWorkspace,
        active_doc: Option<DocumentId>,
    ) -> Option<ReviewNavDestination> {
        let all = self.collect_nav_entries(workspace, active_doc);
        let chosen = if let Some(cur) = self.active_nav_target() {
            all.iter()
                .find(|entry| entry.target == cur)
                .or_else(|| all.first())
                .cloned()
        } else {
            all.first().cloned()
        };
        let Some(dest) = chosen else {
            self.active_hunk_id = None;
            self.active_conflict_id = None;
            self.active_proposal_target = None;
            self.nav_cursor_visited = false;
            return None;
        };
        self.focus_target(dest.target);
        Some(dest)
    }

    /// Unified per-file summary for the single-line Review Bar's Change List dropdown:
    /// merges inline hunks, merge conflicts, and staged text-edit proposals per file.
    #[must_use]
    pub(crate) fn unified_file_changes(
        &self,
        workspace: &crate::ipc_mcp_host::LiveWorkspace,
    ) -> Vec<UnifiedFileChangeEntry> {
        let mut by_path: BTreeMap<WorkspacePath, UnifiedFileChangeEntry> = BTreeMap::new();
        for entry in self.collect_nav_entries(workspace, None) {
            if matches!(entry.target, ReviewNavTarget::ProposalFile(_)) {
                continue;
            }
            let item =
                by_path
                    .entry(entry.path.clone())
                    .or_insert_with(|| UnifiedFileChangeEntry {
                        path: entry.path.clone(),
                        document: entry.document,
                        change_count: 0,
                        hunk_count: 0,
                        conflict_count: 0,
                        proposal_ids: Vec::new(),
                        first_target: entry.target,
                        first_range: entry.range.clone(),
                    });
            if item.document.is_none() {
                item.document = entry.document;
            }
            item.change_count += 1;
            match entry.target {
                ReviewNavTarget::Hunk(_) => item.hunk_count += 1,
                ReviewNavTarget::Conflict(_) => item.conflict_count += 1,
                ReviewNavTarget::ProposalEdit { proposal_id, .. } => {
                    if !item.proposal_ids.contains(&proposal_id) {
                        item.proposal_ids.push(proposal_id);
                    }
                }
                ReviewNavTarget::ProposalFile(_) => {}
            }
        }
        by_path.into_values().collect()
    }

    pub(super) fn note_user_edit_inner(
        &mut self,
        doc_id: DocumentId,
        mut doc: Option<&mut DocumentSession>,
        edited_range: Option<Range<BufferOffset>>,
    ) {
        let mut had_hunk = false;
        let mut converged_any = false;
        let mut remaining = Vec::with_capacity(self.hunks.len());
        for mut hunk in self.hunks.drain(..) {
            if hunk.document != doc_id {
                remaining.push(hunk);
                continue;
            }
            had_hunk = true;
            let mut take_over = false;
            if let Some(session) = doc.as_deref()
                && let Some(sel) = session.tracked(hunk.track)
            {
                let cur = sel.primary().range();
                let current_text = session.text().slice(cur.clone()).into_owned();
                let text_mutated = current_text != hunk.after_text;
                let same_edited_block = edited_range.as_ref().is_some_and(|ed| {
                    let syntax = session.syntax();
                    let hunk_blk = syntax.top_level_index_at(cur.start);
                    let edit_blk = syntax.top_level_index_at(ed.start);
                    (hunk_blk.is_some() && hunk_blk == edit_blk)
                        || (cur.start <= ed.end && ed.start <= cur.end)
                });
                if text_mutated || same_edited_block {
                    take_over = true;
                } else {
                    hunk.last_range = cur;
                    hunk.after_text = current_text;
                }
            }
            if take_over {
                converged_any = true;
                if let Some(session) = doc.as_deref_mut() {
                    session.untrack(hunk.track);
                }
                if self.active_hunk_id == Some(hunk.id) {
                    self.active_hunk_id = None;
                    self.nav_cursor_visited = false;
                }
            } else {
                remaining.push(hunk);
            }
        }
        self.hunks = remaining;
        if had_hunk {
            self.docs_had_user_draft.insert(doc_id);
        }
        if converged_any {
            if self.active_hunk_id.is_none() {
                self.active_hunk_id = self.hunks.first().map(|h| h.id);
            }
            self.inserted_ranges_cache.borrow_mut().clear();
            self.generation = self.generation.saturating_add(1);
        }
    }

    fn active_nav_target(&self) -> Option<ReviewNavTarget> {
        if let Some(cid) = self.active_conflict_id {
            Some(ReviewNavTarget::Conflict(cid))
        } else if let Some(prop) = self.active_proposal_target {
            Some(prop)
        } else {
            self.active_hunk_id.map(ReviewNavTarget::Hunk)
        }
    }

    /// Returns `(current_1based_or_0, total)` for displaying navigation progress
    /// beside the review bar's `↑` / `↓` controls.
    #[must_use]
    pub(crate) fn nav_position(
        &self,
        workspace: &crate::ipc_mcp_host::LiveWorkspace,
        active_doc: Option<DocumentId>,
    ) -> Option<(usize, usize)> {
        let all = self.collect_nav_entries(workspace, active_doc);
        if all.is_empty() {
            return None;
        }
        let current = if self.nav_cursor_visited {
            self.active_nav_target()
                .and_then(|cur| all.iter().position(|entry| entry.target == cur))
                .map_or(0, |idx| idx + 1)
        } else {
            0
        };
        Some((current, all.len()))
    }

    /// Advances (`forward = true`) or rewinds (`forward = false`) across all pending
    /// inline hunks AND multi-agent merge conflicts across open documents.
    pub(crate) fn navigate(
        &mut self,
        workspace: &crate::ipc_mcp_host::LiveWorkspace,
        active_doc: Option<DocumentId>,
        forward: bool,
    ) -> Option<ReviewNavDestination> {
        let all = self.collect_nav_entries(workspace, active_doc);
        if all.is_empty() {
            self.active_hunk_id = None;
            self.active_conflict_id = None;
            self.active_proposal_target = None;
            self.nav_cursor_visited = false;
            return None;
        }
        let next_idx = if !self.nav_cursor_visited {
            if forward { 0 } else { all.len() - 1 }
        } else {
            match self
                .active_nav_target()
                .and_then(|cur| all.iter().position(|entry| entry.target == cur))
            {
                Some(idx) if forward => (idx + 1) % all.len(),
                Some(idx) => (idx + all.len() - 1) % all.len(),
                None if forward => 0,
                None => all.len() - 1,
            }
        };
        let target = all[next_idx].clone();
        self.focus_target(target.target);
        Some(target)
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

    /// Cached per-`(doc, rev, generation, view_mode)` version of
    /// [`Self::inserted_buffer_ranges`] so scroll, hover, and cursor-blink frames
    /// never recompute Myers diffs across the document (#599 L3).
    #[must_use]
    pub(crate) fn inserted_buffer_ranges_cached(
        &self,
        doc_id: DocumentId,
        revision: u64,
        hunks: &[InlineHunkSnapshot],
    ) -> Vec<Range<BufferOffset>> {
        if matches!(self.view_mode, InlineDiffViewMode::Clean) || hunks.is_empty() {
            return Vec::new();
        }
        let key = InsertedRangesCacheKey {
            doc_id,
            revision,
            generation: self.generation,
            view_mode: self.view_mode,
        };
        if let Some(hit) = self.inserted_ranges_cache.borrow().get(&key) {
            return hit.clone();
        }
        let computed = crate::editor_decorations::merge_non_overlapping_ranges(
            self.inserted_buffer_ranges(hunks),
        );
        let mut cache = self.inserted_ranges_cache.borrow_mut();
        if cache.len() >= 64 {
            cache.clear();
        }
        cache.insert(key, computed.clone());
        computed
    }

    /// Maps each pending inline hunk in `hunks` to its exact word/CJK-level
    /// newly inserted/replaced byte ranges inside the live buffer.
    ///
    /// Returns an empty list in [`InlineDiffViewMode::Clean`] so final-draft
    /// preview shows completely unhighlighted prose.
    #[must_use]
    pub(crate) fn inserted_buffer_ranges(
        &self,
        hunks: &[InlineHunkSnapshot],
    ) -> Vec<Range<BufferOffset>> {
        if matches!(self.view_mode, InlineDiffViewMode::Clean) {
            return Vec::new();
        }
        let mut out = Vec::new();
        for hunk in hunks {
            if hunk.range.is_empty() {
                continue;
            }
            if hunk.before_text.is_empty() {
                out.push(hunk.range.clone());
                continue;
            }
            let ops = diff_editorial_tokens(&hunk.before_text, &hunk.after_text);
            let mut cursor = 0usize;
            for op in ops {
                match op {
                    DiffOp::Equal(s) => cursor += s.len(),
                    DiffOp::Delete(_) => {}
                    DiffOp::Insert(s) => {
                        let start = BufferOffset::new(hunk.range.start.get() + cursor);
                        cursor += s.len();
                        let end = BufferOffset::new(
                            (hunk.range.start.get() + cursor).min(hunk.range.end.get()),
                        );
                        if start < end {
                            out.push(start..end);
                        }
                    }
                }
            }
        }
        out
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
