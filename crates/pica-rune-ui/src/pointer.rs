//! Rune-native pointer hit-testing for the document surface: click-to-caret
//! and drag selection over real text layout.
//!
//! Pointer input never guesses glyph widths. A press or drag is resolved
//! through Rune's own presented layout: [`Tx::elements_at`] finds the leaf
//! under the point, [`Tx::text_offset_at`] maps the point to a UTF-8 byte
//! offset in that leaf's presented text, and the same [`DisplayMap`] the
//! renderer built maps it to a [`BufferOffset`]. That is the real-layout
//! basis ADR 0012 §9 requires for pointer input.
//!
//! # Semantics
//!
//! - A primary press on a leaf collapses the selection to the hit offset and
//!   focuses the editor; a press anywhere clears the drag anchor first, so a
//!   drag starting on empty paper never extends a stale selection.
//! - While the press is held ([`PointerEvent::pressing`]), every move over
//!   the editor extends the selection from the press anchor to the hit,
//!   backward drags included (`Selection` keeps anchor/head orientation).
//! - A press or move that hits no leaf (empty paper, the gaps between
//!   blocks) is a no-op. Moves outside the editor column stop tracking; the
//!   selection keeps the last in-bounds point.
//! - During IME composition the presented text contains the preedit string,
//!   so byte offsets no longer match the display map; hits are ignored until
//!   the composition commits.
//!
//! Both reads are pick reads against the last presented frame, so a hit can
//! be one frame stale after an edit; the leaf key carries the buffer range
//! it was presented with, and the mapping runs against the current revision.
//! The double-click word and triple-click paragraph expansions, link clicks
//! and task-checkbox toggles are intentionally not here yet.

use std::ops::Range;

use pica_buffer::{Bias, BufferOffset};
use pica_editor::{DisplayMap, DisplayOffset, ProjectionPolicy};
use rune::{PointerButton, PointerEvent, Tx};

use crate::state::{WindowHost, WindowViewMut, WorkbenchRead};

/// Whether a resolved hit starts a caret placement, multi-click, Shift-extend,
/// Mod+Click link follow, or drag.
#[derive(Clone, Copy)]
enum Hit {
    Press {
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
        return;
    }
    let key = S::event_key(tx).to_owned();
    let now = std::time::Instant::now();
    let pos = [event.window_x, event.window_y];
    let clock = tx.clock();
    let clicks = state
        .route(&key, |window| {
            window.touch_caret(clock);
            window.window.pointer_anchor = None;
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
            next_clicks
        })
        .unwrap_or(1);
    let mods = tx.mods();
    let follow_link = if cfg!(any(target_os = "macos", target_os = "ios")) {
        mods.cmd && !mods.ctrl
    } else {
        mods.ctrl
    };
    let inside = (0.0..=event.w).contains(&event.x) && (0.0..=event.h).contains(&event.y);
    if inside {
        hit::<S>(
            tx,
            event.window_x,
            event.window_y,
            Hit::Press {
                clicks,
                shift: mods.shift,
                follow_link,
            },
        );
    }
}

/// The pointer-move handler for the editor column: a held press extends the
/// selection from its anchor to the hit on every move (with edge autoscroll),
/// and hovering a link while holding `Mod` (Cmd/Ctrl) switches the cursor to a pointer.
pub(crate) fn drag<S: WindowHost>(state: &mut S, event: PointerEvent, tx: &mut Tx) {
    let key = S::event_key(tx).to_owned();
    let (dragging, scroll_rect, scroll_y, was_mod_link) =
        state
            .view(Some(key.as_str()))
            .map_or((false, None, 0.0, false), |view| {
                (
                    view.window.pointer_anchor.is_some(),
                    view.window.editor_scroll_rect,
                    view.window.editor_scroll_y.get(),
                    view.window.mod_hovering_link,
                )
            });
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
        tx.elements_at(x, y, move |state: &mut S, picks, tx| {
            let Some((elem_key, range)) = picks.iter().find_map(|pick| {
                let k = pick.key()?;
                leaf_range(k).map(|range| (k.to_owned(), range))
            }) else {
                let wkey = S::event_key(tx).to_owned();
                state.route(&wkey, |w| w.window.mod_hovering_link = false);
                return;
            };
            tx.text_offset_at(elem_key, x, y, move |state: &mut S, at, tx| {
                let wkey = S::event_key(tx).to_owned();
                state.route(&wkey, |w| {
                    let hovering = at
                        .and_then(|local| resolve(w, range, local))
                        .and_then(|hit| link_target_at(w, hit))
                        .is_some();
                    w.window.mod_hovering_link = hovering;
                });
            });
        });
    } else if was_mod_link {
        state.route(&key, |w| w.window.mod_hovering_link = false);
    }
}

