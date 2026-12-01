//! Painting of the find bar.

use gpui::{Context, InteractiveElement, IntoElement, ParentElement, Render, Styled, Window, div};

use super::{CloseFind, FindBar, KEY_CONTEXT, shared};
use crate::components::{Button, Icon, Menu, icon_button};
use crate::i18n;
use crate::theme::Theme;

impl Render for FindBar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::current(cx);
        let (total, active) = self.counts(cx);
        let status = match (&self.error, self.searching) {
            (Some(error), _) => error.to_string(),
            (None, true) => i18n::tr("find.searching").to_string(),
            (None, false) => shared::match_status(total, active),
        };
        shared::frame(&theme)
            .key_context(KEY_CONTEXT)
            .on_action(cx.listener(|this, _: &CloseFind, _, cx| this.close(cx)))
            .child(
                shared::row(&theme)
                    .child(
                        div()
                            .flex_1()
                            .debug_selector(|| "find-query".into())
                            .child(self.query.clone()),
                    )
                    .child(shared::status_label(&theme, status))
                    .child(
                        icon_button("find-prev", Icon::ArrowUp, i18n::tr("find.previous"))
                            .on_click(cx.listener(|this, _, _, cx| this.previous(cx))),
                    )
                    .child(
                        icon_button("find-next", Icon::ArrowDown, i18n::tr("find.next"))
                            .on_click(cx.listener(|this, _, _, cx| this.next(cx))),
                    )
                    .child(self.options_control(cx))
                    .child(
                        icon_button("find-close", Icon::Close, i18n::tr("find.close"))
                            .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                    ),
            )
            .child(
                shared::row(&theme)
                    .child(
                        div()
                            .flex_1()
                            .debug_selector(|| "find-replacement".into())
                            .child(self.replacement.clone()),
                    )
                    .child(
                        icon_button(
                            "find-replace",
                            Icon::Replace,
                            i18n::tr("find.replace_tooltip"),
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.replace(cx))),
                    )
                    .child(
                        icon_button(
                            "find-replace-all",
                            Icon::ReplaceAll,
                            i18n::tr("find.replace_all_tooltip"),
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.replace_all(cx))),
                    ),
            )
    }
}

impl FindBar {
    fn options_control(&self, cx: &mut Context<Self>) -> Button {
        type Toggle = fn(&mut pica_editor::FindOptions);
        let bar = cx.weak_entity();
        let active = self.options.regex || self.options.case_sensitive || self.options.whole_word;
        icon_button("find-options", Icon::Settings, i18n::tr("find.options"))
            .selected(active)
            .dropdown_menu(move |_, cx| {
                let Ok(options) = bar.read_with(cx, |bar, _| bar.options) else {
                    return Menu::new();
                };
                let toggles: [(&str, bool, Toggle); 3] = [
                    ("find.regex", options.regex, |options| {
                        options.regex = !options.regex
                    }),
                    ("find.case", options.case_sensitive, |options| {
                        options.case_sensitive = !options.case_sensitive
                    }),
                    ("find.whole_word", options.whole_word, |options| {
                        options.whole_word = !options.whole_word
                    }),
                ];
                toggles
                    .into_iter()
                    .fold(Menu::new(), |menu, (label, checked, toggle)| {
                        let bar = bar.clone();
                        menu.checked_item(i18n::tr(label), checked, move |_, cx| {
                            let _ = bar.update(cx, |bar, cx| bar.flip(toggle, cx));
                        })
                    })
            })
    }
}
