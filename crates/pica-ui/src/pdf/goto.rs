//! The "go to page" prompt opened from the status bar.

use gpui::{App, Context, Entity, SharedString, Window};

use super::hit;
use super::{PdfEvent, PdfView};
use crate::components::PromptDialog;
use crate::i18n;

/// Parses a one-based page number, accepting surrounding whitespace.
fn parse_page(text: &str, count: usize) -> Option<usize> {
    text.trim()
        .parse::<usize>()
        .ok()
        .filter(|page| (1..=count).contains(page))
}

fn invalid(count: usize) -> SharedString {
    i18n::text(
        "pdf.goto_invalid",
        &[("count".to_owned(), count.to_string())],
        &format!("Enter a page from 1 to {count}"),
    )
}

impl PdfView {
    /// Scrolls a one-based page number to the viewport top. Numbers beyond the
    /// final page clamp to it; page zero is ignored.
    pub fn show_page(&mut self, page: usize, cx: &mut Context<Self>) {
        self.show_page_at(page, None, cx);
    }

    /// Scrolls to `offset` page points below the top of a one-based page
    /// (the top itself when `None`), clamping the page like [`Self::show_page`].
    pub(super) fn show_page_at(
        &mut self,
        page: usize,
        offset: Option<f32>,
        cx: &mut Context<Self>,
    ) {
        if page == 0 {
            return;
        }
        let requested = page - 1;
        let index = self
            .page_count()
            .map_or(requested, |count| requested.min(count - 1));
        self.requested_page = Some(index);
        self.requested_offset = offset
            .filter(|offset| offset.is_finite())
            .unwrap_or(0.0)
            .max(0.0);
        if self.page_count().is_some() {
            self.current_page = index;
            self.scroll_top = self.clamp_scroll(self.page_offset_top(index));
        }
        cx.emit(PdfEvent::Changed);
        cx.notify();
    }

    /// The scroll offset that puts the requested spot of `page` at the top.
    pub(super) fn page_offset_top(&self, page: usize) -> f32 {
        let top = self.layout.page_top(page).unwrap_or(0.0);
        // Pages share a width but not a size, so the page's own scale applies.
        let scale = self
            .document
            .as_ref()
            .and_then(|document| hit::page_scale(&self.layout, document.pages(), page));
        top + self.requested_offset * scale.unwrap_or(1.0)
    }
}

/// Asks for a page of `pdf` and scrolls there. Does nothing before the
/// document has loaded.
pub(crate) fn prompt_page(pdf: &Entity<PdfView>, window: &mut Window, cx: &mut App) {
    let Some((current, count)) = pdf.read(cx).current_page().zip(pdf.read(cx).page_count()) else {
        return;
    };
    let target = pdf.clone();
    PromptDialog::new(i18n::tr("pdf.goto_title"))
        .label(i18n::text(
            "pdf.goto_label",
            &[("count".to_owned(), count.to_string())],
            &format!("Page (1–{count})"),
        ))
        .confirm_label(i18n::tr("pdf.goto_confirm"))
        .value(current.to_string())
        .validate(move |text, _| {
            parse_page(text, count)
                .map(|_| ())
                .ok_or_else(|| invalid(count))
        })
        .open(window, cx, move |text, _, cx| {
            let page = parse_page(text, count).ok_or_else(|| invalid(count))?;
            target.update(cx, |view, cx| view.show_page(page, cx));
            Ok(())
        });
}

#[cfg(test)]
mod tests {
    use super::parse_page;

    #[test]
    fn pages_are_validated_against_the_document() {
        assert_eq!(parse_page("3", 5), Some(3));
        assert_eq!(parse_page(" 5 ", 5), Some(5));
        assert_eq!(parse_page("1", 5), Some(1));
        assert_eq!(parse_page("0", 5), None);
        assert_eq!(parse_page("6", 5), None);
        assert_eq!(parse_page("-1", 5), None);
        assert_eq!(parse_page("", 5), None);
        assert_eq!(parse_page("第3页", 5), None);
        assert_eq!(parse_page("3️⃣", 5), None);
    }
}
