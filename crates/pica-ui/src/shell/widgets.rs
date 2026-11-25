//! Small stateless building blocks shared by shell and sidebar chrome.

use gpui::{Styled, div, px};

use crate::theme::Theme;

/// The unsaved-changes dot.
pub(crate) fn dirty_dot(theme: &Theme) -> gpui::Div {
    let shell = theme.shell;
    div()
        .flex_none()
        .size(px(shell.dot_size))
        .rounded_full()
        .bg(shell.dirty_dot)
}
