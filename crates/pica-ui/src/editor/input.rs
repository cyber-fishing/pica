//! Mouse and scroll handling.

use gpui::{
    Context, DragMoveEvent, ExternalPaths, Modifiers, ModifiersChangedEvent, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ScrollEvent, Window, px,
};
use std::ops::Range;

use pica_buffer::{BufferOffset, Rope, Selection, SelectionSet, TextSource};

use std::time::{Duration, Instant};

use pica_editor::commands;

use super::{DirtyFlags, EditorEvent, EditorView, ScrollbarDrag};
use crate::canvas::{scroll_by, snap_to_grapheme};
use crate::keymap::primary_modifier_held;

/// How often a drag beyond the edge scrolls.
const AUTOSCROLL_PERIOD: Duration = Duration::from_millis(32);
/// Pixels scrolled per tick per pixel of overshoot.
const AUTOSCROLL_GAIN: f32 = 0.4;
/// The fastest autoscroll step.
const AUTOSCROLL_MAX: f32 = 40.0;

const WHEEL_DURATION: Duration = Duration::from_millis(115);

/// Displacement that a discrete wheel event has yet to apply. Recompute from
/// time rather than frame count so the scroll settles equally at 60 and 120 Hz.
pub(super) struct WheelMotion {
    remaining: f32,
    last_step: Instant,
    deadline: Instant,
}

impl WheelMotion {
    fn retarget(previous: Option<Self>, delta: f32, now: Instant) -> Self {
        let (carry, last_step) = previous
            .filter(|motion| motion.remaining.signum() == delta.signum())
            .map_or((0.0, now), |motion| (motion.remaining, motion.last_step));
        Self {
            remaining: carry + delta,
            last_step,
            deadline: now + WHEEL_DURATION,
        }
    }

    fn step(&mut self, now: Instant) -> f32 {
        let time_left = self.deadline.saturating_duration_since(now).as_secs_f32();
        let duration = self.deadline.duration_since(self.last_step).as_secs_f32();
        let next = if time_left == 0.0 {
            0.0
        } else {
            self.remaining * (time_left / duration).powi(3)
        };
        self.last_step = now;
        std::mem::replace(&mut self.remaining, next) - next
    }
}

impl EditorView {
    pub(crate) fn on_file_drag(
        &mut self,
        event: &DragMoveEvent<ExternalPaths>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.marked_range(cx).is_some() {
            return;
        }
        if let Some(offset) = self.offset_at_point(event.event.position, cx) {
            self.set_selections(SelectionSet::caret(offset), cx);
        }
    }

    pub(crate) fn on_file_drop(
        &mut self,
        paths: &ExternalPaths,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        self.drop_files(paths.paths().to_vec(), cx);
    }

