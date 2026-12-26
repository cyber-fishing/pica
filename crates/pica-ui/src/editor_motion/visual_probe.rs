//! Adaptive visual-row probing, live table band probing, and visual Home/End edge motion.

use std::cell::RefCell;
use std::rc::Rc;

use pica_buffer::{Selection, SelectionSet, TextSource};
use pica_editor::ProjectionPolicy;
use rune::Tx;

use crate::state::{WindowHost as _, WorkbenchRead, WorkbenchState};

use super::MAX_SEEK_HOPS;
use super::logical::*;
use super::visual_land::*;
use super::visual_step::*;
use super::visual_types::*;

/// When `neighbour` is a rendered 2D GFM table in `LiveWysiwyg`, measures the
/// target row's horizontal cell band (`rich-table-r{rev}-{start}-r{row}-c{col}`)
/// and lands directly in the column closest to `goal_x` (scrolling the table
/// row into view first if virtualized and off-screen).
pub(super) fn try_probe_live_table_band(
    state: &WorkbenchState,
    prep: &VisualPrep,
    neighbour: &VisualLeaf,
    goal_x: f32,
    tx: &mut Tx,
) -> bool {
    if prep.fence.projection != ProjectionPolicy::LiveWysiwyg {
        return false;
    }
    let Some(block_idx) = neighbour.block_index else {
        return false;
    };
    let Some(view) = state.view(Some(&prep.fence.window_key)) else {
        return false;
    };
    let Some((document, _)) = view.document_and_pane(prep.fence.document) else {
        return false;
    };
    if document.syntax().top_level_kind(block_idx) != Some(pica_markdown::SyntaxKind::Table) {
        return false;
    }
    let Some(block_range) = document.syntax().top_level_range(block_idx) else {
        return false;
    };
    let Some(table) = pica_editor::TableView::at(document.syntax(), block_range.start) else {
        return false;
    };
    let target_row = if prep.up { table.body_row_count() } else { 0 };
    let cols = table.display_column_count();
    if cols == 0 {
        return false;
    }
    let stable_id = view
        .window
        .virtual_height_table
        .borrow()
        .stable_id(prep.fence.document, block_idx);
    let table_key = crate::rich_islands::table::table_element_key_with_stable(
        document.syntax(),
        table.range().start,
        Some(stable_id),
    );
    let cell_keys: Vec<(usize, String)> = (0..cols)
        .map(|col| (col, format!("{table_key}-r{target_row}-c{col}")))
        .collect();

    struct TableBandBatch {
        pending: usize,
        best: Option<(f32, usize)>,
    }
    let batch = Rc::new(RefCell::new(TableBandBatch {
        pending: cell_keys.len(),
        best: None,
    }));
    let prep_outer = prep.clone();
    let neighbour_outer = neighbour.clone();
    for (col_idx, cell_key) in cell_keys {
        let batch_ref = Rc::clone(&batch);
        let prep_cb = prep_outer.clone();
        let neighbour_cb = neighbour_outer.clone();
        tx.read_layout(cell_key, move |state: &mut WorkbenchState, rect, tx| {
            let done = {
                let mut b = batch_ref.borrow_mut();
                if let Some(r) = rect
                    && r[2] > 0.0
                    && r[3] > 0.0
                {
                    let dx = crate::pointer::axis_dist(goal_x, r[0], r[2]);
                    if b.best.is_none_or(|(best_dx, _)| dx < best_dx) {
                        b.best = Some((dx, col_idx));
                    }
                }
                b.pending -= 1;
                b.pending == 0
            };
            if !done {
                return;
            }
            let best_col = batch_ref.borrow_mut().best.take().map(|(_, c)| c);
            let Some(best_col) = best_col else {
                // Table is off-screen in a virtual row: scroll it into view and retry within hop budget.
                if prep_cb.seek_hops < MAX_SEEK_HOPS
                    && let Some(vrow_key) = neighbour_cb.vrow_key.clone()
                    && prep_cb.seek_scrolled_vrow.as_deref() != Some(vrow_key.as_str())
                {
                    let mut next_prep = prep_cb.clone();
                    next_prep.seek_hops += 1;
                    next_prep.seek_scrolled_vrow = Some(vrow_key.clone());
                    next_prep.goal = Some(goal_x);
                    tx.scroll_into_view_in(prep_cb.scroll_key(), vrow_key.clone());
                    tx.read_layout(vrow_key, move |state: &mut WorkbenchState, _, tx| {
                        if !check_fence_or_abort(state, &next_prep, tx) {
                            return;
                        }
                        if !try_probe_live_table_band(state, &next_prep, &neighbour_cb, goal_x, tx)
                        {
                            fenced_legacy_visual(
                                state,
                                &next_prep,
                                neighbour_cb.vrow_key.as_deref(),
                                tx,
                            );
                        }
                    });
                } else {
                    fenced_legacy_visual(state, &prep_cb, neighbour_cb.vrow_key.as_deref(), tx);
                }
                return;
            };
            let cell_offset = state.view(Some(&prep_cb.fence.window_key)).and_then(|v| {
                let (doc, _) = v.document_and_pane(prep_cb.fence.document)?;
                let range = doc.syntax().top_level_range(block_idx)?;
                let tbl = pica_editor::TableView::at(doc.syntax(), range.start)?;
                tbl.cell_range(target_row, best_col)
                    .or_else(|| {
                        (0..=best_col)
                            .rev()
                            .find_map(|c| tbl.cell_range(target_row, c))
                    })
                    .map(|r| r.start)
            });
            if let Some(off) = cell_offset {
                land(
                    state,
                    &prep_cb,
                    VisualTarget::Buffer(off, neighbour_cb.vrow_key.clone()),
                    goal_x,
                    tx,
                );
            } else {
                fenced_legacy_visual(state, &prep_cb, neighbour_cb.vrow_key.as_deref(), tx);
            }
        });
    }
    true
}

