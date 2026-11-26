//! Scrollbar geometry and drag math in viewport coordinates, without GPUI
//! types. The canvas paints [`Bar`]s; the view hit-tests and drags them.

/// Hit-test thickness of a bar; the painted thumb is thinner.
const THICKNESS: f32 = 12.0;
const PAINTED_THICKNESS: f32 = 3.0;
const INSET: f32 = 4.0;
const MIN_THUMB: f32 = 24.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Axis {
    Vertical,
    Horizontal,
}

/// An axis-aligned rectangle in viewport coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Rect {
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) width: f32,
    pub(super) height: f32,
}

impl Rect {
    fn contains(self, point: (f32, f32)) -> bool {
        point.0 >= self.x
            && point.0 < self.x + self.width
            && point.1 >= self.y
            && point.1 < self.y + self.height
    }
}

/// One visible scrollbar.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Bar {
    pub(super) axis: Axis,
    pub(super) track: Rect,
    pub(super) thumb: Rect,
    viewport: f32,
    content: f32,
}

/// Both bars of a view; an axis whose content fits has none.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Bars {
    pub(super) vertical: Option<Bar>,
    pub(super) horizontal: Option<Bar>,
}

/// The state of a thumb drag: where on the thumb the pointer grabbed it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Drag {
    pub(super) axis: Axis,
    grab: f32,
}

/// Lays out the bars for `viewport` and `content` sizes at `scroll`.
pub(super) fn bars(viewport: (f32, f32), content: (f32, f32), scroll: (f32, f32)) -> Bars {
    let vertical = content.1 > viewport.1 && viewport.1 > 0.0;
    let horizontal = content.0 > viewport.0 && viewport.0 > 0.0;
    let corner = if vertical && horizontal {
        THICKNESS
    } else {
        0.0
    };
    Bars {
        vertical: vertical.then(|| {
            Bar::new(
                Axis::Vertical,
                (viewport.0, viewport.1),
                content.1,
                scroll.1,
                corner,
            )
        }),
        horizontal: horizontal.then(|| {
            Bar::new(
                Axis::Horizontal,
                (viewport.0, viewport.1),
                content.0,
                scroll.0,
                corner,
            )
        }),
    }
}

impl Bars {
    /// The bar whose track contains `pointer`, if any.
    pub(super) fn hit(&self, pointer: (f32, f32)) -> Option<Bar> {
        [self.vertical, self.horizontal]
            .into_iter()
            .flatten()
            .find(|bar| bar.track.contains(pointer))
    }

    pub(super) fn get(&self, axis: Axis) -> Option<Bar> {
        match axis {
            Axis::Vertical => self.vertical,
            Axis::Horizontal => self.horizontal,
        }
    }
}

impl Bar {
    fn new(axis: Axis, viewport: (f32, f32), content: f32, scroll: f32, corner: f32) -> Self {
        let (along, across) = match axis {
            Axis::Vertical => (viewport.1, viewport.0),
            Axis::Horizontal => (viewport.0, viewport.1),
        };
        let track_len = (along - 2.0 * INSET - corner).max(0.0);
        let thumb_len = (track_len * along / content).clamp(MIN_THUMB.min(track_len), track_len);
        let max_scroll = (content - along).max(0.0);
        let thumb_start = INSET + (track_len - thumb_len) * (scroll / max_scroll).clamp(0.0, 1.0);
        let cross = across - THICKNESS;
        let (track, thumb) = match axis {
            Axis::Vertical => (
                Rect {
                    x: cross,
                    y: INSET,
                    width: THICKNESS,
                    height: track_len,
                },
                Rect {
                    x: cross,
                    y: thumb_start,
                    width: THICKNESS,
                    height: thumb_len,
                },
            ),
            Axis::Horizontal => (
                Rect {
                    x: INSET,
                    y: cross,
                    width: track_len,
                    height: THICKNESS,
                },
                Rect {
                    x: thumb_start,
                    y: cross,
                    width: thumb_len,
                    height: THICKNESS,
                },
            ),
        };
        Self {
            axis,
            track,
            thumb,
            viewport: along,
            content,
        }
    }

    /// The thinner rectangle that is actually painted.
    pub(super) fn painted_thumb(&self) -> Rect {
        let inset = (THICKNESS - PAINTED_THICKNESS) / 2.0;
        match self.axis {
            Axis::Vertical => Rect {
                x: self.thumb.x + inset,
                width: PAINTED_THICKNESS,
                ..self.thumb
            },
            Axis::Horizontal => Rect {
                y: self.thumb.y + inset,
                height: PAINTED_THICKNESS,
                ..self.thumb
            },
        }
    }

    fn along(&self, pointer: (f32, f32)) -> f32 {
        match self.axis {
            Axis::Vertical => pointer.1,
            Axis::Horizontal => pointer.0,
        }
    }

    fn track_start(&self) -> f32 {
        match self.axis {
            Axis::Vertical => self.track.y,
            Axis::Horizontal => self.track.x,
        }
    }

    fn thumb_start(&self) -> f32 {
        match self.axis {
            Axis::Vertical => self.thumb.y,
            Axis::Horizontal => self.thumb.x,
        }
    }

    fn thumb_len(&self) -> f32 {
        match self.axis {
            Axis::Vertical => self.thumb.height,
            Axis::Horizontal => self.thumb.width,
        }
    }