    pub(crate) fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel_wheel_motion();
        let was_focused = self.focus_handle.is_focused(window);
        window.focus(&self.focus_handle, cx);
        if self.begin_scrollbar_drag(event, cx) {
            return;
        }
        if self.player_mouse_down(event, was_focused, cx) {
            return;
        }
        if self.marked_range(cx).is_some() {
            return;
        }
        let hit = self.inline_hit(event.position, cx);
        if primary_modifier_held(event.modifiers)
            && let Some(destination) = hit.link
        {
            cx.emit(EditorEvent::LinkActivated { destination });
            return;
        }
        if let Some(at) = hit.checkbox
            && event.click_count <= 1
            && !event.modifiers.shift
        {
            self.run(
                &|session, pane| commands::toggle_task(session, pane, at),
                cx,
            );
            return;
        }
        if event.click_count <= 1
            && !event.modifiers.shift
            && self.enter_missing_cell(event.position, cx)
        {
            self.drag_anchor = None;
            return;
        }
        let Some(offset) = self.offset_at_point(event.position, cx) else {
            return;
        };
        let selection = {
            let Some(document) = self.model.read(cx).document(self.doc) else {
                return;
            };
            let text = document.text();
            let current = document.pane(self.pane).map_or_else(
                || Selection::caret(BufferOffset::ZERO),
                |pane| pane.selections().primary(),
            );
            match event.click_count {
                0 | 1 if event.modifiers.shift => Selection::new(current.anchor, offset),
                0 | 1 => Selection::caret(offset),
                2 => word_at(text, offset),
                _ => line_at(text, offset),
            }
        };
        self.drag_anchor = Some(selection.anchor);
        self.drag_position = event.position;
        self.select(selection, cx);
        self.start_autoscroll(window, cx);
    }

    /// A click on a cell missing from a short table row adds the empty
    /// cells up to it (one undo step) and puts the caret in it, instead of
    /// at the end of the last real cell (#54).
    fn enter_missing_cell(
        &mut self,
        position: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((table, row, column)) = self.missing_cell_at(position) else {
            return false;
        };
        let target = self.model.read(cx).document(self.doc).and_then(|document| {
            pica_editor::TableNavPolicy::enter_cell(
                document.text(),
                document.syntax(),
                table,
                row,
                column,
            )
        });
        target.is_some_and(|target| self.take_table_move(target, cx))
    }

    /// Starts scrollbar navigation before text hit-testing. A track click
    /// centres the thumb; a thumb click preserves the pointer's grab offset.
    fn begin_scrollbar_drag(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) -> bool {
        let Some(scrollbar) = self.scrollbar() else {
            return false;
        };
        if !scrollbar.track.contains(&event.position) {
            return false;
        }
        self.drag_anchor = None;
        self.autoscroll = None;
        self.scrollbar_hovered = true;
        let (grab_offset, track_click) = if scrollbar.thumb.contains(&event.position) {
            (f32::from(event.position.y - scrollbar.thumb.origin.y), None)
        } else {
            let grab_offset = f32::from(scrollbar.thumb.size.height) / 2.0;
            let thumb_offset = f32::from(event.position.y - scrollbar.track.origin.y) - grab_offset;
            (grab_offset, Some(thumb_offset))
        };
        self.scrollbar_drag = Some(ScrollbarDrag { grab_offset });
        cx.notify();
        if let Some(thumb_offset) = track_click {
            self.drag_scrollbar_to(thumb_offset, cx);
        }
        true
    }

    fn drag_scrollbar_to(&mut self, thumb_offset: f32, cx: &mut Context<Self>) {
        let Some(metrics) = self.scrollbar().map(|scrollbar| scrollbar.metrics) else {
            return;
        };
        let target = metrics.scroll_top_at(pica_editor::Pixels::new(thumb_offset));
        let (doc, pane) = (self.doc, self.pane);
        self.model.update(cx, |model, _| {
            model.update_pane(doc, pane, |state| {
                state.set_scroll_anchor(pica_editor::ScrollAnchor::from_scroll_top(
                    state.heights(),
                    target,
                ));
            });
        });
        self.invalidate(DirtyFlags::SCROLL, cx);
    }

    /// Tracks whether the primary modifier is held over a link, which turns
    /// the cursor into a pointing hand (the same chord follows the link).
    fn update_link_hover(
        &mut self,
        position: gpui::Point<gpui::Pixels>,
        modifiers: Modifiers,
        cx: &mut Context<Self>,
    ) {
        let over_editor = self
            .prepared
            .as_ref()
            .is_some_and(|frame| frame.bounds.contains(&position));
        let hovered = primary_modifier_held(modifiers)
            && over_editor
            && !self.scrollbar_hovered
            && self.drag_anchor.is_none()
            && self.inline_hit(position, cx).link.is_some();
        if self.link_hovered != hovered {
            self.link_hovered = hovered;
            cx.notify();
        }
    }

    pub(crate) fn on_modifiers_changed(
        &mut self,
        event: &ModifiersChangedEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.update_link_hover(window.mouse_position(), event.modifiers, cx);
    }

    pub(crate) fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.player_drag_move(event, cx) {
            return;
        }
        let hovered = self
            .scrollbar()
            .is_some_and(|scrollbar| scrollbar.track.contains(&event.position));
        if self.scrollbar_hovered != hovered {
            self.scrollbar_hovered = hovered;
            cx.notify();
        }
        self.update_link_hover(event.position, event.modifiers, cx);
        if let Some(drag) = self.scrollbar_drag {
            if !event.dragging() {
                self.scrollbar_drag = None;
                cx.notify();
                return;
            }
            let Some(scrollbar) = self.scrollbar() else {
                self.scrollbar_drag = None;
                return;
            };
            let thumb_offset =
                f32::from(event.position.y - scrollbar.track.origin.y) - drag.grab_offset;
            self.drag_scrollbar_to(thumb_offset, cx);
            return;
        }
        let Some(anchor) = self.drag_anchor else {
            return;
        };
        if !event.dragging() {
            self.drag_anchor = None;
            return;
        }
        self.drag_position = event.position;
        if let Some(offset) = self.offset_at_point(event.position, cx) {
            self.select(Selection::new(anchor, offset), cx);
        }
    }

    /// While a drag is on, scrolls when the pointer is beyond the top or
    /// bottom edge and keeps extending the selection to where it points.
    fn start_autoscroll(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.autoscroll = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(AUTOSCROLL_PERIOD).await;
                let running = this
                    .update_in(cx, |this, _, cx| this.autoscroll_tick(cx))
                    .unwrap_or(false);
                if !running {
                    break;
                }
            }
        }));
    }

    /// One autoscroll step; `false` once the drag is over.
    pub(crate) fn autoscroll_tick(&mut self, cx: &mut Context<Self>) -> bool {
        let (Some(anchor), Some(frame)) = (self.drag_anchor, self.prepared.clone()) else {
            return false;
        };
        let top = frame.bounds.origin.y + px(frame.padding_top);
        let bottom = frame.bounds.origin.y + frame.bounds.size.height;
        let position = self.drag_position;
        let overshoot = if position.y < top {
            f32::from(position.y - top)
        } else if position.y > bottom {
            f32::from(position.y - bottom)
        } else {
            return true;
        };
        let step = (overshoot * AUTOSCROLL_GAIN).clamp(-AUTOSCROLL_MAX, AUTOSCROLL_MAX);
        self.scroll_pixels(step, cx);
        let inside = gpui::point(
            position.x,
            position.y.clamp(top + px(1.0), bottom - px(1.0)),
        );
        if let Some(offset) = self.offset_at_point(inside, cx) {
            self.select(Selection::new(anchor, offset), cx);
        }
        true
    }

    /// Scrolls the content up by `delta` pixels (negative scrolls down).
    pub(crate) fn scroll_pixels(&mut self, delta: f32, cx: &mut Context<Self>) -> bool {
        let Some(frame) = self.prepared.as_ref() else {
            return false;
        };
        let viewport = f32::from(frame.bounds.size.height) - frame.padding_top;
        let (doc, pane) = (self.doc, self.pane);
        let moved = self.model.update(cx, |model, _| {
            model
                .update_pane(doc, pane, |state| {
                    let current = state.scroll_anchor();
                    let anchor = scroll_by(state.heights(), current, delta, viewport);
                    state.set_scroll_anchor(anchor);
                    anchor != current
                })
                .unwrap_or(false)
        });
        if moved {
            self.invalidate(DirtyFlags::SCROLL, cx);
        }
        moved
    }

    pub(crate) fn on_mouse_up(
        &mut self,
        event: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.autoscroll = None;
        self.player_drag_end(cx);
        self.scrollbar_hovered = self
            .scrollbar()
            .is_some_and(|scrollbar| scrollbar.track.contains(&event.position));
        let scrollbar_dragged = self.scrollbar_drag.take().is_some();
        if self.drag_anchor.take().is_some() {
            self.reset_blink();
            self.invalidate(DirtyFlags::CARET, cx);
        }
        if scrollbar_dragged {
            cx.notify();
        }
    }

    pub(crate) fn on_scroll(
        &mut self,
        event: &ScrollEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let theme = crate::theme::Theme::current(cx);
        let line = theme.base_font_size * theme.line_height_ratio;
        let movement = event.delta.pixel_delta(px(line));
        // The body scrolls vertically. Sideways gestures should not move the
        // note just because a trackpad swipe has a small vertical component.
        let delta = if movement.y.abs() >= movement.x.abs() {
            -f32::from(movement.y)
        } else {
            0.0
        };
        if event.delta.precise() || cx.reduce_motion() {
            self.cancel_wheel_motion();
            if delta.is_finite() && delta != 0.0 {
                self.scroll_pixels(delta, cx);
            }
        } else if delta.is_finite() && delta != 0.0 && self.scrollbar_drag.is_none() {
            let now = cx.background_executor().now();
            self.wheel_motion = Some(WheelMotion::retarget(self.wheel_motion.take(), delta, now));
            self.schedule_wheel_frame(window, cx);
        }
    }

    pub(crate) fn cancel_wheel_motion(&mut self) {
        self.wheel_motion = None;
    }

    fn schedule_wheel_frame(&mut self, window: &Window, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.wheel_frame_queued, true) {
            return;
        }
        let view = cx.weak_entity();
        window.on_next_frame(move |window, cx| {
            let _ = view.update(cx, |this, cx| {
                this.wheel_frame_queued = false;
                let Some(mut motion) = this.wheel_motion.take() else {
                    return;
                };
                let delta = if cx.reduce_motion() {
                    std::mem::take(&mut motion.remaining)
                } else {
                    motion.step(cx.background_executor().now())
                };
                // A frame may arrive before the clock advances. At a content
                // boundary, discard pending movement and stop requesting frames.
                if (delta == 0.0 || this.scroll_pixels(delta, cx)) && motion.remaining != 0.0 {
                    this.wheel_motion = Some(motion);
                    this.schedule_wheel_frame(window, cx);
                }
            });
        });
    }

    fn select(&mut self, selection: Selection, cx: &mut Context<Self>) {
        let selections = SelectionSet::single(selection);
        if self.selections(cx) != selections {
            self.set_selections(selections, cx);
        }
    }
}

