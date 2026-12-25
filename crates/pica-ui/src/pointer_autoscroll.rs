//! Pointer-captured drag-selection auto-scroll and multi-click drag granularity (#546, #549, #550).

use std::ops::Range;

use pica_buffer::BufferOffset;
use pica_editor::ProjectionPolicy;
use rune::Tx;

use crate::dock::{PaneSlotId, PaneTab};
use crate::state::{WindowHost, WindowState, WorkbenchRead as _, WorkbenchState};

/// Edge hot-zone thickness in logical pixels inside the top and bottom of the document viewport.
const EDGE_ZONE_PX: f32 = 36.0;
/// Minimum continuous auto-scroll velocity inside the hot-zone (px/s).
const MIN_SPEED_PX_PER_SEC: f32 = 160.0;
/// Maximum continuous auto-scroll velocity when dragged far outside the window (px/s).
const MAX_SPEED_PX_PER_SEC: f32 = 2_400.0;
/// Target frame cadence for continuous drag auto-scroll ticks (~60 Hz).
const AUTOSCROLL_FRAME_SECS: f64 = 1.0 / 60.0;
/// Number of consecutive ticks with unchanged scroll offset before assuming bottom limit reached.
const MAX_STALLED_TICKS: u8 = 4;

/// Granularity remembered across double-click + drag and triple-click + drag (#550).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum PointerSelectMode {
    #[default]
    Char,
    Word(Range<BufferOffset>),
    Block(Range<BufferOffset>),
}

/// Active pointer-captured drag auto-scroll state owned by [`WindowState`] (#546).
#[derive(Clone, Debug)]
pub(crate) struct PointerDragScroll {
    /// Permanent scroll viewport key (`"document-scroll"` or `"pane-N-document-scroll"`).
    pub(crate) scroll_key: String,
    /// Permanent pane prefix (`""` or `"pane-N-"`).
    pub(crate) pane_prefix: String,
    /// Split-pane slot owning this drag (`None` in single-pane / legacy mode).
    pub(crate) pane_slot: Option<PaneSlotId>,
    /// Last window-space pointer coordinates `[x, y]` (retained across `pointer_leave`).
    pub(crate) last_window_point: [f32; 2],
    /// Rune clock timestamp of the previous auto-scroll step for `dt` integration.
    pub(crate) last_step_clock: f64,
    /// Last observed scroll_y used to detect hitting the bottom scroll limit cleanly.
    pub(crate) last_observed_scroll_y: f32,
    /// Consecutive ticks where scroll_y did not advance despite requesting positive scroll.
    pub(crate) stalled_ticks: u8,
    /// Active while the pointer drag is held down.
    pub(crate) active: bool,
    /// `true` while the dragged pointer is currently inside the top/bottom edge autoscroll zone.
    pub(crate) in_edge_zone: bool,
}

/// Computes continuous vertical scroll velocity (px/s) for `window_y` against viewport `rect`.
#[must_use]
pub(crate) fn drag_edge_velocity(window_y: f32, rect: [f32; 4]) -> f32 {
    if !window_y.is_finite() || rect[3] <= 1.0 {
        return 0.0;
    }
    let edge = EDGE_ZONE_PX.min(rect[3] * 0.25);
    let top_edge = rect[1] + edge;
    let bottom_edge = rect[1] + rect[3] - edge;
    if window_y < top_edge {
        let dist = (top_edge - window_y).max(0.0);
        -(dist * 8.5).clamp(MIN_SPEED_PX_PER_SEC, MAX_SPEED_PX_PER_SEC)
    } else if window_y > bottom_edge {
        let dist = (window_y - bottom_edge).max(0.0);
        (dist * 8.5).clamp(MIN_SPEED_PX_PER_SEC, MAX_SPEED_PX_PER_SEC)
    } else {
        0.0
    }
}

/// Clamps a window-space pointer point inside a document viewport `rect` for hit-testing (#546).
#[must_use]
pub(crate) fn clamp_point_to_viewport(point: [f32; 2], rect: [f32; 4]) -> [f32; 2] {
    let inset_x = 2.0_f32.min(rect[2] * 0.25);
    let inset_y = 2.0_f32.min(rect[3] * 0.25);
    let min_x = rect[0] + inset_x;
    let max_x = (rect[0] + rect[2] - inset_x).max(min_x);
    let min_y = rect[1] + inset_y;
    let max_y = (rect[1] + rect[3] - inset_y).max(min_y);
    [point[0].clamp(min_x, max_x), point[1].clamp(min_y, max_y)]
}