    fn track_len(&self) -> f32 {
        match self.axis {
            Axis::Vertical => self.track.height,
            Axis::Horizontal => self.track.width,
        }
    }

    /// Starts a drag at `pointer`. Grabbing the thumb keeps the grab offset; a
    /// track click centres the thumb under the pointer. Returns the drag and
    /// the scroll to apply immediately for a track click.
    pub(super) fn begin(&self, pointer: (f32, f32)) -> (Drag, Option<f32>) {
        if self.thumb.contains(pointer) {
            let grab = self.along(pointer) - self.thumb_start();
            (
                Drag {
                    axis: self.axis,
                    grab,
                },
                None,
            )
        } else {
            let grab = self.thumb_len() / 2.0;
            let drag = Drag {
                axis: self.axis,
                grab,
            };
            (drag, Some(self.scroll_for(drag, pointer)))
        }
    }

    /// The scroll offset that places the dragged thumb under `pointer`.
    pub(super) fn scroll_for(&self, drag: Drag, pointer: (f32, f32)) -> f32 {
        let travel = (self.track_len() - self.thumb_len()).max(0.0);
        if travel <= 0.0 {
            return 0.0;
        }
        let offset = self.along(pointer) - self.track_start() - drag.grab;
        let max_scroll = (self.content - self.viewport).max(0.0);
        (offset / travel).clamp(0.0, 1.0) * max_scroll
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIEWPORT: (f32, f32) = (400.0, 500.0);

    #[test]
    fn bars_appear_only_for_overflowing_axes() {
        assert_eq!(bars(VIEWPORT, (300.0, 400.0), (0.0, 0.0)), Bars::default());
        let tall = bars(VIEWPORT, (300.0, 2000.0), (0.0, 0.0));
        assert!(tall.vertical.is_some() && tall.horizontal.is_none());
        let both = bars(VIEWPORT, (900.0, 2000.0), (0.0, 0.0));
        assert!(both.vertical.is_some() && both.horizontal.is_some());
        let vertical = both.vertical.expect("vertical");
        let horizontal = both.horizontal.expect("horizontal");
        assert!(vertical.track.y + vertical.track.height <= horizontal.track.y);
        assert!(
            horizontal.track.x + horizontal.track.width <= vertical.track.x + vertical.track.width
        );
    }

    #[test]
    fn the_thumb_spans_the_track_at_both_ends_of_the_scroll() {
        let top = bars(VIEWPORT, (300.0, 2000.0), (0.0, 0.0))
            .vertical
            .expect("bar");
        assert_eq!(top.thumb.y, top.track.y);
        let bottom = bars(VIEWPORT, (300.0, 2000.0), (0.0, 1500.0))
            .vertical
            .expect("bar");
        assert!(
            (bottom.thumb.y + bottom.thumb.height - (bottom.track.y + bottom.track.height)).abs()
                < 1e-3
        );
        let tiny = bars(VIEWPORT, (300.0, 1e7), (0.0, 0.0))
            .vertical
            .expect("bar");
        assert_eq!(tiny.thumb.height, 24.0);
    }

    #[test]
    fn dragging_the_thumb_preserves_the_grab_offset() {
        let bar = bars(VIEWPORT, (300.0, 2000.0), (0.0, 0.0))
            .vertical
            .expect("bar");
        let pointer = (bar.thumb.x + 2.0, bar.thumb.y + 10.0);
        let (drag, jump) = bar.begin(pointer);
        assert_eq!(jump, None);
        assert_eq!(bar.scroll_for(drag, pointer), 0.0);
        let far = (pointer.0, bar.track.y + bar.track.height + 300.0);
        assert_eq!(bar.scroll_for(drag, far), 1500.0, "clamped to the end");
        let halfway = bar.track.y + 10.0 + (bar.track.height - bar.thumb.height) / 2.0;
        let scroll = bar.scroll_for(drag, (pointer.0, halfway));
        assert!((scroll - 750.0).abs() < 0.01, "{scroll}");
    }

    #[test]
    fn a_track_click_centres_the_thumb_and_scrolls_at_once() {
        let bar = bars(VIEWPORT, (300.0, 2000.0), (0.0, 0.0))
            .vertical
            .expect("bar");
        let click = (bar.track.x + 3.0, bar.track.y + bar.track.height - 1.0);
        let (_, jump) = bar.begin(click);
        assert_eq!(jump, Some(1500.0));
    }

    #[test]
    fn the_horizontal_bar_uses_x_and_hit_testing_finds_both() {
        let both = bars(VIEWPORT, (900.0, 2000.0), (0.0, 0.0));
        let bar = both.horizontal.expect("bar");
        let pointer = (bar.thumb.x + bar.thumb.width, bar.thumb.y + 4.0);
        assert_eq!(
            both.hit(pointer).map(|bar| bar.axis),
            Some(Axis::Horizontal)
        );
        let (drag, _) = bar.begin(pointer);
        assert_eq!(drag.axis, Axis::Horizontal);
        assert!(bar.scroll_for(drag, (pointer.0 + 50.0, pointer.1)) > 0.0);
        assert!(both.hit((10.0, 10.0)).is_none());
        let painted = bar.painted_thumb();
        assert_eq!(painted.height, PAINTED_THICKNESS);
    }
}
