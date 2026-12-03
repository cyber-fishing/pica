//! A small action menu for commands that show a preview while highlighted.

use std::rc::Rc;

use gpui::{
    App, Div, InteractiveElement, ParentElement, Role, ScrollHandle, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Window, div, px,
};

use super::{Icon, test_target};
use crate::theme::Theme;

pub(crate) struct PreviewMenuItem {
    pub label: SharedString,
    pub heading: Option<SharedString>,
    pub enabled: bool,
    pub checked: bool,
}

pub(crate) fn preview_menu(
    label: SharedString,
    items: impl IntoIterator<Item = PreviewMenuItem>,
    active: Option<usize>,
    scroll: &ScrollHandle,
    hover: impl Fn(usize, bool, &mut Window, &mut App) + 'static,
    choose: impl Fn(usize, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Stateful<Div> {
    let theme = Theme::current(cx);
    let shell = theme.shell;
    let hover = Rc::new(hover);
    let choose = Rc::new(choose);
    let mut list = div()
        .id("preview-menu")
        .role(Role::Menu)
        .aria_label(label)
        .font_family(theme.ui_font.clone())
        .text_size(px(shell.ui_font_size))
        .text_color(shell.text)
        .bg(shell.surface)
        .border_1()
        .border_color(shell.border)
        .rounded(px(shell.radius_md))
        .shadow(shell.elevation())
        .p(px(shell.space_xs))
        .overflow_y_scroll()
        .track_scroll(scroll)
        .occlude();
    for (index, item) in items.into_iter().enumerate() {
        if let Some(heading) = item.heading {
            list = list.child(
                div()
                    .px(px(shell.space_sm))
                    .h(px(shell.row_height))
                    .flex()
                    .items_center()
                    .text_size(px(shell.ui_font_size_small))
                    .text_color(shell.text_muted)
                    .child(heading),
            );
        }
        let selected = active == Some(index);
        let mut row = div()
            .id(("preview-menu-item", index))
            .role(Role::MenuItem)
            .aria_label(item.label.clone())
            .aria_selected(selected)
            .min_h(px(shell.row_height))
            .px(px(shell.space_sm))
            .flex()
            .items_center()
            .gap(px(shell.gap))
            .rounded(px(shell.radius_sm))
            .child(div().flex_1().child(item.label));
        if item.checked {
            row = row.child(Icon::Check.element().size(shell.inline_icon_size));
        }
        if selected {
            row = row.bg(shell.row_active).aria_active_descendant();
        }
        if item.enabled {
            let hover = hover.clone();
            let choose = choose.clone();
            row = row
                .cursor_pointer()
                .on_hover(move |over, window, cx| hover(index, *over, window, cx))
                .on_click(move |_, window, cx| choose(index, window, cx));
        } else {
            row = row.text_color(shell.text_muted);
            row = row.role(Role::Label);
        }
        list = list.child(test_target(row));
    }
    list
}
