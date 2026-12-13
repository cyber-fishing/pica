//! Rune-native pointer hit-testing for the document surface: click-to-caret
//! and drag selection over real text layout.
//!
//! Pointer input never guesses glyph widths. A press or drag is resolved
//! through Rune's own presented layout: [`Tx::elements_at`] finds the leaf
//! under the point, [`Tx::text_offset_at`] maps the point to a UTF-8 byte
//! offset in that leaf's presented text, and the same [`ViewportProjection`] the
//! renderer built maps it to a [`BufferOffset`], ensuring pointer input always
//! follows presented layout rather than estimated widths.
//!
//! # Semantics
//!
//! - A primary press on a leaf collapses the selection to the hit offset and
//!   focuses the editor; a press anywhere clears the drag anchor first, so a
//!   drag starting on empty paper never extends a stale selection.
//! - While the press is held ([`PointerEvent::pressing`]), every move over
//!   the editor extends the selection from the press anchor to the hit,
//!   backward drags included (`Selection` keeps anchor/head orientation).
//! - A press or drag that lands in a vertical gap between blocks, in the
//!   left/right page margin, or on empty paper below the last block snaps to
//!   the nearest mounted editable leaf (matching Rune's `TextFlow::piece_at_y`
//!   and `adjacent_band_text`), clamping to its closest edge or line so clicks
//!   on paper margins never feel dead. Presses on interactive widgets or
//!   floating overlays remain opaque. Moves outside the editor column stop
//!   tracking; the selection keeps the last in-bounds point.
//! - During IME composition the presented text contains the preedit string,
//!   so byte offsets no longer match the display map; hits are ignored until
//!   the composition commits.
//!
//! Both reads are pick reads against the last presented frame, so a hit can
//! be one frame stale after an edit; the leaf key carries the buffer range
//! it was presented with, and the mapping runs against the current revision.
//! The double-click word and triple-click paragraph expansions, link clicks
//! and task-checkbox toggles are intentionally not here yet.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use pica_buffer::{BufferOffset, TextSource as _};
use pica_editor::{ProjectionPolicy, ViewportProjection};
use pica_workbench::plugins::ids as plugin_ids;
use rune::{Picked, PointerButton, PointerEvent, Tx};

use crate::rich_islands::math::inline_math_spans;
use crate::state::{WindowHost, WindowViewMut, WorkbenchRead};

/// Whether a resolved hit starts a caret placement, multi-click, Shift-extend,
/// Mod+Click link follow, or drag.
#[derive(Clone, Copy)]
enum Hit {
    Press {
        press_gen: u64,
        doc_rev: Option<(
            pica_workspace::DocumentId,
            u64,
            ProjectionPolicy,
            pica_buffer::Selection,
        )>,
        clicks: u8,
        shift: bool,
        follow_link: bool,
    },
    Drag,
}

/// The primary-press observer for the editor column.
///
/// `on_any_press` is a passive observer that hears every primary button-down
/// in the window with the point in this element's local coordinates, so the
/// press is filtered by the column's bounds; presses on tabs, the sidebar or
/// the settings page resolve to no leaf anyway. The anchor is cleared on
/// every primary press, inside or outside the column.
pub(crate) fn press<S: WindowHost>(
    state: &mut S,
    button: PointerButton,
    event: PointerEvent,
    tx: &mut Tx,
) {
    if button != PointerButton::Primary {
        tx.live_only();
        return;
    }
    let key = S::event_key(tx).to_owned();
    let inside = (0.0..=event.w).contains(&event.x) && (0.0..=event.h).contains(&event.y);
    if !inside {
        state.route(&key, |window| {
            window.window.cancel_pending_pointer_hits();
        });
        tx.live_only();
        return;
    }
    let now = std::time::Instant::now();
    let pos = [event.window_x, event.window_y];
    let clock = tx.clock();
    let (clicks, press_gen, doc_rev) = state
        .route(&key, |window| {
            window.touch_caret(clock);
            let doc_rev = window.active_document().and_then(|id| {
                let policy = window.projection().unwrap_or(ProjectionPolicy::RawSource);
                window.document_and_pane(id).map(|(doc, pane)| {
                    (
                        id,
                        doc.revision().get(),
                        policy,
                        pane.selections().primary(),
                    )
                })
            });
            let cur_reveal = window
                .active_document()
                .and_then(|id| window.document_and_pane(id))
                .map(|(_, pane)| {
                    let policy = window.projection().unwrap_or(ProjectionPolicy::RawSource);
                    crate::document::effective_reveal_ranges(pane, policy, None)
                })
                .unwrap_or_default();
            window.window.pointer_anchor = None;
            window.window.pointer_pressing = true;
            window.window.visual_motion_queue.cancel();
            window.window.pointer_press_gen = window.window.pointer_press_gen.wrapping_add(1);
            window.window.pointer_reveal_frozen = Some(cur_reveal);
            let next_clicks = match window.window.last_pointer_press {
                Some((prev_time, prev_pos, count))
                    if now.duration_since(prev_time) <= std::time::Duration::from_millis(400)
                        && (pos[0] - prev_pos[0]).hypot(pos[1] - prev_pos[1]) <= 6.0 =>
                {
                    if count >= 3 { 1 } else { count + 1 }
                }
                _ => 1,
            };
            window.window.last_pointer_press = Some((now, pos, next_clicks));
            (next_clicks, window.window.pointer_press_gen, doc_rev)
        })
        .unwrap_or((1, 0, None));
    let mods = tx.mods();
    let follow_link = if cfg!(any(target_os = "macos", target_os = "ios")) {
        mods.cmd && !mods.ctrl
    } else {
        mods.ctrl
    };
    hit::<S>(
        tx,
        event.window_x,
        event.window_y,
        Hit::Press {
            press_gen,
            doc_rev,
            clicks,
            shift: mods.shift,
            follow_link,
        },
    );
}