/// Returns `true` when window point `(wx, wy)` lies inside any currently mounted document pane's
/// scroll viewport, preventing an unfocused/sibling pane's `on_any_press` from cancelling clicks (#549).
#[must_use]
pub(crate) fn point_in_any_document_pane(window: &WindowState, wx: f32, wy: f32) -> bool {
    for pane in window.sub.dock.panes.values() {
        if !matches!(pane.active_tab(), Some(PaneTab::Document(_))) {
            continue;
        }
        if let Some([rx, ry, rw, rh]) = pane.scroll_rect.get()
            && wx >= rx
            && wy >= ry
            && wx <= rx + rw
            && wy <= ry + rh
        {
            return true;
        }
    }
    if let Some([rx, ry, rw, rh]) = window.editor_scroll_rect
        && wx >= rx
        && wy >= ry
        && wx <= rx + rw
        && wy <= ry + rh
    {
        return true;
    }
    false
}

fn pane_scroll_rect(window: &WindowState, slot: Option<PaneSlotId>) -> Option<[f32; 4]> {
    slot.and_then(|s| window.sub.dock.panes.get(&s))
        .and_then(|p| p.scroll_rect.get())
        .or(window.editor_scroll_rect)
}

fn pane_scroll_y(window: &WindowState, slot: Option<PaneSlotId>) -> f32 {
    slot.and_then(|s| window.sub.dock.panes.get(&s))
        .map_or_else(|| window.editor_scroll_y.get(), |p| p.scroll_y.get())
}

/// Pointer-captured `.on_drag` lifecycle handler mounted on every document `scroll_viewport`
/// (focused and unfocused split panes alike), tracking out-of-viewport drags, scheduling
/// continuous frame-paced auto-scroll, and cleaning up reveal freeze on release/cancel (#546, #550).
pub(crate) fn drag_lifecycle_for_pane<S: WindowHost>(
    state: &mut S,
    pane_slot: Option<PaneSlotId>,
    drag: &mut rune::Drag,
    tx: &mut Tx,
) {
    let key = S::event_key(tx).to_owned();
    let wp = drag.window_point();
    let clock = tx.clock();
    match drag.phase {
        rune::Phase::Down => {
            if drag.cancelled() {
                state.route(&key, |w| w.window.clear_pointer_gesture());
                tx.live_only();
                return;
            }
            state.route(&key, |w| {
                if !w.window.pointer_pressing {
                    let _ = w.window.step_g3(
                        pica_workbench::state_graph::g3_runtime::G3Event::PointerDown,
                        false,
                    );
                }
                let cur_reveal = w
                    .active_document()
                    .and_then(|id| w.document_and_pane(id))
                    .map(|(_, pane)| {
                        let policy = w.projection().unwrap_or(ProjectionPolicy::RawSource);
                        crate::document::effective_reveal_ranges(pane, policy, None)
                    })
                    .unwrap_or_default();
                w.window.pointer_pressing = true;
                w.window.pointer_reveal_frozen = Some(cur_reveal);
                let prefix = w.window.pane_key_prefix(pane_slot);
                let scroll_key = format!("{prefix}document-scroll");
                let cur_y = pane_scroll_y(w.window, pane_slot);
                w.window.pointer_drag_scroll = Some(PointerDragScroll {
                    scroll_key,
                    pane_prefix: prefix,
                    pane_slot,
                    last_window_point: wp,
                    last_step_clock: clock,
                    last_observed_scroll_y: cur_y,
                    stalled_ticks: 0,
                    active: true,
                    in_edge_zone: false,
                });
            });
            tx.live_only();
        }
        rune::Phase::Move => {
            if drag.cancelled() {
                finish_drag_gesture(state, &key, tx);
                return;
            }
            let move_info = state
                .route(&key, |w| {
                    if w.window.has_blocking_overlay() {
                        w.window.clear_pointer_gesture();
                        return None;
                    }
                    let slot = w
                        .window
                        .pointer_drag_scroll
                        .as_ref()
                        .and_then(|d| d.pane_slot)
                        .or(pane_slot);
                    let rect = pane_scroll_rect(w.window, slot);
                    let cur_y = pane_scroll_y(w.window, slot);
                    let edge_active = rect.is_some_and(|r| drag_edge_velocity(wp[1], r) != 0.0);
                    let prev_edge = w
                        .window
                        .pointer_drag_scroll
                        .as_ref()
                        .is_some_and(|ds| ds.in_edge_zone);
                    if edge_active != prev_edge {
                        let ev = if edge_active {
                            pica_workbench::state_graph::g3_runtime::G3Event::EnterViewportEdge
                        } else {
                            pica_workbench::state_graph::g3_runtime::G3Event::ReturnInsideViewport
                        };
                        let _ = w.window.step_g3(ev, false);
                    }
                    if let Some(ds) = w.window.pointer_drag_scroll.as_mut() {
                        ds.last_window_point = wp;
                        ds.stalled_ticks = 0;
                        ds.last_observed_scroll_y = cur_y;
                        ds.in_edge_zone = edge_active;
                    }
                    if w.window.pointer_anchor.is_none() || !w.window.pointer_pressing {
                        return None;
                    }
                    let doc_rev = w.active_document().and_then(|id| {
                        w.workspace
                            .document(id)
                            .map(|doc| (id, doc.revision().get()))
                    });
                    let prefix = w
                        .window
                        .pointer_drag_scroll
                        .as_ref()
                        .map_or_else(|| w.window.pane_key_prefix(slot), |d| d.pane_prefix.clone());
                    let press_gen = w.window.pointer_press_gen;
                    Some((rect, press_gen, doc_rev, prefix))
                })
                .flatten();
            let Some((rect, press_gen, doc_rev, prefix)) = move_info else {
                tx.live_only();
                return;
            };
            let [hx, hy] = rect.map_or(wp, |r| clamp_point_to_viewport(wp, r));
            if let Some(r) = rect
                && drag_edge_velocity(wp[1], r) != 0.0
            {
                tx.wake_at(clock + AUTOSCROLL_FRAME_SECS);
            }
            crate::pointer::dispatch_drag_hit::<S>(tx, hx, hy, press_gen, doc_rev, prefix);
            tx.live_only();
        }
        rune::Phase::Up => {
            finish_drag_gesture(state, &key, tx);
        }
    }
}

