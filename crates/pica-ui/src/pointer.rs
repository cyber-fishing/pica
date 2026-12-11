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

fn axis_dist(p: f32, start: f32, len: f32) -> f32 {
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
            } else if clicks == 2 {
                window.select_word_at(hit);
            } else {
                window.select_buffer_range(hit..hit, shift);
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
    let base = key
        .strip_prefix("pane-")
        .and_then(|rest| {
            let (digits, tail) = rest.split_once('-')?;
            (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())).then_some(tail)
        })
        .unwrap_or(key);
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
        || base.starts_with("math-live-preview-")
        || base.starts_with("agent-hunk-")
        || base.starts_with("agent-inline-")
        || base.starts_with("task-checkbox-")
        || base.starts_with("rich-table-")
        || base.starts_with("table-")
        || base.starts_with("diag-squiggle-")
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
        && reveal.iter().any(|r| {
            if r.start == r.end {
                r.start >= range.start && r.start <= range.end
            } else {
                r.start < range.end && r.end > range.start
            }
        })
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
    let span_revealed = |span: &Range<BufferOffset>| -> bool {
        reveal.iter().any(|r| {
            if r.start == r.end {
                r.start >= span.start && r.start <= span.end
            } else {
                r.start < span.end && r.end > span.start
            }
        })
    };
    let mut replaced: Vec<Range<BufferOffset>> = if math_enabled {
        let raw_runs: Vec<pica_editor::Run> = leaf
            .runs
            .iter()
            .map(|r| pica_editor::Run {
                range: r.range.clone(),
                style: r.style,
                class: r.class,
                link: r.link.clone(),
            })
            .collect();
        let math_size = sheet.inline_math_size(&leaf.kind);
        let math_color = sheet.block_for_leaf(&leaf.kind).color;
        inline_math_spans(document.text(), &raw_runs)
            .into_iter()
            .filter_map(|sp| {
                if !policy.is_read_only() && span_revealed(&sp.range) {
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
            if policy.is_read_only() || !span_revealed(&fn_range) {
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
            .and_then(|pid| cache.get(&pid))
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
            .get(&pane_id)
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
            .and_then(|pid| cache.get(&pid))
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
    let base = key
        .strip_prefix("pane-")
        .and_then(|rest| {
            let (digits, tail) = rest.split_once('-')?;
            (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())).then_some(tail)
        })
        .unwrap_or(key);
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
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use std::fs;

    use rune::{ElementInfo, Env, Runtime};
    use tempfile::TempDir;

    use super::*;
    use crate::state::{MAIN_WINDOW_KEY, WorkbenchState};
    use pica_workspace::DocumentId;

    fn workspace() -> (TempDir, WorkbenchState) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("workspace");
        fs::create_dir(&root).unwrap();
        let state = WorkbenchState::open_for_tests(&root).unwrap();
        (temp, state)
    }

    fn write(temp: &TempDir, relative: &str, contents: &str) {
        let path = temp.path().join("workspace").join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, contents).unwrap();
    }

    fn runtime(state: WorkbenchState) -> Runtime<WorkbenchState> {
        let mut runtime = Runtime::new(
            state,
            crate::view::view,
            (1200.0, 650.0),
            Env::new(true, 1.0),
        );
        runtime.frame(0.0);
        runtime
    }

    /// The presented leaf whose text contains `needle`, with its element rect.
    fn leaf(runtime: &Runtime<WorkbenchState>, needle: &str) -> ElementInfo {
        runtime
            .elements()
            .into_iter()
            .find(|element| {
                element
                    .key
                    .as_deref()
                    .is_some_and(|key| parse_leaf_key(key).is_some())
                    && element
                        .text
                        .as_deref()
                        .is_some_and(|text| text.contains(needle))
            })
            .unwrap_or_else(|| panic!("no presented leaf contains {needle:?}"))
    }

    /// The buffer range a presented leaf corresponds to in `id`.
    fn presented_range(
        runtime: &Runtime<WorkbenchState>,
        id: DocumentId,
        element: &ElementInfo,
    ) -> Range<usize> {
        let hit = parse_leaf_key(element.key.as_deref().unwrap()).unwrap();
        match hit {
            LeafHit::Range { range, .. } => range.start.get()..range.end.get(),
            LeafHit::Indexed { block, .. } => {
                let r = runtime
                    .state
                    .workspace
                    .document(id)
                    .unwrap()
                    .syntax()
                    .top_level_range(block)
                    .unwrap();
                r.start.get()..r.end.get()
            }
            LeafHit::Trailing => {
                let end = runtime
                    .state
                    .workspace
                    .document(id)
                    .unwrap()
                    .text()
                    .end()
                    .get();
                end..end
            }
        }
    }

    fn point(rect: [f32; 4], dx: f32, dy: f32) -> (f32, f32) {
        (rect[0] + dx, rect[1] + dy)
    }

    /// Waits for the two-frame pick-read chain to land.
    fn settle(
        runtime: &mut Runtime<WorkbenchState>,
        probe: impl Fn(&Runtime<WorkbenchState>) -> bool,
    ) -> bool {
        for _ in 0..20 {
            runtime.frame(1.0 / 60.0);
            if probe(runtime) {
                return true;
            }
        }
        false
    }

    fn primary(runtime: &Runtime<WorkbenchState>, id: DocumentId) -> pica_buffer::Selection {
        runtime
            .state
            .document_and_pane(id)
            .unwrap()
            .1
            .selections()
            .primary()
    }

    #[test]
    fn click_places_a_collapsed_caret_on_a_utf8_boundary_and_focuses_the_editor() {
        let (temp, mut state) = workspace();
        // CJK, emoji and a CRLF line ending exercise multi-byte boundaries.
        write(
            &temp,
            "note.md",
            "plain start\r\n\r\n你好世界 🙂 abc tail\n",
        );
        let id = state.open_markdown("note.md").unwrap();
        let mut runtime = runtime(state);
        let target = leaf(&runtime, "你好世界");
        let range = presented_range(&runtime, id, &target);
        let (x, y) = point(target.rect, 3.0, target.rect[3] / 2.0);
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        assert!(
            settle(&mut runtime, |runtime| {
                let selection = primary(runtime, id);
                selection.is_empty() && range.contains(&selection.head.get())
            }),
            "the click never landed a caret inside the leaf"
        );
        let selection = primary(&runtime, id);
        let text = runtime.state.document_text(id).unwrap();
        assert!(text.is_char_boundary(selection.head.get()));
        assert_eq!(selection.anchor, selection.head);
        assert!(element_focused(&runtime));
    }

    #[test]
    fn drag_extends_forward_and_backward_from_the_press_anchor() {
        let (temp, mut state) = workspace();
        write(&temp, "note.md", "first words here\n\nsecond words there\n");
        let id = state.open_markdown("note.md").unwrap();
        let mut runtime = runtime(state);
        let first = leaf(&runtime, "first words");
        let second = leaf(&runtime, "second words");
        let first_range = presented_range(&runtime, id, &first);
        let second_range = presented_range(&runtime, id, &second);

        // Forward: press near the first leaf's start, drag into the second.
        let (x1, y1) = point(first.rect, 3.0, first.rect[3] / 2.0);
        runtime.pointer_down(x1, y1);
        assert!(
            settle(&mut runtime, |runtime| {
                runtime.state.windows[MAIN_WINDOW_KEY]
                    .pointer_anchor
                    .is_some()
            }),
            "the press anchor never resolved"
        );
        let (x2, y2) = point(second.rect, second.rect[2] * 0.8, second.rect[3] / 2.0);
        runtime.pointer_move(x2, y2);
        assert!(
            settle(&mut runtime, |runtime| {
                let selection = primary(runtime, id);
                !selection.is_empty()
            }),
            "the drag never extended the selection"
        );
        runtime.pointer_up(x2, y2);
        runtime.frame(1.0 / 60.0);
        let forward = primary(&runtime, id);
        assert!(first_range.contains(&forward.anchor.get()));
        assert!(second_range.contains(&forward.head.get()));
        assert!(forward.anchor < forward.head);
        let text = runtime.state.document_text(id).unwrap();
        assert!(text.is_char_boundary(forward.anchor.get()));
        assert!(text.is_char_boundary(forward.head.get()));

        // Backward: press in the second leaf, drag back into the first.
        runtime.pointer_down(x2, y2);
        assert!(
            settle(&mut runtime, |runtime| { primary(runtime, id).is_empty() }),
            "the second press never collapsed the selection"
        );
        runtime.pointer_move(x1, y1);
        assert!(
            settle(&mut runtime, |runtime| {
                let selection = primary(runtime, id);
                !selection.is_empty()
            }),
            "the backward drag never extended the selection"
        );
        runtime.pointer_up(x1, y1);
        runtime.frame(1.0 / 60.0);
        let backward = primary(&runtime, id);
        assert!(second_range.contains(&backward.anchor.get()));
        assert!(first_range.contains(&backward.head.get()));
        assert!(backward.head < backward.anchor);
        let selected = runtime.state.selected_text().unwrap();
        assert!(selected.contains("first words") || selected.contains("second words"));
    }

    #[test]
    fn empty_paper_and_gap_presses_snap_to_nearest_line_and_preserve_focus() {
        let (temp, mut state) = workspace();
        write(
            &temp,
            "note.md",
            "# Heading\n\nfirst paragraph\n\nsecond paragraph\n",
        );
        let id = state.open_markdown("note.md").unwrap();
        let mut runtime = runtime(state);
        runtime.state.set_projection(ProjectionPolicy::LiveWysiwyg);
        runtime.invalidate();
        runtime.frame(1.0 / 60.0);

        let heading = leaf(&runtime, "Heading");
        let first = leaf(&runtime, "first paragraph");
        let second = leaf(&runtime, "second paragraph");
        assert!(first.rect[1] > heading.rect[1] + heading.rect[3]);

        // 1. Clicking in the left paper margin beside `first paragraph` snaps to its line start.
        let left_x = (first.rect[0] - 24.0).max(8.0);
        let first_mid_y = first.rect[1] + first.rect[3] * 0.5;
        runtime.pointer_down(left_x, first_mid_y);
        runtime.pointer_up(left_x, first_mid_y);
        let first_start = runtime
            .state
            .document_text(id)
            .unwrap()
            .find("first paragraph")
            .unwrap();
        assert!(
            settle(&mut runtime, |rt| {
                primary(rt, id).head.get() == first_start
            }),
            "left-margin click beside paragraph should snap to start of that line, got {}",
            primary(&runtime, id).head.get()
        );
        assert!(
            element_focused(&runtime),
            "gap-snapped press must keep editor focused"
        );

        // 2. Clicking in the right paper margin beside `first paragraph` snaps to its line end.
        let right_x = first.rect[0] + first.rect[2] + 24.0;
        let first_end = first_start + "first paragraph".len();
        runtime.pointer_down(right_x, first_mid_y);
        runtime.pointer_up(right_x, first_mid_y);
        assert!(
            settle(&mut runtime, |rt| {
                primary(rt, id).head.get() == first_end
            }),
            "right-margin click beside paragraph should snap to end of that line, got {}",
            primary(&runtime, id).head.get()
        );

        // 3. Clicking in the vertical gap between `Heading` and `first paragraph` closer to
        //    `Heading` snaps into `Heading` rather than being a dead click.
        let gap_top = heading.rect[1] + heading.rect[3];
        let gap_y = gap_top + 1.5;
        let gap_x = heading.rect[0] + 20.0;
        runtime.pointer_down(gap_x, gap_y);
        runtime.pointer_up(gap_x, gap_y);
        assert!(
            settle(&mut runtime, |rt| {
                primary(rt, id).head.get() < first_start
            }),
            "vertical gap click closer to heading must snap into heading, got {}",
            primary(&runtime, id).head.get()
        );

        // 4. Clicking far below the last block on empty paper snaps to the document end.
        let editor = runtime
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(crate::view::EDITOR_KEY))
            .unwrap();
        let bottom_x = second.rect[0] + 20.0;
        let bottom_y =
            (editor.rect[1] + editor.rect[3] - 12.0).max(second.rect[1] + second.rect[3] + 40.0);
        let doc_end = runtime.state.document_text(id).unwrap().len();
        runtime.pointer_down(bottom_x, bottom_y);
        runtime.pointer_up(bottom_x, bottom_y);
        assert!(
            settle(&mut runtime, |rt| { primary(rt, id).head.get() == doc_end }),
            "empty paper click below document must snap to document end ({doc_end}), got {}",
            primary(&runtime, id).head.get()
        );
        assert!(
            element_focused(&runtime),
            "empty paper click must keep editor focused"
        );
    }

    #[test]
    fn clicking_editor_chrome_controls_preserves_editor_focus() {
        let (temp, mut state) = workspace();
        write(&temp, "code.md", "```rust\nlet x = 1;\n```\n");
        let _id = state.open_markdown("code.md").unwrap();
        let mut runtime = runtime(state);
        runtime.state.set_projection(ProjectionPolicy::LiveWysiwyg);
        runtime.invalidate();
        runtime.frame(1.0 / 60.0);

        // Focus the editor explicitly by clicking inside the code leaf.
        let code_leaf = leaf(&runtime, "let x = 1;");
        let (lx, ly) = point(code_leaf.rect, 10.0, code_leaf.rect[3] * 0.5);
        runtime.pointer_down(lx, ly);
        runtime.pointer_up(lx, ly);
        assert!(
            settle(&mut runtime, element_focused),
            "editor should be focused after clicking code leaf"
        );

        // Clicking the code-block copy button must preserve focus on EDITOR_KEY.
        assert!(
            runtime.find("code-copy-btn-b0").is_some(),
            "code-copy-btn-b0 should mount"
        );
        runtime.click("code-copy-btn-b0");
        runtime.frame(1.0 / 60.0);
        assert!(
            element_focused(&runtime),
            "clicking code copy button must preserve editor focus"
        );
    }

    fn element_focused(runtime: &Runtime<WorkbenchState>) -> bool {
        runtime.elements().into_iter().any(|element| {
            element.key.as_deref() == Some(crate::view::EDITOR_KEY) && element.focused
        })
    }

    fn caret_rect(runtime: &Runtime<WorkbenchState>) -> [f32; 4] {
        runtime
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(crate::view::EDITOR_CARET))
            .expect("EDITOR_CARET should be mounted")
            .rect
    }

    #[test]
    fn multi_run_leaf_click_places_buffer_and_visual_caret_past_run_zero() {
        let (temp, mut state) = workspace();
        write(
            &temp,
            "multi.md",
            "# Heading Title Here\n\nprefix `code_token` **bold_word** tail_suffix\n",
        );
        let id = state.open_markdown("multi.md").unwrap();
        let mut runtime = runtime(state);
        runtime.state.set_projection(ProjectionPolicy::LiveWysiwyg);
        runtime.invalidate();
        runtime.frame(1.0 / 60.0);

        // Click near the tail of the multi-run paragraph (run #3+: `tail_suffix`).
        let para = leaf(&runtime, "tail_suffix");
        let (x_tail, y_tail) = point(para.rect, para.rect[2] * 0.45, para.rect[3] / 2.0);
        runtime.pointer_down(x_tail, y_tail);
        runtime.pointer_up(x_tail, y_tail);
        let expected_tail_start = runtime
            .state
            .document_text(id)
            .unwrap()
            .find("tail_suffix")
            .unwrap();
        assert!(
            settle(&mut runtime, |rt| {
                primary(rt, id).head.get() >= expected_tail_start
            }),
            "click near tail_suffix should land inside tail_suffix, got {:?}",
            primary(&runtime, id).head
        );

        // Verify the VISUAL caret bar moved well past column 0 (regression for
        // leaf_display's old caret_leaf_start bug that pinned caret_at = 0!).
        let caret_at_tail = caret_rect(&runtime);
        let para_after = leaf(&runtime, "tail_suffix");
        assert!(
            caret_at_tail[0] > para_after.rect[0] + 60.0,
            "visual caret must NOT be pinned to column 0: caret={caret_at_tail:?} leaf={:?}",
            para_after.rect
        );

        // Also click near the end of the heading (`# Heading Title Here`).
        let heading = leaf(&runtime, "Heading Title");
        let (hx, hy) = point(heading.rect, heading.rect[2] * 0.35, heading.rect[3] / 2.0);
        runtime.pointer_down(hx, hy);
        runtime.pointer_up(hx, hy);
        assert!(
            settle(&mut runtime, |rt| {
                let h = primary(rt, id).head.get();
                h > 2 && h <= "# Heading Title Here".len()
            }),
            "click in heading should land past `# `, got {:?}",
            primary(&runtime, id).head
        );
        let heading_caret = caret_rect(&runtime);
        let heading_after = leaf(&runtime, "Heading Title");
        let heading_head = primary(&runtime, id).head;
        assert!(
            heading_caret[0] > heading_after.rect[0] + 100.0,
            "visual caret in multi-run heading must land directly at clicked glyph without spring lag: head={heading_head:?} text={:?} hx={hx} caret={heading_caret:?} leaf={:?}",
            heading_after.text,
            heading_after.rect
        );
    }

    #[test]
    fn list_item_and_blockquote_clicks_are_not_shifted_by_container_markers() {
        let (temp, mut state) = workspace();
        write(
            &temp,
            "containers.md",
            "- **BoldLead** list_tail_word\n\n> quoted_tail_word\n",
        );
        let id = state.open_markdown("containers.md").unwrap();
        let mut runtime = runtime(state);
        runtime.state.set_projection(ProjectionPolicy::LiveWysiwyg);
        runtime.invalidate();
        runtime.frame(1.0 / 60.0);

        // Click at the very left edge of the list item text (`BoldLead`).
        let list_leaf = leaf(&runtime, "BoldLead");
        let (lx, ly) = point(list_leaf.rect, 1.0, list_leaf.rect[3] / 2.0);
        runtime.pointer_down(lx, ly);
        runtime.pointer_up(lx, ly);
        let bold_start = runtime
            .state
            .document_text(id)
            .unwrap()
            .find("BoldLead")
            .unwrap();
        assert!(
            settle(&mut runtime, |rt| primary(rt, id).head.get() == bold_start),
            "clicking start of Live list item must land on 'B' ({bold_start}), not before '- ': got {:?}",
            primary(&runtime, id).head
        );

        // Click at the left edge of the blockquote (`quoted_tail_word`).
        let quote_leaf = leaf(&runtime, "quoted_tail_word");
        let (qx, qy) = point(quote_leaf.rect, 1.0, quote_leaf.rect[3] / 2.0);
        runtime.pointer_down(qx, qy);
        runtime.pointer_up(qx, qy);
        let quote_start = runtime
            .state
            .document_text(id)
            .unwrap()
            .find("quoted_tail_word")
            .unwrap();
        assert!(
            settle(&mut runtime, |rt| primary(rt, id).head.get() == quote_start),
            "clicking start of Live blockquote must land on 'q' ({quote_start}), not before '> ': got {:?}",
            primary(&runtime, id).head
        );
    }

    #[test]
    fn split_pane_leaf_keys_parse_cleanly() {
        assert_eq!(
            parse_leaf_key("leaf-b7-2"),
            Some(LeafHit::Indexed { block: 7, leaf: 2 })
        );
        assert_eq!(
            parse_leaf_key("pane-1-leaf-b7-2"),
            Some(LeafHit::Indexed { block: 7, leaf: 2 })
        );
        assert_eq!(
            parse_leaf_key("leaf-12-34-2"),
            Some(LeafHit::Range {
                range: BufferOffset::new(12)..BufferOffset::new(34),
                index: 2,
            })
        );
        assert_eq!(
            parse_leaf_key("pane-1-leaf-12-34-2"),
            Some(LeafHit::Range {
                range: BufferOffset::new(12)..BufferOffset::new(34),
                index: 2,
            })
        );
        assert_eq!(parse_leaf_key("not-a-leaf"), None);
    }

    #[test]
    fn inline_math_omission_does_not_shift_click_resolution_for_trailing_text() {
        let (temp, mut state) = workspace();
        write(
            &temp,
            "math.md",
            "intro line\n\n前缀 $x^2 + y^2 = z^2$ 后缀正文\n",
        );
        let id = state.open_markdown("math.md").unwrap();
        state.set_projection(ProjectionPolicy::LiveWysiwyg);
        // Move caret to line 1 so line 2 stays in Live unrevealed mode.
        state.route(MAIN_WINDOW_KEY, |w| {
            w.select_buffer_range(BufferOffset::ZERO..BufferOffset::ZERO, false);
        });
        let text = state.document_text(id).unwrap();
        let math_start = text.find("$x^2").unwrap();
        let math_end = text[math_start..].find(" 后缀").unwrap() + math_start;
        let suffix_start = text.find("后缀正文").unwrap();
        let line2_start = text.find("前缀").unwrap();
        let line2_end = text.len();

        // Simulate `resolve` when `$x^2 + y^2 = z^2$` was omitted from `text(content)`:
        // `content` is `"前缀  后缀正文"` (`"前缀 "` = 7 bytes, `" "` = 1 byte -> `'后'` is at local=8).
        let local_at_suffix = "前缀 ".len() + " ".len();
        let line2_block = state
            .workspace
            .document(id)
            .unwrap()
            .syntax()
            .top_level_index_at(BufferOffset::new(line2_start))
            .unwrap();
        for hit in [
            LeafHit::Range {
                range: BufferOffset::new(line2_start)..BufferOffset::new(line2_end),
                index: 0,
            },
            LeafHit::Indexed {
                block: line2_block,
                leaf: 0,
            },
        ] {
            let resolved = state
                .route(MAIN_WINDOW_KEY, |w| {
                    resolve(
                        w,
                        &hit,
                        local_at_suffix,
                        &[BufferOffset::new(math_start)..BufferOffset::new(math_end)],
                    )
                })
                .flatten()
                .expect("resolve should map offset past omitted inline math");
            assert_eq!(
                resolved.get(),
                suffix_start,
                "clicking '后' after rendered inline math ({hit:?}) must land on exact byte {suffix_start}, not inside TeX"
            );
        }
    }

    #[test]
    fn live_drag_over_emphasis_link_and_cjk_keeps_glyph_geometry_stable_and_avoids_rebuilds() {
        let (temp, mut state) = workspace();
        let source = concat!(
            "intro paragraph\n\n",
            "before *emphasis* after\n\n",
            "before [link](https://example.com/very/long/url/that/wraps/narrow) after\n\n",
            "前缀 *中文强调🙂* 与 [链接说明](https://example.com/中文路径) 后缀\n\n",
            "tail paragraph one\n\n",
            "tail paragraph two\n\n",
            "tail paragraph three\n"
        );
        write(&temp, "drag_live.md", source);
        let id = state.open_markdown("drag_live.md").unwrap();
        state.set_projection(ProjectionPolicy::LiveWysiwyg);
        // Narrow viewport so expanding the link URL would force line wrapping.
        let mut rt = Runtime::new(
            state,
            crate::view::view,
            (520.0, 650.0),
            Env::new(true, 1.0),
        );
        rt.frame(0.0);
        // Place collapsed caret in intro paragraph so target paragraphs start folded.
        rt.update(|s, _| {
            s.route(MAIN_WINDOW_KEY, |w| {
                w.select_buffer_range(BufferOffset::ZERO..BufferOffset::ZERO, false);
            });
        });
        rt.frame(1.0 / 60.0);

        // 1. Forward drag over `*emphasis*`: zero text expansion, zero rect drift, zero snapshot rebuilds.
        let em_before = leaf(&rt, "before emphasis after");
        assert_eq!(em_before.text.as_deref(), Some("before emphasis after"));
        let rebuilds_before_em = rt.state.windows[MAIN_WINDOW_KEY]
            .snapshot_rebuild_count
            .get();

        let (ex1, ey) = point(em_before.rect, 40.0, em_before.rect[3] * 0.5);
        let (ex2, _) = point(em_before.rect, 130.0, em_before.rect[3] * 0.5);
        rt.pointer_down(ex1, ey);
        assert!(
            settle(&mut rt, |r| {
                r.state.windows[MAIN_WINDOW_KEY].pointer_anchor.is_some()
            }),
            "pointer_down on emphasis must arm drag anchor"
        );
        // Even while held on pointer_down, `*emphasis*` must NOT expand!
        let em_on_down = leaf(&rt, "before emphasis after");
        assert_eq!(em_on_down.text.as_deref(), Some("before emphasis after"));
        assert!((em_on_down.rect[2] - em_before.rect[2]).abs() < 0.01);
        assert!((em_on_down.rect[3] - em_before.rect[3]).abs() < 0.01);

        // Drag through multiple intermediate pointer_move steps.
        for frac in [0.25_f32, 0.5, 0.75, 1.0] {
            let x = ex1 + (ex2 - ex1) * frac;
            rt.pointer_move(x, ey);
            rt.frame(1.0 / 60.0);
            rt.frame(1.0 / 60.0);
            let em_mid = leaf(&rt, "before emphasis after");
            assert_eq!(
                em_mid.text.as_deref(),
                Some("before emphasis after"),
                "drag must never expand `*emphasis*` mid-drag"
            );
            assert!(
                (em_mid.rect[2] - em_before.rect[2]).abs() < 0.01
                    && (em_mid.rect[3] - em_before.rect[3]).abs() < 0.01,
                "emphasis leaf geometry drifted mid-drag: before={:?} mid={:?}",
                em_before.rect,
                em_mid.rect
            );
        }
        assert_eq!(
            rt.state.windows[MAIN_WINDOW_KEY]
                .snapshot_rebuild_count
                .get()
                - rebuilds_before_em,
            0,
            "dragging across folded emphasis must trigger ZERO snapshot rebuilds mid-drag"
        );
        let blocks_before_em_up = rt.state.windows[MAIN_WINDOW_KEY]
            .snapshot_blocks_rebuilt
            .get();
        rt.pointer_up(ex2, ey);
        rt.frame(1.0 / 60.0);
        let em_after = leaf(&rt, "before emphasis after");
        assert_eq!(em_after.text.as_deref(), Some("before emphasis after"));
        assert!((em_after.rect[2] - em_before.rect[2]).abs() < 0.01);
        let em_sel = primary(&rt, id);
        assert!(
            em_sel.anchor < em_sel.head,
            "forward drag must keep anchor < head"
        );
        let em_src_start = source.find("before *emphasis*").unwrap();
        let em_src_end = em_src_start + "before *emphasis* after".len();
        assert!(em_sel.anchor.get() >= em_src_start && em_sel.head.get() <= em_src_end);
        // Unfreezing the prior collapsed caret in block 0 may update at most that 1 block.
        assert!(
            rt.state.windows[MAIN_WINDOW_KEY]
                .snapshot_blocks_rebuilt
                .get()
                - blocks_before_em_up
                <= 1,
            "unfreezing after drag release must only update the prior caret's block"
        );

        // 2. Backward drag across `[link](https://...)` in a narrow window: zero URL expansion or reflow.
        let link_before = leaf(&rt, "before link after");
        assert_eq!(link_before.text.as_deref(), Some("before link after"));
        let rebuilds_before_link = rt.state.windows[MAIN_WINDOW_KEY]
            .snapshot_rebuild_count
            .get();
        // Drag backward inside visible `link` (`before ` is ~50px, `link` is ~24px -> 54..70px).
        let (lx_right, ly) = point(link_before.rect, 70.0, link_before.rect[3] * 0.5);
        let (lx_left, _) = point(link_before.rect, 54.0, link_before.rect[3] * 0.5);
        rt.pointer_down(lx_right, ly);
        assert!(settle(&mut rt, |r| {
            r.state.windows[MAIN_WINDOW_KEY].pointer_anchor.is_some()
        }));
        for frac in [0.3_f32, 0.7, 1.0] {
            let x = lx_right + (lx_left - lx_right) * frac;
            rt.pointer_move(x, ly);
            rt.frame(1.0 / 60.0);
            rt.frame(1.0 / 60.0);
            let link_mid = leaf(&rt, "before link after");
            assert_eq!(
                link_mid.text.as_deref(),
                Some("before link after"),
                "drag must never expand link URL mid-drag"
            );
            assert!(
                (link_mid.rect[2] - link_before.rect[2]).abs() < 0.01
                    && (link_mid.rect[3] - link_before.rect[3]).abs() < 0.01,
                "narrow-window link paragraph must not reflow during drag: before={:?} mid={:?}",
                link_before.rect,
                link_mid.rect
            );
        }
        rt.pointer_up(lx_left, ly);
        rt.frame(1.0 / 60.0);
        let link_sel = primary(&rt, id);
        assert!(
            link_sel.head < link_sel.anchor,
            "backward drag must keep head < anchor: {link_sel:?}"
        );
        let link_node_start = source.find("[link](").unwrap();
        let link_url_start = source.find("](https://").unwrap();
        let selected_link_src = &source[link_sel.start().get()..link_sel.end().get()];
        assert!(
            link_sel.start().get() >= link_node_start
                && link_sel.end().get() <= link_url_start
                && selected_link_src.contains("li")
                && !selected_link_src.contains("https://"),
            "drag inside visible `link` must stay pinned strictly to link text, not URL: {selected_link_src:?}"
        );
        assert_eq!(
            rt.state.windows[MAIN_WINDOW_KEY]
                .snapshot_rebuild_count
                .get()
                - rebuilds_before_link,
            0,
            "dragging over folded link must trigger ZERO snapshot rebuilds"
        );

        // 3. Drag over CJK + emoji syntax keeps geometry stable and lands on valid UTF-8 boundaries.
        let cjk_before = leaf(&rt, "中文强调🙂");
        let cjk_text_before = cjk_before.text.clone().unwrap();
        assert!(!cjk_text_before.contains('*') && !cjk_text_before.contains("https://"));
        let (cx1, cy) = point(cjk_before.rect, 20.0, cjk_before.rect[3] * 0.5);
        let (cx2, _) = point(cjk_before.rect, 140.0, cjk_before.rect[3] * 0.5);
        rt.pointer_down(cx1, cy);
        assert!(settle(&mut rt, |r| {
            r.state.windows[MAIN_WINDOW_KEY].pointer_anchor.is_some()
        }));
        rt.pointer_move(cx2, cy);
        assert!(settle(&mut rt, |r| !primary(r, id).is_empty()));
        let cjk_mid = leaf(&rt, "中文强调🙂");
        assert_eq!(cjk_mid.text.as_deref(), Some(cjk_text_before.as_str()));
        assert!((cjk_mid.rect[3] - cjk_before.rect[3]).abs() < 0.01);
        rt.pointer_up(cx2, cy);
        rt.frame(1.0 / 60.0);
        let cjk_sel = primary(&rt, id);
        assert!(source.is_char_boundary(cjk_sel.anchor.get()));
        assert!(source.is_char_boundary(cjk_sel.head.get()));
        assert!(cjk_sel.anchor < cjk_sel.head);

        // 4. Ordinary collapsed click inside `*emphasis*` still reveals syntax after release,
        //    and only re-projects the affected block(s) (NOT the whole document).
        let blocks_rebuilt_before_click = rt.state.windows[MAIN_WINDOW_KEY]
            .snapshot_blocks_rebuilt
            .get();
        let em_click_target = leaf(&rt, "before emphasis after");
        let (kx, ky) = point(em_click_target.rect, 72.0, em_click_target.rect[3] * 0.5);
        rt.pointer_down(kx, ky);
        rt.pointer_up(kx, ky);
        assert!(
            settle(&mut rt, |r| {
                r.elements()
                    .iter()
                    .any(|e| e.text.as_deref() == Some("before *emphasis* after"))
            }),
            "ordinary collapsed click into `*emphasis*` must reveal source delimiters on release"
        );
        let blocks_rebuilt_on_click = rt.state.windows[MAIN_WINDOW_KEY]
            .snapshot_blocks_rebuilt
            .get()
            - blocks_rebuilt_before_click;
        assert!(
            blocks_rebuilt_on_click <= 2,
            "reveal change must only re-project affected block(s), rebuilt {blocks_rebuilt_on_click}"
        );
    }

    #[test]
    fn custom_inline_pointer_click_drag_and_reading_link_map_accurately() {
        let (temp, mut state) = workspace();
        let source = concat!(
            "intro\n\n",
            "@@x@@ tail\n\n",
            "@@中文🙂@@ @@tag2@@\r\n尾部\n\n",
            "@@badge@@ [link](https://example.com/custom)\n"
        );
        write(&temp, "custom.md", source);
        let id = state.open_markdown("custom.md").unwrap();

        for icon in [None, Some("★ ")] {
            let rule = pica_markdown::CustomInlineRule {
                id: "at".to_owned(),
                name: "At".to_owned(),
                enabled: true,
                start: Some("@@".to_owned()),
                end: Some("@@".to_owned()),
                icon_prefix: icon.map(str::to_owned),
                ..pica_markdown::CustomInlineRule::default()
            };
            state
                .windows
                .get_mut(MAIN_WINDOW_KEY)
                .unwrap()
                .sub
                .workspace_custom_syntax = pica_markdown::CustomSyntaxRuleSet {
                inline: vec![rule],
                block: Vec::new(),
            };
            state
                .windows
                .get_mut(MAIN_WINDOW_KEY)
                .unwrap()
                .snapshot_cache
                .borrow_mut()
                .clear();

            // Place caret in block 0 ("intro") so blocks 2, 4, 6 stay folded in Live mode.
            state.set_projection(ProjectionPolicy::LiveWysiwyg);
            state.route(MAIN_WINDOW_KEY, |w| {
                w.select_buffer_range(BufferOffset::ZERO..BufferOffset::ZERO, false);
            });

            let icon_len = icon.map_or(0, str::len);
            // Block containing `@@x@@ tail`: rendered is `"[icon]x tail"`.
            let line1_src = source.find("@@x@@ tail").unwrap();
            let tail_src = source.find("tail").unwrap();
            let x_src = line1_src + "@@".len();
            let blk1 = state
                .workspace
                .document(id)
                .unwrap()
                .syntax()
                .top_level_index_at(BufferOffset::new(line1_src))
                .unwrap();
            let hit1 = LeafHit::Indexed {
                block: blk1,
                leaf: 0,
            };

            // Clicking 't' of `tail`: rendered offset = icon_len + "x ".len().
            let local_t = icon_len + "x ".len();
            let resolved_t = state
                .route(MAIN_WINDOW_KEY, |w| resolve(w, &hit1, local_t, &[]))
                .flatten()
                .expect("resolve 't' in tail");
            assert_eq!(
                resolved_t.get(),
                tail_src,
                "clicking 't' in `@@x@@ tail` (icon={icon:?}) must map to {tail_src}, not inside @@x@@"
            );

            // Clicking 'x': rendered offset = icon_len.
            let resolved_x = state
                .route(MAIN_WINDOW_KEY, |w| resolve(w, &hit1, icon_len, &[]))
                .flatten()
                .expect("resolve 'x'");
            assert_eq!(resolved_x.get(), x_src);

            // Clicking inside icon_prefix consumes zero source bytes and maps to `@@` start.
            if icon_len > 0 {
                let resolved_icon = state
                    .route(MAIN_WINDOW_KEY, |w| resolve(w, &hit1, 0, &[]))
                    .flatten()
                    .expect("resolve icon");
                assert_eq!(resolved_icon.get(), line1_src);
            }

            // Multi-hit + CJK/emoji + CRLF paragraph: `@@中文🙂@@ @@tag2@@\r\n尾部`
            let multi_src = source.find("@@中文🙂@@").unwrap();
            let cjk_tail_src = source.find("尾部").unwrap();
            let blk2 = state
                .workspace
                .document(id)
                .unwrap()
                .syntax()
                .top_level_index_at(BufferOffset::new(multi_src))
                .unwrap();
            let hit2 = LeafHit::Indexed {
                block: blk2,
                leaf: 0,
            };
            let rendered_before_tail =
                icon_len + "中文🙂".len() + 1 + icon_len + "tag2".len() + "\r\n".len();
            let resolved_cjk = state
                .route(MAIN_WINDOW_KEY, |w| {
                    resolve(w, &hit2, rendered_before_tail, &[])
                })
                .flatten()
                .expect("resolve CJK tail after multi-hit CRLF");
            assert_eq!(resolved_cjk.get(), cjk_tail_src);

            // Reading mode: no caret installed, link target after custom inline still resolves!
            state.set_projection(ProjectionPolicy::Reading);
            let link_line_src = source.find("@@badge@@").unwrap();
            let blk3 = state
                .workspace
                .document(id)
                .unwrap()
                .syntax()
                .top_level_index_at(BufferOffset::new(link_line_src))
                .unwrap();
            let hit3 = LeafHit::Indexed {
                block: blk3,
                leaf: 0,
            };
            let local_link = icon_len + "badge ".len() + 1;
            let resolved_link = state
                .route(MAIN_WINDOW_KEY, |w| resolve(w, &hit3, local_link, &[]))
                .flatten()
                .expect("resolve link in Reading mode");
            let target = state
                .route(MAIN_WINDOW_KEY, |w| link_target_at(w, resolved_link))
                .flatten();
            assert_eq!(
                target.as_deref(),
                Some("https://example.com/custom"),
                "Reading mode link hit after custom inline must resolve exact URL (icon={icon:?})"
            );

            // RawSource mode preserves raw 1:1 source bytes (delimiters remain visible).
            state.set_projection(ProjectionPolicy::RawSource);
            let raw_t = state
                .route(MAIN_WINDOW_KEY, |w| resolve(w, &hit1, "@@x@@ ".len(), &[]))
                .flatten()
                .expect("resolve RawSource 't'");
            assert_eq!(raw_t.get(), tail_src);
        }
    }

    #[test]
    fn oversized_block_pointer_resolves_active_tail_and_middle_windows_across_modes() {
        // 1. Non-virtualized single oversized paragraph (>64 KiB) with CJK & emoji markers.
        let mut body = String::from("HEAD_START_中文🙂 ");
        while body.len() < 36 * 1024 {
            body.push_str("alpha beta gamma delta ");
        }
        let mid_marker_pos = body.len();
        body.push_str("MID_MARKER_中间🙂 ");
        while body.len() < 74 * 1024 {
            body.push_str("epsilon zeta eta theta ");
        }
        let tail_marker_pos = body.len();
        body.push_str("TAIL_MARKER_末尾🙂");
        assert!(body.len() > crate::document::OVERSIZED_BLOCK_BYTES);

        for policy in [
            ProjectionPolicy::LiveWysiwyg,
            ProjectionPolicy::RawSource,
            ProjectionPolicy::Reading,
        ] {
            let (temp, mut state) = workspace();
            write(&temp, "huge.md", &body);
            let _id = state.open_markdown("huge.md").unwrap();
            state.set_projection(policy);
            let mut rt = runtime(state);

            for (label, target_caret, expected_marker, expected_src_pos) in [
                ("start", 0_usize, "HEAD_START_中文🙂", 0_usize),
                (
                    "middle",
                    mid_marker_pos,
                    "MID_MARKER_中间🙂",
                    mid_marker_pos,
                ),
                ("tail", body.len(), "TAIL_MARKER_末尾🙂", tail_marker_pos),
            ] {
                rt.update(|s, _| {
                    s.route(MAIN_WINDOW_KEY, |w| {
                        let off = BufferOffset::new(target_caret);
                        w.select_buffer_range(off..off, false);
                    });
                });
                rt.frame(1.0 / 60.0);

                // The rendered leaf must display the active window around `target_caret`.
                let rendered_leaf = leaf(&rt, expected_marker);
                let rendered_text = rendered_leaf.text.as_deref().unwrap();
                let local_marker = rendered_text.find(expected_marker).unwrap();
                let hit = LeafHit::Indexed { block: 0, leaf: 0 };

                let resolved = rt
                    .state
                    .route(MAIN_WINDOW_KEY, |w| resolve(w, &hit, local_marker, &[]))
                    .flatten()
                    .expect("resolve inside oversized window");
                assert_eq!(
                    resolved.get(),
                    expected_src_pos,
                    "oversized {label} window in {policy:?} must resolve {expected_marker} to {expected_src_pos}, got {}",
                    resolved.get()
                );
            }
        }

        // 2. Virtualized document (>64 top-level blocks) whose final block is >64 KiB.
        let mut virt_doc = String::new();
        for i in 0..70 {
            virt_doc.push_str(&format!("short paragraph {i}\n\n"));
        }
        let oversized_start = virt_doc.len();
        virt_doc.push_str(&body);
        let virt_tail_marker = oversized_start + tail_marker_pos;

        let (temp, mut state) = workspace();
        write(&temp, "virt_huge.md", &virt_doc);
        let id = state.open_markdown("virt_huge.md").unwrap();
        state.set_projection(ProjectionPolicy::LiveWysiwyg);
        let block_count = state
            .workspace
            .document(id)
            .unwrap()
            .syntax()
            .top_level_count();
        assert!(block_count > 64);
        let oversized_block_idx = state
            .workspace
            .document(id)
            .unwrap()
            .syntax()
            .top_level_index_at(BufferOffset::new(virt_tail_marker))
            .unwrap();

        let mut rt = runtime(state);
        rt.update(|s, _| {
            s.route(MAIN_WINDOW_KEY, |w| {
                let end = BufferOffset::new(virt_doc.len());
                w.select_buffer_range(end..end, false);
            });
        });
        rt.frame(1.0 / 60.0);

        // Even when the virtualized oversized block is not in `block_cache` (or rendered
        // via `rendered_oversized`), pointer resolution must use the tail window!
        let tail_snap = {
            let doc = rt.state.workspace.document(id).unwrap();
            let vp = ViewportProjection::new(
                doc.text(),
                doc.syntax(),
                ProjectionPolicy::LiveWysiwyg,
                &[],
                None,
            );
            crate::document::block_snapshot_projected_for_caret(
                doc,
                &vp,
                oversized_block_idx,
                Some(doc.text().end()),
            )
            .unwrap()
        };
        let local_tail = tail_snap.leaves[0]
            .visible_text()
            .find("TAIL_MARKER_末尾🙂")
            .unwrap();
        let hit = LeafHit::Indexed {
            block: oversized_block_idx,
            leaf: 0,
        };
        let resolved_virt = rt
            .state
            .route(MAIN_WINDOW_KEY, |w| resolve(w, &hit, local_tail, &[]))
            .flatten()
            .expect("resolve virtualized oversized tail");
        assert_eq!(
            resolved_virt.get(),
            virt_tail_marker,
            "virtualized oversized block tail click must resolve to {virt_tail_marker}, not block start"
        );
    }

    #[test]
    fn oversized_giant_combining_grapheme_pointer_never_installs_mid_grapheme_caret() {
        let mut giant = String::with_capacity(80_010);
        giant.push('a');
        for _ in 0..40_000 {
            giant.push('\u{0301}');
        }
        let (temp, mut state) = workspace();
        write(&temp, "combining.md", &giant);
        let id = state.open_markdown("combining.md").unwrap();
        state.set_projection(ProjectionPolicy::LiveWysiwyg);
        let mut rt = runtime(state);

        // Move caret to end of the giant combining cluster and render frame.
        rt.update(|s, _| {
            s.route(MAIN_WINDOW_KEY, |w| {
                let end = BufferOffset::new(giant.len());
                w.select_buffer_range(end..end, false);
            });
        });
        rt.frame(1.0 / 60.0);

        let hit = LeafHit::Indexed { block: 0, leaf: 0 };
        for local in [0_usize, 1, 2, 100, 4096, 8192] {
            let resolved = rt
                .state
                .route(MAIN_WINDOW_KEY, |w| resolve(w, &hit, local, &[]))
                .flatten()
                .expect("resolve inside giant combining preview");
            let doc = rt.state.workspace.document(id).unwrap();
            assert!(
                doc.text().is_grapheme_boundary(resolved),
                "pointer hit at local={local} must snap to a legal grapheme boundary, got {resolved:?}"
            );
            assert!(
                resolved == BufferOffset::ZERO || resolved == doc.text().end(),
                "single-grapheme document only has boundaries 0 and end, got {resolved:?}"
            );
        }

        // Subsequent insert at resolved tail offset must succeed without rejecting or splitting.
        let resolved_end = rt
            .state
            .route(MAIN_WINDOW_KEY, |w| resolve(w, &hit, 8192, &[]))
            .flatten()
            .unwrap();
        rt.state.route(MAIN_WINDOW_KEY, |w| {
            w.select_buffer_range(resolved_end..resolved_end, false);
            w.insert_text("Z");
        });
        assert!(rt.state.document_text(id).unwrap().ends_with('Z'));
    }
}
