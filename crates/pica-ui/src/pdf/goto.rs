//! The "go to page" prompt opened from the status bar.

use gpui::{App, Entity, SharedString, Window};

use super::PdfView;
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
