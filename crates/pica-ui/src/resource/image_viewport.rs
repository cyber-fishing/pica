//! Geometry and input state for an image inside its preview viewport.

use gpui::{Bounds, Pixels, Point, Size, point, px, size};

const MAX_ZOOM: f32 = 8.0;
const AXIS_LOCK: f32 = 12.0;
const SWIPE_DISTANCE: f32 = 64.0;

#[derive(Clone, Copy)]
pub(super) struct ImageViewport {
    zoom: f32,
    offset: Point<Pixels>,
}

impl Default for ImageViewport {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            offset: Point::default(),
        }
    }
}

impl ImageViewport {
    pub(super) fn zoomed(self) -> bool {
        self.zoom > 1.0
    }

    fn image_size(self, image: (f32, f32), viewport: Size<Pixels>) -> Size<Pixels> {
        let fit = (f32::from(viewport.width) / image.0).min(f32::from(viewport.height) / image.1);
        size(px(image.0 * fit * self.zoom), px(image.1 * fit * self.zoom))
    }

    fn clamped(self, image: Size<Pixels>, viewport: Size<Pixels>) -> Point<Pixels> {
        let limit = point(
            ((image.width - viewport.width) / 2.0).max(px(0.0)),
            ((image.height - viewport.height) / 2.0).max(px(0.0)),
        );
        point(
            self.offset.x.clamp(-limit.x, limit.x),
            self.offset.y.clamp(-limit.y, limit.y),
        )
    }

    pub(super) fn image_bounds(
        self,
        image: (f32, f32),
        viewport: Bounds<Pixels>,
    ) -> Bounds<Pixels> {
        let size = self.image_size(image, viewport.size);
        let offset = self.clamped(size, viewport.size);
        Bounds::new(
            viewport.center() - point(size.width / 2.0, size.height / 2.0) + offset,
            size,
        )
    }

    pub(super) fn pinch(
        &mut self,
        image: (f32, f32),
        viewport: Bounds<Pixels>,
        pointer: Point<Pixels>,
        delta: f32,
    ) {
        let next = (self.zoom * (1.0 + delta)).clamp(1.0, MAX_ZOOM);
        let current = self.clamped(self.image_size(image, viewport.size), viewport.size);
        let cursor = pointer - viewport.center();
        let ratio = next / self.zoom;
        self.offset = cursor - (cursor - current).map(|component| component * ratio);
        self.zoom = next;
        self.offset = self.clamped(self.image_size(image, viewport.size), viewport.size);
    }

    pub(super) fn pan(&mut self, image: (f32, f32), viewport: Size<Pixels>, delta: Point<Pixels>) {
        let size = self.image_size(image, viewport);
        self.offset = self.clamped(size, viewport) + delta;
        self.offset = self.clamped(size, viewport);
    }
}

/// Only an in-contact, horizontal gesture can advance the directory.
#[derive(Default)]
pub(super) struct ImageSwipe {
    dx: f32,
    dy: f32,
    horizontal: bool,
}

impl ImageSwipe {
    pub(super) fn update(&mut self, delta: Point<Pixels>) -> Option<Result<usize, ()>> {
        self.dx += f32::from(delta.x);
        self.dy += f32::from(delta.y);
        let x = self.dx.abs();
        let y = self.dy.abs();
        if !self.horizontal && x.max(y) >= AXIS_LOCK {
            if y > x * 1.4 {
                return Some(Err(()));
            }
            self.horizontal = x > y * 1.4;
        }
        (self.horizontal && x >= SWIPE_DISTANCE).then_some(Ok(usize::from(self.dx < 0.0)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_anchors_the_pointer_and_pan_stays_inside_the_image() {
        let viewport = Bounds::new(point(px(0.0), px(0.0)), size(px(200.0), px(200.0)));
        let mut zoom = ImageViewport::default();
        let image = (200.0, 200.0);
        zoom.pinch(image, viewport, point(px(140.0), px(100.0)), 1.0);
        let bounds = zoom.image_bounds(image, viewport);
        assert_eq!(bounds.origin.x, px(-140.0));
        assert_eq!(bounds.size.width, px(400.0));
        zoom.pan(image, viewport.size, point(px(999.0), px(999.0)));
        assert_eq!(zoom.image_bounds(image, viewport).origin, viewport.origin);
        zoom.pinch(image, viewport, viewport.center(), -0.5);
        assert_eq!(zoom.image_bounds(image, viewport), viewport);
    }

    #[test]
    fn diagonal_or_vertical_scroll_does_not_advance_a_photo() {
        let mut swipe = ImageSwipe::default();
        assert_eq!(swipe.update(point(px(45.0), px(45.0))), None);
        assert_eq!(swipe.update(point(px(0.0), px(40.0))), Some(Err(())));
    }

    #[test]
    fn horizontal_travel_accumulates_and_chooses_one_direction() {
        let mut swipe = ImageSwipe::default();
        assert_eq!(swipe.update(point(px(-32.0), px(5.0))), None);
        assert_eq!(swipe.update(point(px(-32.0), px(5.0))), Some(Ok(1)));
    }
}
