//! Primary-press, drag/link-hover observation, pick classification, and hit application.

use pica_editor::ProjectionPolicy;
use rune::{Picked, PointerButton, PointerEvent, Tx};

use super::gap_snap::{BlockHint, snap_gap_hit};
use super::resolve::{
    LeafHit, link_target_at, parse_leaf_key, pick_target_leaf, resolve, resolve_ready_inline_math,
};
use crate::pointer_autoscroll::{
    PointerSelectMode, is_opaque_above_leaf, is_overlay_above_drag, split_pane_prefix,
};
use crate::state::{WindowHost, WorkbenchRead};

/// Whether a resolved hit starts a caret placement, multi-click, Shift-extend,
/// Mod+Click link follow, or fenced drag (#546, #550).
#[derive(Clone)]
pub(super) enum Hit {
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
    Drag {
        press_gen: u64,
        doc_rev: Option<(pica_workspace::DocumentId, u64)>,
        pane_prefix: String,
    },
}

impl Hit {
    fn is_drag(&self) -> bool {
        matches!(self, Self::Drag { .. })
    }
}

/// Entry point used by [`crate::pointer_autoscroll`] to dispatch a fenced drag hit.
pub(crate) fn dispatch_drag_hit<S: WindowHost>(
    tx: &mut Tx,
    x: f32,
    y: f32,
    press_gen: u64,
    doc_rev: Option<(pica_workspace::DocumentId, u64)>,
    pane_prefix: String,
) {
    hit::<S>(
        tx,
        x,
        y,
        Hit::Drag {
            press_gen,
            doc_rev,
            pane_prefix,
        },
    );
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
            // In split mode, another mounted document pane owns hits inside its own
            // viewport; never cancel a sibling pane's pending press (#549).
            if !crate::pointer_autoscroll::point_in_any_document_pane(
                window.window,
                event.window_x,
                event.window_y,
            ) {
                window.window.cancel_pending_pointer_hits();
            }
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
            window.window.pointer_select_mode = PointerSelectMode::Char;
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

/// Pointer-move observer on the focused document column: maintains `Mod+Click`
/// link-hover cursor state and clears any stale frozen reveal when unpressed.
/// Active drag selection & auto-scroll run via pointer-captured `on_drag` (#546).
pub(crate) fn drag<S: WindowHost>(state: &mut S, event: PointerEvent, tx: &mut Tx) {
    let key = S::event_key(tx).to_owned();
    let (dragging, was_mod_link, had_frozen) =
        state
            .view(Some(key.as_str()))
            .map_or((false, false, false), |view| {
                (
                    view.window.pointer_anchor.is_some(),
                    view.window.mod_hovering_link,
                    view.window.pointer_pressing || view.window.pointer_reveal_frozen.is_some(),
                )
            });
    let cleared_frozen = !event.pressing && had_frozen;
    if cleared_frozen {
        state.route(&key, |w| w.window.clear_pointer_gesture());
    }
    if event.pressing && dragging {
        tx.live_only();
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
        match classify_pick(&picks, mode.is_drag()) {
            PickOutcome::Leaf(key, leaf_hit) => {
                if matches!(leaf_hit, LeafHit::Trailing) {
                    apply_resolved_hit(state, &leaf_hit, 0, &mode, tx);
                    return;
                }
                tx.text_offset_at(key, x, y, move |state: &mut S, at, tx| {
                    // Non-text `leaf-b*` nodes (thematic breaks, block math, standalone
                    // images) return `None` from `text_offset_at`; fall back to byte 0
                    // of the leaf instead of dropping the click/drag (#550).
                    apply_resolved_hit(state, &leaf_hit, at.unwrap_or(0), &mode, tx);
                });
            }
            PickOutcome::Gap {
                pane_prefix,
                hinted_block,
            } => {
                snap_gap_hit(state, x, y, mode, &pane_prefix, hinted_block, tx);
            }
            PickOutcome::Opaque => match &mode {
                Hit::Press { press_gen, .. } => {
                    let wkey = S::event_key(tx).to_owned();
                    let expected = *press_gen;
                    state.route(&wkey, |w| {
                        if w.window.pointer_press_gen == expected {
                            w.window.clear_pointer_gesture();
                        }
                    });
                }
                Hit::Drag { pane_prefix, .. } => {
                    let pfx = pane_prefix.clone();
                    snap_gap_hit(state, x, y, mode, &pfx, None, tx);
                }
            },
        }
    });
}

enum PickOutcome {
    Leaf(String, LeafHit),
    Gap {
        pane_prefix: String,
        hinted_block: Option<BlockHint>,
    },
    Opaque,
}

