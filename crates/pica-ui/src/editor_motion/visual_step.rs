//! Visual-row Up/Down flight orchestration, fence checks, and geometry resolution.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use pica_buffer::BufferOffset;
use pica_editor::{DocumentSession, ProjectionPolicy, ViewportProjection};
use pica_workspace::DocumentId;
use rune::Tx;

use crate::state::{WindowHost, WindowView, WindowViewMut, WorkbenchRead};

use super::visual_land::*;
use super::visual_probe::*;
use super::visual_types::*;

/// Moves Up/Down by the wrap layout's visual rows through Rune pick reads.
///
/// `input.rs` routes unmodified Up/Down here before the window handler. The
/// key is claimed (returns `true`) whenever the editor owns it, even when the
/// caret cannot move, so Rune's focus ring and page scrolling never react.
/// `false` means a Rune text field has focus or there is no active document.
pub(crate) fn visual_key_motion<S: WindowHost>(
    state: &mut S,
    up: bool,
    extend: bool,
    tx: &mut Tx,
) -> bool {
    if tx.text_focused() {
        return false;
    }
    let key = S::event_key(tx).to_owned();
    if state
        .view(Some(&key))
        .is_none_or(|view| view.window.has_blocking_overlay())
    {
        return false;
    }
    let has_marked = state.view(Some(&key)).and_then(|view| {
        let id = view.active_document()?;
        let (_, pane) = view.document_and_pane(id)?;
        Some(pane.marked_range().is_some())
    });
    match has_marked {
        None => return false,
        Some(true) => {
            // IME composition owns the caret; cancel like every cursor command.
            state.route(&key, |window| window.ime_cancel());
            return true;
        }
        Some(false) => {}
    }
    let queued = state
        .route(&key, |window| {
            let id = window.active_document()?;
            let pane_id = window.window.active_pane_id(id)?;
            let (doc, pane) = window.document_and_pane(id)?;
            if window.window.visual_motion_queue.is_in_flight_for(
                id,
                pane_id,
                pane.projection(),
                doc.revision(),
            ) {
                window.window.visual_motion_queue.enqueue(up, extend);
                return Some(true);
            }
            window.window.visual_motion_queue.cancel();
            Some(false)
        })
        .flatten();
    match queued {
        None => return false,
        Some(true) => return true,
        Some(false) => {}
    }
    start_visual_step(state, &key, up, extend, tx)
}

pub(super) fn start_visual_step<S: WindowHost>(
    state: &mut S,
    key: &str,
    up: bool,
    extend: bool,
    tx: &mut Tx,
) -> bool {
    let flight_gen = state
        .route(key, |window| {
            let id = window.active_document()?;
            let pane_id = window.window.active_pane_id(id)?;
            let (doc, pane) = window.document_and_pane(id)?;
            Some(window.window.visual_motion_queue.begin(
                id,
                pane_id,
                pane.projection(),
                doc.revision(),
            ))
        })
        .flatten();
    let Some(flight_gen) = flight_gen else {
        return false;
    };
    let outcome = {
        let Some(view) = state.view(Some(key)) else {
            state.route(key, |w| {
                w.window.visual_motion_queue.abort_if_matching(flight_gen)
            });
            return false;
        };
        prepare_visual(state, &view, key, up, extend)
    };
    match outcome {
        VisualOutcome::NoDocument => {
            state.route(key, |w| {
                w.window.visual_motion_queue.abort_if_matching(flight_gen)
            });
            false
        }
        VisualOutcome::Legacy => {
            legacy_visual::<S>(state, up, extend, tx);
            let next_step = state
                .route(key, |w| {
                    w.window
                        .visual_motion_queue
                        .finish_and_pop(flight_gen, None)
                })
                .flatten();
            if let Some(step) = next_step {
                let _ = start_visual_step(state, key, step.up, step.extend, tx);
            }
            true
        }
        VisualOutcome::Prepared(mut prep) => {
            prep.flight_gen = flight_gen;
            queue_geometry::<S>(tx, *prep);
            true
        }
    }
}