/// Tracks the primary button release/cancellation on the editor surface so
/// syntax reveal stays frozen throughout press/drag and unfreezes cleanly on
/// release (revealing syntax only if the final selection is a collapsed caret).
pub(crate) fn drag_lifecycle<S: WindowHost>(state: &mut S, drag: &mut rune::Drag, tx: &mut Tx) {
    if drag.phase != rune::Phase::Up {
        tx.live_only();
        return;
    }
    let key = S::event_key(tx).to_owned();
    let reveal_changed = state
        .route(&key, |window| {
            let prev_frozen = window.window.pointer_reveal_frozen.take();
            window.window.pointer_pressing = false;
            window.window.pointer_anchor = None;
            let Some(prev) = prev_frozen else {
                return false;
            };
            let new_reveal = window
                .active_document()
                .and_then(|id| window.document_and_pane(id))
                .map(|(_, pane)| {
                    let policy = window.projection().unwrap_or(ProjectionPolicy::RawSource);
                    crate::document::effective_reveal_ranges(pane, policy, None)
                })
                .unwrap_or_default();
            prev != new_reveal
        })
        .unwrap_or(false);
    if reveal_changed {
        tx.instant();
    } else {
        tx.live_only();
    }
}

/// The pointer-move handler for the editor column: a held press extends the
/// selection from its anchor to the hit on every move (with edge autoscroll),
/// and hovering a link while holding `Mod` (Cmd/Ctrl) switches the cursor to a pointer.
pub(crate) fn drag<S: WindowHost>(state: &mut S, event: PointerEvent, tx: &mut Tx) {
    let key = S::event_key(tx).to_owned();
    let (dragging, scroll_rect, scroll_y, was_mod_link, had_frozen) = state
        .view(Some(key.as_str()))
        .map_or((false, None, 0.0, false, false), |view| {
            (
                view.window.pointer_anchor.is_some(),
                view.window.editor_scroll_rect,
                view.window.editor_scroll_y.get(),
                view.window.mod_hovering_link,
                view.window.pointer_pressing || view.window.pointer_reveal_frozen.is_some(),
            )
        });
    let cleared_frozen = !event.pressing && had_frozen;
    if cleared_frozen {
        state.route(&key, |w| w.window.clear_pointer_gesture());
    }
    if event.pressing && dragging {
        // Auto-scroll when dragging near or beyond the top/bottom edge of the viewport.
        if let Some(rect) = scroll_rect {
            const EDGE_PX: f32 = 36.0;
            let top_edge = rect[1] + EDGE_PX;
            let bottom_edge = rect[1] + rect[3] - EDGE_PX;
            let delta = if event.window_y < top_edge {
                -((top_edge - event.window_y) * 0.6).clamp(8.0, 48.0)
            } else if event.window_y > bottom_edge {
                ((event.window_y - bottom_edge) * 0.6).clamp(8.0, 48.0)
            } else {
                0.0
            };
            if delta != 0.0 {
                tx.scroll_to_y("document-scroll", (scroll_y + delta).max(0.0));
            }
        }
        hit::<S>(tx, event.window_x, event.window_y, Hit::Drag);
        return;
    }

    let mods = tx.mods();
    let mod_down = if cfg!(any(target_os = "macos", target_os = "ios")) {
        mods.cmd && !mods.ctrl
    } else {
        mods.ctrl
    };
    if mod_down {
        let (x, y) = (event.window_x, event.window_y);
        tx.live_only();
        tx.elements_at(x, y, move |state: &mut S, picks, tx| {
            let Some((elem_key, leaf_hit)) = pick_target_leaf(&picks) else {
                let wkey = S::event_key(tx).to_owned();
                let changed = state
                    .route(&wkey, |w| {
                        let prev = w.window.mod_hovering_link;
                        w.window.mod_hovering_link = false;
                        prev
                    })
                    .unwrap_or(false);
                if !changed {
                    tx.live_only();
                }
                return;
            };
            tx.live_only();
            tx.text_offset_at(elem_key, x, y, move |state: &mut S, at, tx| {
                let wkey = S::event_key(tx).to_owned();
                let math_ready = resolve_ready_inline_math(state, &wkey, &leaf_hit);
                let changed = state
                    .route(&wkey, |w| {
                        let hovering = at
                            .and_then(|local| resolve(w, &leaf_hit, local, &math_ready))
                            .and_then(|hit| link_target_at(w, hit))
                            .is_some();
                        let prev = w.window.mod_hovering_link;
                        w.window.mod_hovering_link = hovering;
                        prev != hovering
                    })
                    .unwrap_or(false);
                if !changed {
                    tx.live_only();
                }
            });
        });
    } else if was_mod_link {
        state.route(&key, |w| w.window.mod_hovering_link = false);
    } else if !cleared_frozen {
        // Plain cursor movement (or dragging a sidebar resize handle) never changes
        // document selection or link-hover state; skip full `view()` rebuilds!
        tx.live_only();
    }
}

