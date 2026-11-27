//! Lazy loading of page text and links for the visible pages and the highlight
//! rectangles (selection and search matches) painted over a page.

use gpui::{App, Bounds, Entity, Pixels, point, px, size};
use pica_pdf::PageText;

use super::hit;
use super::{PdfView, Theme};

/// What a highlight rectangle marks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HighlightKind {
    Selection,
    Match,
    CurrentMatch,
}

/// A rectangle painted over a page, in window coordinates.
pub(super) struct Highlight {
    pub(super) bounds: Bounds<Pixels>,
    pub(super) kind: HighlightKind,
}

impl HighlightKind {
    pub(super) fn color(self, theme: &Theme) -> gpui::Hsla {
        match self {
            Self::Selection => theme.selection,
            Self::Match => theme.callout_warning.opacity(0.35),
            Self::CurrentMatch => theme.callout_warning.opacity(0.75),
        }
    }
}

impl PdfView {
    /// Starts background extraction for visible pages whose text or links are
    /// not cached yet; each completion repaints the view. A page that scrolled
    /// out of view drops its pending task, which cancels it, so fast
    /// scrolling never queues work for pages nobody sees.
    pub(super) fn load_visible_text(&mut self, view: &Entity<Self>, cx: &mut App) {
        let (Some(document), Some(visible)) = (
            self.document.clone(),
            self.layout
                .visible_range(self.scroll_top, self.viewport.1, 0),
        ) else {
            return;
        };
        self.text_requested
            .retain(|index, _| visible.contains(index));
        for index in visible {
            if (document.cached_page_text(index).is_some()
                && document.cached_page_links(index).is_some())
                || self.text_requested.contains_key(&index)
            {
                continue;
            }
            let document = document.clone();
            let weak = view.downgrade();
            let task = cx.spawn(async move |cx| {
                let outcome = cx
                    .background_executor()
                    .spawn(async move {
                        // Links are cheap and decide the cursor, so they go first.
                        let links = document.page_links(index);
                        document.page_text(index).and(links.map(|_| ()))
                    })
                    .await;
                weak.update(cx, |view, cx| {
                    view.text_requested.remove(&index);
                    if outcome.is_ok() {
                        view.resume_pending_press(cx);
                        cx.notify();
                    }
                })
                .ok();
            });
            self.text_requested.insert(index, task);
        }
    }

    /// Highlight rectangles of one painted page.
    pub(super) fn page_highlights(&self, index: usize, canvas: Bounds<Pixels>) -> Vec<Highlight> {
        let Some(document) = self.document.as_ref() else {
            return Vec::new();
        };
        let Some(text) = document.cached_page_text(index) else {
            return Vec::new();
        };
        let mut found = Vec::new();
        let mut add = |text: &PageText, range: std::ops::Range<usize>, kind: HighlightKind| {
            for rect in text.range_rects(range) {
                if let Some((x, y, width, height)) = hit::to_viewport(
                    &self.layout,
                    document.pages(),
                    self.page_origin_x,
                    self.scroll_top,
                    index,
                    rect,
                ) {
                    found.push(Highlight {
                        bounds: Bounds::new(
                            point(canvas.origin.x + px(x), canvas.origin.y + px(y)),
                            size(px(width), px(height)),
                        ),
                        kind,
                    });
                }
            }
        };
        if let Some(range) = self
            .find
            .as_ref()
            .and_then(|find| find.matches.on_page(index))
        {
            let (first, ranges) = range;
            let current = self.find.as_ref().and_then(|find| find.current);
            for (offset, range) in ranges.iter().enumerate() {
                let kind = if current == Some(first + offset) {
                    HighlightKind::CurrentMatch
                } else {
                    HighlightKind::Match
                };
                add(&text, range.clone(), kind);
            }
        }
        if let Some(range) = self
            .select
            .selection
            .and_then(|selection| selection.on_page(index, text.len()))
        {
            add(&text, range, HighlightKind::Selection);
        }
        found
    }
}
