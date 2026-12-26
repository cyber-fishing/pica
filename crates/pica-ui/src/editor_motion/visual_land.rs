//! Probed visual landing, legacy fallback, and `WindowViewMut` motion application.

use pica_buffer::{BufferOffset, Selection, SelectionSet};
use pica_editor::PaneId;
use pica_workspace::DocumentId;
use rune::Tx;

use crate::state::{WindowHost as _, WindowViewMut, WorkbenchState};

use super::logical::*;
use super::visual_step::*;
use super::visual_types::*;

/// Installs the probed landing after verifying the full [`VisualFence`]: maps
/// the rendered byte through the leaf's omission-aware segment table, breaks the
/// undo coalescing step, updates the scoped [`VisualGoal`], and reveals the caret.
pub(super) fn land(
    state: &mut WorkbenchState,
    prep: &VisualPrep,
    target: VisualTarget,
    goal_x: f32,
    tx: &mut Tx,
) {
    let key = WorkbenchState::event_key(tx).to_owned();
    let mut landed = false;
    let mut reveal_vrow: Option<String> = None;
    let mut next_step: Option<QueuedVisualStep> = None;
    state.route(&key, |window| {
        if !fence_matches(window, &key, prep) {
            window
                .window
                .visual_motion_queue
                .abort_if_matching(prep.flight_gen);
            return;
        }
        if !prep.up
            && !prep.extend
            && matches!(target, VisualTarget::Edge)
            && window.leave_trailing_block(pica_editor::commands::TrailingEscape::VisualBottomEdge)
        {
            landed = true;
            window
                .window
                .visual_motion_queue
                .abort_if_matching(prep.flight_gen);
            return;
        }
        let (head, hit_boundary_dir, upstream_affinity) = {
            let Some((document, pane)) = window.document_and_pane(prep.fence.document) else {
                window
                    .window
                    .visual_motion_queue
                    .abort_if_matching(prep.flight_gen);
                return;
            };
            let text = document.text();
            let text_end = text.end();
            let mut upstream_hint = None;
            let mut resolved = match &target {
                VisualTarget::Byte(leaf, byte, hint) => {
                    reveal_vrow.clone_from(&leaf.vrow_key);
                    upstream_hint = *hint;
                    leaf.rendered_to_buffer(text, *byte)
                }
                VisualTarget::Buffer(off, vrow) => {
                    reveal_vrow.clone_from(vrow);
                    snap_to_grapheme(text, *off)
                }
                VisualTarget::Edge => {
                    let block_count = document.syntax().top_level_count();
                    let target_block = if prep.up {
                        0
                    } else {
                        block_count.saturating_sub(1)
                    };
                    reveal_vrow = crate::view::virtual_row_key_for_window(
                        window.window,
                        prep.fence.document,
                        target_block,
                        block_count,
                    )
                    .map(|k| format!("{}{k}", prep.key_prefix));
                    if prep.up {
                        BufferOffset::ZERO
                    } else {
                        text_end
                    }
                }
            };
            // Monotonicity guard: a probed byte must never stall or move
            // backwards when not already at the document boundary.
            let stalled = matches!(&target, VisualTarget::Byte(_, _, _))
                && ((prep.up && resolved >= prep.head && prep.head > BufferOffset::ZERO)
                    || (!prep.up && resolved <= prep.head && prep.head < text_end));
            if stalled {
                upstream_hint = None;
                let fallback_goal = VerticalGoal::at(text, prep.head);
                if let Some(fallback) = vertical_target(text, prep.head, prep.up, fallback_goal) {
                    resolved = snap_to_grapheme(text, fallback);
                }
            }
            let map = projection(document, pane);
            if let Some((_, marker_end)) = leading_block_marker_bounds(text, &map, resolved)
                && resolved < marker_end
            {
                upstream_hint = None;
                resolved = marker_end;
            }
            if let Some(skipped) = skip_collapsed_section_landing(
                window.window,
                prep.fence.document,
                document,
                pane,
                prep.head,
                resolved,
                prep.up,
            ) {
                upstream_hint = None;
                resolved = skipped;
            }
            let upstream_affinity = upstream_hint.and_then(|hint| {
                let row = text.line_range(text.offset_to_point(resolved).row)?;
                (resolved < row.end).then_some(crate::state::CaretAffinityState {
                    affinity: crate::state::CaretAffinity::Upstream,
                    document: prep.fence.document,
                    pane: prep.fence.pane,
                    revision: prep.fence.revision,
                    head: resolved,
                    upstream_row_y: hint.row_y,
                    upstream_right_dx: hint.right_dx,
                })
            });
            let at_edge = (prep.up && resolved == BufferOffset::ZERO)
                || (!prep.up && resolved == text_end)
                || (resolved == prep.head);
            (resolved, at_edge.then_some(prep.up), upstream_affinity)
        };
        let Some(selections) = window
            .document_and_pane(prep.fence.document)
            .map(|(_, pane)| pane.selections().clone())
        else {
            window
                .window
                .visual_motion_queue
                .abort_if_matching(prep.flight_gen);
            return;
        };
        let index = selections.primary_index();
        let mut moved: Vec<Selection> = selections.iter().copied().collect();
        moved[index] = if prep.extend {
            Selection::new(prep.anchor, head)
        } else {
            Selection::caret(head)
        };
        let primary = moved[index];
        let others = moved
            .into_iter()
            .enumerate()
            .filter_map(|(other, selection)| (other != index).then_some(selection));
        if window.replace_selections_in_pane(
            prep.fence.document,
            prep.fence.pane,
            SelectionSet::new(primary, others),
        ) {
            landed = true;
            window.window.caret_affinity = upstream_affinity;
        }
        // The column outlives the move within this exact context so the next
        // step probes the same x.
        window.window.visual_goal = Some(VisualGoal {
            x: goal_x,
            document: prep.fence.document,
            pane: prep.fence.pane,
            dock_slot: prep.fence.dock_slot,
            projection: prep.fence.projection,
            revision: prep.fence.revision,
            head,
            layout_fingerprint: prep.fence.layout_fingerprint,
        });
        next_step = window
            .window
            .visual_motion_queue
            .finish_and_pop(prep.flight_gen, hit_boundary_dir);
    });
    if landed {
        if let Some(vrow) = reveal_vrow {
            tx.scroll_into_view_in(prep.scroll_key(), vrow);
        }
        tx.scroll_into_view(crate::view::EDITOR_CARET);
    }
    if let Some(step) = next_step {
        let _ = start_visual_step(state, &key, step.up, step.extend, tx);
    }
}