/// Queues the pick reads that resolve a window point to a leaf hit.
///
/// `elements_at` finds the topmost leaf under the point (bailing out if an
/// interactive island, button, or floating overlay sits above the leaf);
/// when the point lands in a vertical gap, page margin, or empty paper inside
/// the editor viewport, [`snap_gap_hit`] measures the mounted visible leaves
/// and snaps to the nearest one by `(vertical_distance, horizontal_distance)`.
/// `text_offset_at` then maps the (clamped) point to a UTF-8 byte offset in
/// that leaf's presented text, and [`resolve`] maps that byte offset directly
/// through the leaf's exact source runs in O(1).
fn hit<S: WindowHost>(tx: &mut Tx, x: f32, y: f32, mode: Hit) {
    tx.elements_at(x, y, move |state: &mut S, picks, tx| {
        match classify_pick(&picks) {
            PickOutcome::Leaf(key, leaf_hit) => {
                if matches!(leaf_hit, LeafHit::Trailing) {
                    apply_resolved_hit(state, &leaf_hit, 0, mode, tx);
                    return;
                }
                tx.text_offset_at(key, x, y, move |state: &mut S, at, tx| {
                    let Some(at) = at else {
                        return;
                    };
                    apply_resolved_hit(state, &leaf_hit, at, mode, tx);
                });
            }
            PickOutcome::Gap {
                pane_prefix,
                hinted_block,
            } => {
                snap_gap_hit(state, x, y, mode, &pane_prefix, hinted_block, tx);
            }
            PickOutcome::Opaque => {}
        }
    });
}

enum PickOutcome {
    Leaf(String, LeafHit),
    Gap {
        pane_prefix: String,
        hinted_block: Option<usize>,
    },
    Opaque,
}

fn split_pane_prefix(key: &str) -> (&str, &str) {
    if let Some(rest) = key.strip_prefix("pane-")
        && let Some((digits, tail)) = rest.split_once('-')
        && !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
    {
        let prefix_len = key.len() - tail.len();
        return (&key[..prefix_len], tail);
    }
    ("", key)
}

fn parse_block_hint(base_key: &str) -> Option<usize> {
    if base_key.starts_with("vrow-") || base_key.starts_with("block-") {
        let (_, tail) = base_key.rsplit_once('-')?;
        return tail.parse().ok();
    }
    None
}

fn classify_pick(picks: &[Picked]) -> PickOutcome {
    let mut pane_prefix = String::new();
    let mut hinted_block = None;
    for pick in picks {
        let Some(key) = pick.key() else {
            continue;
        };
        if let Some(leaf_hit) = parse_leaf_key(key) {
            return PickOutcome::Leaf(key.to_owned(), leaf_hit);
        }
        let (prefix, base) = split_pane_prefix(key);
        if pane_prefix.is_empty() && !prefix.is_empty() {
            pane_prefix.push_str(prefix);
        }
        if hinted_block.is_none() {
            hinted_block = parse_block_hint(base);
        }
        if base == crate::view::EDITOR_KEY || base == "document-scroll" {
            return PickOutcome::Gap {
                pane_prefix,
                hinted_block,
            };
        }
        if is_opaque_above_leaf(key) {
            return PickOutcome::Opaque;
        }
    }
    PickOutcome::Opaque
}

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

