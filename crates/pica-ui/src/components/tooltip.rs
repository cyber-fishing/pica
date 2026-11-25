//! Hover tooltips for any interactive element.

use gpui::{AnyView, App, SharedString, Window};
use gpui_kit::component::tooltip::Tooltip;

/// A tooltip builder for `InteractiveElement::tooltip`:
///
/// ```ignore
/// div().id("save").tooltip(components::tooltip("Save"))
/// ```
pub fn tooltip(
    text: impl Into<SharedString>,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text: SharedString = text.into();
    move |window, cx| Tooltip::new(text.clone()).build(window, cx)
}
