//! Small stateless building blocks of the chrome: list rows and toggles.

use gpui::{
    CursorStyle, ElementId, InteractiveElement, ParentElement, SharedString, Styled, div, px,
};

use crate::theme::Theme;

/// The base of a clickable list row: full width, fixed height, hover tint, and
/// the active tint when `active`. The caller adds children and `on_click`.
pub(crate) fn list_row(
    id: impl Into<ElementId>,
    theme: &Theme,
    active: bool,
) -> gpui::Stateful<gpui::Div> {
    let shell = theme.shell;
    let row = div()
        .id(id)
        .flex()
        .flex_row()
        .items_center()
        .w_full()
        .h(px(shell.row_height))
        .px(px(shell.panel_padding))
        .gap(px(shell.gap))
        .cursor(CursorStyle::PointingHand)
        .text_size(px(shell.ui_font_size))
        .text_color(theme.text)
        .overflow_hidden();
    if active {
        row.bg(shell.row_active)
    } else {
        row.hover(|style| style.bg(shell.row_hover))
    }
}

/// A small labelled toggle button (regex, case, whole word, Live/Source).
pub(crate) fn toggle(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    on: bool,
    theme: &Theme,
) -> gpui::Stateful<gpui::Div> {
    let shell = theme.shell;
    let button = div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .px(px(shell.gap))
        .h(px(shell.row_height))
        .rounded(px(theme.corner_radius))
        .cursor(CursorStyle::PointingHand)
        .text_size(px(shell.ui_font_size))
        .child(label.into());
    if on {
        button.bg(shell.row_active).text_color(theme.text)
    } else {
        button
            .text_color(theme.text_muted)
            .hover(|style| style.bg(shell.row_hover))
    }
}

/// The unsaved-changes dot.
pub(crate) fn dirty_dot(theme: &Theme) -> gpui::Div {
    let shell = theme.shell;
    div()
        .flex_none()
        .size(px(shell.dot_size))
        .rounded_full()
        .bg(shell.dirty_dot)
}