fn gap_snap_candidates<S: WindowHost>(
    state: &S,
    window_key: &str,
    pane_prefix: &str,
    hinted_block: Option<usize>,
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
    let block_range = if total_blocks <= crate::view::VIRTUALIZE_BLOCK_THRESHOLD {
        0..total_blocks
    } else if let Some(b) = hinted_block {
        b.saturating_sub(6)..b.saturating_add(7).min(total_blocks)
    } else if let Some(ref vis) = view.window.sub.last_visible_row_range {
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
        for leaf in &block.leaves {
            let elem_key = format!(
                "{pane_prefix}{}",
                crate::document::indexed_leaf_key(block_idx, leaf.index)
            );
            out.push((
                elem_key,
                LeafHit::Indexed {
                    block: block_idx,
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

fn snap_gap_hit<S: WindowHost>(
    state: &mut S,
    x: f32,
    y: f32,
    mode: Hit,
    pane_prefix: &str,
    hinted_block: Option<usize>,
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
                apply_resolved_hit(state, &best_hit, 0, mode, tx);
                return;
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
                let Some(at) = at else {
                    return;
                };
                apply_resolved_hit(state, &best_hit, at, mode, tx);
            });
        });
    }
}

fn apply_resolved_hit<S: WindowHost>(
    state: &mut S,
    leaf_hit: &LeafHit,
    at: usize,
    mode: Hit,
    tx: &mut Tx,
) {
    let wkey = S::event_key(tx).to_owned();
    let math_ready = resolve_ready_inline_math(state, &wkey, leaf_hit);
    let mut link_to_follow: Option<String> = None;
    state.route(&wkey, |window| match mode {
        Hit::Press {
            press_gen,
            doc_rev,
            clicks,
            shift,
            follow_link,
        } => {
            if window.window.pointer_press_gen != press_gen {
                return;
            }
            let current_doc_rev = window.active_document().and_then(|id| {
                let policy = window.projection().unwrap_or(ProjectionPolicy::RawSource);
                window.document_and_pane(id).map(|(doc, pane)| {
                    (
                        id,
                        doc.revision().get(),
                        policy,
                        pane.selections().primary(),
                    )
                })
            });
            if current_doc_rev != doc_rev {
                return;
            }
            let Some(hit) = resolve(window, leaf_hit, at, &math_ready) else {
                return;
            };
            if follow_link && let Some(target) = link_target_at(window, hit) {
                link_to_follow = Some(target);
                return;
            }
            if window.window.pointer_pressing && window.window.pointer_press_gen == press_gen {
                window.window.pointer_anchor = Some(hit);
            }
            if clicks >= 3 {
                window.select_block_at(hit);
                window.window.sub.spell.close_popover();
            } else if clicks == 2 {
                window.select_word_at(hit);
                window.window.sub.spell.close_popover();
            } else {
                window.select_buffer_range(hit..hit, shift);
                if !shift
                    && !window.is_read_only()
                    && window.composition_text().is_none()
                    && let Some(doc_id) = window.active_document()
                    && let Some(pane_id) = window.window.active_pane_id(doc_id)
                    && let Some(doc) = window.workspace.document(doc_id)
                {
                    let rev = doc.revision();
                    let anchor_key = match leaf_hit {
                        LeafHit::Indexed { block, leaf } => {
                            crate::document::indexed_leaf_key(*block, *leaf)
                        }
                        LeafHit::Range { .. } | LeafHit::Trailing => {
                            crate::view::EDITOR_KEY.to_owned()
                        }
                    };
                    window
                        .window
                        .sub
                        .spell
                        .open_popover_at(doc_id, pane_id, rev, hit, anchor_key);
                } else {
                    window.window.sub.spell.close_popover();
                }
            }
            tx.focus(crate::view::EDITOR_KEY, false);
            tx.instant();
        }
        Hit::Drag => {
            if window.window.pointer_anchor.is_none() {
                return;
            }
            let Some(hit) = resolve(window, leaf_hit, at, &math_ready) else {
                return;
            };
            // `extend` keeps the press anchor as the selection's
            // anchor and moves only the head, backward drags included.
            window.select_buffer_range(hit..hit, true);
            tx.instant();
        }
    });
    if let Some(target) = link_to_follow {
        state.follow_link(&target, tx);
    }
}

/// Parsed identity of a rendered document leaf element.
#[derive(Clone, Debug, PartialEq, Eq)]
enum LeafHit {
    /// Offset-invariant `leaf-b{block}-{leaf}` key used by document blocks so
    /// typing in an earlier paragraph never churns element keys for subsequent blocks.
    Indexed { block: usize, leaf: usize },
    /// Range-clipped `leaf-{start}-{end}-{index}` key used by active 2D table cell
    /// editors (which slice one cell out of a multi-cell table leaf).
    Range {
        range: Range<BufferOffset>,
        index: usize,
    },
    /// Dedicated trailing empty visual line at `document.text().end()` after a
    /// final stripped line ending (or empty document).
    Trailing,
}

/// Returns `true` when `key` belongs to an interactive widget or floating
/// overlay sitting above a document leaf that owns its own pointer clicks.
fn is_opaque_above_leaf(key: &str) -> bool {
    let (_, base) = split_pane_prefix(key);
    base.starts_with("inline-math-")
        || base.starts_with("heading-level-")
        || base.starts_with("source-line-gutter-")
        || base.starts_with("code-line-gutter-")
        || base.starts_with("math-eq-num-")
        || base.starts_with("footnote-ref-")
        || base.starts_with("glossary-term-")
        || base.starts_with("glossary-card-")
        || base.starts_with("glossary-toggle-")
        || base.starts_with("glossary-edit-")
        || base.starts_with("definition-popover")
        || base.starts_with("code-copy-btn-")
        || base.starts_with("code-lang-btn-")
        || base.starts_with("code-lang-popover")
        || base.starts_with("html-details-")
        || base.starts_with("math-live-preview-")
        || base.starts_with("agent-hunk-")
        || base.starts_with("agent-inline-")
        || base.starts_with("task-checkbox-")
        || base.starts_with("rich-table-")
        || base.starts_with("table-")
        || base.starts_with("diag-squiggle-")
        || base.starts_with("spell-quickfix-")
        || base.starts_with("media-")
        || base.starts_with("rich-media-")
        || base.starts_with("document-margin-drag")
        || base.starts_with("frontmatter-")
        || base.starts_with("find-")
        || base.starts_with("toast-")
        || base.starts_with("image-resize-")
        || base.starts_with("callout-")
        || base.starts_with("style-studio-")
        || base.starts_with("command-palette")
        || base.starts_with("quick-open")
        || base.contains("-scrim")
        || base.contains("-popover")
        || base.contains("-menu")
        || base.contains("-dialog")
        || base.contains("-modal")
}

/// Walks `picks` topmost-first and returns the first document `leaf-*` unless
/// an interactive widget or floating overlay sits visually above it.
fn pick_target_leaf(picks: &[Picked]) -> Option<(String, LeafHit)> {
    for pick in picks {
        let Some(key) = pick.key() else {
            continue;
        };
        if let Some(leaf_hit) = parse_leaf_key(key) {
            return Some((key.to_owned(), leaf_hit));
        }
        if is_opaque_above_leaf(key) {
            return None;
        }
    }
    None
}

/// Computes the exact inline-math buffer ranges currently replaced by zero-byte
/// `InlineBox` widgets inside `leaf_hit`, matching `view::render_semantic_block`.
fn resolve_ready_inline_math<S: WindowHost>(
    state: &S,
    window_key: &str,
    leaf_hit: &LeafHit,
) -> Vec<Range<BufferOffset>> {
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
    let applied = view.window.settings_panel.applied_settings();
    if !policy.is_rendered() || !applied.plugins.enabled(plugin_ids::MATH_PREVIEW) {
        return Vec::new();
    }
    let Some(block_idx) = (match leaf_hit {
        LeafHit::Indexed { block, .. } => Some(*block),
        LeafHit::Range { range, .. } => document.syntax().top_level_index_at(range.start),
        LeafHit::Trailing => None,
    }) else {
        return Vec::new();
    };
    let reveal = crate::document::effective_reveal_ranges(
        pane,
        policy,
        view.window.pointer_reveal_frozen.as_deref(),
    );
    if let LeafHit::Range { range, .. } = leaf_hit
        && crate::document::range_touches_reveal(range, &reveal)
    {
        return Vec::new();
    }
    let Some(block) =
        resolve_rendered_block(view.window, id, document, pane, policy, block_idx, &reveal)
    else {
        return Vec::new();
    };
    let Some(leaf) = find_matching_leaf(&block, leaf_hit) else {
        return Vec::new();
    };
    let sheet = crate::settings_host::applied_stylesheet(&view, view.window.last_system_dark.get());
    let scale = view.window.display_scale.max(1.0);
    omitted_inline_spans_for_leaf(
        state,
        document,
        block.index,
        leaf,
        policy,
        &reveal,
        true,
        &sheet,
        scale,
    )
}

/// Returns the sorted buffer ranges omitted from Rune's rendered text for `leaf`
/// because they were replaced inline by a ready math widget (`$...$` / `$$...$$`)
/// or an unrevealed footnote chip (`[^id]`).
///
/// Shared by pointer hit-testing and visual keyboard navigation so both resolve
/// identical rendered bytes to identical source [`BufferOffset`]s.
#[allow(clippy::too_many_arguments)]
pub(crate) fn omitted_inline_spans_for_leaf<S: WindowHost>(
    state: &S,
    document: &pica_editor::DocumentSession,
    block_index: usize,
    leaf: &crate::document::LeafSnapshot,
    policy: ProjectionPolicy,
    reveal: &[Range<BufferOffset>],
    math_enabled: bool,
    sheet: &crate::layout_engine::DocumentStyleSheet,
    scale: f32,
) -> Vec<Range<BufferOffset>> {
    if !policy.is_rendered() {
        return Vec::new();
    }
    let mut replaced: Vec<Range<BufferOffset>> = if math_enabled {
        let raw_runs = leaf.to_editor_runs();
        let math_size = sheet.inline_math_size(&leaf.kind);
        let math_color = sheet.block_for_leaf(&leaf.kind).color;
        inline_math_spans(document.text(), &raw_runs)
            .into_iter()
            .filter_map(|sp| {
                if !policy.is_read_only()
                    && crate::document::range_touches_reveal(&sp.range, reveal)
                {
                    return None;
                }
                // Single-line inline math uses Rune's native `El::inline_image`
                // (preserving the span's bytes 1:1 in the leaf text); only rare
                // multi-line inline math still omits its bytes via `InlineBox`.
                if !document.text().slice(sp.range.clone()).contains('\n') {
                    return None;
                }
                let body_src = document.text().slice(sp.body).to_string();
                state
                    .math_inline_ready(&body_src, sp.display, math_size, math_color, scale)
                    .then_some(sp.range)
            })
            .collect()
    } else {
        Vec::new()
    };
    // Footnote references (`[^id]`) are also replaced inline by superscript pills in
    // unrevealed rendered spans; skip those exact buffer spans so pointer and visual
    // motion offsets match.
    if leaf
        .runs
        .iter()
        .any(|r| r.style.contains(pica_editor::RunStyle::FOOTNOTE_REF))
    {
        let cst_fn_ranges = crate::view::footnote_ref_node_ranges(
            document.syntax(),
            document.text(),
            block_index,
            &leaf.range,
        );
        for (fn_range, _) in crate::view::group_footnote_ref_runs(&leaf.runs, &cst_fn_ranges) {
            if policy.is_read_only() || !crate::document::range_touches_reveal(&fn_range, reveal) {
                replaced.push(fn_range);
            }
        }
    }
    replaced.sort_by_key(|r| r.start.get());
    replaced
}

fn find_matching_leaf<'a>(
    block: &'a crate::document::BlockSnapshot,
    leaf_hit: &LeafHit,
) -> Option<&'a crate::document::LeafSnapshot> {
    match leaf_hit {
        LeafHit::Indexed { leaf, .. } => block
            .leaves
            .iter()
            .find(|l| l.index == *leaf)
            .or_else(|| block.leaves.get(*leaf)),
        LeafHit::Range { range, index } => block
            .leaves
            .iter()
            .find(|l| l.index == *index && l.range == *range)
            .or_else(|| {
                block.leaves.iter().find(|l| {
                    l.index == *index && range.start >= l.range.start && range.end <= l.range.end
                })
            })
            .or_else(|| block.leaves.iter().find(|l| l.range == *range))
            .or_else(|| {
                block
                    .leaves
                    .iter()
                    .find(|l| range.start < l.range.end && range.end > l.range.start)
            }),
        LeafHit::Trailing => None,
    }
}

