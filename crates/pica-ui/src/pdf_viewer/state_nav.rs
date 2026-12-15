use std::ops::Range;
use std::sync::Arc;

use pica_pdf::{ContinuousLayout, FileVersion, PageText, PdfDocument, PdfLink};
use rune::Tx;

use super::cache::RasterKey;
use super::layout::{
    PageSpec, PdfZoomMode, content_width, overscan_for_scale, page_scale, plan_frame, raster_scale,
};
use super::state::{ExtractMessage, PdfLoadState, PdfTabState};
use super::view_pages::build_positioned_text;
use super::{FRAME_BUDGET_BYTES, PAGE_GAP, PAGE_MARGIN};

impl PdfTabState {
    pub(super) fn flush_pending_scroll(&mut self, tx: &mut Tx) {
        if let Some((scroll_x, scroll_y)) = self.pending_scroll.take() {
            let viewport_key = self.viewport_key();
            self.programmatic_scroll_y = Some(scroll_y);
            tx.scroll_to_y(viewport_key.clone(), scroll_y);
            if let Some(x) = scroll_x {
                tx.scroll_to_x(viewport_key, x);
            }
        }
    }

    pub(super) fn apply_load_outcome(&mut self, outcome: Result<Option<PdfDocument>, String>) {
        self.page_texts.clear();
        self.positioned_texts.clear();
        self.page_links.clear();
        self.extract_in_flight.clear();
        self.visible_pages = 0..0;
        self.selection = None;

        match outcome {
            Ok(Some(doc)) => {
                let doc = Arc::new(doc);
                let count = doc.page_count();
                self.load_state = PdfLoadState::Ready(Arc::clone(&doc));
                self.failed_version = None;
                self.cache.reset_document(self.load_task.generation());
                self.relayout();
                if let Some((page, offset)) = self.pending_jump.take() {
                    self.jump_to_page_at(page, offset, None);
                } else {
                    self.current_page = self.current_page.clamp(1, count.max(1));
                    let y = self
                        .layout
                        .page_top(self.current_page.saturating_sub(1))
                        .unwrap_or(0.0);
                    self.scroll_y = self.clamp_scroll_y(y);
                    self.pending_scroll = Some((Some(0.0), self.scroll_y));
                }
                if self.find.is_open() {
                    self.find
                        .start_search(doc, self.current_page.saturating_sub(1));
                }
                if self.visible {
                    self.schedule_visible_work();
                }
            }
            Ok(None) => {
                self.load_state = PdfLoadState::Cancelled;
                self.failed_version = FileVersion::of(&self.abs_path());
                self.cache.evict_all();
                self.layout = ContinuousLayout::new(&[], 0.0, PAGE_GAP);
                self.layout_version = self.layout_version.wrapping_add(1);
            }
            Err(err) => {
                self.load_state = PdfLoadState::Failed(err);
                self.failed_version = FileVersion::of(&self.abs_path());
                self.cache.evict_all();
                self.layout = ContinuousLayout::new(&[], 0.0, PAGE_GAP);
                self.layout_version = self.layout_version.wrapping_add(1);
                self.scroll_x = 0.0;
                self.scroll_y = 0.0;
            }
        }
    }

    pub(super) fn reference_page(&self) -> Option<(f32, f32)> {
        let first = self.document()?.pages().first()?;
        Some((first.width, first.height))
    }

    pub(super) fn relayout(&mut self) {
        let (Some(doc), Some((width, height))) = (self.document().cloned(), self.reference_page())
        else {
            self.layout = ContinuousLayout::new(&[], 0.0, PAGE_GAP);
            self.layout_version = self.layout_version.wrapping_add(1);
            return;
        };
        let scale = self.zoom.scale(self.viewport, PAGE_MARGIN, (width, height));
        self.layout = ContinuousLayout::new(doc.pages(), scale * width, PAGE_GAP);
        self.layout_version = self.layout_version.wrapping_add(1);
    }

    pub(super) fn clamp_scroll_y(&self, y: f32) -> f32 {
        let max_y = (self.layout.content_height - self.viewport.1).max(0.0);
        if y.is_finite() {
            y.clamp(0.0, max_y)
        } else {
            0.0
        }
    }

    fn clamp_scroll_x(&self, x: f32) -> f32 {
        let max_x = (content_width(&self.layout, PAGE_MARGIN) - self.viewport.0).max(0.0);
        if x.is_finite() {
            x.clamp(0.0, max_x)
        } else {
            0.0
        }
    }