/// Serves a synchronous fallback (e.g. multi-selection) through logical rows and
/// reveals the caret (mounting its virtual row first when virtualized).
pub(super) fn legacy_visual(state: &mut WorkbenchState, up: bool, extend: bool, tx: &mut Tx) {
    let key = WorkbenchState::event_key(tx).to_owned();
    let mut target_vrow: Option<(String, String)> = None;
    state.route(&key, |window| {
        window.apply_key_motion(if up { Motion::Up } else { Motion::Down }, extend);
        target_vrow =
            active_caret_vrow_key(window).map(|vrow| (window.window.active_scroll_key(), vrow));
    });
    if let Some((scroll_key, vrow)) = target_vrow {
        tx.scroll_into_view_in(scroll_key, vrow);
    }
    tx.scroll_into_view(crate::view::EDITOR_CARET);
}

/// Serves an asynchronous fallback only when the full [`VisualFence`] still
/// matches the originating request, then mounts the target virtual row if needed.
pub(super) fn fenced_legacy_visual(
    state: &mut WorkbenchState,
    prep: &VisualPrep,
    hint_vrow_key: Option<&str>,
    tx: &mut Tx,
) {
    let key = WorkbenchState::event_key(tx).to_owned();
    let mut reveal_vrow: Option<Option<String>> = None;
    let mut next_step: Option<QueuedVisualStep> = None;
    state.route(&key, |window| {
        if !fence_matches(window, &key, prep) {
            window
                .window
                .visual_motion_queue
                .abort_if_matching(prep.flight_gen);
            return;
        }
        let moved =
            window.apply_key_motion(if prep.up { Motion::Up } else { Motion::Down }, prep.extend);
        reveal_vrow =
            Some(active_caret_vrow_key(window).or_else(|| hint_vrow_key.map(str::to_owned)));
        next_step = window
            .window
            .visual_motion_queue
            .finish_and_pop(prep.flight_gen, (!moved).then_some(prep.up));
    });
    if let Some(vrow_opt) = reveal_vrow {
        if let Some(vrow) = vrow_opt {
            tx.scroll_into_view_in(prep.scroll_key(), vrow);
        }
        tx.scroll_into_view(crate::view::EDITOR_CARET);
    }
    if let Some(step) = next_step {
        let _ = start_visual_step(state, &key, step.up, step.extend, tx);
    }
}

/// Returns the focused-pane virtual row key holding the active caret, when the
/// active document is virtualized.
pub(crate) fn active_caret_vrow_key(window: &WindowViewMut<'_>) -> Option<String> {
    caret_vrow_key(window, false)
}

