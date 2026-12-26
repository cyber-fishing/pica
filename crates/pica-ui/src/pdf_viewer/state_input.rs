use std::ops::Range;
use std::sync::Arc;

use pica_pdf::{LinkTarget, TextPosition, TextSelection};
use rune::{Key, KeyEvent, Shape, Tx};

use crate::i18n::{tr, tr_fmt};
use crate::theme::WorkbenchTheme;

use super::PAGE_GAP;
use super::layout::page_scale;
use super::state::{PdfAction, PdfKeyResult, PdfLinkRoute, PdfTabState, route_pdf_link};

impl PdfTabState {
    /// Selects all text on the current page.
    pub(crate) fn select_all_on_page(&mut self) -> bool {
        let page = self.current_page.saturating_sub(1);
        let text = self.page_text_for(page).or_else(|| {
            let doc = self.document()?;
            doc.page_text(page).ok()
        });
        let Some(text) = text.filter(|t| !t.is_empty()) else {
            return false;
        };
        self.page_texts.insert(page, Arc::clone(&text));
        self.selection = Some(TextSelection {
            anchor: TextPosition { page, caret: 0 },
            head: TextPosition {
                page,
                caret: text.len(),
            },
        });
        true
    }

    /// Clears the active text selection.
    pub(crate) fn clear_selection(&mut self) -> bool {
        self.selection.take().is_some()
    }

    /// Copies selected text into `tx` clipboard (when provided) and returns the copied string.
    pub(crate) fn copy_selection(&self, tx: Option<&mut Tx>) -> Option<String> {
        let copied = self.selected_text()?;
        if let Some(tx) = tx {
            tx.copy(copied.clone());
        }
        Some(copied)
    }

    /// Opens the in-PDF Find bar and focuses its input.
    pub(crate) fn open_find(&mut self, tx: Option<&mut Tx>) {
        if self.document().is_none() {
            return;
        }
        self.goto.close();
        self.find.open();
        if let Some(tx) = tx {
            tx.focus(self.find_input_key(), false);
        }
    }

    /// Closes the in-PDF Find bar and restores focus to the PDF viewer.
    pub(crate) fn close_find(&mut self, tx: Option<&mut Tx>) {
        self.find.close();
        if let Some(tx) = tx {
            tx.focus(self.root_key(), false);
        }
    }

    /// Restarts the Find search for the current query.
    pub(crate) fn trigger_find_search(&mut self) {
        if let Some(doc) = self.document().cloned() {
            self.find
                .start_search(doc, self.current_page.saturating_sub(1));
        }
    }

    /// Steps to the next (`forward == true`) or previous (`forward == false`) search match and
    /// scrolls it into view. Returns the 1-based destination page if a match was revealed.
    pub(crate) fn step_find(&mut self, forward: bool, tx: Option<&mut Tx>) -> Option<usize> {
        let (page, range) = if forward {
            self.find.next_match()?
        } else {
            self.find.prev_match()?
        };
        self.scroll_to_match(page, range, tx);
        Some(page + 1)
    }

    pub(super) fn scroll_to_match(
        &mut self,
        page: usize,
        range: Range<usize>,
        tx: Option<&mut Tx>,
    ) {
        let offset_pt = self
            .page_text_for(page)
            .and_then(|text| text.range_rects(range).first().copied())
            .map(|rect| (rect.y0 - 40.0).max(0.0));
        self.jump_to_page_at(page + 1, offset_pt, tx);
    }

    /// Opens the Go-to-Page dialog prefilled with `current_page`.
    pub(crate) fn open_goto(&mut self, tx: Option<&mut Tx>) {
        if self.page_count() == 0 {
            return;
        }
        self.goto.open(self.current_page);
        if let Some(tx) = tx {
            tx.focus(self.goto_input_key(), false);
        }
    }

    /// Closes the Go-to-Page dialog.
    pub(crate) fn close_goto(&mut self, tx: Option<&mut Tx>) {
        self.goto.close();
        if let Some(tx) = tx {
            tx.focus(self.root_key(), false);
        }
    }

    /// Validates and commits the Go-to-Page dialog; returns the 1-based target page on success.
    pub(crate) fn confirm_goto(&mut self, tx: Option<&mut Tx>) -> Option<usize> {
        let page = self.goto.validate(self.page_count())?;
        self.goto.close();
        self.jump_to_page_at(page, None, tx)
    }