/// The synchronous half: snapshot ONLY the caret's leaf and its immediate
/// neighbours (O(1) blocks — never projecting the full document) with the
/// exact inline-math/footnote omissions and context fence of the presented frame.
pub(super) fn prepare_visual<S: WindowHost>(
    state: &S,
    view: &WindowView<'_>,
    window_key: &str,
    up: bool,
    extend: bool,
) -> VisualOutcome {
    let Some(id) = view.active_document() else {
        return VisualOutcome::NoDocument;
    };
    let Some(pane_id) = view.window.active_pane_id(id) else {
        return VisualOutcome::NoDocument;
    };
    let Some((document, pane)) = view.document_and_pane(id) else {
        return VisualOutcome::NoDocument;
    };
    let selections = pane.selections();
    if selections.selections().len() > 1 {
        // One measured column per caret is not meaningful; logical rows are.
        return VisualOutcome::Legacy;
    }
    let primary = selections.primary();
    let policy = pane.projection();
    let revision = document.revision();
    let text_end = document.text().end();
    let layout_fingerprint = visual_layout_fingerprint(view);
    let fence = VisualFence {
        window_key: window_key.to_owned(),
        document: id,
        pane: pane_id,
        dock_slot: view.window.sub.dock.active_pane,
        projection: policy,
        revision,
        layout_fingerprint,
    };
    let goal = view
        .window
        .visual_goal
        .filter(|g| g.matches(&fence, primary.head))
        .map(|g| g.x);
    let trailing_empty_line = crate::document::has_trailing_empty_line(document.text(), policy);
    let reveal = crate::document::effective_reveal_ranges(pane, policy, None);
    let vp = ViewportProjection::new(document.text(), document.syntax(), policy, &reveal, None);
    let system_dark = view.window.last_system_dark.get();
    let theme = crate::settings_host::applied_theme(view, system_dark);
    let sheet = crate::settings_host::applied_stylesheet(view, system_dark);
    let scale = view.window.display_scale.max(1.0);
    let math_enabled = view.window.settings_panel.with_applied(|s| {
        s.plugins
            .enabled(pica_workbench::plugins::ids::MATH_PREVIEW)
    });
    let block_count = document.syntax().top_level_count();
    let key_prefix = view.window.active_pane_key_prefix();
    let collapsed_sections =
        active_section_folds_for_motion(view.window, id, document, pane, primary.head);

    let env = VisualLeafEnv {
        state,
        window: view.window,
        key_prefix: &key_prefix,
        document,
        id,
        vp: &vp,
        block_count,
        policy,
        reveal: &reveal,
        math_enabled,
        theme,
        sheet: &sheet,
        scale,
        trailing_empty_line,
        collapsed_sections: collapsed_sections.as_ref(),
    };

    let (leaf, previous, next) =
        if block_count == 0 || (trailing_empty_line && primary.head == text_end) {
            let trailing = env.trailing_leaf();
            let prev = env.find_neighbour(block_count, true);
            (trailing, prev, None)
        } else {
            let Some(caret_block_idx) = document.syntax().top_level_index_at(primary.head) else {
                return VisualOutcome::Legacy;
            };
            let Some(caret_block) = crate::document::block_snapshot_projected_for_caret(
                document,
                &vp,
                caret_block_idx,
                Some(primary.head),
            ) else {
                return VisualOutcome::Legacy;
            };
            if caret_block.leaves.is_empty() {
                return VisualOutcome::Legacy;
            }
            // Match the renderer's exact caret-to-leaf assignment (`view/blocks.rs`).
            let mut prev_buf_end = if caret_block_idx == 0 {
                BufferOffset::ZERO
            } else {
                document
                    .syntax()
                    .top_level_range(caret_block_idx - 1)
                    .map_or(BufferOffset::ZERO, |r| r.end)
            };
            let leaf_count = caret_block.leaves.len();
            let mut caret_leaf_idx = None;
            for (leaf_idx, candidate) in caret_block.leaves.iter().enumerate() {
                let leaf_upper = if leaf_idx + 1 == leaf_count {
                    candidate.range.end.max(caret_block.range.end)
                } else {
                    candidate.range.end
                };
                let is_final_leaf = leaf_upper == text_end && !trailing_empty_line;
                if primary.head >= prev_buf_end
                    && (primary.head < leaf_upper || (is_final_leaf && primary.head == leaf_upper))
                {
                    caret_leaf_idx = Some(leaf_idx);
                    break;
                }
                prev_buf_end = leaf_upper;
            }
            let Some(leaf_idx) = caret_leaf_idx else {
                return VisualOutcome::Legacy;
            };
            let current = env.project(caret_block.index, &caret_block.leaves[leaf_idx]);
            let prev = if leaf_idx > 0 {
                Some(env.project(caret_block.index, &caret_block.leaves[leaf_idx - 1]))
            } else {
                env.find_neighbour(caret_block_idx, true)
            };
            let next = if leaf_idx + 1 < leaf_count {
                Some(env.project(caret_block.index, &caret_block.leaves[leaf_idx + 1]))
            } else {
                env.find_neighbour(caret_block_idx, false)
            };
            (current, prev, next)
        };

    let upstream_row_y = view
        .window
        .caret_affinity
        .filter(|a| {
            a.affinity == crate::state::CaretAffinity::Upstream
                && a.document == id
                && a.pane == pane_id
                && a.revision == revision
                && a.head == primary.head
        })
        .map(|a| a.upstream_row_y);

    VisualOutcome::Prepared(Box::new(VisualPrep {
        fence,
        key_prefix,
        up,
        extend,
        anchor: primary.anchor,
        head: primary.head,
        goal,
        upstream_row_y,
        leaf,
        previous,
        next,
        seek_hops: 0,
        seek_scrolled_vrow: None,
        flight_gen: 0,
    }))
}

