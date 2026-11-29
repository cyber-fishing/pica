//! The initials circle an account control shows in place of its icon.

use gpui::{FontWeight, IntoElement, ParentElement as _, SharedString, Styled as _, div, px};

use crate::theme::ShellTheme;

/// The diameter of the circle: it fits inside an activity slot beside the
/// 20 px glyphs of the other activity items.
const DIAMETER: f32 = 24.0;

/// A filled accent circle with `initials` centred in it.
pub(super) fn initials_circle(shell: &ShellTheme, initials: SharedString) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .justify_center()
        .size(px(DIAMETER))
        .rounded_full()
        .bg(shell.accent)
        .text_color(shell.on_accent)
        .text_size(px(shell.ui_font_size_small))
        .font_weight(FontWeight::SEMIBOLD)
        .child(initials)
}
