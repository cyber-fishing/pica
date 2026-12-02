//! A dialog whose body is a view of the caller's own, such as a sign-in code.
//!
//! The view draws its own controls and re-renders as its state changes, so the
//! dialog itself carries no footer. Enter does nothing here: the view decides
//! what confirms.

use std::rc::Rc;

use gpui::{
    AnyView, App, IntoElement as _, ParentElement as _, SharedString, Styled as _, Window, div, px,
};
use gpui_kit::component::WindowExt as _;

use crate::theme::Theme;

use super::{Button, Icon, close_dialog};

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
    open_sized_content_dialog(window, cx, title, content, None, None, on_dismiss);
}

/// Sets the reading width and optionally adds a localized header close action.
pub(crate) fn open_sized_content_dialog(
    window: &mut Window,
    cx: &mut App,
    title: impl Into<SharedString>,
    content: AnyView,
    max_width: Option<f32>,
    close_label: Option<SharedString>,
    on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
) {
    open_guarded_content_dialog(
        window,
        cx,
        title,
        content,
        max_width,
        close_label,
        move |window, cx| {
            on_dismiss(window, cx);
            true
        },
    );
}

/// Opens a content dialog whose controller decides whether dismissal is allowed.
pub(crate) fn open_guarded_content_dialog(
    window: &mut Window,
    cx: &mut App,
    title: impl Into<SharedString>,
    content: AnyView,
    max_width: Option<f32>,
    close_label: Option<SharedString>,
    can_dismiss: impl Fn(&mut Window, &mut App) -> bool + 'static,
) {
    let title: SharedString = title.into();
    let can_dismiss = Rc::new(can_dismiss);
    window.open_dialog(cx, move |dialog, window, cx| {
        let shell = Theme::current(cx).shell;
        let can_dismiss = Rc::clone(&can_dismiss);
        let title = if let Some(label) = close_label.clone() {
            let dismiss = Rc::clone(&can_dismiss);
            div()
                .flex()
                .w_full()
                .items_center()
                .gap(px(shell.space_sm))
                .child(div().flex_1().min_w_0().truncate().child(title.clone()))
                .child(
                    Button::new("content-dialog-close")
                        .icon(Icon::Close)
                        .inline_icon()
                        .ghost()
                        .tooltip(label)
                        .on_click(move |_, window, cx| {
                            if dismiss(window, cx) {
                                close_dialog(window, cx);
                            }
                        }),
                )
                .into_any_element()
        } else {
            title.clone().into_any_element()
        };
        dialog
            .title(title)
            .w(px(max_width.unwrap_or(shell.dialog_width).min(
                (f32::from(window.viewport_size().width) - 32.).max(1.),
            )))
            .close_button(false)
            .child(content.clone())
            .on_ok(|_, _, _| false)
            .on_cancel(move |_, window, cx| can_dismiss(window, cx))
    });
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use gpui::{
        AppContext as _, Context, IntoElement, KeyDownEvent, KeyUpEvent, Keystroke, Modifiers,
        Render, TestAppContext, point, size,
    };

    use super::*;

    struct Content;

    impl Render for Content {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().child("Publish")
        }
    }

    #[gpui::test]
    fn a_busy_dialog_stays_open_on_escape_and_backdrop_press(cx: &mut TestAppContext) {
        cx.update(|cx| {
            super::super::init(cx);
            Theme::dark().install(cx);
        });
        let content = cx.new(|_| Content);
        let root = content.clone();
        let (_, visual) =
            cx.add_window_view(move |window, cx| super::super::window_root(root, window, cx));
        visual.simulate_resize(size(px(620.), px(420.)));
        let busy = Rc::new(Cell::new(true));
        let guard = Rc::clone(&busy);
        visual.update(|window, cx| {
            open_guarded_content_dialog(
                window,
                cx,
                "Publish website",
                content.into(),
                Some(320.),
                None,
                move |_, _| !guard.get(),
            );
            window.draw(cx).clear(cx);
        });
        let escape = |visual: &mut gpui::VisualTestContext| {
            let keystroke = Keystroke::parse("escape").expect("key");
            visual.simulate_event(KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: false,
                prefer_character_input: false,
            });
            visual.simulate_event(KeyUpEvent { keystroke });
            visual.run_until_parked();
        };
        escape(visual);
        assert!(visual.update(super::super::has_dialog));
        visual.simulate_click(point(px(20.), px(300.)), Modifiers::default());
        visual.run_until_parked();
        assert!(visual.update(super::super::has_dialog));
        busy.set(false);
        escape(visual);
        assert!(!visual.update(super::super::has_dialog));
    }
}