    /// Activates a PDF link annotation, returning a host [`PdfAction`] when applicable.
    pub(crate) fn activate_link(
        &mut self,
        target: &LinkTarget,
        tx: Option<&mut Tx>,
    ) -> Option<PdfAction> {
        match route_pdf_link(target) {
            PdfLinkRoute::Internal { page, y } => {
                self.selection = None;
                let landed = self.jump_to_page_at(page, y, tx)?;
                Some(PdfAction::JumpedToPage(landed))
            }
            PdfLinkRoute::External(url) => Some(PdfAction::OpenExternalUrl(url)),
            PdfLinkRoute::Refused { uri, reason_key } => {
                let reason = tr(&reason_key);
                Some(PdfAction::ShowWarning(tr_fmt!(
                    "links.not_opened",
                    destination => uri.clone(),
                    reason => reason.clone()
                )))
            }
        }
    }

    /// Handles PDF viewer keyboard shortcuts (`Mod+F`, `Mod+=`/`-`/`0`/`9`, `Mod+C`, `Mod+A`,
    /// `PageUp`/`PageDown`/`Home`/`End`/`Escape`, and active Find / Go-to-Page keys).
    pub(crate) fn handle_key(&mut self, event: &KeyEvent, tx: &mut Tx) -> PdfKeyResult {
        if self.goto.is_open() {
            return match event.key {
                Key::Escape => {
                    self.close_goto(Some(tx));
                    PdfKeyResult::Handled
                }
                Key::Enter => {
                    if let Some(page) = self.confirm_goto(Some(tx)) {
                        PdfKeyResult::Action(PdfAction::JumpedToPage(page))
                    } else {
                        PdfKeyResult::Handled
                    }
                }
                _ => PdfKeyResult::Ignored,
            };
        }

        let primary = event.mods.primary() || event.mods.ctrl;
        if primary && !event.mods.alt {
            if let Some(ch) = key_ascii_char(&event.key) {
                match ch {
                    'f' => {
                        self.open_find(Some(tx));
                        return PdfKeyResult::Handled;
                    }
                    '=' | '+' => {
                        self.zoom_in(Some(tx));
                        return PdfKeyResult::Handled;
                    }
                    '-' => {
                        self.zoom_out(Some(tx));
                        return PdfKeyResult::Handled;
                    }
                    '0' => {
                        self.reset_zoom(Some(tx));
                        return PdfKeyResult::Handled;
                    }
                    '9' => {
                        self.fit_page(Some(tx));
                        return PdfKeyResult::Handled;
                    }
                    'c' => {
                        if let Some(copied) = self.copy_selection(Some(tx)) {
                            return PdfKeyResult::Action(PdfAction::CopyText(copied));
                        }
                        return PdfKeyResult::Ignored;
                    }
                    'a' => {
                        if self.select_all_on_page() {
                            return PdfKeyResult::Handled;
                        }
                        return PdfKeyResult::Ignored;
                    }
                    'g' if self.find.is_open() => {
                        if let Some(page) = self.step_find(!event.mods.shift, Some(tx)) {
                            return PdfKeyResult::Action(PdfAction::JumpedToPage(page));
                        }
                        return PdfKeyResult::Handled;
                    }
                    _ => {}
                }
            }
            if matches!(event.key, Key::Up | Key::Home) {
                self.scroll_y = 0.0;
                self.current_page = 1;
                tx.scroll_to_y(self.viewport_key(), 0.0);
                return PdfKeyResult::Handled;
            }
            if matches!(event.key, Key::Down | Key::End) {
                self.scroll_y = self.clamp_scroll_y(self.layout.content_height);
                self.current_page = self.page_count().max(1);
                tx.scroll_to_bottom_instant(self.viewport_key());
                return PdfKeyResult::Handled;
            }
        }

        match event.key {
            Key::Escape => {
                if self.find.is_open() {
                    self.close_find(Some(tx));
                    PdfKeyResult::Handled
                } else if self.clear_selection() {
                    PdfKeyResult::Handled
                } else {
                    PdfKeyResult::Ignored
                }
            }
            Key::PageUp => {
                self.sync_scroll_from_live();
                let step = (self.viewport.1 * 0.9).max(1.0);
                self.scroll_y = self.clamp_scroll_y(self.scroll_y - step);
                if let Some(page) = self.layout.page_at_center(self.scroll_y, self.viewport.1) {
                    self.current_page = page + 1;
                }
                tx.scroll_page(self.viewport_key(), -1);
                PdfKeyResult::Handled
            }
            Key::PageDown => {
                self.sync_scroll_from_live();
                let step = (self.viewport.1 * 0.9).max(1.0);
                self.scroll_y = self.clamp_scroll_y(self.scroll_y + step);
                if let Some(page) = self.layout.page_at_center(self.scroll_y, self.viewport.1) {
                    self.current_page = page + 1;
                }
                tx.scroll_page(self.viewport_key(), 1);
                PdfKeyResult::Handled
            }
            Key::Home => {
                self.scroll_y = 0.0;
                self.current_page = 1;
                tx.scroll_to_y(self.viewport_key(), 0.0);
                PdfKeyResult::Handled
            }
            Key::End => {
                self.scroll_y = self.clamp_scroll_y(self.layout.content_height);
                self.current_page = self.page_count().max(1);
                tx.scroll_to_bottom_instant(self.viewport_key());
                PdfKeyResult::Handled
            }
            Key::Enter if self.find.is_open() => {
                if let Some(page) = self.step_find(!event.mods.shift, Some(tx)) {
                    PdfKeyResult::Action(PdfAction::JumpedToPage(page))
                } else {
                    PdfKeyResult::Handled
                }
            }
            _ => PdfKeyResult::Ignored,
        }
    }

