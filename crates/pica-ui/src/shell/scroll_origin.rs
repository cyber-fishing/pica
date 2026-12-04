//! Keep a pointing-device scroll on the surface where it started.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    DispatchPhase, IntoElement, Pixels, PlatformInput, Point, ScrollEvent, ScrollSource, Styled,
    TouchPhase, canvas,
};

// AppKit supplies momentum as scroll deltas. GPUI reports those deltas as
// Moved, so retain the anchor across Ended while the OS is still sending them.
const MAX_SCROLL_GAP: Duration = Duration::from_millis(180);

#[derive(Clone, Copy)]
struct ScrollOrigin {
    position: Point<Pixels>,
    received: Instant,
}

#[derive(Clone, Default)]
pub(super) struct ScrollRouting(Rc<Cell<Option<ScrollOrigin>>>);

impl ScrollRouting {
    fn target(&self, event: &ScrollEvent, now: Instant) -> Point<Pixels> {
        if event.source != ScrollSource::Pointer
            || !event.delta.precise()
            || event.touch_phase == TouchPhase::Cancelled
        {
            self.0.set(None);
            return event.position;
        }
        if event.touch_phase == TouchPhase::Started {
            self.0.set(Some(ScrollOrigin {
                position: event.position,
                received: now,
            }));
            return event.position;
        }
        let Some(mut origin) = self
            .0
            .get()
            .filter(|origin| now.saturating_duration_since(origin.received) <= MAX_SCROLL_GAP)
        else {
            self.0.set(None);
            return event.position;
        };
        origin.received = now;
        self.0.set(Some(origin));
        origin.position
    }

    pub(super) fn capture(&self) -> impl IntoElement + use<> {
        let routing = self.clone();
        canvas(
            |_, _, _| (),
            move |_, (), window, _| {
                window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    let origin = routing.target(event, Instant::now());
                    if origin != event.position {
                        let mut routed = event.clone();
                        routed.position = origin;
                        cx.stop_propagation();
                        // Re-dispatch after the current hit-test pass returns.
                        window.defer(cx, move |window, cx| {
                            window.dispatch_event(PlatformInput::Scroll(routed), cx);
                        });
                    }
                });
            },
        )
        .absolute()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{ScrollDelta, point, px};

    #[test]
    fn precise_scroll_uses_its_start_position_through_momentum() {
        let routing = ScrollRouting::default();
        let start = Instant::now();
        let tree = point(px(54.0), px(130.0));
        let editor = point(px(640.0), px(130.0));
        let mut event = ScrollEvent {
            position: tree,
            touch_phase: TouchPhase::Started,
            delta: ScrollDelta::Pixels(point(px(0.0), px(2.0))),
            ..ScrollEvent::default()
        };
        assert_eq!(routing.target(&event, start), tree);
        event.position = editor;
        event.touch_phase = TouchPhase::Ended;
        assert_eq!(
            routing.target(&event, start + Duration::from_millis(16)),
            tree
        );
        event.touch_phase = TouchPhase::Moved;
        assert_eq!(
            routing.target(&event, start + Duration::from_millis(32)),
            tree
        );
        event.touch_phase = TouchPhase::Started;
        assert_eq!(
            routing.target(&event, start + Duration::from_millis(48)),
            editor
        );
    }

    #[test]
    fn cancelled_and_expired_gestures_release_the_previous_surface() {
        let routing = ScrollRouting::default();
        let start = Instant::now();
        let editor = point(px(640.0), px(130.0));
        let tree = point(px(54.0), px(130.0));
        let mut event = ScrollEvent {
            position: editor,
            touch_phase: TouchPhase::Started,
            delta: ScrollDelta::Pixels(point(px(0.0), px(2.0))),
            ..ScrollEvent::default()
        };
        assert_eq!(routing.target(&event, start), editor);
        event.position = tree;
        event.touch_phase = TouchPhase::Cancelled;
        assert_eq!(
            routing.target(&event, start + Duration::from_millis(8)),
            tree
        );
        event.touch_phase = TouchPhase::Moved;
        assert_eq!(
            routing.target(&event, start + Duration::from_millis(16)),
            tree
        );

        let next = start + Duration::from_millis(20);
        event.touch_phase = TouchPhase::Started;
        assert_eq!(routing.target(&event, next), tree);
        event.position = editor;
        event.touch_phase = TouchPhase::Moved;
        assert_eq!(routing.target(&event, next + MAX_SCROLL_GAP), tree);
        assert_eq!(
            routing.target(&event, next + MAX_SCROLL_GAP * 2 + Duration::from_millis(1)),
            editor
        );
    }
}