/// Editing within a tall visible row should reveal just its caret. A jump
/// outside the mounted viewport needs the row before the caret can exist.
pub(crate) fn offscreen_caret_vrow_key(window: &WindowViewMut<'_>) -> Option<String> {
    caret_vrow_key(window, true)
}

fn caret_vrow_key(window: &WindowViewMut<'_>, offscreen_only: bool) -> Option<String> {
    let id = window.active_document()?;
    let (doc, pane) = window.document_and_pane(id)?;
    let block_count = doc.syntax().top_level_count();
    if block_count <= crate::view::VIRTUALIZE_BLOCK_THRESHOLD {
        return None;
    }
    let head = pane
        .marked_range()
        .map_or(pane.selections().primary().head, |range| range.start);
    let block_idx = if head == doc.text().end()
        && crate::document::has_trailing_empty_line(doc.text(), pane.projection())
    {
        block_count
    } else {
        doc.syntax()
            .top_level_index_at(head)
            .unwrap_or_else(|| block_count.saturating_sub(1))
    };
    if offscreen_only
        && window
            .window
            .active_visible_row_range()
            .is_some_and(|range| range.contains(&block_idx))
    {
        return None;
    }
    let prefix = window.window.active_pane_key_prefix();
    crate::view::virtual_row_key_for_window(window.window, id, block_idx, block_count)
        .map(|k| format!("{prefix}{k}"))
}