/// Returns the exact [`crate::document::BlockSnapshot`] that was rendered on
/// the current frame for `block_idx`, preferring cached rendered snapshots
/// (including `rendered_oversized` and non-virtualized `snapshot.blocks`) and
/// falling back to caret-aware projection when the cache misses.
fn resolve_rendered_block(
    window_state: &crate::state::WindowState,
    id: pica_workspace::DocumentId,
    document: &pica_editor::DocumentSession,
    pane: &pica_editor::PaneState,
    policy: ProjectionPolicy,
    block_idx: usize,
    reveal: &[Range<BufferOffset>],
) -> Option<std::sync::Arc<crate::document::BlockSnapshot>> {
    let caret_buffer = pane
        .marked_range()
        .as_ref()
        .map_or(pane.selections().primary().head, |range| range.start);
    let pane_id = window_state.active_pane_id(id);
    let cached_block = {
        let cache = window_state.snapshot_cache.borrow();
        pane_id
            .and_then(|pid| cache.get(&(id, pid)))
            .filter(|c| c.id == id && c.revision == document.revision().get() && c.policy == policy)
            .and_then(|c| {
                c.rendered_oversized
                    .borrow()
                    .get(&block_idx)
                    .cloned()
                    .or_else(|| {
                        c.snapshot
                            .as_ref()
                            .and_then(|s| s.blocks.get(block_idx))
                            .map(|b| std::sync::Arc::new(b.clone()))
                    })
                    .or_else(|| c.block_cache.borrow().get(&block_idx).cloned())
                    .or_else(|| {
                        crate::document::block_snapshot_projected_for_caret(
                            document,
                            &c.viewport,
                            block_idx,
                            Some(caret_buffer),
                        )
                        .map(std::sync::Arc::new)
                    })
            })
    };
    if let Some(hit) = cached_block {
        return Some(hit);
    }
    let vp = ViewportProjection::new(document.text(), document.syntax(), policy, reveal, None);
    crate::document::block_snapshot_projected_for_caret(
        document,
        &vp,
        block_idx,
        Some(caret_buffer),
    )
    .map(std::sync::Arc::new)
}

