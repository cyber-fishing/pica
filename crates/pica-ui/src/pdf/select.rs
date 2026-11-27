//! Text selection in a [`PdfView`]: drag, word and line selection, copy and
//! select-all. The selection is stored in page coordinates (page and
//! character caret), so zoom and relayout never invalidate it.

use std::sync::Arc;

use gpui::{ClipboardItem, Context, MouseMoveEvent};
use pica_pdf::{PageText, TextPosition, TextSelection};

use super::PdfView;
use super::hit::{self, PagePoint};

/// Largest scroll step per pointer move while dragging past the edge.
const MAX_AUTO_SCROLL: f32 = 48.0;

/// Selection state of one view.
#[derive(Default)]
pub(super) struct SelectState {
    pub(super) selection: Option<TextSelection>,
    dragging: bool,
    over_text: bool,
    /// The last pointer position over the canvas, for extending a selection
    /// when the content scrolls under a held button.
    pointer: (f32, f32),
    /// A press on a page whose text had not arrived yet.
    pending_press: Option<((f32, f32), usize)>,
}

impl SelectState {
    pub(super) fn is_dragging(&self) -> bool {
        self.dragging
    }

    /// Whether the pointer is over text, for the I-beam cursor.
    pub(super) fn is_over_text(&self) -> bool {
        self.over_text
    }

    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    /// Forgets a press that was waiting for text; called on release.
    pub(super) fn cancel_pending(&mut self) {
        self.pending_press = None;
    }
}

impl PdfView {
    /// The page point under `local` together with that page's text, once the
    /// text is extracted.
    fn text_hit(&self, local: (f32, f32)) -> Option<(PagePoint, Arc<PageText>)> {
        let document = self.document.as_ref()?;
        let hit = hit::locate(
            &self.layout,
            document.pages(),
            self.page_origin_x,
            self.scroll_top,
            local,
        )?;
        Some((hit, document.cached_page_text(hit.page)?))
    }

    /// Starts a selection at a press: a caret for a single click, the word
    /// for a double click and the line for a triple click. A press away from
    /// any text clears the selection.
    pub(super) fn begin_selection(
        &mut self,
        local: (f32, f32),
        click_count: usize,
        cx: &mut Context<Self>,
    ) {
        let Some((hit, text)) = self.text_hit(local) else {
            let awaiting_text = self.document.as_ref().is_some_and(|document| {
                hit::locate(
                    &self.layout,
                    document.pages(),
                    self.page_origin_x,
                    self.scroll_top,
                    local,
                )
                .is_some_and(|hit| document.cached_page_text(hit.page).is_none())
            });
            self.select.clear();
            if awaiting_text {
                self.select.pending_press = Some((local, click_count));
            }
            cx.notify();
            return;
        };
        let at = |caret| TextPosition {
            page: hit.page,
            caret,
        };
        let range = match click_count {
            0 | 1 => text.caret_at(hit.point).map(|caret| caret..caret),
            2 => text.char_at(hit.point).map(|index| text.word_range(index)),
            _ => text.char_at(hit.point).map(|index| text.line_range(index)),
        };
        self.select.selection = range.map(|range| TextSelection {
            anchor: at(range.start),
            head: at(range.end),
        });
        // Word and line selections are final; only a single press drags.
        self.select.dragging = click_count <= 1 && self.select.selection.is_some();
        cx.notify();
    }

    /// Extends a running selection, or updates the I-beam for a pointer that
    /// merely hovers the canvas.
    pub(super) fn track_pointer(
        &mut self,
        event: &MouseMoveEvent,
        hovered: bool,
        cx: &mut Context<Self>,
    ) {
        let local = self.local(event.position);
        if self.select.dragging {
            if !event.dragging() {
                self.end_selection(cx);
                return;
            }
            self.select.pointer = local;
            self.auto_scroll_towards(local, cx);
            self.extend_selection(local, cx);
            return;
        }
        self.track_link_hover(local, hovered, cx);
        let over = hovered
            && self.bars().hit(local).is_none()
            && self
                .text_hit(local)
                .is_some_and(|(hit, text)| text.contains(hit.point));
        if over != self.select.over_text {
            self.select.over_text = over;
            cx.notify();
        }
    }

    /// Moves the head of the selection to the text under `local`.
    pub(super) fn extend_selection(&mut self, local: (f32, f32), cx: &mut Context<Self>) {
        if let (Some((hit, text)), Some(selection)) =
            (self.text_hit(local), self.select.selection.as_mut())
            && let Some(caret) = text.caret_at(hit.point)
        {
            selection.head = TextPosition {
                page: hit.page,
                caret,
            };
            cx.notify();
        }
    }