/// Advances the bounded multi-hop seek state machine past a non-text or
/// uneditable block `block_idx` along `prep.up` while preserving `goal_x`.
pub(super) fn advance_seek_past_block(
    state: &mut WorkbenchState,
    prep: &VisualPrep,
    block_idx: usize,
    goal_x: f32,
    tx: &mut Tx,
) {
    if let Some(next_candidate) = next_seek_neighbour(state, prep, block_idx) {
        let mut next_prep = prep.clone();
        next_prep.seek_hops += 1;
        next_prep.seek_scrolled_vrow = None;
        next_prep.goal = Some(goal_x);
        let leaf_key = next_candidate.key.clone();
        tx.read_layout(leaf_key, move |state: &mut WorkbenchState, rect, tx| {
            if !check_fence_or_abort(state, &next_prep, tx) {
                return;
            }
            let next_probe = cross_probe(Some(next_candidate), rect, goal_x, next_prep.up);
            dispatch_probe(state, &next_prep, next_probe, goal_x, tx);
        });
    } else {
        land(state, prep, VisualTarget::Edge, goal_x, tx);
    }
}

/// Dispatches a resolved [`Probe`]: queues `text_offset_at`, measures 2D table
/// horizontal bands, runs the bounded multi-hop virtual seek state machine
/// (`MAX_SEEK_HOPS = 8`, skipping uneditable media/rule blocks while preserving
/// `goal_x`), or lands directly.
pub(super) fn dispatch_probe(
    state: &mut WorkbenchState,
    prep: &VisualPrep,
    probe: Probe,
    goal_x: f32,
    tx: &mut Tx,
) {
    match probe {
        Probe::At {
            leaf: target,
            leaf_rect,
            x,
            y,
            adaptive,
        } => {
            let prep = prep.clone();
            let target_key = target.key.clone();
            let at_right_edge = x >= leaf_rect[0] + leaf_rect[2] - 1.0;
            let probe_line_end = !prep.extend && !at_right_edge && x > leaf_rect[0] + 4.0;
            let finish = Rc::new(
                move |state: &mut WorkbenchState,
                      byte: Option<usize>,
                      line_end_byte: Option<usize>,
                      tx: &mut Tx| {
                    if let Some(byte) = byte {
                        if let Some(ad) = adaptive {
                            let stalled_in_leaf =
                                state.view(Some(&prep.fence.window_key)).is_some_and(|v| {
                                    let Some((doc, _)) = v.document_and_pane(prep.fence.document)
                                    else {
                                        return false;
                                    };
                                    let probed = target.rendered_to_buffer(doc.text(), byte);
                                    (prep.up && probed >= prep.head)
                                        || (!prep.up && probed <= prep.head)
                                });
                            if stalled_in_leaf {
                                let next_y = if prep.up {
                                    y - ad.step_px
                                } else {
                                    y + ad.step_px
                                };
                                let in_leaf = next_y >= ad.leaf_rect[1] + 0.5
                                    && next_y <= ad.leaf_rect[1] + ad.leaf_rect[3] - 0.5;
                                if in_leaf && ad.attempts < 8 {
                                    dispatch_probe(
                                        state,
                                        &prep,
                                        Probe::At {
                                            leaf: target.clone(),
                                            leaf_rect,
                                            x,
                                            y: next_y,
                                            adaptive: Some(AdaptiveProbe {
                                                attempts: ad.attempts + 1,
                                                ..ad
                                            }),
                                        },
                                        goal_x,
                                        tx,
                                    );
                                    return;
                                }
                                // Stepped past the leaf's vertical bounds: cross cleanly to neighbour.
                                let neighbour = if prep.up {
                                    prep.previous.clone()
                                } else {
                                    prep.next.clone()
                                };
                                if let Some(nb) = neighbour {
                                    let prep_nb = prep.clone();
                                    let nb_key = nb.key.clone();
                                    tx.read_layout(
                                        nb_key,
                                        move |state: &mut WorkbenchState, rect, tx| {
                                            if !check_fence_or_abort(state, &prep_nb, tx) {
                                                return;
                                            }
                                            let next_probe =
                                                cross_probe(Some(nb), rect, goal_x, prep_nb.up);
                                            dispatch_probe(state, &prep_nb, next_probe, goal_x, tx);
                                        },
                                    );
                                } else {
                                    land(state, &prep, VisualTarget::Edge, goal_x, tx);
                                }
                                return;
                            }
                        }
                        let is_visual_line_end = !prep.extend
                            && byte > 0
                            && byte < target.rendered_len
                            && (at_right_edge || line_end_byte == Some(byte));
                        let upstream_hint = is_visual_line_end.then_some(UpstreamProbeHint {
                            row_y: y,
                            right_dx: (leaf_rect[2] - 2.0).max(0.0),
                        });
                        land(
                            state,
                            &prep,
                            VisualTarget::Byte(target.clone(), byte, upstream_hint),
                            goal_x,
                            tx,
                        );
                        return;
                    }
                    // `text_offset_at` returns `None` when a mounted leaf key belongs to
                    // a non-text decorative/rich element (e.g. Live `ThematicBreak` hairline,
                    // standalone media/diagram/math card): skip past it within `MAX_SEEK_HOPS`.
                    if !check_fence_or_abort(state, &prep, tx) {
                        return;
                    }
                    if prep.seek_hops < MAX_SEEK_HOPS
                        && let Some(block_idx) = target.block_index
                        && target.block_index != prep.leaf.block_index
                    {
                        advance_seek_past_block(state, &prep, block_idx, goal_x, tx);
                        return;
                    }
                    fenced_legacy_visual(state, &prep, target.vrow_key.as_deref(), tx);
                },
            );
            if probe_line_end {
                struct ProbePair {
                    hit: Option<usize>,
                    line_end: Option<usize>,
                    pending: u8,
                }
                let pair = Rc::new(RefCell::new(ProbePair {
                    hit: None,
                    line_end: None,
                    pending: 2,
                }));
                let pair_hit = Rc::clone(&pair);
                let finish_hit = Rc::clone(&finish);
                tx.text_offset_at(
                    target_key.clone(),
                    x,
                    y,
                    move |state: &mut WorkbenchState, byte, tx| {
                        let done = {
                            let mut p = pair_hit.borrow_mut();
                            p.hit = byte;
                            p.pending -= 1;
                            p.pending == 0
                        };
                        if done {
                            let (hit, end) = {
                                let p = pair_hit.borrow();
                                (p.hit, p.line_end)
                            };
                            finish_hit(state, hit, end, tx);
                        }
                    },
                );
                let pair_end = Rc::clone(&pair);
                let finish_end = Rc::clone(&finish);
                tx.text_offset_at(
                    target_key,
                    leaf_rect[0] + leaf_rect[2] + 4.0,
                    y,
                    move |state: &mut WorkbenchState, byte, tx| {
                        let done = {
                            let mut p = pair_end.borrow_mut();
                            p.line_end = byte;
                            p.pending -= 1;
                            p.pending == 0
                        };
                        if done {
                            let (hit, end) = {
                                let p = pair_end.borrow();
                                (p.hit, p.line_end)
                            };
                            finish_end(state, hit, end, tx);
                        }
                    },
                );
            } else {
                tx.text_offset_at(
                    target_key,
                    x,
                    y,
                    move |state: &mut WorkbenchState, byte, tx| {
                        finish(state, byte, None, tx);
                    },
                );
            }
        }
        Probe::UnmountedNeighbour(neighbour) => {
            if try_probe_live_table_band(state, prep, &neighbour, goal_x, tx) {
                return;
            }
            if prep.seek_hops < MAX_SEEK_HOPS {
                // 1. If this candidate sits in a virtual row we haven't scrolled into view yet,
                //    scroll the row into view first and re-measure its leaf on the next hop.
                if let Some(vrow_key) = neighbour.vrow_key.clone()
                    && prep.seek_scrolled_vrow.as_deref() != Some(vrow_key.as_str())
                {
                    let mut next_prep = prep.clone();
                    next_prep.seek_hops += 1;
                    next_prep.seek_scrolled_vrow = Some(vrow_key.clone());
                    next_prep.goal = Some(goal_x);
                    tx.scroll_into_view_in(prep.scroll_key(), vrow_key);
                    let leaf_key = neighbour.key.clone();
                    tx.read_layout(leaf_key, move |state: &mut WorkbenchState, rect, tx| {
                        if !check_fence_or_abort(state, &next_prep, tx) {
                            return;
                        }
                        let next_probe = cross_probe(Some(neighbour), rect, goal_x, next_prep.up);
                        dispatch_probe(state, &next_prep, next_probe, goal_x, tx);
                    });
                    return;
                }
                // 2. Otherwise the candidate block is a mounted non-text island (e.g. thematic
                //    break, standalone image card, diagram/math card): skip cleanly past it along
                //    the travel direction while preserving `goal_x` within `MAX_SEEK_HOPS`.
                if let Some(block_idx) = neighbour.block_index {
                    advance_seek_past_block(state, prep, block_idx, goal_x, tx);
                    return;
                }
            }
            fenced_legacy_visual(state, prep, neighbour.vrow_key.as_deref(), tx);
        }
        Probe::Resolved(target) => land(state, prep, target, goal_x, tx),
    }
}

