//! Pure zoom, anchoring, clamping and raster-budget math.
//!
//! A scale is logical pixels per PDF point of the first page; every page of a
//! [`ContinuousLayout`] shares that page's laid-out width. Nothing here names a
//! GPUI type, so it is testable without a window.

use pica_pdf::ContinuousLayout;

pub(super) const MIN_SCALE: f32 = 0.25;
pub(super) const MAX_SCALE: f32 = 8.0;
const STEP: f32 = 1.25;
const WHEEL_ZOOM_PER_PIXEL: f32 = 0.005;
/// One raster is capped well below the cache budget so a page can never evict
/// everything else, however far the view is zoomed in.
const MAX_RASTER_PIXELS: f32 = 8.0 * 1024.0 * 1024.0;
const MAX_RASTER_DIMENSION: f32 = 8192.0;
/// Rasters are rounded up to a ladder of this many steps per doubling, so a
/// continuous pinch asks for a handful of bitmaps instead of one per frame.
const LADDER_STEPS_PER_DOUBLING: f32 = 4.0;
/// Above this scale neighbouring pages are not pre-rendered.
const OVERSCAN_MAX_SCALE: f32 = 2.0;

/// How the page width follows the viewport.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum ZoomMode {
    /// The page fills the viewport width (the default).
    FitWidth,
    /// A whole page fits the viewport.
    FitPage,
    /// An explicit scale; resizing the viewport leaves it alone.
    Manual(f32),
}

/// What the status bar shows for the zoom.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ZoomLabel {
    FitWidth,
    FitPage,
    Percent(u32),
}

impl ZoomMode {
    /// The scale this mode lays pages out at.
    pub(super) fn scale(self, viewport: (f32, f32), margin: f32, page: (f32, f32)) -> f32 {
        match self {
            Self::FitWidth => fit_width_scale(viewport.0, margin, page.0),
            Self::FitPage => fit_page_scale(viewport, margin, page),
            Self::Manual(scale) => clamp_scale(scale),
        }
    }

    pub(super) fn label(self) -> ZoomLabel {
        match self {
            Self::FitWidth => ZoomLabel::FitWidth,
            Self::FitPage => ZoomLabel::FitPage,
            Self::Manual(scale) => ZoomLabel::Percent((clamp_scale(scale) * 100.0).round() as u32),
        }
    }
}

pub(super) fn clamp_scale(scale: f32) -> f32 {
    if scale.is_finite() {
        scale.clamp(MIN_SCALE, MAX_SCALE)
    } else {
        1.0
    }
}

pub(super) fn fit_width_scale(viewport_width: f32, margin: f32, page_width: f32) -> f32 {
    clamp_scale((viewport_width - 2.0 * margin).max(1.0) / page_width.max(0.0001))
}

/// The largest scale at which a whole page, with `margin` above and below, is
/// visible and no wider than the viewport.
pub(super) fn fit_page_scale(viewport: (f32, f32), margin: f32, page: (f32, f32)) -> f32 {
    let by_height = (viewport.1 - 2.0 * margin).max(1.0) / page.1.max(0.0001);
    clamp_scale(fit_width_scale(viewport.0, margin, page.0).min(by_height))
}

/// `steps` zoom steps from `scale` (negative zooms out).
pub(super) fn stepped(scale: f32, steps: i32) -> f32 {
    clamp_scale(scale * STEP.powi(steps))
}

/// A trackpad pinch where `delta` of 0.1 means ten percent larger.
pub(super) fn pinched(scale: f32, delta: f32) -> f32 {
    clamp_scale(scale * (1.0 + delta).max(0.01))
}

/// Cmd/Ctrl + wheel; upward motion (`delta_y > 0`) zooms in.
pub(super) fn wheel_zoomed(scale: f32, delta_y: f32) -> f32 {
    pinched(scale, delta_y * WHEEL_ZOOM_PER_PIXEL)
}