pub(crate) fn finish_drag_gesture<S: WindowHost>(state: &mut S, key: &str, tx: &mut Tx) {
    let reveal_changed = state
        .route(key, |window| {
            let prev_frozen = window.window.pointer_reveal_frozen.take();
            window.window.clear_pointer_gesture();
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

/// Advances continuous frame-paced drag-selection auto-scroll during `poll_all` (#546).
/// Returns `true` when scroll/selection work was dispatched.
pub(crate) fn poll_drag_autoscroll(
    state: &mut WorkbenchState,
    window_key: &str,
    now: f64,
    tx: &mut Tx,
) -> bool {
    let step = state
        .with_window_mut(window_key, |w| {
            if !w.window_focused || w.has_blocking_overlay() {
                if w.pointer_pressing || w.pointer_drag_scroll.is_some() {
                    w.clear_pointer_gesture();
                }
                return None;
            }
            if !w.pointer_pressing {
                w.pointer_drag_scroll = None;
                return None;
            }
            // `Hit::Press` may still be resolving asynchronously on the press frame;
            // keep `pointer_drag_scroll` intact until the anchor lands (#546).
            w.pointer_anchor?;
            let ds = w.pointer_drag_scroll.as_ref()?;
            if !ds.active {
                return None;
            }
            let slot = ds.pane_slot;
            let rect = pane_scroll_rect(w, slot)?;
            let vel = drag_edge_velocity(ds.last_window_point[1], rect);
            let cur_y = pane_scroll_y(w, slot);
            let press_gen = w.pointer_press_gen;
            let doc_id = w.active_document_id()?;
            let ds_mut = w.pointer_drag_scroll.as_mut()?;
            if vel == 0.0 {
                ds_mut.last_step_clock = now;
                ds_mut.stalled_ticks = 0;
                ds_mut.last_observed_scroll_y = cur_y;
                return None;
            }
            if vel < 0.0 && cur_y <= 0.5 {
                ds_mut.last_step_clock = now;
                return None;
            }
            let dt = (now - ds_mut.last_step_clock).clamp(0.0, 0.1);
            if dt <= 1e-6 {
                tx.wake_at(now + AUTOSCROLL_FRAME_SECS);
                return None;
            }
            if vel > 0.0 {
                if (cur_y - ds_mut.last_observed_scroll_y).abs() < 0.25 && ds_mut.stalled_ticks > 0
                {
                    ds_mut.stalled_ticks = ds_mut.stalled_ticks.saturating_add(1);
                    if ds_mut.stalled_ticks >= MAX_STALLED_TICKS {
                        ds_mut.last_step_clock = now;
                        return None;
                    }
                } else {
                    ds_mut.stalled_ticks = 1;
                }
            } else {
                ds_mut.stalled_ticks = 0;
            }
            ds_mut.last_step_clock = now;
            ds_mut.last_observed_scroll_y = cur_y;
            let next_y = (cur_y + vel * dt as f32).max(0.0);
            let clamped = clamp_point_to_viewport(ds_mut.last_window_point, rect);
            Some((
                ds_mut.scroll_key.clone(),
                ds_mut.pane_prefix.clone(),
                next_y,
                clamped,
                press_gen,
                doc_id,
            ))
        })
        .flatten();

    let Some((scroll_key, pane_prefix, next_y, [hx, hy], press_gen, doc_id)) = step else {
        return false;
    };
    let doc_rev = state
        .workspace
        .document(doc_id)
        .map(|doc| (doc_id, doc.revision().get()));
    tx.scroll_to_y(scroll_key, next_y);
    tx.wake_at(now + AUTOSCROLL_FRAME_SECS);
    crate::pointer::dispatch_drag_hit::<WorkbenchState>(
        tx,
        hx,
        hy,
        press_gen,
        doc_rev,
        pane_prefix,
    );
    true
}

/// Splits an optional `"pane-N-"` split-pane prefix off `key`.
#[must_use]
pub(crate) fn split_pane_prefix(key: &str) -> (&str, &str) {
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

/// Returns `true` when `key` belongs to a floating overlay or modal that blocks
/// even active drag-selection hits (#550).
#[must_use]
pub(crate) fn is_overlay_above_drag(key: &str) -> bool {
    let (_, base) = split_pane_prefix(key);
    "find- toast- command-palette quick-open definition-popover code-lang-popover"
        .split_ascii_whitespace()
        .any(|p| base.starts_with(p))
        || "-scrim -popover -menu -dialog -modal -backdrop"
            .split_ascii_whitespace()
            .any(|s| base.contains(s))
}

/// Returns `true` when `key` belongs to an interactive widget or floating
/// overlay sitting above a document leaf that owns its own pointer clicks (#550).
#[must_use]
pub(crate) fn is_opaque_above_leaf(key: &str) -> bool {
    const PREFIXES: &str = "inline-math- heading-level- heading-badge-slot- heading-fold- \
        heading-fold-slot- heading-folded-pill- block-bookmark- live-line-rail- \
        source-line-gutter- code-line-gutter- \
        math-eq-num- math-export-png- footnote-ref- glossary-term- glossary-card- glossary-toggle- \
        glossary-edit- definition-popover code-copy-btn- code-lang-btn- code-lang-popover \
        html-details- math-live-preview- agent-hunk- agent-inline- agent-proposal- \
        agent-conflict- agent-cow- agent-staged- rich-obj- task-checkbox- rich-table- \
        table- diag-squiggle- spell-quickfix- media- rich-media- frontmatter- find- toast- \
        image-resize- callout- style-studio- mermaid- custom-syntax- oversized-notice- \
        outline-inspector inspector-content actions-panel command-palette quick-open";
    let (_, base) = split_pane_prefix(key);
    PREFIXES
        .split_ascii_whitespace()
        .any(|p| base.starts_with(p))
        || matches!(
            base,
            "scroll-bar" | "thumb-slot" | "thumb" | "press-strip" | "press-hover"
        )
        || base.ends_with("document-scrollbar")
        || "-scrim -popover -menu -dialog -modal -backdrop"
            .split_ascii_whitespace()
            .any(|s| base.contains(s))
}
