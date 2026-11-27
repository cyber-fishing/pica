//! Pointer and keyboard navigation of a [`PdfView`]: zoom around a point,
//! two-axis scrolling and scrollbar dragging. The arithmetic lives in
//! [`super::zoom`] and [`super::scrollbar`].

use gpui::{
    Context, MouseButton, MouseDownEvent, MouseMoveEvent, PinchEvent, Pixels, Point, ScrollEvent,
    Window, px,
};

use super::scrollbar::{self, Axis, Bars};
use super::zoom::{self, ZoomMode};
use super::{PAGE_MARGIN, PdfEvent, PdfView};
use crate::keymap::primary_modifier_held;
use crate::theme::Theme;

/// An `(x, y)` position in window coordinates.
pub type WindowPoint = (f32, f32);

impl PdfView {
    /// Both scrollbars for the current content and scroll position.
    pub(super) fn bars(&self) -> Bars {
        scrollbar::bars(
            self.viewport,
            (
                zoom::content_width(&self.layout, PAGE_MARGIN),
                self.layout.content_height,
            ),
            (self.scroll_x, self.scroll_top),
        )
    }

    /// Window coordinates of the vertical and horizontal thumb centres,
    /// primarily for integration tests; an axis that fits has none.
    #[must_use]
    pub fn scrollbar_thumbs(&self) -> (Option<WindowPoint>, Option<WindowPoint>) {
        let bars = self.bars();
        let centre = |bar: scrollbar::Bar| {
            (
                self.bounds_origin.0 + bar.thumb.x + bar.thumb.width / 2.0,
                self.bounds_origin.1 + bar.thumb.y + bar.thumb.height / 2.0,
            )
        };
        (bars.vertical.map(centre), bars.horizontal.map(centre))
    }

    /// Whether a scrollbar thumb drag is running.
    pub(super) fn is_dragging_scrollbar(&self) -> bool {
        self.scrollbar_drag.is_some()
    }

    pub(super) fn local(&self, position: Point<Pixels>) -> (f32, f32) {
        (
            f32::from(position.x) - self.bounds_origin.0,
            f32::from(position.y) - self.bounds_origin.1,
        )
    }

    /// Zooms in (`steps > 0`) or out about the viewport centre.
    pub(super) fn zoom_step(&mut self, steps: i32, cx: &mut Context<Self>) {
        if let Some(scale) = self.scale() {
            self.zoom_to(ZoomMode::Manual(zoom::stepped(scale, steps)), None, cx);
        }
    }

    /// Switches between the two fit modes; any explicit zoom returns to
    /// Fit Width first.
    pub(crate) fn toggle_fit(&mut self, cx: &mut Context<Self>) {
        let next = match self.zoom {
            ZoomMode::FitWidth => ZoomMode::FitPage,
            ZoomMode::FitPage | ZoomMode::Manual(_) => ZoomMode::FitWidth,
        };
        self.zoom_to(next, None, cx);
    }

    /// Applies `mode`, keeping the document point under `pointer` (viewport
    /// coordinates; the centre when `None`) where it was on screen.
    pub(super) fn zoom_to(
        &mut self,
        mode: ZoomMode,
        pointer: Option<(f32, f32)>,
        cx: &mut Context<Self>,
    ) {
        if self.document.is_none() {
            return;
        }
        let pointer = pointer.unwrap_or((self.viewport.0 / 2.0, self.viewport.1 / 2.0));
        let focus = zoom::focus_at(
            &self.layout,
            self.viewport.0,
            PAGE_MARGIN,
            (self.scroll_x, self.scroll_top),
            pointer,
        );
        self.zoom = mode;
        self.relayout();
        let scroll = focus.map_or((0.0, self.scroll_top), |focus| {
            zoom::scroll_for_focus(&self.layout, self.viewport, PAGE_MARGIN, focus, pointer)
        });
        (self.scroll_x, self.scroll_top) = self.clamp_both(scroll);
        self.requested_page = None;
        if let Some(page) = self.layout.page_at_center(self.scroll_top, self.viewport.1) {
            self.current_page = page;
        }
        cx.emit(PdfEvent::Changed);
        cx.notify();
    }

    pub(super) fn on_scroll(
        &mut self,
        event: &ScrollEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel_link_press();
        let line = Theme::current(cx).base_font_size * Theme::current(cx).line_height_ratio;
        let delta = event.delta.pixel_delta(px(line));
        let (dx, dy) = (f32::from(delta.x), f32::from(delta.y));
        if primary_modifier_held(event.modifiers) {
            if let Some(scale) = self.scale()
                && dy != 0.0
            {
                let pointer = self.local(event.position);
                let mode = ZoomMode::Manual(zoom::wheel_zoomed(scale, dy));
                self.zoom_to(mode, Some(pointer), cx);
            }
            return;
        }
        let (dx, dy) = if event.modifiers.shift && dx == 0.0 {
            (dy, 0.0)
        } else {
            (dx, dy)
        };
        self.scroll_by_to((self.scroll_x - dx, self.scroll_top - dy), cx);
        self.follow_scroll(cx);
    }

    pub(super) fn on_pinch(&mut self, event: &PinchEvent, cx: &mut Context<Self>) {
        if let Some(scale) = self.scale()
            && event.delta != 0.0
        {
            let pointer = self.local(event.position);
            let mode = ZoomMode::Manual(zoom::pinched(scale, event.delta));
            self.zoom_to(mode, Some(pointer), cx);
        }
    }

    pub(super) fn on_mouse_down(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) {
        if event.button != MouseButton::Left {
            return;
        }
        let pointer = self.local(event.position);
        let Some(bar) = self.bars().hit(pointer) else {
            self.begin_selection(pointer, event.click_count, cx);
            self.begin_link_press(pointer, event.click_count);
            return;
        };
        let (drag, jump) = bar.begin(pointer);
        self.scrollbar_drag = Some(drag);
        if let Some(offset) = jump {
            self.scroll_axis(drag.axis, offset, cx);
        }
        cx.notify();
    }

    pub(super) fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        hovered: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(drag) = self.scrollbar_drag else {
            self.move_link_press(self.local(event.position), event.dragging());
            self.track_pointer(event, hovered, cx);
            return;
        };
        let Some(bar) = self.bars().get(drag.axis) else {
            self.scrollbar_drag = None;
            return;
        };
        if !event.dragging() {
            self.scrollbar_drag = None;
            cx.notify();
            return;
        }
        let offset = bar.scroll_for(drag, self.local(event.position));
        self.scroll_axis(drag.axis, offset, cx);
    }

    pub(super) fn on_mouse_up(&mut self, cx: &mut Context<Self>) {
        self.end_selection(cx);
        self.finish_link_press(cx);
        if self.scrollbar_drag.take().is_some() {
            cx.notify();
        }
    }

    /// Whether a drag (scrollbar or text selection) needs the pointer even
    /// outside the canvas.
    pub(super) fn is_dragging(&self) -> bool {
        self.is_dragging_scrollbar() || self.select.is_dragging() || self.links.is_pressed()
    }

    fn scroll_axis(&mut self, axis: Axis, offset: f32, cx: &mut Context<Self>) {
        let scroll = match axis {
            Axis::Vertical => (self.scroll_x, offset),
            Axis::Horizontal => (offset, self.scroll_top),
        };
        self.scroll_by_to(scroll, cx);
    }
}