    /// Updates measured viewport dimensions, preserving reading anchor on resize.
    pub(crate) fn set_viewport(&mut self, width: f32, height: f32) {
        if !width.is_finite() || !height.is_finite() || width < 1.0 || height < 1.0 {
            return;
        }
        if (self.viewport.0 - width).abs() < 0.5 && (self.viewport.1 - height).abs() < 0.5 {
            return;
        }
        self.sync_scroll_from_live();
        let anchor = (!self.layout.pages.is_empty()).then(|| self.layout.anchor(self.scroll_y));
        self.viewport = (width, height);
        let needs_relayout = matches!(self.zoom, PdfZoomMode::FitWidth | PdfZoomMode::FitPage);
        if needs_relayout && self.document().is_some() {
            self.relayout();
            self.cache.invalidate_zoom();
            if let Some(anchor) = anchor {
                self.scroll_y = self.clamp_scroll_y(self.layout.restore(anchor));
                self.pending_scroll = Some((None, self.scroll_y));
            }
            if self.visible {
                self.schedule_visible_work();
            }
        }
    }

    /// Jumps to a 1-based `page` (clamped to `1..=page_count`). Returns the clamped 1-based page.
    #[cfg(test)]
    pub(crate) fn jump_to_page(&mut self, page: usize) -> Option<usize> {
        self.jump_to_page_at(page, None, None)
    }

    /// Jumps to a 1-based `page` and immediately scrolls the Rune viewport via `tx`.
    pub(crate) fn jump_to_page_tx(&mut self, page: usize, tx: &mut Tx) -> Option<usize> {
        self.jump_to_page_at(page, None, Some(tx))
    }

    /// Jumps to a 1-based `page` with an optional PDF-point vertical `offset_pt` from the page top.
    pub(crate) fn jump_to_page_at(
        &mut self,
        page: usize,
        offset_pt: Option<f32>,
        tx: Option<&mut Tx>,
    ) -> Option<usize> {
        if page == 0 {
            return None;
        }
        let count = self.page_count();
        if count == 0 {
            self.pending_jump = Some((page, offset_pt));
            return None;
        }
        let clamped = page.min(count);
        let index = clamped - 1;
        self.current_page = clamped;
        let top = self.layout.page_top(index).unwrap_or(0.0);
        let extra = offset_pt
            .filter(|v| v.is_finite() && *v > 0.0)
            .and_then(|v| {
                let doc = self.document()?;
                let scale = page_scale(&self.layout, doc.pages(), index)?;
                Some(v * scale)
            })
            .unwrap_or(0.0);
        self.scroll_y = self.clamp_scroll_y(top + extra);
        if let Some(tx) = tx {
            self.pending_scroll = None;
            self.programmatic_scroll_y = Some(self.scroll_y);
            tx.scroll_to_y(self.viewport_key(), self.scroll_y);
        } else {
            self.pending_scroll = Some((None, self.scroll_y));
        }
        if self.visible {
            self.schedule_visible_work();
        }
        Some(clamped)
    }

    /// Applies a new zoom mode, preserving scroll anchor and fencing stale rasters.
    pub(crate) fn set_zoom(&mut self, mode: PdfZoomMode, tx: Option<&mut Tx>) {
        if self.zoom == mode {
            return;
        }
        let anchor = (!self.layout.pages.is_empty()).then(|| {
            self.sync_scroll_from_live();
            self.layout.anchor(self.scroll_y)
        });
        self.zoom = mode;
        self.relayout();
        self.cache.invalidate_zoom();
        if let Some(anchor) = anchor {
            self.scroll_y = self.clamp_scroll_y(self.layout.restore(anchor));
            self.scroll_x = self.clamp_scroll_x(self.scroll_x);
            if let Some(tx) = tx {
                self.pending_scroll = None;
                self.programmatic_scroll_y = Some(self.scroll_y);
                let viewport_key = self.viewport_key();
                tx.scroll_to_y(viewport_key.clone(), self.scroll_y);
                tx.scroll_to_x(viewport_key, self.scroll_x);
            } else {
                self.pending_scroll = Some((Some(self.scroll_x), self.scroll_y));
            }
        }
        if self.visible {
            self.schedule_visible_work();
        }
    }

    /// Zooms in one step.
    pub(crate) fn zoom_in(&mut self, tx: Option<&mut Tx>) {
        let next = PdfZoomMode::zoom_in(self.resolved_scale());
        self.set_zoom(next, tx);
    }