/// The scale to rasterise at: the on-screen `logical` scale times the display
/// factor, rounded up to the ladder, then capped by the per-page budget.
pub(super) fn raster_scale(logical: f32, device: f32, page: (f32, f32)) -> f32 {
    let wanted = (logical * device).max(0.01);
    let ladder = (wanted.log2() * LADDER_STEPS_PER_DOUBLING).ceil() / LADDER_STEPS_PER_DOUBLING;
    let area = (page.0 * page.1).max(1.0);
    let longest = page.0.max(page.1).max(1.0);
    let budget = (MAX_RASTER_PIXELS / area)
        .sqrt()
        .min(MAX_RASTER_DIMENSION / longest);
    ladder.exp2().min(budget)
}

/// One ladder step below `scale`.
pub(super) fn step_down(scale: f32) -> f32 {
    scale / (1.0 / LADDER_STEPS_PER_DOUBLING).exp2()
}

/// Pages beyond the visible ones are only pre-rendered at modest zoom.
pub(super) fn overscan(scale: f32, base: usize) -> usize {
    if scale > OVERSCAN_MAX_SCALE { 0 } else { base }
}

/// The document point under a pointer: a page, fractions of its size clamped
/// to the page, and the pixels beyond the page edge. Gaps and margins do not
/// scale with the page, so their overflow stays in absolute pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Focus {
    page: usize,
    rel_x: f32,
    rel_y: f32,
    extra_x: f32,
    extra_y: f32,
}

/// Splits `offset` within `0..extent` into a clamped fraction and the
/// remaining overflow in pixels.
fn split(offset: f32, extent: f32) -> (f32, f32) {
    if extent <= 0.0 {
        return (0.0, offset);
    }
    let clamped = offset.clamp(0.0, extent);
    (clamped / extent, offset - clamped)
}

/// Content width: the widest page plus a margin on each side.
pub(super) fn content_width(layout: &ContinuousLayout, margin: f32) -> f32 {
    layout
        .pages
        .iter()
        .map(|page| page.width)
        .fold(0.0, f32::max)
        + 2.0 * margin
}

/// Left edge of the pages within the viewport: centred when they fit,
/// otherwise offset by the horizontal scroll.
pub(super) fn origin_x(viewport_width: f32, page_width: f32, margin: f32, scroll_x: f32) -> f32 {
    if page_width + 2.0 * margin <= viewport_width {
        (viewport_width - page_width) / 2.0
    } else {
        margin - scroll_x
    }
}

/// Scroll offsets clamped to the content in both axes.
pub(super) fn clamp_scroll(
    layout: &ContinuousLayout,
    viewport: (f32, f32),
    margin: f32,
    scroll: (f32, f32),
) -> (f32, f32) {
    let max_x = (content_width(layout, margin) - viewport.0).max(0.0);
    let max_y = (layout.content_height - viewport.1).max(0.0);
    (
        finite(scroll.0).clamp(0.0, max_x),
        finite(scroll.1).clamp(0.0, max_y),
    )
}

fn finite(value: f32) -> f32 {
    if value.is_finite() { value } else { 0.0 }
}

/// Captures the document point under `pointer` (viewport coordinates).
pub(super) fn focus_at(
    layout: &ContinuousLayout,
    viewport_width: f32,
    margin: f32,
    scroll: (f32, f32),
    pointer: (f32, f32),
) -> Option<Focus> {
    let first = layout.pages.first()?;
    let y = scroll.1 + pointer.1;
    let page = layout
        .pages
        .iter()
        .rposition(|page| page.top <= y)
        .unwrap_or(0);
    let slot = layout.pages.get(page)?;
    let origin = origin_x(viewport_width, first.width, margin, scroll.0);
    let (rel_x, extra_x) = split(pointer.0 - origin, slot.width);
    let (rel_y, extra_y) = split(y - slot.top, slot.height);
    Some(Focus {
        page,
        rel_x,
        rel_y,
        extra_x,
        extra_y,
    })
}

