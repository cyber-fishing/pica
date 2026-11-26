//! The frame of a command palette: a dimmed backdrop over the whole window
//! with a panel near its top. Clicking the backdrop dismisses the palette;
//! clicking the panel does not. The caller supplies the contents and decides
//! what dismissing means.

use std::rc::Rc;

use gpui::{
    AnyElement, App, InteractiveElement as _, IntoElement, MouseButton, ParentElement, RenderOnce,
    Styled as _, Window, div, px,
};

use crate::theme::Theme;

type DismissHandler = Rc<dyn Fn(&mut Window, &mut App)>;

/// A palette panel over a dimmed backdrop; fill it with [`ParentElement`].
#[derive(IntoElement)]
pub struct Palette {
    on_dismiss: DismissHandler,
    children: Vec<AnyElement>,
}

impl Palette {
    /// A palette whose backdrop runs `on_dismiss` when clicked.
    #[must_use]
    pub fn new(on_dismiss: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        Self {
            on_dismiss: Rc::new(on_dismiss),
            children: Vec::new(),
        }
    }
}

impl ParentElement for Palette {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for Palette {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let shell = Theme::current(cx).shell;
        let dismiss = self.on_dismiss;
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .pt(px(shell.space_xl * 3.0))
            .bg(shell.overlay)
            .occlude()
            .on_mouse_down(MouseButton::Left, move |_, window, cx| dismiss(window, cx))
            .child(
                div()
                    .w(px(shell.dialog_width * 1.25))
                    .max_w_full()
                    .flex()
                    .flex_col()
                    .gap(px(shell.gap))
                    .p(px(shell.panel_padding))
                    .rounded(px(shell.radius_lg))
                    .border_1()
                    .border_color(shell.border)
                    .bg(shell.surface)
                    .text_size(px(shell.ui_font_size))
                    .text_color(shell.text)
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .children(self.children),
            )
    }
}
