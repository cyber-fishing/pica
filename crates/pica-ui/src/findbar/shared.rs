//! The look and wording shared by the editor's find bar and a PDF's.

use gpui::{Div, IntoElement, ParentElement, Styled, div, px};

use crate::i18n;
use crate::theme::Theme;

/// The bar's container: chrome background, bottom border and padding. Rows
/// go inside it.
pub(crate) fn frame(theme: &Theme) -> Div {
    let shell = theme.shell;
    div()
        .flex()
        .flex_col()
        .gap(px(shell.gap))
        .p(px(shell.panel_padding))
        .bg(shell.chrome_background)
        .border_b_1()
        .border_color(shell.border)
        .text_size(px(shell.ui_font_size))
        .text_color(theme.text)
}

/// One horizontal row of fields and buttons.
pub(crate) fn row(theme: &Theme) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(theme.shell.gap))
}

/// The muted match counter next to the query field.
pub(crate) fn status_label(theme: &Theme, text: impl IntoElement) -> Div {
    div().text_color(theme.text_muted).child(text)
}

/// "No results", "n of total" or "total found"; `active` is one-based.
pub(crate) fn match_status(total: usize, active: Option<usize>) -> String {
    match (total, active) {
        (0, _) => i18n::tr("find.no_results").to_string(),
        (total, Some(active)) => i18n::text(
            "find.of_total",
            &[
                ("active".to_owned(), active.to_string()),
                ("total".to_owned(), total.to_string()),
            ],
            &format!("{active} of {total}"),
        )
        .to_string(),
        (total, None) => i18n::text(
            "find.found",
            &[("total".to_owned(), total.to_string())],
            &format!("{total} found"),
        )
        .to_string(),
    }
}