/// Validates that the originating window, document, pane, dock slot, projection,
/// revision, layout geometry, IME state, and primary selection still match `prep`.
pub(super) fn fence_matches(
    window: &WindowViewMut<'_>,
    window_key: &str,
    prep: &VisualPrep,
) -> bool {
    if window_key != prep.fence.window_key {
        return false;
    }
    if window.active_document() != Some(prep.fence.document) {
        return false;
    }
    if window.window.sub.dock.active_pane != prep.fence.dock_slot {
        return false;
    }
    if window.window.active_pane_id(prep.fence.document) != Some(prep.fence.pane) {
        return false;
    }
    let Some((document, pane)) = window.document_and_pane(prep.fence.document) else {
        return false;
    };
    if pane.projection() != prep.fence.projection
        || document.revision() != prep.fence.revision
        || pane.marked_range().is_some()
        || visual_layout_fingerprint(window) != prep.fence.layout_fingerprint
    {
        return false;
    }
    let selections = pane.selections();
    if selections.selections().len() != 1 {
        return false;
    }
    let primary = selections.primary();
    primary.head == prep.head && (!prep.extend || primary.anchor == prep.anchor)
}

/// Validates the async visual-motion fence for the active window, aborting the
/// in-flight queue entry on mismatch and returning whether the callback may
/// proceed.
pub(super) fn check_fence_or_abort<S: WindowHost>(
    state: &mut S,
    prep: &VisualPrep,
    tx: &Tx,
) -> bool {
    let key = S::event_key(tx).to_owned();
    state
        .route(&key, |window| {
            let ok = fence_matches(window, &key, prep);
            if !ok {
                window
                    .window
                    .visual_motion_queue
                    .abort_if_matching(prep.flight_gen);
            }
            ok
        })
        .unwrap_or(false)
}

/// Queues the rect reads for the caret and every probe candidate. The reads
/// run in one batch on the next frame; the last one to return resolves the
/// probe, which runs on the frame after.
pub(super) fn queue_geometry<S: WindowHost>(tx: &mut Tx, prep: VisualPrep) {
    let geometry = Rc::new(RefCell::new(Geometry {
        pending: 2 + usize::from(prep.previous.is_some()) + usize::from(prep.next.is_some()),
        ..Geometry::default()
    }));
    let read = |key: String, slot: Slot, tx: &mut Tx| {
        let geometry = geometry.clone();
        let prep = prep.clone();
        tx.read_layout(key, move |state: &mut S, rect, tx| {
            let done = {
                let mut geometry = geometry.borrow_mut();
                match slot {
                    Slot::Caret => geometry.caret = rect,
                    Slot::Leaf => geometry.leaf = rect,
                    Slot::Previous => geometry.previous = rect,
                    Slot::Next => geometry.next = rect,
                }
                geometry.pending -= 1;
                geometry.pending == 0
            };
            if done {
                resolve_geometry(state, &prep, &geometry.borrow(), tx);
            }
        });
    };
    read(crate::view::EDITOR_CARET.to_owned(), Slot::Caret, tx);
    read(prep.leaf.key.clone(), Slot::Leaf, tx);
    if let Some(previous) = &prep.previous {
        read(previous.key.clone(), Slot::Previous, tx);
    }
    if let Some(next) = &prep.next {
        read(next.key.clone(), Slot::Next, tx);
    }
}