/// The probe one step across the leaf boundary: the previous leaf's last row
/// or the next leaf's first row at the goal column. An empty neighbour takes
/// its only byte; an unmounted neighbour triggers reveal/recovery rather than
/// getting stuck; no neighbour at all means the document edge.
pub(super) fn cross_probe(
    neighbour: Option<VisualLeaf>,
    rect: Option<[f32; 4]>,
    goal_x: f32,
    up: bool,
) -> Probe {
    let Some(neighbour) = neighbour else {
        return Probe::Resolved(VisualTarget::Edge);
    };
    if neighbour.non_text_island {
        return Probe::UnmountedNeighbour(neighbour);
    }
    let Some(rect) = rect else {
        return Probe::UnmountedNeighbour(neighbour);
    };
    if neighbour.rendered_len == 0 {
        return Probe::Resolved(VisualTarget::Byte(neighbour, 0, None));
    }
    Probe::At {
        leaf: neighbour,
        leaf_rect: rect,
        x: goal_x,
        y: if up {
            rect[1] + rect[3] - 1.0
        } else {
            rect[1] + 1.0
        },
        adaptive: None,
    }
}

/// Conservative check for whether the logical row holding `head` could
/// soft-wrap inside the active viewport. Short unwrapped lines return `false`
/// so `Home`/`End` resolves synchronously in 0 frames.
pub(super) fn logical_row_may_soft_wrap(state: &WorkbenchState, window_key: &str) -> bool {
    let Some(view) = state.view(Some(window_key)) else {
        return false;
    };
    let Some(id) = view.active_document() else {
        return false;
    };
    let Some((doc, pane)) = view.document_and_pane(id) else {
        return false;
    };
    if pane.marked_range().is_some() || pane.selections().selections().len() != 1 {
        return false;
    }
    let head = pane.selections().primary().head;
    let text = doc.text();
    let Some(row) = text.line_range(text.offset_to_point(head).row) else {
        return false;
    };
    let line = text.slice(row);
    // Quick conservative lower-bound width vs reading column width: if even at
    // generous per-char width the line is well under the viewport, it cannot wrap.
    let char_count = line.chars().count();
    if char_count <= 16 {
        return false;
    }
    let avail_w = view
        .window
        .editor_scroll_rect
        .map_or(720.0, |r| (r[2] - 48.0).max(200.0));
    let font_sz = view
        .window
        .settings_panel
        .applied_settings()
        .typography
        .font_size
        .max(12.0);
    // CJK chars can be ~1.05 * font_sz wide; ASCII average ~0.6 * font_sz.
    let upper_bound_px: f32 = line
        .chars()
        .map(|c| {
            if c.is_ascii() {
                font_sz * 0.72
            } else {
                font_sz * 1.15
            }
        })
        .sum();
    upper_bound_px >= avail_w * 0.78
}