/// Queues the two pick reads that resolve a window point to a leaf hit.
///
/// `elements_at` finds the topmost leaf under the point; `text_offset_at`
/// then maps the point to a UTF-8 byte offset in that leaf's presented text.
/// Both run against the last presented frame, after the handler that queued
/// them (and the second after the first), so the selection lands within two
/// frames of the physical input.
fn hit<S: WindowHost>(tx: &mut Tx, x: f32, y: f32, mode: Hit) {
    tx.elements_at(x, y, move |_state: &mut S, picks, tx| {
        let Some((key, range)) = picks.iter().find_map(|pick| {
            let key = pick.key()?;
            leaf_range(key).map(|range| (key.to_owned(), range))
        }) else {
            return;
        };
        tx.text_offset_at(key, x, y, move |state: &mut S, at, tx| {
            let Some(at) = at else {
                return;
            };
            let key = S::event_key(tx).to_owned();
            let mut link_to_follow: Option<String> = None;
            state.route(&key, |window| match mode {
                Hit::Press {
                    clicks,
                    shift,
                    follow_link,
                } => {
                    let Some(hit) = resolve(window, range, at) else {
                        return;
                    };
                    if follow_link && let Some(target) = link_target_at(window, hit) {
                        link_to_follow = Some(target);
                        return;
                    }
                    window.window.pointer_anchor = Some(hit);
                    if clicks >= 3 {
                        window.select_block_at(hit);
                    } else if clicks == 2 {
                        window.select_word_at(hit);
                    } else {
                        window.select_buffer_range(hit..hit, shift);
                    }
                    tx.focus(crate::view::EDITOR_KEY, false);
                }
                Hit::Drag => {
                    if window.window.pointer_anchor.is_none() {
                        return;
                    }
                    let Some(hit) = resolve(window, range, at) else {
                        return;
                    };
                    // `extend` keeps the press anchor as the selection's
                    // anchor and moves only the head, backward drags included.
                    window.select_buffer_range(hit..hit, true);
                }
            });
            if let Some(target) = link_to_follow {
                state.follow_link(&target, tx);
            }
        });
    });
}

/// Maps a leaf hit to a buffer offset through the renderer's display map.
///
/// `leaf` is the buffer range the leaf was presented with (parsed from its
/// element key) and `local` the byte offset into its presented text. The map
/// is rebuilt exactly as the renderer builds it — same projection policy and
/// reveal set — so the display offset is valid by construction. Returns
/// `None` during IME composition, when the presented text includes the
/// preedit string and no display offset can address it.
fn resolve(
    window: &WindowViewMut<'_>,
    leaf: Range<BufferOffset>,
    local: usize,
) -> Option<BufferOffset> {
    let id = window.active_document()?;
    let (document, pane) = window.document_and_pane(id)?;
    if pane.marked_range().is_some() {
        return None;
    }
    let policy = window.projection().unwrap_or(ProjectionPolicy::RawSource);
    let reveal: Vec<_> = pane
        .selections()
        .iter()
        .map(|selection| selection.range())
        .chain(pane.marked_range())
        .collect();
    let map = DisplayMap::build(document.text(), document.syntax(), policy, &reveal, None);
    let start = map.to_display(leaf.start, Bias::Right);
    let end = map.to_display(leaf.end, Bias::Right);
    let offset = DisplayOffset::new(start.get() + local).min(end);
    Some(map.to_buffer(offset, Bias::Right))
}