/// Turns the rects into the one target probe and queues it, reveals an
/// unmounted virtualized neighbour, or falls back to fenced logical rows.
pub(super) fn resolve_geometry<S: WindowHost>(
    state: &mut S,
    prep: &VisualPrep,
    geometry: &Geometry,
    tx: &mut Tx,
) {
    if !check_fence_or_abort(state, prep, tx) {
        return;
    }
    let (Some(caret), Some(leaf)) = (geometry.caret, geometry.leaf) else {
        fenced_legacy_visual(state, prep, prep.leaf.vrow_key.as_deref(), tx);
        return;
    };
    let line_px = prep.leaf.line_px.max(caret[3]);
    if line_px <= 0.0 || leaf[3] <= 0.0 {
        fenced_legacy_visual(state, prep, prep.leaf.vrow_key.as_deref(), tx);
        return;
    }
    let rows = ((leaf[3] / line_px).round() as usize)
        .max(prep.leaf.hard_lines)
        .max(1);
    let caret_mid = prep.upstream_row_y.unwrap_or(caret[1] + caret[3] * 0.5);
    // If `EDITOR_CARET` is still positioned in a different leaf from an earlier
    // frame (e.g. direct programmatic selection jump before the next layout),
    // avoid probing with cross-leaf coordinates and fall back to fenced logical motion.
    if caret_mid < leaf[1] - 2.0 || caret_mid > leaf[1] + leaf[3] + 2.0 {
        fenced_legacy_visual(state, prep, prep.leaf.vrow_key.as_deref(), tx);
        return;
    }
    let caret_top = caret_mid - caret[3] * 0.5;
    let caret_bottom = caret_mid + caret[3] * 0.5;
    let goal_x = prep.goal.unwrap_or_else(|| {
        if prep.upstream_row_y.is_some() {
            leaf[0] + leaf[2]
        } else {
            caret[0] + 1.0
        }
    });
    let adaptive = Some(AdaptiveProbe {
        leaf_rect: leaf,
        step_px: (line_px * 0.55).max(8.0),
        attempts: 0,
    });
    let leaf_min_y = leaf[1] + 1.0;
    let leaf_max_y = (leaf[1] + leaf[3] - 1.0).max(leaf_min_y);
    let probe = if prep.up {
        if rows == 1 || caret_top - leaf[1] <= line_px * 0.45 {
            cross_probe(prep.previous.clone(), geometry.previous, goal_x, true)
        } else {
            Probe::At {
                leaf: prep.leaf.clone(),
                leaf_rect: leaf,
                x: goal_x,
                y: (caret_top - line_px * 0.5).clamp(leaf_min_y, leaf_max_y),
                adaptive,
            }
        }
    } else if rows == 1 || (leaf[1] + leaf[3]) - caret_bottom <= line_px * 0.45 {
        cross_probe(prep.next.clone(), geometry.next, goal_x, false)
    } else {
        Probe::At {
            leaf: prep.leaf.clone(),
            leaf_rect: leaf,
            x: goal_x,
            y: (caret_bottom + line_px * 0.5).clamp(leaf_min_y, leaf_max_y),
            adaptive,
        }
    };
    dispatch_probe(state, prep, probe, goal_x, tx);
}

/// Borrowed per-step context shared by `prepare_visual` and `next_seek_neighbour`
/// when scanning adjacent top-level blocks for a [`VisualLeaf`].
pub(super) struct VisualLeafEnv<'a, S: WindowHost> {
    pub(super) state: &'a S,
    pub(super) window: &'a crate::state::WindowState,
    pub(super) key_prefix: &'a str,
    pub(super) document: &'a DocumentSession,
    pub(super) id: DocumentId,
    pub(super) vp: &'a ViewportProjection,
    pub(super) block_count: usize,
    pub(super) policy: ProjectionPolicy,
    pub(super) reveal: &'a [Range<BufferOffset>],
    pub(super) math_enabled: bool,
    pub(super) theme: crate::theme::WorkbenchTheme,
    pub(super) sheet: &'a crate::layout_engine::DocumentStyleSheet,
    pub(super) scale: f32,
    pub(super) trailing_empty_line: bool,
    pub(super) collapsed_sections: Option<&'a crate::section_fold::ActiveSectionFolds>,
}

