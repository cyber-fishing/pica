//! Margin, inter-block gap, and empty-paper nearest-leaf snapping.

use std::cell::RefCell;
use std::rc::Rc;

use pica_editor::ProjectionPolicy;
use rune::Tx;

use super::hit_dispatch::{Hit, apply_resolved_hit};
use super::resolve::{LeafHit, resolve_rendered_block};
use crate::state::{WindowHost, WorkbenchRead};

pub(crate) fn axis_dist(p: f32, start: f32, len: f32) -> f32 {
    if p < start {
        start - p
    } else if p > start + len {
        p - (start + len)
    } else {
        0.0
    }
}

struct GapSnapBatch {
    pending: usize,
    best: Option<(f32, f32, String, LeafHit, [f32; 4])>,
}

/// Block hint extracted from a picked `vrow-*` or `block-*` ancestor key.
#[derive(Clone, Copy, Debug)]
pub(super) enum BlockHint {
    Stable(u64),
    Indexed(usize),
}

fn gap_snap_candidates<S: WindowHost>(
    state: &S,
    window_key: &str,
    pane_prefix: &str,
    hinted_block: Option<BlockHint>,
) -> Vec<(String, LeafHit)> {
    let Some(view) = state.view(Some(window_key)) else {
        return Vec::new();
    };
    let Some(id) = view.active_document() else {
        return Vec::new();
    };
    let Some((document, pane)) = view.document_and_pane(id) else {
        return Vec::new();
    };
    if pane.marked_range().is_some() {
        return Vec::new();
    }
    let policy = view.projection().unwrap_or(ProjectionPolicy::RawSource);
    let total_blocks = document.syntax().top_level_count();
    let resolved_hint = hinted_block.and_then(|hint| match hint {
        BlockHint::Stable(sid) => view
            .window
            .virtual_height_table
            .borrow()
            .block_index_of(id, sid),
        BlockHint::Indexed(idx) => Some(idx),
    });
    let block_range = if total_blocks <= crate::view::VIRTUALIZE_BLOCK_THRESHOLD {
        0..total_blocks
    } else if let Some(b) = resolved_hint {
        b.saturating_sub(6)..b.saturating_add(7).min(total_blocks)
    } else if let Some(ref vis) = view.window.visible_row_range_for_prefix(pane_prefix) {
        vis.start.saturating_sub(4)..vis.end.saturating_add(4).min(total_blocks)
    } else {
        let head = pane.selections().primary().head;
        let cb = document
            .syntax()
            .top_level_index_at(head)
            .unwrap_or(0)
            .min(total_blocks.saturating_sub(1));
        cb.saturating_sub(12)..cb.saturating_add(13).min(total_blocks)
    };
    let reveal = crate::document::effective_reveal_ranges(
        pane,
        policy,
        view.window.pointer_reveal_frozen.as_deref(),
    );
    let mut out = Vec::new();
    for block_idx in block_range {
        let Some(block) =
            resolve_rendered_block(view.window, id, document, pane, policy, block_idx, &reveal)
        else {
            continue;
        };
        let stable_id = view
            .window
            .virtual_height_table
            .borrow()
            .stable_id(id, block_idx);
        for leaf in &block.leaves {
            let elem_key = format!(
                "{pane_prefix}{}",
                crate::document::stable_leaf_key(stable_id, leaf.index)
            );
            out.push((
                elem_key,
                LeafHit::Stable {
                    stable_id,
                    leaf: leaf.index,
                },
            ));
        }
    }
    out.push((
        format!("{pane_prefix}{}", crate::view::TRAILING_CARET_KEY),
        LeafHit::Trailing,
    ));
    out
}