type CustomInlineContext = (
    std::rc::Rc<pica_markdown::CompiledSyntaxRules>,
    std::rc::Rc<Vec<Range<usize>>>,
);

/// Resolves the active compiled custom inline syntax rules and protected ranges
/// for `document`, reusing [`crate::state::CachedDocMetadata`] when warm.
fn resolve_custom_inline_context(
    window_state: &crate::state::WindowState,
    id: pica_workspace::DocumentId,
    document: &pica_editor::DocumentSession,
    policy: ProjectionPolicy,
) -> Option<CustomInlineContext> {
    if !policy.is_rendered() {
        return None;
    }
    let applied = window_state.settings_panel.applied_settings();
    let effective = crate::custom_syntax::effective_custom_syntax(
        &applied.custom_syntax,
        &window_state.sub.workspace_custom_syntax,
    );
    if effective.inline.is_empty() {
        return None;
    }
    let sig = effective.signature();
    let rev = document.revision().get();
    if let Some(pane_id) = window_state.active_pane_id(id) {
        let cache = window_state.snapshot_cache.borrow();
        if let Some(entry) = cache
            .get(&(id, pane_id))
            .filter(|c| c.id == id && c.revision == rev)
            && let Some(meta) = entry
                .doc_meta
                .borrow()
                .as_ref()
                .filter(|m| m.custom_syntax_sig == sig)
        {
            if meta.compiled_custom_syntax.inline_rules().is_empty() {
                return None;
            }
            return Some((
                std::rc::Rc::clone(&meta.compiled_custom_syntax),
                std::rc::Rc::clone(&meta.protected_ranges),
            ));
        }
    }
    let compiled = pica_markdown::CompiledSyntaxRules::compile(&effective);
    if compiled.inline_rules().is_empty() {
        return None;
    }
    let protected = pica_markdown::collect_protected_ranges(document.syntax(), document.text());
    Some((std::rc::Rc::new(compiled), std::rc::Rc::new(protected)))
}

