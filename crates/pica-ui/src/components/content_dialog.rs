//! A dialog whose body is a view of the caller's own, such as a sign-in code.
//!
//! The view draws its own controls and re-renders as its state changes, so the
//! dialog itself carries no footer. Enter does nothing here: the view decides
//! what confirms.

use std::rc::Rc;

use gpui::{AnyView, App, ParentElement as _, SharedString, Window, px};
use gpui_kit::component::WindowExt as _;

use crate::theme::Theme;

/// Opens a dialog titled `title` whose body is `content`. Escape, the backdrop
/// and Cancel run `on_dismiss` and then close the dialog; the caller closes it
/// itself with [`super::close_dialog`] when its work is done.
pub fn open_content_dialog(
    window: &mut Window,
    cx: &mut App,
    title: impl Into<SharedString>,
    content: AnyView,
    on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
) {
    let title: SharedString = title.into();
    let on_dismiss = Rc::new(on_dismiss);
    window.open_dialog(cx, move |dialog, _, cx| {
        let shell = Theme::current(cx).shell;
        let on_dismiss = Rc::clone(&on_dismiss);
        dialog
            .title(title.clone())
            .w(px(shell.dialog_width))
            .close_button(false)
            .child(content.clone())
            .on_ok(|_, _, _| false)
            .on_cancel(move |_, window, cx| {
                on_dismiss(window, cx);
                true
            })
    });
}