    /// Zooms out one step.
    pub(crate) fn zoom_out(&mut self, tx: Option<&mut Tx>) {
        let next = PdfZoomMode::zoom_out(self.resolved_scale());
        self.set_zoom(next, tx);
    }

    /// Resets zoom to Fit Width.
    pub(crate) fn reset_zoom(&mut self, tx: Option<&mut Tx>) {
        self.set_zoom(PdfZoomMode::reset(), tx);
    }

    /// Cycles zoom through `FitWidth → 100% → 125% → 150% → FitPage → FitWidth`.
    pub(crate) fn cycle_zoom(&mut self, tx: Option<&mut Tx>) {
        let next = match self.zoom {
            PdfZoomMode::FitWidth => PdfZoomMode::Custom(1.0),
            PdfZoomMode::Custom(s) if s < 1.125 => PdfZoomMode::Custom(1.25),
            PdfZoomMode::Custom(s) if s < 1.375 => PdfZoomMode::Custom(1.5),
            PdfZoomMode::Custom(_) => PdfZoomMode::FitPage,
            PdfZoomMode::FitPage => PdfZoomMode::FitWidth,
        };
        self.set_zoom(next, tx);
    }

    /// Sets zoom to Fit Page.
    pub(crate) fn fit_page(&mut self, tx: Option<&mut Tx>) {
        self.set_zoom(PdfZoomMode::fit_page(), tx);
    }

    /// Toggles between Fit Width and Fit Page.
    pub(crate) fn toggle_fit(&mut self, tx: Option<&mut Tx>) {
        self.set_zoom(self.zoom.toggle_fit(), tx);
    }

    /// Applies a trackpad pinch magnification delta.
    pub(crate) fn pinch_zoom(&mut self, delta: f32, tx: Option<&mut Tx>) {
        if delta.is_finite() && delta.abs() > 1e-5 {
            let next = PdfZoomMode::pinch_scale(self.resolved_scale(), delta);
            self.set_zoom(next, tx);
        }
    }

    pub(super) fn sync_scroll_from_live(&mut self) -> bool {
        if self.pending_scroll.is_some() {
            return false;
        }
        let [ox, oy, _vw, vh] = self.scroll_pos.get();
        if vh > 0.0 && [ox, oy] != self.last_live_scroll {
            let prev_scroll_y = self.scroll_y;
            self.last_live_scroll = [ox, oy];
            self.scroll_x = ox.max(0.0);
            self.scroll_y = oy.max(0.0);
            let live_vh = self.viewport.1.max(vh);
            if let Some(target) = self.programmatic_scroll_y.take() {
                let max_y = (self.layout.content_height - live_vh).max(0.0);
                let expected = target.clamp(0.0, max_y);
                if (self.scroll_y - expected).abs() <= 2.0 {
                    return false;
                }
            }
            if (self.scroll_y - prev_scroll_y).abs() > 1.5
                && let Some(page) = self
                    .layout
                    .page_at_center(self.scroll_y, live_vh)
                    .map(|p| (p + 1).clamp(1, self.page_count().max(1)))
                && page != self.current_page
            {
                self.current_page = page;
                return true;
            }
        }
        false
    }

    /// Called by `El::on_visible_rows` whenever mounted visible pages change.
    /// Returns `true` if `current_page` changed so the toolbar refreshes.
    pub(crate) fn on_visible_pages(&mut self, range: Range<usize>) -> bool {
        self.sync_scroll_from_live();
        self.visible_pages = range.clone();
        let next_page = self
            .layout
            .page_at_center(self.scroll_y, self.viewport.1)
            .map(|p| p + 1)
            .or_else(|| {
                (!range.is_empty()).then(|| ((range.start + range.end.saturating_sub(1)) / 2) + 1)
            });
        let mut changed = false;
        if let Some(page) = next_page
            && page != self.current_page
        {
            self.current_page = page.clamp(1, self.page_count().max(1));
            changed = true;
        }
        if self.visible {
            self.schedule_visible_work();
        }
        changed
    }

