//! Mapping from PDF user space to the page space of the text layer.

use hayro::hayro_syntax::page::Page;

use crate::text::TextRect;

/// The page's initial transform (rotation, crop box offset, y flip) as
/// `[a, b, c, d, e, f]`, the same one the text layer uses.
#[derive(Clone, Copy)]
pub(super) struct PageSpace {
    coefficients: [f64; 6],
    /// The crop box's left edge in user space: where a destination that
    /// states no x coordinate is anchored.
    pub(super) left: f64,
}

impl PageSpace {
    pub(super) fn of(page: &Page<'_>) -> Self {
        Self {
            coefficients: page.initial_transform(true).as_coeffs(),
            left: page.intersected_crop_box().x0,
        }
    }

    /// Whether the page is turned a quarter, so user x runs vertically.
    pub(super) fn swaps_axes(self) -> bool {
        self.coefficients[0].abs() < 1e-9
    }

    /// The page-space position of a user-space point.
    pub(super) fn point(self, (x, y): (f64, f64)) -> (f64, f64) {
        let [a, b, c, d, e, f] = self.coefficients;
        (a * x + c * y + e, b * x + d * y + f)
    }

    /// The page-space bounding box of user-space points; `None` when it is
    /// not finite or has no area.
    pub(super) fn bounds(self, points: &[(f64, f64)]) -> Option<TextRect> {
        let mapped = points.iter().map(|&point| self.point(point));
        let (mut x0, mut y0) = (f64::INFINITY, f64::INFINITY);
        let (mut x1, mut y1) = (f64::NEG_INFINITY, f64::NEG_INFINITY);
        for (x, y) in mapped {
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
        let rect = TextRect {
            x0: x0 as f32,
            y0: y0 as f32,
            x1: x1 as f32,
            y1: y1 as f32,
        };
        (rect.is_finite() && rect.x1 > rect.x0 && rect.y1 > rect.y0).then_some(rect)
    }
}