/// Finds the link destination covering `hit` in the active document, if any.
fn link_target_at(window: &WindowViewMut<'_>, hit: BufferOffset) -> Option<String> {
    let id = window.active_document()?;
    let (document, pane) = window.document_and_pane(id)?;
    let policy = window.projection().unwrap_or(ProjectionPolicy::RawSource);
    let snap = crate::document::snapshot(document, pane, policy);
    for block in &snap.blocks {
        if hit < block.range.start || hit > block.range.end {
            continue;
        }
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
    }
    None
}

/// Parses a leaf element key back into the buffer range it was presented
/// with.
///
/// Leaf keys are rendered by [`crate::view`] as `leaf-{start}-{end}-{index}`
/// over UTF-8 buffer offsets; any other element key is not a document leaf.
fn leaf_range(key: &str) -> Option<Range<BufferOffset>> {
    let rest = key.strip_prefix("leaf-")?;
    let mut parts = rest.split('-');
    let start: usize = parts.next()?.parse().ok()?;
    let end: usize = parts.next()?.parse().ok()?;
    let index: usize = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    let _ = index;
    (start <= end).then(|| BufferOffset::new(start)..BufferOffset::new(end))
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
            (900.0, 650.0),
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
                    .is_some_and(|key| leaf_range(key).is_some())
                    && element
                        .text
                        .as_deref()
                        .is_some_and(|text| text.contains(needle))
            })
            .unwrap_or_else(|| panic!("no presented leaf contains {needle:?}"))
    }

    /// The buffer range a presented leaf was rendered with.
    fn presented_range(element: &ElementInfo) -> Range<usize> {
        let range = leaf_range(element.key.as_deref().unwrap()).unwrap();
        range.start.get()..range.end.get()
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
        let range = presented_range(&target);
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
        let first_range = presented_range(&first);
        let second_range = presented_range(&second);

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
    fn empty_paper_and_gap_presses_keep_the_caret_and_never_start_a_drag() {
        let (temp, mut state) = workspace();
        write(&temp, "note.md", "some text\n");
        let id = state.open_markdown("note.md").unwrap();
        let mut runtime = runtime(state);
        let before = primary(&runtime, id).head;

        // Press far below the last block: inside the editor column, but no
        // leaf element is under the point.
        let editor = runtime
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(crate::view::EDITOR_KEY))
            .unwrap();
        let (x, y) = point(editor.rect, editor.rect[2] - 8.0, editor.rect[3] - 8.0);
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        runtime.frame(1.0 / 60.0);
        let after = primary(&runtime, id).head;
        assert_eq!(after, before, "an empty-paper press moved the caret");
        assert!(
            runtime.state.windows[MAIN_WINDOW_KEY]
                .pointer_anchor
                .is_none(),
            "an empty-paper press must not arm a drag"
        );

        // A drag that starts on empty paper never extends the selection.
        let target = leaf(&runtime, "some text");
        let (tx_, ty_) = point(target.rect, target.rect[2] / 2.0, target.rect[3] / 2.0);
        runtime.pointer_down(x, y);
        runtime.pointer_move(tx_, ty_);
        runtime.pointer_up(tx_, ty_);
        runtime.frame(1.0 / 60.0);
        runtime.frame(1.0 / 60.0);
        assert_eq!(primary(&runtime, id).head, before);
    }

    fn element_focused(runtime: &Runtime<WorkbenchState>) -> bool {
        runtime.elements().into_iter().any(|element| {
            element.key.as_deref() == Some(crate::view::EDITOR_KEY) && element.focused
        })
    }
}