/// Moves the caret to the start (`!to_end`) or end (`to_end`) of the current
/// visual wrapped line, tracking [`crate::state::CaretAffinity::Upstream`] when
/// `LineEnd` lands on a soft-wrap boundary. Short unwrapped lines resolve
/// synchronously in 0 frames.
pub(crate) fn visual_line_edge_motion(
    state: &mut WorkbenchState,
    to_end: bool,
    extend: bool,
    tx: &mut Tx,
) -> bool {
    let key = WorkbenchState::event_key(tx).to_owned();
    let fallback_motion = if to_end {
        Motion::LineEnd
    } else {
        Motion::LineStart
    };
    if !logical_row_may_soft_wrap(state, &key) {
        return state
            .route(&key, |window| {
                window.window.visual_motion_queue.cancel();
                let handled = window.apply_key_motion(fallback_motion, extend);
                if handled {
                    crate::input::reveal_caret(tx);
                }
                handled
            })
            .unwrap_or(false);
    }
    let outcome = state
        .view(Some(&key))
        .map_or(VisualOutcome::NoDocument, |view| {
            prepare_visual(state, &view, &key, !to_end, extend)
        });
    let VisualOutcome::Prepared(prep) = outcome else {
        return match outcome {
            VisualOutcome::NoDocument => false,
            VisualOutcome::Legacy | VisualOutcome::Prepared(_) => state
                .route(&key, |window| {
                    window.window.visual_motion_queue.cancel();
                    let handled = window.apply_key_motion(fallback_motion, extend);
                    if handled {
                        crate::input::reveal_caret(tx);
                    }
                    handled
                })
                .unwrap_or(false),
        };
    };
    state.route(&key, |window| {
        window.window.visual_motion_queue.cancel();
    });
    struct EdgeGeom {
        caret: Option<[f32; 4]>,
        leaf: Option<[f32; 4]>,
        pending: usize,
    }
    let geom = Rc::new(RefCell::new(EdgeGeom {
        caret: None,
        leaf: None,
        pending: 2,
    }));
    let read_one = |elem_key: String, is_caret: bool, tx: &mut Tx| {
        let geom = Rc::clone(&geom);
        let prep = (*prep).clone();
        tx.read_layout(elem_key, move |state: &mut WorkbenchState, rect, tx| {
            let done = {
                let mut g = geom.borrow_mut();
                if is_caret {
                    g.caret = rect;
                } else {
                    g.leaf = rect;
                }
                g.pending -= 1;
                g.pending == 0
            };
            if !done {
                return;
            }
            let (caret_opt, leaf_opt) = {
                let g = geom.borrow();
                (g.caret, g.leaf)
            };
            let wkey = WorkbenchState::event_key(tx).to_owned();
            let valid = state
                .route(&wkey, |w| fence_matches(w, &wkey, &prep))
                .unwrap_or(false);
            if !valid {
                return;
            }
            let (Some(caret), Some(leaf)) = (caret_opt, leaf_opt) else {
                state.route(&wkey, |w| {
                    if w.apply_key_motion(fallback_motion, extend) {
                        crate::input::reveal_caret(tx);
                    }
                });
                return;
            };
            let row_mid_y = prep.upstream_row_y.unwrap_or(caret[1] + caret[3] * 0.5);
            let probe_x = if to_end {
                leaf[0] + leaf[2] + 4.0
            } else {
                leaf[0]
            };
            let leaf_w = leaf[2];
            let target_leaf = prep.leaf.clone();
            let prep_cb = prep.clone();
            tx.text_offset_at(
                target_leaf.key.clone(),
                probe_x,
                row_mid_y,
                move |state: &mut WorkbenchState, byte, tx| {
                    let wkey = WorkbenchState::event_key(tx).to_owned();
                    state.route(&wkey, |window| {
                        if !fence_matches(window, &wkey, &prep_cb) {
                            return;
                        }
                        let Some(byte) = byte else {
                            if window.apply_key_motion(fallback_motion, extend) {
                                crate::input::reveal_caret(tx);
                            }
                            return;
                        };
                        let Some((doc, pane)) = window.document_and_pane(prep_cb.fence.document)
                        else {
                            return;
                        };
                        let text = doc.text();
                        let mut resolved = target_leaf.rendered_to_buffer(text, byte);
                        let map = projection(doc, pane);
                        if !to_end
                            && let Some((_, marker_end)) =
                                leading_block_marker_bounds(text, &map, resolved)
                            && resolved < marker_end
                        {
                            resolved = marker_end;
                        }
                        let row = text.line_range(text.offset_to_point(prep_cb.head).row);
                        let is_soft_wrap_end = to_end
                            && !extend
                            && byte > 0
                            && byte < target_leaf.rendered_len
                            && row.is_some_and(|r| resolved < r.end);
                        let selections = pane.selections().clone();
                        let index = selections.primary_index();
                        let mut moved: Vec<Selection> = selections.iter().copied().collect();
                        moved[index] = if extend {
                            Selection::new(prep_cb.anchor, resolved)
                        } else {
                            Selection::caret(resolved)
                        };
                        let primary = moved[index];
                        let others = moved
                            .into_iter()
                            .enumerate()
                            .filter_map(|(i, sel)| (i != index).then_some(sel));
                        if window.replace_selections_in_pane(
                            prep_cb.fence.document,
                            prep_cb.fence.pane,
                            SelectionSet::new(primary, others),
                        ) {
                            window.clear_vertical_goal();
                            if is_soft_wrap_end {
                                window.window.caret_affinity =
                                    Some(crate::state::CaretAffinityState {
                                        affinity: crate::state::CaretAffinity::Upstream,
                                        document: prep_cb.fence.document,
                                        pane: prep_cb.fence.pane,
                                        revision: prep_cb.fence.revision,
                                        head: resolved,
                                        upstream_row_y: row_mid_y,
                                        upstream_right_dx: (leaf_w - 2.0).max(0.0),
                                    });
                            } else {
                                window.window.caret_affinity = None;
                            }
                            crate::input::reveal_caret(tx);
                        }
                    });
                },
            );
        });
    };
    read_one(crate::view::EDITOR_CARET.to_owned(), true, tx);
    read_one(prep.leaf.key.clone(), false, tx);
    true
}