/// Maps a leaf hit to an exact [`BufferOffset`] directly through the single
/// block's projected runs (O(1) — never rebuilds a full-document `DisplayMap`),
/// mirroring `leaf_display`'s inline math, footnote, and custom inline syntax
/// projection and snapping to legal document grapheme cluster boundaries.
fn resolve(
    window: &WindowViewMut<'_>,
    leaf_hit: &LeafHit,
    local: usize,
    ready_inline_math: &[Range<BufferOffset>],
) -> Option<BufferOffset> {
    let id = window.active_document()?;
    let (document, pane) = window.document_and_pane(id)?;
    if pane.marked_range().is_some() {
        return None;
    }
    if matches!(leaf_hit, LeafHit::Trailing) {
        return Some(document.text().end());
    }
    let policy = window.projection().unwrap_or(ProjectionPolicy::RawSource);
    let block_idx = match leaf_hit {
        LeafHit::Indexed { block, .. } => *block,
        LeafHit::Range { range, .. } => document.syntax().top_level_index_at(range.start)?,
        LeafHit::Trailing => unreachable!("handled above"),
    };
    let reveal = {
        let pane_id = window.window.active_pane_id(id);
        let cache = window.window.snapshot_cache.borrow();
        pane_id
            .and_then(|pid| cache.get(&(id, pid)))
            .filter(|c| c.id == id && c.revision == document.revision().get() && c.policy == policy)
            .map(|c| c.reveal.clone())
    }
    .unwrap_or_else(|| {
        crate::document::effective_reveal_ranges(
            pane,
            policy,
            window.window.pointer_reveal_frozen.as_deref(),
        )
    });
    let block = resolve_rendered_block(
        window.window,
        id,
        document,
        pane,
        policy,
        block_idx,
        &reveal,
    )?;
    let leaf = find_matching_leaf(&block, leaf_hit)?;
    let clip = match leaf_hit {
        LeafHit::Indexed { .. } => &leaf.range,
        LeafHit::Range { range, .. } => range,
        LeafHit::Trailing => unreachable!("handled above"),
    };
    let leaf_revealed = !policy.is_read_only()
        && crate::document::leaf_touches_reveal(&leaf.range, document.text(), &reveal);
    let custom_inline_ctx = if matches!(leaf_hit, LeafHit::Indexed { .. })
        && policy.is_rendered()
        && !leaf_revealed
        && crate::custom_syntax::leaf_supports_custom_inline(&leaf.kind)
    {
        resolve_custom_inline_context(window.window, id, document, policy)
    } else {
        None
    };

    let inline_annotations = if policy.is_rendered()
        && !matches!(
            leaf.kind,
            pica_editor::LeafKind::CodeBlock { .. }
                | pica_editor::LeafKind::MathBlock
                | pica_editor::LeafKind::Frontmatter
                | pica_editor::LeafKind::HtmlBlock
                | pica_editor::LeafKind::Table
                | pica_editor::LeafKind::Blank
        ) {
        let ann = crate::view::collect_inline_rich_annotations(
            document.syntax(),
            document.text(),
            block_idx,
            &leaf.range,
            &reveal,
            policy.is_read_only(),
        );
        (!ann.replacements.is_empty()).then_some(ann)
    } else {
        None
    };

    let mut emitted = 0usize;
    let mut last_end: Option<BufferOffset> = None;
    for run in &leaf.runs {
        if ready_inline_math
            .iter()
            .any(|m| m.start <= run.range.start && run.range.end <= m.end)
        {
            continue;
        }
        let ov_start = run.range.start.max(clip.start);
        let ov_end = run.range.end.min(clip.end);
        if ov_start >= ov_end {
            continue;
        }
        if ov_start == run.range.start
            && ov_end == run.range.end
            && let Some(ann) = inline_annotations.as_ref()
            && let Some(proj) =
                crate::view::RunProjection::build(&run.range, &run.text, emitted, &ann.replacements)
        {
            if local <= proj.rendered_range.end
                && let Some(raw_buf) = proj.map_rendered_offset(local)
            {
                return Some(crate::editor_motion::snap_to_nearest_grapheme(
                    document.text(),
                    raw_buf,
                ));
            }
            emitted = proj.rendered_range.end;
            last_end = Some(ov_end);
            continue;
        }
        if ov_start == run.range.start
            && ov_end == run.range.end
            && crate::custom_syntax::run_supports_custom_inline(run.style)
            && let Some((compiled, protected)) = custom_inline_ctx.as_ref()
        {
            let hits = compiled.scan_inline(&run.text, run.range.start.get(), protected);
            if !hits.is_empty() {
                let map = crate::custom_syntax::build_custom_inline_run_map(
                    run.range.start,
                    &run.text,
                    emitted,
                    compiled,
                    &hits,
                );
                if let Some(raw_buf) = map.map_rendered_offset(local) {
                    return Some(crate::editor_motion::snap_to_nearest_grapheme(
                        document.text(),
                        raw_buf,
                    ));
                }
                emitted = map.rendered_range.end;
                last_end = Some(ov_end);
                continue;
            }
        }
        let len = ov_end.get() - ov_start.get();
        let next = emitted + len;
        if local <= next {
            let delta = (local - emitted).min(len);
            let buf = (ov_start.get() + delta).min(document.text().end().get());
            return Some(crate::editor_motion::snap_to_nearest_grapheme(
                document.text(),
                BufferOffset::new(buf),
            ));
        }
        emitted = next;
        last_end = Some(ov_end);
    }
    let fallback = last_end.unwrap_or_else(|| leaf.content_range.start.max(clip.start));
    Some(crate::editor_motion::snap_to_nearest_grapheme(
        document.text(),
        fallback,
    ))
}