/// The UAX #29 word (or whitespace or punctuation run) around `offset`. At the
/// seam between a word and a gap the word wins, so a double click on the right
/// half of a word's last letter selects the word. CJK ideographs are words of
/// one character each: UAX #29 has no dictionary.
fn word_at(text: &Rope, offset: BufferOffset) -> Selection {
    let offset = snap_to_grapheme(text, offset);
    let end = text.next_word_boundary(offset);
    let start = text.prev_word_boundary(end).min(offset);
    let before = text.prev_word_boundary(offset);
    let is_word = |range: Range<BufferOffset>| text.slice(range).chars().any(char::is_alphanumeric);
    if start == offset
        && offset > BufferOffset::ZERO
        && !is_word(offset..end)
        && is_word(before..offset)
    {
        return Selection::new(before, offset);
    }
    Selection::new(start, end)
}

/// The line around `offset`, without its line break.
fn line_at(text: &Rope, offset: BufferOffset) -> Selection {
    let row = text.offset_to_point(offset).row;
    match text.line_range(row) {
        Some(range) => Selection::new(range.start, range.end),
        None => Selection::caret(offset),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wheel_steps_conserve_displacement_until_direction_reverses() {
        let start = Instant::now();
        let mut motion = WheelMotion::retarget(None, 120.0, start);
        let first = motion.step(start + Duration::from_millis(16));
        assert!(first > 0.0 && first < 120.0);
        let mut motion =
            WheelMotion::retarget(Some(motion), 80.0, start + Duration::from_millis(20));
        let second = motion.step(start + Duration::from_millis(32));
        let rest = motion.step(start + Duration::from_millis(140));
        assert!((first + second + rest - 200.0).abs() < 0.01);
        assert!(motion.remaining.abs() < 0.01);

        let motion = WheelMotion::retarget(None, 120.0, start);
        let mut reversed = WheelMotion::retarget(Some(motion), -40.0, start);
        assert!((reversed.step(start + WHEEL_DURATION) + 40.0).abs() < 0.01);
    }

    fn word(source: &str, at: usize) -> String {
        let text = Rope::from(source);
        let selection = word_at(&text, BufferOffset::new(at));
        source[selection.start().get()..selection.end().get()].to_owned()
    }

    #[test]
    fn double_click_selects_the_word() {
        assert_eq!(word("hello world", 2), "hello");
        assert_eq!(word("hello world", 6), "world");
        assert_eq!(word("hello world", 11), "world");
        assert_eq!(word("hello world", 5), "hello");
    }

    #[test]
    fn double_click_handles_cjk_and_emoji() {
        assert_eq!(word("say 你好吗 now", 5), "你");
        assert_eq!(word("a 😀 b", 3), "😀");
        assert_eq!(word("x e\u{301}t", 3), "e\u{301}t");
    }

    #[test]
    fn double_click_on_whitespace_selects_the_gap() {
        assert_eq!(word("a   b", 2), "   ");
    }

    #[test]
    fn triple_click_selects_the_line() {
        let text = Rope::from("one\r\ntwo\nthree");
        let line = |at| {
            let selection = line_at(&text, BufferOffset::new(at));
            (selection.start().get(), selection.end().get())
        };
        assert_eq!(line(1), (0, 3));
        assert_eq!(line(6), (5, 8));
        assert_eq!(line(13), (9, 14));
    }
}
