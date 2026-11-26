//! Scrollbar geometry and drag math in viewport coordinates, without GPUI
//! types. The canvas paints [`Bar`]s; the view hit-tests and drags them.

use pica_editor::{Pixels, ScrollbarMetrics, scrollbar_metrics};

use crate::canvas::{MIN_THUMB_HEIGHT, RIGHT_MARGIN, THUMB_WIDTH, TRACK_WIDTH, VERTICAL_MARGIN};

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
    metrics: ScrollbarMetrics,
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
        TRACK_WIDTH
    } else {
        0.0
    };
    Bars {
        vertical: if vertical {
            Bar::new(Axis::Vertical, viewport, content.1, scroll.1, corner)
        } else {
            None
        },
        horizontal: if horizontal {
            Bar::new(Axis::Horizontal, viewport, content.0, scroll.0, corner)
        } else {
            None
        },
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
    fn new(
        axis: Axis,
        viewport: (f32, f32),
        content: f32,
        scroll: f32,
        corner: f32,
    ) -> Option<Self> {
        let (along, across) = match axis {
            Axis::Vertical => (viewport.1, viewport.0),
            Axis::Horizontal => (viewport.0, viewport.1),
        };
        let track_len = (along - 2.0 * VERTICAL_MARGIN - corner).max(0.0);
        let metrics = scrollbar_metrics(
            Pixels::new(scroll),
            Pixels::new(content),
            Pixels::new(along),
            Pixels::new(track_len),
            Pixels::new(MIN_THUMB_HEIGHT),
        )?;
        let thumb_start = VERTICAL_MARGIN + metrics.thumb_offset.get();
        let thumb_len = metrics.thumb_height.get();
        let cross = across - TRACK_WIDTH;
        let (track, thumb) = match axis {
            Axis::Vertical => (
                Rect {
                    x: cross,
                    y: VERTICAL_MARGIN,
                    width: TRACK_WIDTH,
                    height: track_len,
                },
                Rect {
                    x: cross,
                    y: thumb_start,
                    width: TRACK_WIDTH,
                    height: thumb_len,
                },
            ),
            Axis::Horizontal => (
                Rect {
                    x: VERTICAL_MARGIN,
                    y: cross,
                    width: track_len,
                    height: TRACK_WIDTH,
                },
                Rect {
                    x: thumb_start,
                    y: cross,
                    width: thumb_len,
                    height: TRACK_WIDTH,
                },
            ),
        };
        Some(Self {
            axis,
            track,
            thumb,
            metrics,
        })
    }

    /// The thinner rectangle that is actually painted, inset from the edge
    /// exactly like the editor's thumb.
    pub(super) fn painted_thumb(&self) -> Rect {
        let inset = TRACK_WIDTH - RIGHT_MARGIN - THUMB_WIDTH;
        match self.axis {
            Axis::Vertical => Rect {
                x: self.thumb.x + inset,
                width: THUMB_WIDTH,
                ..self.thumb
            },
            Axis::Horizontal => Rect {
                y: self.thumb.y + inset,
                height: THUMB_WIDTH,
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
        let offset = self.along(pointer) - self.track_start() - drag.grab;
        self.metrics.scroll_top_at(Pixels::new(offset)).get()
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
        assert_eq!(painted.height, THUMB_WIDTH);
    }
}