    /// Scrolls while a drag is held beyond the top or bottom edge, faster
    /// the further out the pointer is. It runs per pointer move.
    fn auto_scroll_towards(&mut self, local: (f32, f32), cx: &mut Context<Self>) {
        let overshoot = if local.1 < 0.0 {
            local.1
        } else {
            (local.1 - self.viewport.1).max(0.0)
        };
        if overshoot != 0.0 {
            let step = overshoot.clamp(-MAX_AUTO_SCROLL, MAX_AUTO_SCROLL);
            self.scroll_by_to((self.scroll_x, self.scroll_top + step), cx);
        }
    }

    /// After the content scrolled under a held button (wheel), the selection
    /// follows the pointer's new position.
    pub(super) fn follow_scroll(&mut self, cx: &mut Context<Self>) {
        if self.select.dragging {
            self.extend_selection(self.select.pointer, cx);
        }
    }

    /// Replays a press that arrived before its page's text, once it has.
    pub(super) fn resume_pending_press(&mut self, cx: &mut Context<Self>) {
        if let Some((local, clicks)) = self.select.pending_press.take() {
            self.begin_selection(local, clicks, cx);
        }
    }

    /// Ends a drag; a press without movement leaves no selection behind.
    pub(super) fn end_selection(&mut self, cx: &mut Context<Self>) {
        self.select.cancel_pending();
        if !self.select.dragging {
            return;
        }
        self.select.dragging = false;
        if self.select.selection.is_some_and(|s| s.is_empty()) {
            self.select.selection = None;
        }
        cx.notify();
    }

    /// Selects all text of the page at the viewport centre.
    pub(super) fn select_all_on_page(&mut self, cx: &mut Context<Self>) {
        let page = self.current_page;
        let Some(len) = self
            .document
            .as_ref()
            .and_then(|document| document.cached_page_text(page))
            .map(|text| text.len())
            .filter(|&len| len > 0)
        else {
            return;
        };
        self.select.selection = Some(TextSelection {
            anchor: TextPosition { page, caret: 0 },
            head: TextPosition { page, caret: len },
        });
        cx.notify();
    }

    /// Copies the selected text to the clipboard. Pages the selection spans
    /// are extracted on the background executor first.
    pub(super) fn copy_selection(&self, cx: &mut Context<Self>) {
        let (Some(selection), Some(document)) = (self.select.selection, self.document.clone())
        else {
            return;
        };
        if selection.is_empty() {
            return;
        }
        cx.spawn(async move |_, cx| {
            let text = cx
                .background_executor()
                .spawn(async move { document.selection_text(&selection) })
                .await;
            if let Ok(text) = text
                && !text.is_empty()
            {
                cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string(text)));
            }
        })
        .detach();
    }

    /// The selected text, extracting uncached pages on the calling thread;
    /// for integration tests.
    #[must_use]
    pub fn selected_text(&self) -> Option<String> {
        let selection = self.select.selection.filter(|s| !s.is_empty())?;
        self.document.as_ref()?.selection_text(&selection).ok()
    }
}

impl PdfView {
    /// Window coordinates of a point on a zero-based page given in PDF
    /// points, primarily for integration tests.
    #[must_use]
    pub fn window_point_of(&self, page: usize, point: (f32, f32)) -> Option<(f32, f32)> {
        let document = self.document.as_ref()?;
        let rect = pica_pdf::TextRect {
            x0: point.0,
            y0: point.1,
            x1: point.0,
            y1: point.1,
        };
        let (x, y, _, _) = hit::to_viewport(
            &self.layout,
            document.pages(),
            self.page_origin_x,
            self.scroll_top,
            page,
            rect,
        )?;
        Some((self.bounds_origin.0 + x, self.bounds_origin.1 + y))
    }
}

impl PdfView {
    /// Window rectangles `(x, y, width, height)` of the highlights on a
    /// page, primarily for integration tests.
    #[must_use]
    pub fn highlight_rects(&self, page: usize) -> Vec<(f32, f32, f32, f32)> {
        self.page_highlights(page, gpui::Bounds::default())
            .into_iter()
            .map(|h| {
                (
                    f32::from(h.bounds.origin.x),
                    f32::from(h.bounds.origin.y),
                    f32::from(h.bounds.size.width),
                    f32::from(h.bounds.size.height),
                )
            })
            .collect()
    }
}