impl<S: WindowHost> VisualLeafEnv<'_, S> {
    pub(super) fn project(
        &self,
        block_index: usize,
        leaf: &crate::document::LeafSnapshot,
    ) -> VisualLeaf {
        build_visual_leaf(
            self.state,
            self.window,
            self.key_prefix,
            self.document,
            self.id,
            block_index,
            self.block_count,
            leaf,
            self.policy,
            self.reveal,
            self.math_enabled,
            self.theme,
            self.sheet,
            self.scale,
        )
    }

    pub(super) fn trailing_leaf(&self) -> VisualLeaf {
        build_trailing_visual_leaf(
            self.key_prefix,
            self.id,
            self.block_count,
            self.document.text().end(),
            self.policy,
            self.theme,
            self.sheet,
        )
    }

    pub(super) fn find_neighbour(&self, anchor_block: usize, up: bool) -> Option<VisualLeaf> {
        if up {
            let mut idx = anchor_block;
            while idx > 0 {
                idx -= 1;
                if self
                    .collapsed_sections
                    .is_some_and(|folds| folds.is_block_hidden(idx))
                {
                    continue;
                }
                if let Some(block) =
                    crate::document::block_snapshot_projected(self.document, self.vp, idx)
                    && let Some(last_leaf) = block.leaves.last()
                {
                    return Some(self.project(block.index, last_leaf));
                }
            }
            None
        } else {
            let mut idx = anchor_block + 1;
            while idx < self.block_count {
                if self
                    .collapsed_sections
                    .is_some_and(|folds| folds.is_block_hidden(idx))
                {
                    idx += 1;
                    continue;
                }
                if let Some(block) =
                    crate::document::block_snapshot_projected(self.document, self.vp, idx)
                    && let Some(first_leaf) = block.leaves.first()
                {
                    return Some(self.project(block.index, first_leaf));
                }
                idx += 1;
            }
            self.trailing_empty_line.then(|| self.trailing_leaf())
        }
    }
}

/// Projects the next candidate [`VisualLeaf`] beyond `after_block` along `prep.up`
/// when multi-hop seeking skips a non-text/media-only block in Live Preview.
pub(super) fn next_seek_neighbour<S: WindowHost>(
    state: &S,
    prep: &VisualPrep,
    after_block: usize,
) -> Option<VisualLeaf> {
    let view = state.view(Some(&prep.fence.window_key))?;
    let (document, pane) = view.document_and_pane(prep.fence.document)?;
    let policy = prep.fence.projection;
    let text = document.text();
    let trailing_empty_line = crate::document::has_trailing_empty_line(text, policy);
    let reveal = crate::document::effective_reveal_ranges(pane, policy, None);
    let vp = ViewportProjection::new(text, document.syntax(), policy, &reveal, None);
    let block_count = document.syntax().top_level_count();
    let math_enabled = view.window.settings_panel.with_applied(|s| {
        s.plugins
            .enabled(pica_workbench::plugins::ids::MATH_PREVIEW)
    });
    let system_dark = view.window.last_system_dark.get();
    let theme = crate::settings_host::applied_theme(&view, system_dark);
    let sheet = crate::settings_host::applied_stylesheet(&view, system_dark);
    let scale = view.window.display_scale.max(1.0);
    let collapsed_sections = active_section_folds_for_motion(
        view.window,
        prep.fence.document,
        document,
        pane,
        prep.head,
    );
    let env = VisualLeafEnv {
        state,
        window: view.window,
        key_prefix: &prep.key_prefix,
        document,
        id: prep.fence.document,
        vp: &vp,
        block_count,
        policy,
        reveal: &reveal,
        math_enabled,
        theme,
        sheet: &sheet,
        scale,
        trailing_empty_line,
        collapsed_sections: collapsed_sections.as_ref(),
    };
    env.find_neighbour(after_block, prep.up)
}
