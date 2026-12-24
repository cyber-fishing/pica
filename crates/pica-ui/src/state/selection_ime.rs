//! Selection, history, find/replace, projection, IME, and edit commit helpers on [`WindowViewMut`].

use std::ops::Range;

use pica_buffer::{BufferOffset, Selection, SelectionSet, TextSource, Timestamp, Transaction};
use pica_editor::{
    Direction, DocumentSession, PaneId, PaneState, ProjectionPolicy, SessionError,
    ViewportProjection,
};
use pica_workspace::DocumentId;

use super::host::*;
use super::types::*;

impl WindowViewMut<'_> {
    /// Returns the Unicode word byte range surrounding `offset` in the active document (#550).
    #[must_use]
    pub(crate) fn word_range_at(&self, offset: BufferOffset) -> Option<Range<BufferOffset>> {
        use unicode_segmentation::UnicodeSegmentation as _;
        let id = self.active_document()?;
        let document = self.workspace.document(id)?;
        let text = document.text();
        let row = text.offset_to_point(offset).row;
        let line_range = text.line_range(row)?;
        let line = text.slice(line_range.clone());
        let local = offset
            .get()
            .saturating_sub(line_range.start.get())
            .min(line.len());
        let mut chosen = None;
        for (idx, word) in line.split_word_bound_indices() {
            let end = idx + word.len();
            if local >= idx && local <= end {
                chosen = Some(idx..end);
                if local < end {
                    break;
                }
            }
        }
        Some(chosen.map_or(offset..offset, |r| {
            BufferOffset::new(line_range.start.get() + r.start)
                ..BufferOffset::new(line_range.start.get() + r.end)
        }))
    }

    /// Returns the full logical line / paragraph range containing `offset` (#550).
    #[must_use]
    pub(crate) fn block_range_at(&self, offset: BufferOffset) -> Option<Range<BufferOffset>> {
        let id = self.active_document()?;
        let document = self.workspace.document(id)?;
        let text = document.text();
        let row = text.offset_to_point(offset).row;
        text.line_range(row)
    }

    /// Sets the primary selection to an explicit oriented `(anchor, head)` pair (#550).
    pub(crate) fn set_selection_anchor_head(
        &mut self,
        anchor: BufferOffset,
        head: BufferOffset,
    ) -> bool {
        let Some(id) = self.active_document() else {
            return false;
        };
        let Some(pane_id) = self.window.active_pane_id(id) else {
            return false;
        };
        let Some(document) = self.workspace.document_mut(id) else {
            return false;
        };
        let Some(pane) = document.pane_mut(pane_id) else {
            return false;
        };
        self.window.vertical_goal = None;
        self.window.visual_goal = None;
        self.window.caret_affinity = None;
        let next = SelectionSet::single(Selection::new(anchor, head));
        if pane.selections() == &next {
            return false;
        }
        pane.set_selections(next);
        true
    }

    /// Selects the Unicode word surrounding `offset` (double-click).
    pub fn select_word_at(&mut self, offset: BufferOffset) -> bool {
        let Some(range) = self.word_range_at(offset) else {
            return false;
        };
        self.select_buffer_range(range, false)
    }

    /// Selects the full logical line / paragraph containing `offset` (triple-click).
    pub fn select_block_at(&mut self, offset: BufferOffset) -> bool {
        let Some(line_range) = self.block_range_at(offset) else {
            return false;
        };
        self.select_buffer_range(line_range, false)
    }

    /// Undoes the active document's last undo step. `false` means no-op or failure.
    pub fn undo(&mut self) -> bool {
        if self.is_read_only() {
            return false;
        }
        self.ime_cancel();
        self.history(DocumentSession::undo)
    }

    /// Redoes the active document's last undone step. `false` means no-op or failure.
    pub fn redo(&mut self) -> bool {
        if self.is_read_only() {
            return false;
        }
        self.ime_cancel();
        self.history(DocumentSession::redo)
    }

    /// Moves the active pane's carets by one grapheme in the display projection.
    /// With `extend`, selection anchors remain fixed.
    pub fn move_caret(&mut self, direction: Direction, extend: bool) -> bool {
        let Some(id) = self.active_document() else {
            return false;
        };
        self.ime_cancel();
        let Some((document, pane)) = self.document_and_pane(id) else {
            return false;
        };
        let reveal = crate::document::effective_reveal_ranges(pane, pane.projection(), None);
        let projection = ViewportProjection::new(
            document.text(),
            document.syntax(),
            pane.projection(),
            &reveal,
            None,
        );
        let selections = pane.selections().clone();
        let mut moved = Vec::with_capacity(selections.selections().len());
        for selection in selections.iter() {
            let head = if !extend && !selection.is_empty() {
                match direction {
                    Direction::Left => selection.start(),
                    Direction::Right => selection.end(),
                }
            } else {
                crate::editor_motion::caret_step_visible(
                    document.text(),
                    &projection,
                    selection.head,
                    direction,
                )
            };
            moved.push(if extend {
                Selection::new(selection.anchor, head)
            } else {
                Selection::caret(head)
            });
        }
        let primary = moved[selections.primary_index()];
        let others = moved
            .into_iter()
            .enumerate()
            .filter_map(|(index, selection)| {
                (index != selections.primary_index()).then_some(selection)
            });
        let moved = SelectionSet::new(primary, others);
        let changed = moved != selections;
        if changed && let Some(pane) = self.active_pane_mut(id) {
            pane.set_selections(moved);
        }
        if changed {
            if let Some(doc) = self.workspace.document_mut(id) {
                doc.break_undo_step();
            }
            self.clear_vertical_goal();
            self.sync_table_menu(id);
        }
        changed
    }

    /// Selects the active document's full buffer.
    pub fn select_all(&mut self) -> bool {
        let Some(id) = self.active_document() else {
            return false;
        };
        if self.window.composition.is_some() {
            self.ime_cancel();
        }
        let Some(document) = self.workspace.document(id) else {
            return false;
        };
        self.select_buffer_range(BufferOffset::ZERO..document.text().end(), false)
    }

    /// Sets the active pane's selection in UTF-8 buffer coordinates.
    ///
    /// With `extend`, the current primary anchor is retained and `range.end`
    /// becomes the new head. Otherwise `range` is selected from start to end.
    /// Invalid UTF-8 boundaries or offsets are rejected without mutation.
    pub fn select_buffer_range(&mut self, range: Range<BufferOffset>, extend: bool) -> bool {
        self.window.pointer_press_gen = self.window.pointer_press_gen.wrapping_add(1);
        self.window.caret_affinity = None;
        let Some(id) = self.active_document() else {
            return false;
        };
        self.ime_cancel();
        let Some((document, pane)) = self.document_and_pane(id) else {
            return false;
        };
        let selection = if extend {
            Selection::new(pane.selections().primary().anchor, range.end)
        } else {
            Selection::new(range.start, range.end)
        };
        let selections = SelectionSet::single(selection);
        if selections.check(document.text()).is_err() {
            return false;
        }
        let changed = pane.selections() != &selections;
        if changed && let Some(pane) = self.active_pane_mut(id) {
            pane.set_selections(selections);
        }
        if changed {
            if let Some(doc) = self.workspace.document_mut(id) {
                doc.break_undo_step();
            }
            self.clear_vertical_goal();
            self.sync_table_menu(id);
        }
        changed
    }

    /// Deletes the active selections. The caller owns the clipboard.
    pub fn cut_selection(&mut self) -> bool {
        self.insert_text("")
    }

    /// Switches the active pane's projection without changing its selections.
    /// Any transient composition is cancelled at this view boundary.
    pub fn set_projection(&mut self, policy: ProjectionPolicy) -> bool {
        let Some(id) = self.active_document() else {
            return false;
        };
        self.ime_cancel();
        let Some(pane) = self.active_pane_mut(id) else {
            return false;
        };
        let prev_policy = pane.projection();
        let changed = prev_policy != policy;
        pane.set_projection(policy);
        if changed {
            self.window.record_g1_projection_change(prev_policy, policy);
            self.clear_vertical_goal();
        }
        if !policy.is_rendered() {
            self.window.media_player_focus_index = None;
        }
        if policy.is_read_only() || !policy.is_rendered() {
            if self.window.sub.table_menu.active_cell.is_some() {
                let _ = self.window.step_and_apply_g3(
                    pica_workbench::state_graph::g3_runtime::G3Event::ExitTableOrToRaw,
                    false,
                    None,
                );
            } else {
                self.window.sub.table_menu.close();
                self.window.sub.table_menu.table_range = None;
                self.window.sub.table_menu.active_cell = None;
            }
        } else {
            self.sync_table_menu(id);
        }
        if let Some(dock_pane) = self.window.sub.dock.active_mut() {
            dock_pane.projections.insert(id, policy);
        }
        changed
    }

    /// Returns whether the active Markdown document surface currently owns
    /// keyboard, clipboard-paste, and IME input (not obscured by non-document
    /// surfaces, blocking modals/drawers, or focus on another Rune control).
    #[must_use]
    pub(crate) fn editor_accepts_input(&self, tx: &rune::Tx) -> bool {
        if !self.window.editor_focused
            || self.active_document().is_none()
            || tx.text_focused()
            || self.window.has_blocking_overlay()
            || crate::workbench_chrome::effective_surface(self.window)
                != crate::workbench_host::ActiveSurface::Document
        {
            return false;
        }
        tx.focused().is_none_or(|focused| {
            focused == crate::view::EDITOR_KEY || focused.ends_with("-editor")
        })
    }

    /// Returns whether the active document pane currently has an active IME
    /// composition or marked range.
    #[must_use]
    pub(crate) fn is_composing(&self) -> bool {
        self.window.composition.is_some()
            || self
                .active_document()
                .and_then(|id| self.document_and_pane(id))
                .is_some_and(|(_, pane)| pane.marked_range().is_some())
    }

    fn ime_write_blocked(&self) -> bool {
        let surface_is_doc = crate::workbench_chrome::effective_surface(self.window)
            == crate::workbench_host::ActiveSurface::Document;
        let ctx = self
            .window
            .host_write_context(surface_is_doc, self.is_read_only(), false);
        pica_workbench::state_graph::g2_runtime::check_doc_write_allowed(ctx, "user", "ime", None)
            .is_err()
    }

    /// Updates ephemeral IME preedit without modifying the document's Rope.
    ///
    /// The marked range is the selection active when composition begins.
    /// While it is active Pica's structural commands are frozen. Empty preedit
    /// cancels the composition. Selection changes are also composition boundaries.
    #[cfg(test)]
    pub fn ime_preedit(&mut self, text: String) {
        self.ime_preedit_with(text, None, Vec::new());
    }

    /// Updates ephemeral IME preedit along with its OS-reported cursor range
    /// and conversion clauses so the visible caret tracks Pinyin typing live.
    pub fn ime_preedit_with(
        &mut self,
        text: String,
        cursor: Option<(usize, usize)>,
        clauses: Vec<rune::Clause>,
    ) {
        if self.ime_write_blocked() {
            let _ = self.window.step_g3(
                pica_workbench::state_graph::g3_runtime::G3Event::ImePreedit,
                true,
            );
            return;
        }
        if self.window.pointer_pressing || self.window.pointer_drag_scroll.is_some() {
            self.window.clear_pointer_gesture();
        }
        if self.window.ime_cancelled_waiting_reset {
            let _ = self.window.step_and_apply_g3(
                pica_workbench::state_graph::g3_runtime::G3Event::NextCleanInput,
                false,
                None,
            );
        }
        self.window.ime_cancelled_waiting_reset = false;
        if text.is_empty() {
            self.clear_composition_state(false);
            return;
        }
        let was_composing = self.window.composition.is_some();
        let Some(id) = self.active_document() else {
            return;
        };
        let Some(pane_id) = self.window.active_pane_id(id) else {
            return;
        };
        let prev_same = self
            .window
            .composition
            .as_ref()
            .filter(|c| c.document == id && c.pane == pane_id)
            .map(|c| (c.text.clone(), c.caret_byte));
        let range = if prev_same.is_some() {
            self.workspace
                .document(id)
                .and_then(|document| document.pane(pane_id))
                .and_then(PaneState::marked_range)
        } else {
            self.cancel_composition();
            self.document_and_pane(id)
                .map(|(_, pane)| pane.selections().primary().range())
        };
        let Some(range) = range else {
            return;
        };
        if !was_composing {
            let _ = self.window.step_g3(
                pica_workbench::state_graph::g3_runtime::G3Event::ImePreedit,
                false,
            );
        }
        if let Some(pane) = self.active_pane_mut(id) {
            pane.set_marked_range(Some(range));
        }
        let clamped_cursor = crate::input_modality::clamp_preedit_cursor(&text, cursor);
        let caret_byte = crate::input_modality::resolve_preedit_caret(
            &text,
            clamped_cursor,
            &clauses,
            prev_same.as_ref().map(|(t, _)| t.as_str()),
            prev_same.as_ref().map(|(_, c)| *c),
        );
        self.window.caret_affinity = None;
        self.window.input_modality.on_ime_preedit(&text);
        self.window.caret_blink_visible = true;
        self.window.composition = Some(Composition {
            document: id,
            pane: pane_id,
            text,
            cursor: clamped_cursor,
            caret_byte,
            clauses,
        });
    }

    /// Cancels ephemeral IME preedit without modifying document text.
    pub fn ime_cancel(&mut self) {
        self.cancel_composition();
    }

    /// Commits IME text exactly once through Pica's plain insert command.
    ///
    /// The preedit and marked range are cleared before the commit. Empty IME
    /// text deletes the range selected for composition, as the core command
    /// specifies; an empty caret-only commit is a no-op.
    pub fn ime_commit(&mut self, text: String) -> bool {
        if self.window.ime_cancelled_waiting_reset && self.window.composition.is_none() {
            let _ = self.window.step_and_apply_g3(
                pica_workbench::state_graph::g3_runtime::G3Event::ConsumeStaleCommit,
                false,
                None,
            );
            return false;
        }
        if self.ime_write_blocked() {
            let _ = self.window.step_and_apply_g3(
                pica_workbench::state_graph::g3_runtime::G3Event::ImeCommit,
                true,
                Some(self.workspace),
            );
            return false;
        }
        if self.window.pointer_pressing || self.window.pointer_drag_scroll.is_some() {
            self.window.clear_pointer_gesture();
        }
        let was_composing = self.window.composition.is_some();
        if was_composing {
            let _ = self.window.step_and_apply_g3(
                pica_workbench::state_graph::g3_runtime::G3Event::ImeCommit,
                false,
                Some(self.workspace),
            );
        } else {
            self.clear_composition_state(false);
        }
        self.window
            .input_modality
            .on_ime_commit(&text, was_composing);
        self.insert_text(&text)
    }

    /// Returns ephemeral IME composition text, or `None` when not composing.
    #[must_use]
    pub fn composition_text(&self) -> Option<&str> {
        self.window
            .composition
            .as_ref()
            .map(|composition| composition.text.as_str())
    }

    /// Returns the shared session and pane owned for a document tab.
    #[must_use]
    pub fn document_and_pane(&self, id: DocumentId) -> Option<(&DocumentSession, &PaneState)> {
        let document = self.workspace.document(id)?;
        let pane = document.pane(self.window.active_pane_id(id)?)?;
        Some((document, pane))
    }

    pub(super) fn edit(
        &mut self,
        command: impl FnOnce(&DocumentSession, &PaneState) -> Option<Transaction>,
    ) -> bool {
        if self.is_read_only() {
            let ctx = self.window.host_write_context(true, true, false);
            let _ = pica_workbench::state_graph::g2_runtime::check_doc_write_allowed(
                ctx,
                "user",
                "edit_doc",
                Some(&mut self.window.graph_trace),
            );
            return false;
        }
        self.window.caret_affinity = None;
        let Some(id) = self.active_document() else {
            return false;
        };
        let Some(pane_id) = self.window.active_pane_id(id) else {
            return false;
        };
        let timestamp = self.timestamp();
        let Some(document) = self.workspace.document_mut(id) else {
            self.record_session_error(SessionError::UnknownPane(pane_id));
            return false;
        };
        if document.pane(pane_id).is_none() {
            self.record_session_error(SessionError::UnknownPane(pane_id));
            return false;
        }
        let expected = document.revision();
        let Some(pane) = document.pane(pane_id) else {
            return false;
        };
        let Some(transaction) = command(document, pane) else {
            return false;
        };
        match document.commit(Some(pane_id), &transaction, Some(expected), timestamp) {
            Ok(_) => {
                self.window.status = None;
                self.note_document_mutated(id);
                true
            }
            Err(error) => {
                self.window.status =
                    Some(format!("could not edit {}: {error}", self.path_text(id)));
                false
            }
        }
    }

    /// Notifies autosave, crash recovery, inline diagnostics, Files dirty badges,
    /// and table menu tracking after any mutation to `id`.
    pub(crate) fn note_document_mutated(&mut self, id: DocumentId) {
        let doc_label = self
            .workspace
            .document_path(id)
            .map_or_else(|| format!("{id:?}"), |p| p.as_str().to_owned());
        let _ = self.g4.step(
            id,
            &doc_label,
            self.save_flow.is_saving(id),
            pica_workbench::state_graph::g4_runtime::G4Event::MutateDoc,
        );
        let now = std::time::Instant::now();
        let files = &self.window.settings_panel.applied_settings().files;
        self.window.sub.autosave.note_edit(id, files, now);
        self.window.sub.recovery.schedule(id, now);
        if let crate::workbench_host::WindowSessionMode::QuickNote {
            session_placeholders,
        } = &mut self.window.sub.session_mode
            && let Some(rel) = self.workspace.document_path(id)
        {
            session_placeholders.remove(rel.as_str());
        }
        self.window
            .sub
            .problems
            .notify_document_changed(Some(id), self.workspace);
        self.window
            .sub
            .files_panel
            .sync_open_documents(self.workspace);
        // Editing any preview document promotes it to a permanent tab.
        let doc_tab = crate::dock::PaneTab::Document(id);
        for dock_pane in self.window.sub.dock.panes.values_mut() {
            dock_pane.keep_preview(&doc_tab);
        }
        if let Some(ref mut review) = self.inline_review {
            let pid = self.window.active_pane_id(id);
            review.note_user_edit_in_pane(id, self.workspace.document_mut(id), pid);
        }
        if let Some(doc) = self.workspace.document(id) {
            if let Some(highlight) = self.highlight {
                highlight.advance_owner_revision(id, doc.revision());
            }
            if self.window.sub.mermaid_zoom.has_document(id) {
                let live = crate::rich_islands::mermaid::collect_mermaid_block_offsets(
                    doc.syntax(),
                    doc.text(),
                );
                self.window
                    .sub
                    .mermaid_zoom
                    .prune_document_offsets(id, &live);
            }
        }
        self.window.caret_blink_visible = true;
        self.window.caret_onscreen.set(true);
        self.sync_table_menu(id);
    }

    /// Synchronizes [`TableMenuState`] with the active pane's caret inside `id`.
    pub(crate) fn sync_table_menu(&mut self, id: DocumentId) {
        if let Some(pane_id) = self.window.active_pane_id(id)
            && let Some(doc) = self.workspace.document(id)
            && let Some(pane) = doc.pane(pane_id)
        {
            let was_in_cell = self.window.sub.table_menu.active_cell.is_some();
            let read_only = pane.projection().is_read_only();
            self.window.sub.table_menu.sync_from_pane(doc, pane);
            let now_in_cell = self.window.sub.table_menu.active_cell.is_some();
            if !was_in_cell && now_in_cell {
                let res = pica_workbench::state_graph::g3_runtime::step_g3(
                    pica_workbench::state_graph::g3_runtime::G3Node::Idle,
                    pica_workbench::state_graph::g3_runtime::G3Event::EnterTableCell,
                    read_only,
                    Some(&mut self.window.graph_trace),
                );
                if !res.allowed {
                    self.window.sub.table_menu.active_cell = None;
                }
            } else if was_in_cell && !now_in_cell {
                let _ = pica_workbench::state_graph::g3_runtime::step_g3(
                    pica_workbench::state_graph::g3_runtime::G3Node::TableCellEditing,
                    pica_workbench::state_graph::g3_runtime::G3Event::ExitTableOrToRaw,
                    false,
                    Some(&mut self.window.graph_trace),
                );
            }
        }
    }

    /// Resets the caret blink phase on user interaction so the caret stays solid while active.
    pub(crate) fn touch_caret(&mut self, clock: f64) {
        self.window.caret_activity_at = clock;
        self.window.caret_blink_visible = true;
        self.window.caret_onscreen.set(true);
    }

    pub(super) fn history(
        &mut self,
        operation: fn(
            &mut DocumentSession,
            Option<PaneId>,
        ) -> Result<Option<pica_editor::DocumentChange>, SessionError>,
    ) -> bool {
        let Some(id) = self.active_document() else {
            return false;
        };
        let Some(pane) = self.window.active_pane_id(id) else {
            return false;
        };
        let Some(document) = self.workspace.document_mut(id) else {
            self.record_session_error(SessionError::UnknownPane(pane));
            return false;
        };
        match operation(document, Some(pane)) {
            Ok(Some(_)) => {
                self.window.status = None;
                self.note_document_mutated(id);
                true
            }
            Ok(None) => false,
            Err(error) => {
                self.window.status = Some(error.to_string());
                false
            }
        }
    }

    pub(super) fn active_pane_mut(&mut self, id: DocumentId) -> Option<&mut PaneState> {
        let pane = self.window.active_pane_id(id)?;
        self.workspace.document_mut(id)?.pane_mut(pane)
    }

    pub(super) fn cancel_composition(&mut self) {
        self.clear_composition_state(true);
    }

    fn clear_composition_state(&mut self, arm_zombie_guard: bool) {
        let Some(composition) = self.window.composition.take() else {
            return;
        };
        if arm_zombie_guard {
            self.window.ime_cancelled_waiting_reset = true;
        }
        if let Some(pane) = self
            .workspace
            .document_mut(composition.document)
            .and_then(|document| document.pane_mut(composition.pane))
        {
            pane.set_marked_range(None);
        }
    }

    pub(super) fn timestamp(&mut self) -> Timestamp {
        let now_ms = monotonic_now_timestamp().as_millis();
        let ms = now_ms.max(*self.next_timestamp);
        *self.next_timestamp = ms;
        Timestamp::from_millis(ms)
    }

    pub(super) fn record_session_error(&mut self, error: SessionError) {
        self.window.status = Some(error.to_string());
    }

    pub(super) fn path_text(&self, id: DocumentId) -> String {
        self.document_path(id)
            .map_or_else(|| "document".to_owned(), ToString::to_string)
    }
}