/// Finds the link destination covering `hit` in the active document, if any
/// (projects only the single block containing `hit` using the exact rendered
/// window identity).
fn link_target_at(window: &WindowViewMut<'_>, hit: BufferOffset) -> Option<String> {
    let id = window.active_document()?;
    let (document, pane) = window.document_and_pane(id)?;
    let policy = window.projection().unwrap_or(ProjectionPolicy::RawSource);
    let block_idx = document.syntax().top_level_index_at(hit)?;
    let reveal = crate::document::effective_reveal_ranges(
        pane,
        policy,
        window.window.pointer_reveal_frozen.as_deref(),
    );
    let block = resolve_rendered_block(
        window.window,
        id,
        document,
        pane,
        policy,
        block_idx,
        &reveal,
    )?;
    for leaf in &block.leaves {
        for run in &leaf.runs {
            if hit >= run.range.start
                && hit <= run.range.end
                && let Some(link) = &run.link
            {
                return Some(link.destination.clone());
            }
        }
    }
    None
}

/// Parses a leaf element key back into a [`LeafHit`], supporting both
/// offset-invariant indexed keys (`[pane-N-]leaf-b{block}-{leaf}`) and
/// range-clipped keys (`[pane-N-]leaf-{start}-{end}-{index}`).
fn parse_leaf_key(key: &str) -> Option<LeafHit> {
    let (_, base) = split_pane_prefix(key);
    if base == crate::view::TRAILING_CARET_KEY {
        return Some(LeafHit::Trailing);
    }
    let rest = key
        .strip_prefix("leaf-")
        .or_else(|| key.rsplit_once("-leaf-").map(|(_, tail)| tail))?;
    if let Some(indexed) = rest.strip_prefix('b') {
        let (block_s, leaf_s) = indexed.split_once('-')?;
        let block: usize = block_s.parse().ok()?;
        let leaf: usize = leaf_s.parse().ok()?;
        return Some(LeafHit::Indexed { block, leaf });
    }
    let mut parts = rest.split('-');
    let start: usize = parts.next()?.parse().ok()?;
    let end: usize = parts.next()?.parse().ok()?;
    let index: usize = parts.next()?.parse().ok()?;
    if parts.next().is_some() || start > end {
        return None;
    }
    Some(LeafHit::Range {
        range: BufferOffset::new(start)..BufferOffset::new(end),
        index,
    })
}

#[cfg(test)]
#[path = "pointer_tests.rs"]
mod tests;
