//! Turns the visible part of the layout into paint entries and raster
//! requests, within the per-frame byte budget of [`super::plan`].

use gpui::{Bounds, Pixels, Window, point, px, size};
use pica_pdf::PdfDocument;

use super::cache::{CacheKey, FRAME_BUDGET_BYTES};
use super::element::PaintPage;
use super::plan::{PageSpec, plan_frame};
use super::{OVERSCAN_PAGES, PdfView, zoom};

/// A raster job: cache key, document and scale.
pub(super) type RasterRequest = (CacheKey, PdfDocument, f32);

impl PdfView {
    /// Paint entries for the pages on screen plus the rasters to start. Every
    /// planned key is pinned so the cache never evicts what this frame uses.
    pub(super) fn plan_pages(
        &mut self,
        bounds: Bounds<Pixels>,
        origin_x: f32,
        window: &Window,
    ) -> (Vec<PaintPage>, Vec<RasterRequest>) {
        let Some(document) = self.document.clone() else {
            return (Vec::new(), Vec::new());
        };
        let Some(visible) = self
            .layout
            .visible_range(self.scroll_top, self.viewport.1, 0)
        else {
            return (Vec::new(), Vec::new());
        };
        let overscan = zoom::overscan(self.scale().unwrap_or(1.0), OVERSCAN_PAGES);
        let wide = self
            .layout
            .visible_range(self.scroll_top, self.viewport.1, overscan)
            .unwrap_or_else(|| visible.clone());
        let device = window.scale_factor();
        let spec = |index: usize| -> Option<PageSpec> {
            let page = self.layout.pages.get(index)?;
            let info = document.pages().get(index)?;
            let size = (info.width, info.height);
            Some(PageSpec {
                index,
                size,
                scale: zoom::raster_scale(page.width / info.width.max(0.0001), device, size),
            })
        };
        let required: Vec<PageSpec> = visible.clone().filter_map(spec).collect();
        let mut beyond: Vec<usize> = wide.filter(|index| !visible.contains(index)).collect();
        let distance = |index: &usize| {
            index.abs_diff(if *index < *visible.start() {
                *visible.start()
            } else {
                *visible.end()
            })
        };
        beyond.sort_by_key(distance);
        let prefetch: Vec<PageSpec> = beyond.into_iter().filter_map(spec).collect();
        let plan = plan_frame(&required, &prefetch, FRAME_BUDGET_BYTES);

        let generation = self.load_generation;
        let keys: Vec<CacheKey> = plan
            .iter()
            .map(|planned| CacheKey::new(generation, planned.index, planned.scale))
            .collect();
        self.cache.pin(keys.iter().copied());

        let mut pages = Vec::new();
        let mut requests = Vec::new();
        for (planned, key) in plan.iter().zip(keys) {
            let cached = self.cache.get(key);
            let on_screen = visible.contains(&planned.index);
            let fallback = if cached.is_none() && on_screen {
                self.cache.fallback(generation, planned.index)
            } else {
                None
            };
            let (image, error) = match cached {
                Some(Ok(image)) => (Some(image), None),
                Some(Err(error)) => (fallback, Some(error)),
                None => {
                    if self.cache.mark_loading(key) {
                        requests.push((key, document.clone(), planned.scale));
                    }
                    (fallback, None)
                }
            };
            let (Some(page), true) = (self.layout.pages.get(planned.index), on_screen) else {
                continue;
            };
            let origin = point(
                bounds.origin.x + px(origin_x),
                bounds.origin.y + px(page.top - self.scroll_top),
            );
            pages.push(PaintPage {
                bounds: Bounds::new(origin, size(px(page.width), px(page.height))),
                image,
                error,
                highlights: self.page_highlights(planned.index, bounds),
            });
        }
        (pages, requests)
    }
}