    pub(super) fn row_height(&self, index: usize) -> f32 {
        self.layout
            .pages
            .get(index)
            .map_or(842.0 + PAGE_GAP, |p| p.height.max(1.0) + PAGE_GAP)
    }

    pub(super) fn highlight_shape(&self, page: usize, theme: WorkbenchTheme) -> Shape {
        let mut shape = Shape::new();
        let Some(doc) = self.document() else {
            return shape;
        };
        let Some(scale) = page_scale(&self.layout, doc.pages(), page) else {
            return shape;
        };
        let Some(page_text) = self.page_text_for(page) else {
            return shape;
        };

        if let Some((first_ordinal, ranges)) = self.find.matches_on_page(page) {
            let active = self.find.active_index();
            for (offset, range) in ranges.iter().enumerate() {
                let color = if active == Some(first_ordinal + offset) {
                    theme.find_active
                } else {
                    theme.find_match
                };
                for rect in page_text.range_rects(range.clone()) {
                    shape = shape.rounded_rect(
                        [
                            rect.x0 * scale,
                            rect.y0 * scale,
                            rect.width().max(1.0) * scale,
                            rect.height().max(1.0) * scale,
                        ],
                        2.0,
                        color,
                    );
                }
            }
        }

        if let Some(range) = self
            .selection
            .and_then(|sel| sel.on_page(page, page_text.len()))
        {
            for rect in page_text.range_rects(range) {
                shape = shape.rounded_rect(
                    [
                        rect.x0 * scale,
                        rect.y0 * scale,
                        rect.width().max(1.0) * scale,
                        rect.height().max(1.0) * scale,
                    ],
                    2.0,
                    theme.selection,
                );
            }
        }

        shape
    }
}

fn key_ascii_char(key: &Key) -> Option<char> {
    match key {
        Key::Command(ch) => Some(ch.to_ascii_lowercase()),
        Key::Text(s) => {
            let mut chars = s.chars();
            let ch = chars.next()?;
            chars.next().is_none().then(|| ch.to_ascii_lowercase())
        }
        _ => None,
    }
}

pub(super) fn scoped_pdf_key(pane_key: Option<&str>, suffix: &str) -> String {
    match pane_key {
        Some(prefix) if !prefix.is_empty() => format!("{prefix}-{suffix}"),
        _ => suffix.to_owned(),
    }
}

pub(super) fn page_row_key(pane_key: Option<&str>, index: usize) -> String {
    scoped_pdf_key(pane_key, &format!("pdf-page-{index}"))
}