impl WindowViewMut<'_> {
    /// Moves every caret of the active pane by `motion` and remembers per-caret
    /// vertical goals between consecutive `Up`/`Down`/`PageUp`/`PageDown` presses.
    ///
    /// This is the key-binding entry point. Vertical motions reuse the window's
    /// stored per-caret [`VerticalGoal`]s while they still belong to the same
    /// document, pane, and selection heads (so short rows in between do not
    /// shrink any caret's column and secondary carets keep independent columns),
    /// and capture fresh per-caret goals otherwise. Every non-vertical motion
    /// clears both logical and visual vertical goals. Returns `false` without
    /// an active document or when nothing moved.
    pub fn apply_key_motion(&mut self, motion: Motion, extend: bool) -> bool {
        let vertical = matches!(
            motion,
            Motion::Up | Motion::Down | Motion::PageUp(_) | Motion::PageDown(_)
        );
        if !vertical {
            let moved = self.apply_motion_with_goal(motion, extend, None);
            self.window.vertical_goal = None;
            self.window.visual_goal = None;
            self.window.visual_motion_queue.cancel();
            return moved;
        }
        let Some(id) = self.active_document() else {
            self.window.vertical_goal = None;
            return false;
        };
        let Some(pane_id) = self.window.active_pane_id(id) else {
            self.window.vertical_goal = None;
            return false;
        };
        let dock_slot = self.window.sub.dock.active_pane;
        let goals = {
            let Some((document, pane)) = self.document_and_pane(id) else {
                self.window.vertical_goal = None;
                return false;
            };
            let current_selections = pane.selections().selections();
            let stored = self.window.vertical_goal.as_ref().filter(|state| {
                state.document == id
                    && state.pane == pane_id
                    && state.dock_slot == dock_slot
                    && state.goals.len() == current_selections.len()
                    && state
                        .goals
                        .iter()
                        .zip(current_selections)
                        .all(|(goal, sel)| goal.head == sel.head)
            });
            match stored {
                Some(state) => state.goals.clone(),
                None => current_selections
                    .iter()
                    .map(|sel| VerticalGoal::at(document.text(), sel.head))
                    .collect(),
            }
        };
        let (moved, updated_goals) = self.apply_motion_with_goals(motion, extend, Some(&goals));
        self.window.vertical_goal = updated_goals.map(|next_goals| VerticalGoalState {
            document: id,
            pane: pane_id,
            dock_slot,
            goals: next_goals,
        });
        moved
    }

    /// Forgets the remembered vertical goal, so the next Up/Down starts from
    /// the caret's own column. Call after any edit or horizontal move.
    pub fn clear_vertical_goal(&mut self) {
        self.window.vertical_goal = None;
        self.window.visual_goal = None;
        self.window.visual_motion_queue.cancel();
    }

    /// Moves every caret of the active pane by `motion` with an optional
    /// host-held vertical goal for the primary caret (any secondary carets
    /// still retain their own individual columns).
    ///
    /// The goal is only consulted by vertical motions. Pass `None` to capture
    /// each caret's goal from its current column.
    pub fn apply_motion_with_goal(
        &mut self,
        motion: Motion,
        extend: bool,
        goal: Option<VerticalGoal>,
    ) -> bool {
        let per_caret = goal.and_then(|primary_goal| {
            let id = self.active_document()?;
            let (document, pane) = self.document_and_pane(id)?;
            let selections = pane.selections();
            let primary_index = selections.primary_index();
            Some(
                selections
                    .selections()
                    .iter()
                    .enumerate()
                    .map(|(index, sel)| {
                        if index == primary_index {
                            primary_goal
                        } else {
                            VerticalGoal::at(document.text(), sel.head)
                        }
                    })
                    .collect::<Vec<_>>(),
            )
        });
        let (moved, _) = self.apply_motion_with_goals(motion, extend, per_caret.as_deref());
        moved
    }

    /// Moves every caret using per-caret vertical goals and returns whether the
    /// selection set changed together with the post-normalization goal list.
    pub(super) fn apply_motion_with_goals(
        &mut self,
        motion: Motion,
        extend: bool,
        goals: Option<&[VerticalGoal]>,
    ) -> (bool, Option<Vec<VerticalGoal>>) {
        self.ime_cancel();
        let Some(id) = self.active_document() else {
            return (false, None);
        };
        let Some((document, pane)) = self.document_and_pane(id) else {
            return (false, None);
        };
        let text = document.text();
        let selections = pane.selections().clone();
        let vertical = matches!(
            motion,
            Motion::Up | Motion::Down | Motion::PageUp(_) | Motion::PageDown(_)
        );
        let resolved_goals: Vec<VerticalGoal> = selections
            .selections()
            .iter()
            .enumerate()
            .map(|(index, selection)| {
                if vertical
                    && let Some(provided) = goals.and_then(|slice| slice.get(index)).copied()
                {
                    provided
                } else {
                    VerticalGoal::at(text, selection.head)
                }
            })
            .collect();
        let map = projection(document, pane);
        let primary_index = selections.primary_index();
        let move_up = matches!(motion, Motion::Up | Motion::PageUp(_));
        let moved_entries: Vec<(Selection, usize, bool)> = selections
            .iter()
            .enumerate()
            .map(|(index, selection)| {
                let goal = resolved_goals[index];
                let mut next_sel = moved_selection(text, &map, *selection, motion, extend, goal);
                if vertical
                    && let Some(skipped) = skip_collapsed_section_landing(
                        self.window,
                        id,
                        document,
                        pane,
                        selection.head,
                        next_sel.head,
                        move_up,
                    )
                {
                    next_sel = if extend {
                        Selection::new(selection.anchor, skipped)
                    } else {
                        Selection::caret(skipped)
                    };
                }
                (next_sel, goal.graphemes, index == primary_index)
            })
            .collect();
        let primary = moved_entries[primary_index].0;
        let others = moved_entries
            .iter()
            .enumerate()
            .filter_map(|(index, (selection, _, _))| {
                (index != primary_index).then_some(*selection)
            });
        let moved_set = SelectionSet::new(primary, others);
        let next_goals = if vertical {
            Some(map_normalized_goals(&moved_entries, &moved_set))
        } else {
            None
        };
        if moved_set == selections {
            return (false, next_goals);
        }
        (self.replace_selections(id, moved_set), next_goals)
    }

    /// Installs `selections` in the active pane, breaks undo coalescing when
    /// selections actually change, and reports whether anything changed.
    pub(super) fn replace_selections(&mut self, id: DocumentId, selections: SelectionSet) -> bool {
        let Some(pane_id) = self.window.active_pane_id(id) else {
            return false;
        };
        self.replace_selections_in_pane(id, pane_id, selections)
    }

    /// Installs `selections` in an explicit `(id, pane_id)`, breaks undo
    /// coalescing on a real selection change, and syncs the table menu.
    pub(super) fn replace_selections_in_pane(
        &mut self,
        id: DocumentId,
        pane_id: PaneId,
        selections: SelectionSet,
    ) -> bool {
        self.window.caret_affinity = None;
        let Some(document) = self.workspace.document_mut(id) else {
            return false;
        };
        if selections.check(document.text()).is_err() {
            return false;
        }
        let Some(pane) = document.pane_mut(pane_id) else {
            return false;
        };
        let changed = pane.selections() != &selections;
        pane.set_selections(selections);
        if changed {
            document.break_undo_step();
            self.sync_table_menu(id);
        }
        changed
    }
}

pub(super) fn selections_merge(first: Selection, next: Selection) -> bool {
    next.start() < first.end()
        || (next.start() == first.end() && (first.is_empty() || next.is_empty()))
}

pub(super) fn selection_with_ends(
    direction: Selection,
    start: BufferOffset,
    end: BufferOffset,
) -> Selection {
    if direction.is_reversed() {
        Selection::new(end, start)
    } else {
        Selection::new(start, end)
    }
}