    /// Plans and dispatches background rasterization + lazy text/link extraction for visible pages.
    pub(crate) fn schedule_visible_work(&mut self) {
        let Some(doc) = self.document().cloned() else {
            return;
        };
        if doc.page_count() == 0 {
            return;
        }
        let visible_range = if !self.visible_pages.is_empty() {
            let start = self.visible_pages.start.min(doc.page_count() - 1);
            let end = self
                .visible_pages
                .end
                .saturating_sub(1)
                .min(doc.page_count() - 1);
            start..=end.max(start)
        } else if let Some(vis) = self.layout.visible_range(self.scroll_y, self.viewport.1, 0) {
            vis
        } else {
            0..=0
        };

        let overscan = overscan_for_scale(self.resolved_scale());
        let wide_start = visible_range.start().saturating_sub(overscan);
        let wide_end = (visible_range.end() + overscan).min(doc.page_count() - 1);

        let make_spec = |index: usize| -> Option<PageSpec> {
            let info = doc.pages().get(index)?;
            let scale = page_scale(&self.layout, doc.pages(), index)?;
            let size = (info.width, info.height);
            Some(PageSpec {
                index,
                size,
                scale: raster_scale(scale, self.device_scale, size),
            })
        };

        let required: Vec<PageSpec> = visible_range.clone().filter_map(make_spec).collect();
        let mut beyond: Vec<usize> = (wide_start..=wide_end)
            .filter(|idx| !visible_range.contains(idx))
            .collect();
        beyond.sort_by_key(|idx| {
            if *idx < *visible_range.start() {
                visible_range.start().saturating_sub(*idx)
            } else {
                idx.saturating_sub(*visible_range.end())
            }
        });
        let prefetch: Vec<PageSpec> = beyond.into_iter().filter_map(make_spec).collect();
        let plan = plan_frame(&required, &prefetch, FRAME_BUDGET_BYTES);

        let doc_gen = self.cache.doc_generation();
        let zoom_gen = self.cache.zoom_generation();
        let keys: Vec<RasterKey> = plan
            .iter()
            .map(|p| RasterKey::new(doc_gen, zoom_gen, p.index, p.scale))
            .collect();
        self.cache.pin(keys.iter().copied());

        for (planned, key) in plan.iter().zip(keys) {
            if self.cache.has_exact(planned.index, planned.scale) {
                self.cache.touch(key);
            } else {
                self.cache
                    .request_page(Arc::clone(&doc), planned.index, planned.scale);
            }
        }

        for page in visible_range {
            self.request_page_extract(Arc::clone(&doc), page);
        }
    }

    fn request_page_extract(&mut self, doc: Arc<PdfDocument>, page: usize) {
        if self.page_texts.contains_key(&page) && self.page_links.contains_key(&page) {
            return;
        }
        if let (Some(text), Some(links)) = (doc.cached_page_text(page), doc.cached_page_links(page))
        {
            if let Some(&info) = doc.pages().get(page)
                && !text.is_empty()
            {
                self.positioned_texts
                    .insert(page, build_positioned_text(&text, info));
            }
            self.page_texts.insert(page, text);
            self.page_links.insert(page, links);
            return;
        }
        if !self.extract_in_flight.insert(page) {
            return;
        }
        let generation = self.load_task.generation();
        let spawned = self.extracts.spawn_send("pica-pdf-extract", move || {
            let outcome = doc
                .page_links(page)
                .and_then(|links| doc.page_text(page).map(|text| (text, links)))
                .map_err(|err| err.to_string());
            ExtractMessage {
                generation,
                page,
                outcome,
            }
        });
        if spawned.is_err() {
            self.extract_in_flight.remove(&page);
        }
    }

    pub(super) fn page_text_for(&self, page: usize) -> Option<Arc<PageText>> {
        self.page_texts
            .get(&page)
            .cloned()
            .or_else(|| self.document()?.cached_page_text(page))
    }

    /// Returns cached Rune [`rune::PositionedText`] geometry for `page` (scaled automatically
    /// via `view_box`), enabling native drag-selection, copy, and AccessKit text runs.
    pub(crate) fn positioned_text_for(&self, page: usize) -> Option<rune::PositionedText> {
        if let Some(pt) = self.positioned_texts.get(&page) {
            return Some(pt.clone());
        }
        let doc = self.document()?;
        let info = *doc.pages().get(page)?;
        let text = self.page_text_for(page)?;
        if text.is_empty() {
            return None;
        }
        Some(build_positioned_text(&text, info))
    }

    pub(super) fn page_links_for(&self, page: usize) -> Option<Arc<[PdfLink]>> {
        self.page_links
            .get(&page)
            .cloned()
            .or_else(|| self.document()?.cached_page_links(page))
    }
}