fn parse_block_hint(base_key: &str) -> Option<BlockHint> {
    if base_key.starts_with("vrow-") || base_key.starts_with("block-") {
        let (_, tail) = base_key.rsplit_once('-')?;
        if let Some(sid) = tail.strip_prefix('s') {
            return sid.parse::<u64>().ok().map(BlockHint::Stable);
        }
        return tail.parse::<usize>().ok().map(BlockHint::Indexed);
    }
    None
}

fn classify_pick(picks: &[Picked], is_drag: bool) -> PickOutcome {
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
        if if is_drag {
            is_overlay_above_drag(key)
        } else {
            is_opaque_above_leaf(key)
        } {
            return PickOutcome::Opaque;
        }
    }
    PickOutcome::Opaque
}

pub(super) fn apply_resolved_hit<S: WindowHost>(
    state: &mut S,
    leaf_hit: &LeafHit,
    at: usize,
    mode: &Hit,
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
            if window.window.pointer_press_gen != *press_gen {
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
            if &current_doc_rev != doc_rev {
                return;
            }
            let Some(hit) = resolve(window, leaf_hit, at, &math_ready) else {
                return;
            };
            if *follow_link && let Some(target) = link_target_at(window, hit) {
                link_to_follow = Some(target);
                return;
            }
            let armed =
                window.window.pointer_pressing && window.window.pointer_press_gen == *press_gen;
            if armed {
                window.window.pointer_anchor = Some(hit);
            }
            let prefix = window.window.active_pane_key_prefix();
            if *clicks >= 3 {
                window.select_block_at(hit);
                if armed && let Some(range) = window.block_range_at(hit) {
                    window.window.pointer_select_mode = PointerSelectMode::Block(range);
                }
                window.window.sub.spell.close_popover();
            } else if *clicks == 2 {
                window.select_word_at(hit);
                if armed && let Some(range) = window.word_range_at(hit) {
                    window.window.pointer_select_mode = PointerSelectMode::Word(range);
                }
                window.window.sub.spell.close_popover();
            } else {
                window.window.pointer_select_mode = PointerSelectMode::Char;
                window.select_buffer_range(hit..hit, *shift);
                if !*shift
                    && !window.is_read_only()
                    && window.composition_text().is_none()
                    && let Some(doc_id) = window.active_document()
                    && let Some(pane_id) = window.window.active_pane_id(doc_id)
                    && let Some(doc) = window.workspace.document(doc_id)
                {
                    let rev = doc.revision();
                    let anchor_key = match leaf_hit {
                        LeafHit::Stable { stable_id, leaf } => {
                            format!(
                                "{prefix}{}",
                                crate::document::stable_leaf_key(*stable_id, *leaf)
                            )
                        }
                        LeafHit::Indexed { block, leaf } => {
                            let sid = window
                                .window
                                .virtual_height_table
                                .borrow()
                                .stable_id(doc_id, *block);
                            format!("{prefix}{}", crate::document::stable_leaf_key(sid, *leaf))
                        }
                        LeafHit::Range { .. } | LeafHit::Trailing => {
                            window.window.active_editor_key()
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
            tx.focus(window.window.active_editor_key(), false);
            tx.instant();
        }
        Hit::Drag {
            press_gen, doc_rev, ..
        } => {
            if window.window.pointer_press_gen != *press_gen
                || !window.window.pointer_pressing
                || window.window.pointer_anchor.is_none()
            {
                return;
            }
            let current_doc_rev = window.active_document().and_then(|id| {
                window
                    .workspace
                    .document(id)
                    .map(|doc| (id, doc.revision().get()))
            });
            if doc_rev.is_some() && &current_doc_rev != doc_rev {
                return;
            }
            let Some(hit) = resolve(window, leaf_hit, at, &math_ready) else {
                return;
            };
            match window.window.pointer_select_mode.clone() {
                PointerSelectMode::Char => {
                    window.select_buffer_range(hit..hit, true);
                }
                PointerSelectMode::Word(orig) => {
                    let target = window.word_range_at(hit).unwrap_or(hit..hit);
                    if target.start < orig.start {
                        window.set_selection_anchor_head(orig.end, target.start);
                    } else {
                        window.set_selection_anchor_head(orig.start, target.end.max(orig.end));
                    }
                }
                PointerSelectMode::Block(orig) => {
                    let target = window.block_range_at(hit).unwrap_or(hit..hit);
                    if target.start < orig.start {
                        window.set_selection_anchor_head(orig.end, target.start);
                    } else {
                        window.set_selection_anchor_head(orig.start, target.end.max(orig.end));
                    }
                }
            }
            tx.instant();
        }
    });
    if let Some(target) = link_to_follow {
        state.follow_link(&target, tx);
    }
}