pub(super) fn snap_gap_hit<S: WindowHost>(
    state: &mut S,
    x: f32,
    y: f32,
    mode: Hit,
    pane_prefix: &str,
    hinted_block: Option<BlockHint>,
    tx: &mut Tx,
) {
    let wkey = S::event_key(tx).to_owned();
    let candidates = gap_snap_candidates(state, &wkey, pane_prefix, hinted_block);
    if candidates.is_empty() {
        return;
    }
    let batch = Rc::new(RefCell::new(GapSnapBatch {
        pending: candidates.len(),
        best: None,
    }));
    for (cand_key, leaf_hit) in candidates {
        let batch_ref = Rc::clone(&batch);
        let key_copy = cand_key.clone();
        let mode_cb = mode.clone();
        tx.read_layout(cand_key, move |state: &mut S, rect, tx| {
            let finished = {
                let mut b = batch_ref.borrow_mut();
                if let Some(r) = rect
                    && r[3] > 0.0
                    && (r[2] > 0.0 || matches!(leaf_hit, LeafHit::Trailing))
                {
                    let dy = axis_dist(y, r[1], r[3]);
                    let dx = axis_dist(x, r[0], r[2]);
                    let better = match &b.best {
                        None => true,
                        Some((best_dy, best_dx, _, _, _)) => {
                            dy < *best_dy - 0.5 || ((dy - *best_dy).abs() <= 0.5 && dx < *best_dx)
                        }
                    };
                    if better {
                        b.best = Some((dy, dx, key_copy, leaf_hit, r));
                    }
                }
                b.pending -= 1;
                b.pending == 0
            };
            if !finished {
                return;
            }
            let winner = batch_ref.borrow_mut().best.take();
            let Some((_, _, best_key, best_hit, rect)) = winner else {
                return;
            };
            if matches!(best_hit, LeafHit::Trailing) {
                apply_resolved_hit(state, &best_hit, 0, &mode_cb, tx);
                return;
            }
            // Single-click in empty paper above a locked leading block 0 or below a locked
            // final atomic block creates a clean blank line so the user is never trapped.
            if let Hit::Press {
                clicks: 1,
                shift: false,
                follow_link: false,
                ..
            } = mode_cb
                && matches!(best_hit, LeafHit::Stable { .. } | LeafHit::Indexed { .. })
            {
                let wkey_esc = S::event_key(tx).to_owned();
                let resolved_block = match best_hit {
                    LeafHit::Stable { stable_id, .. } => {
                        state.view(Some(&wkey_esc)).and_then(|v| {
                            let doc_id = v.active_document()?;
                            v.window
                                .virtual_height_table
                                .borrow()
                                .block_index_of(doc_id, stable_id)
                        })
                    }
                    LeafHit::Indexed { block, .. } => Some(block),
                    LeafHit::Range { .. } | LeafHit::Trailing => None,
                };
                if let Some(block) = resolved_block {
                    let above_first = block == 0 && y < rect[1] - 6.0;
                    let below_block = y > rect[1] + rect[3] + 8.0;
                    if above_first || below_block {
                        let escaped = state
                            .route(&wkey_esc, |w| {
                                if w.projection() != Some(ProjectionPolicy::LiveWysiwyg)
                                    || w.is_read_only()
                                {
                                    return false;
                                }
                                let Some(id) = w.active_document() else {
                                    return false;
                                };
                                let Some(doc) = w.workspace.document(id) else {
                                    return false;
                                };
                                let last_idx = doc.syntax().top_level_count().saturating_sub(1);
                                let plugins = &w.window.settings_panel.applied_settings().plugins;
                                let math =
                                    plugins.enabled(pica_workbench::plugins::ids::MATH_PREVIEW);
                                let mermaid =
                                    plugins.enabled(pica_workbench::plugins::ids::MERMAID);
                                let media =
                                    plugins.enabled(pica_workbench::plugins::ids::NOTE_MEDIA);
                                let Some(br) = doc.syntax().top_level_range(block) else {
                                    return false;
                                };
                                let is_atomic = crate::rich_editor::atomic_rich_block_range_at(
                                    doc, br.start, math, mermaid, media,
                                )
                                .is_some();
                                if !is_atomic {
                                    return false;
                                }
                                let did = if above_first && br.start.get() == 0 {
                                    crate::rich_editor::guard::escape_edge_atomic_block(w, true, tx)
                                } else if below_block && block == last_idx {
                                    crate::rich_editor::guard::escape_edge_atomic_block(
                                        w, false, tx,
                                    )
                                } else {
                                    false
                                };
                                if did {
                                    tx.focus(w.window.active_editor_key(), false);
                                }
                                did
                            })
                            .unwrap_or(false);
                        if escaped {
                            return;
                        }
                    }
                }
            }
            let probe_x = x.clamp(rect[0], rect[0] + rect[2]);
            let probe_y = if y < rect[1] {
                (rect[1] + 2.0).min(rect[1] + rect[3] * 0.5)
            } else if y > rect[1] + rect[3] {
                (rect[1] + rect[3] - 2.0).max(rect[1] + rect[3] * 0.5)
            } else {
                y.clamp(rect[1] + 0.5, (rect[1] + rect[3] - 0.5).max(rect[1]))
            };
            tx.text_offset_at(best_key, probe_x, probe_y, move |state: &mut S, at, tx| {
                apply_resolved_hit(state, &best_hit, at.unwrap_or(0), &mode_cb, tx);
            });
        });
    }
}
