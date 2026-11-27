//! Conversion between viewport pixels and page coordinates (pure, no GPUI).
//!
//! Viewport coordinates have their origin at the canvas's top left. Page
//! coordinates are PDF points with the origin at the page's top left, as in
//! `pica_pdf::TextRect`.

use pica_pdf::{ContinuousLayout, PageInfo, TextRect};

/// A page and a point on it, in PDF points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct PagePoint {
    pub(super) page: usize,
    pub(super) point: (f32, f32),
}

/// Logical pixels per PDF point of one page.
pub(super) fn page_scale(
    layout: &ContinuousLayout,
    pages: &[PageInfo],
    index: usize,
) -> Option<f32> {
    let width = pages.get(index)?.width;
    Some(layout.pages.get(index)?.width / width.max(0.0001))
}

/// The page under (or nearest vertically to) `local`, with the point on it.
/// Dragging through the gap between pages therefore stays on a page.
pub(super) fn locate(
    layout: &ContinuousLayout,
    pages: &[PageInfo],
    origin_x: f32,
    scroll_top: f32,
    local: (f32, f32),
) -> Option<PagePoint> {
    let y = local.1 + scroll_top;
    let index = layout
        .pages
        .iter()
        .position(|page| page.top + page.height >= y)
        .or_else(|| layout.pages.len().checked_sub(1))?;
    let scale = page_scale(layout, pages, index)?;
    let page = layout.pages.get(index)?;
    Some(PagePoint {
        page: index,
        point: ((local.0 - origin_x) / scale, (y - page.top) / scale),
    })
}

/// A page-space rectangle as `(x, y, width, height)` in viewport pixels.
pub(super) fn to_viewport(
    layout: &ContinuousLayout,
    pages: &[PageInfo],
    origin_x: f32,
    scroll_top: f32,
    page: usize,
    rect: TextRect,
) -> Option<(f32, f32, f32, f32)> {
    let scale = page_scale(layout, pages, page)?;
    let top = layout.pages.get(page)?.top;
    Some((
        origin_x + rect.x0 * scale,
        top - scroll_top + rect.y0 * scale,
        rect.width() * scale,
        rect.height() * scale,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (ContinuousLayout, Vec<PageInfo>) {
        let pages = vec![
            PageInfo {
                width: 100.0,
                height: 200.0,
            };
            3
        ];
        // Pages are shown at 2x: 200 x 400 with 10 px gaps.
        (ContinuousLayout::new(&pages, 200.0, 10.0), pages)
    }

    #[test]
    fn points_map_to_the_page_beneath_them() {
        let (layout, pages) = fixture();
        let hit = locate(&layout, &pages, 30.0, 0.0, (130.0, 110.0)).unwrap();
        assert_eq!(hit.page, 0);
        assert_eq!(hit.point, (50.0, 50.0));
        // Scrolled so the second page (top 420) is at the viewport top.
        let hit = locate(&layout, &pages, 30.0, 420.0, (30.0, 20.0)).unwrap();
        assert_eq!(hit.page, 1);
        assert_eq!(hit.point, (0.0, 10.0));
    }

    #[test]
    fn the_gap_belongs_to_the_next_page_and_overshoot_to_the_edges() {
        let (layout, pages) = fixture();
        // y = 412 lies in the gap between pages 0 and 1.
        let hit = locate(&layout, &pages, 0.0, 0.0, (10.0, 412.0)).unwrap();
        assert_eq!(hit.page, 1);
        assert!(hit.point.1 < 0.0);
        assert_eq!(
            locate(&layout, &pages, 0.0, 0.0, (0.0, -50.0))
                .unwrap()
                .page,
            0
        );
        assert_eq!(
            locate(&layout, &pages, 0.0, 0.0, (0.0, 9e4)).unwrap().page,
            2
        );
        let empty = ContinuousLayout::new(&[], 100.0, 10.0);
        assert!(locate(&empty, &[], 0.0, 0.0, (0.0, 0.0)).is_none());
    }

    #[test]
    fn rectangles_round_trip_through_viewport_space() {
        let (layout, pages) = fixture();
        let rect = TextRect {
            x0: 10.0,
            y0: 20.0,
            x1: 30.0,
            y1: 25.0,
        };
        let (x, y, w, h) = to_viewport(&layout, &pages, 30.0, 420.0, 1, rect).unwrap();
        assert_eq!((x, y, w, h), (50.0, 40.0, 40.0, 10.0));
        let back = locate(&layout, &pages, 30.0, 420.0, (x, y)).unwrap();
        assert_eq!((back.page, back.point), (1, (10.0, 20.0)));
        assert!(to_viewport(&layout, &pages, 0.0, 0.0, 9, rect).is_none());
    }
}