/// The clamped scroll that puts `focus` back under `pointer` in a new layout.
pub(super) fn scroll_for_focus(
    layout: &ContinuousLayout,
    viewport: (f32, f32),
    margin: f32,
    focus: Focus,
    pointer: (f32, f32),
) -> (f32, f32) {
    let Some(slot) = layout.pages.get(focus.page) else {
        return (0.0, 0.0);
    };
    let wanted_y = slot.top + slot.height * focus.rel_y + focus.extra_y - pointer.1;
    let wide = slot.width + 2.0 * margin > viewport.0;
    let wanted_x = if wide {
        margin - (pointer.0 - slot.width * focus.rel_x - focus.extra_x)
    } else {
        0.0
    };
    clamp_scroll(layout, viewport, margin, (wanted_x, wanted_y))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pica_pdf::PageInfo;

    const MARGIN: f32 = 16.0;

    fn layout(width: f32, pages: usize) -> ContinuousLayout {
        let info = vec![
            PageInfo {
                width: 200.0,
                height: 400.0,
            };
            pages
        ];
        ContinuousLayout::new(&info, width, 12.0)
    }

    #[test]
    fn scales_clamp_to_the_supported_range() {
        assert_eq!(clamp_scale(0.01), MIN_SCALE);
        assert_eq!(clamp_scale(100.0), MAX_SCALE);
        assert_eq!(clamp_scale(f32::NAN), 1.0);
        assert_eq!(stepped(MAX_SCALE, 1), MAX_SCALE);
        assert_eq!(stepped(MIN_SCALE, -1), MIN_SCALE);
        assert!((stepped(1.0, 1) - 1.25).abs() < 1e-6);
        assert!((stepped(1.25, -1) - 1.0).abs() < 1e-6);
        assert!((pinched(1.0, 0.1) - 1.1).abs() < 1e-6);
        assert!(pinched(1.0, -5.0) >= MIN_SCALE);
        assert!(wheel_zoomed(1.0, 20.0) > 1.0);
        assert!(wheel_zoomed(1.0, -20.0) < 1.0);
    }

    #[test]
    fn fit_page_is_bounded_by_the_tighter_axis() {
        let page = (200.0, 400.0);
        // Wide viewport: height limits the page.
        let tall = fit_page_scale((1000.0, 432.0), MARGIN, page);
        assert!((tall - 1.0).abs() < 1e-6);
        // Narrow viewport: width limits the page.
        let narrow = fit_page_scale((232.0, 2000.0), MARGIN, page);
        assert!((narrow - 1.0).abs() < 1e-6);
        assert!(
            fit_page_scale((1000.0, 432.0), MARGIN, page) <= fit_width_scale(1000.0, MARGIN, 200.0)
        );
        assert_eq!(ZoomMode::FitWidth.scale((232.0, 10.0), MARGIN, page), 1.0);
    }

    #[test]
    fn labels_round_manual_scales_to_percent() {
        assert_eq!(ZoomMode::Manual(1.25).label(), ZoomLabel::Percent(125));
        assert_eq!(ZoomMode::Manual(100.0).label(), ZoomLabel::Percent(800));
        assert_eq!(ZoomMode::FitPage.label(), ZoomLabel::FitPage);
    }

    #[test]
    fn rasters_are_laddered_and_bounded() {
        let page = (612.0, 792.0);
        let a = raster_scale(1.0, 2.0, page);
        let b = raster_scale(0.95, 2.0, page);
        assert!(a >= 2.0);
        assert!(a / 2.0 < 1.2, "ladder overshoot stays small: {a}");
        assert_eq!(a, b, "nearby zooms share one bitmap");
        let huge = raster_scale(8.0, 2.0, page);
        let pixels = huge * page.0 * huge * page.1;
        assert!(pixels <= MAX_RASTER_PIXELS * 1.001, "{pixels}");
        assert!(huge * page.1 <= MAX_RASTER_DIMENSION * 1.001);
        let strip = raster_scale(8.0, 2.0, (50.0, 20_000.0));
        assert!(strip * 20_000.0 <= MAX_RASTER_DIMENSION * 1.001);
        assert_eq!(overscan(3.0, 1), 0);
        assert_eq!(overscan(1.0, 1), 1);
    }

    #[test]
    fn scroll_clamps_in_both_axes() {
        let wide = layout(600.0, 2);
        let viewport = (300.0, 500.0);
        let max_x = 600.0 + 2.0 * MARGIN - 300.0;
        let max_y = wide.content_height - 500.0;
        assert_eq!(
            clamp_scroll(&wide, viewport, MARGIN, (-5.0, -5.0)),
            (0.0, 0.0)
        );
        assert_eq!(
            clamp_scroll(&wide, viewport, MARGIN, (1e9, 1e9)),
            (max_x, max_y)
        );
        let narrow = layout(100.0, 1);
        assert_eq!(
            clamp_scroll(&narrow, viewport, MARGIN, (50.0, 0.0)).0,
            0.0,
            "pages narrower than the viewport never scroll sideways"
        );
        assert_eq!(
            clamp_scroll(&wide, viewport, MARGIN, (f32::NAN, 3.0)).0,
            0.0
        );
    }

    #[test]
    fn pages_centre_when_narrower_than_the_viewport() {
        assert_eq!(origin_x(500.0, 100.0, MARGIN, 0.0), 200.0);
        assert_eq!(origin_x(300.0, 600.0, MARGIN, 40.0), MARGIN - 40.0);
    }

    fn zoom_keeps_point(
        old_width: f32,
        new_width: f32,
        viewport: (f32, f32),
        pointer: (f32, f32),
        scroll: (f32, f32),
    ) {
        let old = layout(old_width, 4);
        let focus = focus_at(&old, viewport.0, MARGIN, scroll, pointer).expect("focus");
        let new = layout(new_width, 4);
        let next = scroll_for_focus(&new, viewport, MARGIN, focus, pointer);
        let slot = new.pages[focus.page];
        let x = origin_x(viewport.0, slot.width, MARGIN, next.0)
            + slot.width * focus.rel_x
            + focus.extra_x;
        let y = slot.top + slot.height * focus.rel_y + focus.extra_y - next.1;
        let max = clamp_scroll(&new, viewport, MARGIN, (1e9, 1e9));
        if next.1 > 0.0 && next.1 < max.1 {
            assert!((y - pointer.1).abs() < 0.01, "y {y} vs {}", pointer.1);
        }
        if next.0 > 0.0 && next.0 < max.0 {
            assert!((x - pointer.0).abs() < 0.01, "x {x} vs {}", pointer.0);
        }
    }

    #[test]
    fn zooming_keeps_the_pointer_over_the_same_document_point() {
        let viewport = (400.0, 500.0);
        zoom_keeps_point(368.0, 736.0, viewport, (120.0, 210.0), (0.0, 700.0));
        zoom_keeps_point(736.0, 1472.0, viewport, (333.0, 40.0), (150.0, 900.0));
        zoom_keeps_point(1472.0, 368.0, viewport, (10.0, 480.0), (500.0, 2000.0));
        zoom_keeps_point(368.0, 800.0, viewport, (390.0, 255.0), (0.0, 0.0));
    }

    #[test]
    fn zooming_over_a_gap_does_not_jump_pages() {
        let old = layout(368.0, 3);
        let gap_y = old.pages[1].top - 6.0;
        let focus = focus_at(&old, 400.0, MARGIN, (0.0, gap_y), (200.0, 0.0)).expect("focus");
        assert_eq!(focus.page, 0, "a gap belongs to the page above it");
        let new = layout(736.0, 3);
        let next = scroll_for_focus(&new, (400.0, 500.0), MARGIN, focus, (200.0, 0.0));
        let first = new.pages[0];
        let landed = next.1;
        assert!(
            (landed - (first.top + first.height + 6.0)).abs() < 1e-3,
            "the gap keeps its absolute 6 px below page 1: {landed}"
        );
    }

    #[test]
    fn an_empty_layout_has_no_focus() {
        let empty = ContinuousLayout::new(&[], 100.0, 12.0);
        assert!(focus_at(&empty, 400.0, MARGIN, (0.0, 0.0), (1.0, 1.0)).is_none());
    }
}