/// Maps each surviving selection in a normalized [`SelectionSet`] back to its
/// originating grapheme goal, mirroring [`SelectionSet::new`]'s sort and merge
/// tie-breaking (primary wins on primary merge; earliest wins otherwise).
pub(super) fn map_normalized_goals(
    entries: &[(Selection, usize, bool)],
    normalized: &SelectionSet,
) -> Vec<VerticalGoal> {
    let mut sorted: Vec<(Selection, usize, bool)> = entries.to_vec();
    sorted.sort_by_key(|(selection, _, is_primary)| {
        (selection.start(), selection.end(), !*is_primary)
    });
    let mut merged: Vec<(Selection, usize, bool)> = Vec::with_capacity(sorted.len());
    for (selection, graphemes, is_primary) in sorted {
        match merged.last_mut() {
            Some((last_sel, last_graphemes, last_is_primary))
                if selections_merge(*last_sel, selection) =>
            {
                let direction = if is_primary && !*last_is_primary {
                    *last_graphemes = graphemes;
                    selection
                } else {
                    *last_sel
                };
                *last_sel = selection_with_ends(
                    direction,
                    last_sel.start(),
                    last_sel.end().max(selection.end()),
                );
                *last_is_primary |= is_primary;
            }
            _ => merged.push((selection, graphemes, is_primary)),
        }
    }
    normalized
        .selections()
        .iter()
        .enumerate()
        .map(|(index, sel)| {
            let graphemes = merged.get(index).map_or(0, |(_, graphemes, _)| *graphemes);
            VerticalGoal {
                graphemes,
                head: sel.head,
            }
        })
        .collect()
}

/// Computes the active collapsed heading sections for `doc_id` relative to
/// `caret_head` so both visual neighbor probing and logical landing skip hidden
/// body blocks consistently.
pub(super) fn active_section_folds_for_motion(
    window: &crate::state::WindowState,
    doc_id: DocumentId,
    document: &pica_editor::DocumentSession,
    pane: &pica_editor::PaneState,
    caret_head: BufferOffset,
) -> Option<crate::section_fold::ActiveSectionFolds> {
    if !pane.projection().is_rendered() {
        return None;
    }
    let sections = crate::section_fold::scan_heading_sections(document.syntax(), document.text());
    if sections.is_empty() {
        return None;
    }
    let sidecar_doc = window.sub.sidecar.for_document(doc_id);
    let find_matches = window.search_highlights(doc_id, None, pane, document.revision());
    let active_find = find_matches.active_range();
    Some(crate::section_fold::ActiveSectionFolds::resolve(
        &sections,
        true,
        pane.projection().is_read_only(),
        caret_head,
        &(caret_head..caret_head),
        active_find,
        |sec| {
            let r = BufferOffset::new(sec.heading_byte_range.start)
                ..BufferOffset::new(sec.heading_byte_range.end);
            sidecar_doc
                .and_then(|s| {
                    s.fold_for_range(&r, &[pica_workspace::FoldBlockKind::HeadingSection])
                })
                .map_or((None, None), |lk| {
                    (
                        Some(lk.fold_key.to_owned()),
                        lk.presentation.and_then(|p| p.folded),
                    )
                })
        },
        |blk_idx| {
            window
                .sub
                .toggled_heading_sections
                .contains(&(doc_id, blk_idx))
        },
    ))
}

/// When vertical `Up`/`Down` navigation in rendered Live/Reading mode lands
/// inside an actively collapsed heading section body, skips cleanly across the
/// hidden blocks instead of stepping into invisible content.
fn skip_collapsed_section_landing(
    window: &crate::state::WindowState,
    doc_id: DocumentId,
    document: &pica_editor::DocumentSession,
    pane: &pica_editor::PaneState,
    prev_head: BufferOffset,
    candidate: BufferOffset,
    up: bool,
) -> Option<BufferOffset> {
    if candidate == prev_head {
        return None;
    }
    let active = active_section_folds_for_motion(window, doc_id, document, pane, prev_head)?;
    let (heading_idx, end_idx) = active.hidden_section_covering_offset(candidate.get())?;
    let syntax = document.syntax();
    if up {
        let heading_range = syntax.top_level_range(heading_idx)?;
        Some(heading_range.start)
    } else if let Some(next_range) = syntax.top_level_range(end_idx + 1) {
        Some(next_range.start)
    } else {
        // Section runs to EOF: remain on the collapsed heading line instead of stepping into hidden body.
        Some(prev_head)
    }
}
