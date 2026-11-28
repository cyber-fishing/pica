//! Painting of the find bar.

use gpui::{Context, InteractiveElement, IntoElement, ParentElement, Render, Styled, Window, div};

use super::{FindBar, shared};
use crate::components::{Icon, icon_button};
use crate::i18n;
use crate::theme::Theme;

impl Render for FindBar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::current(cx);
        let options = self.options;
        let (total, active) = self.counts(cx);
        let status = match (&self.error, self.searching) {
            (Some(error), _) => error.to_string(),
            (None, true) => i18n::tr("find.searching").to_string(),
            (None, false) => shared::match_status(total, active),
        };
        shared::frame(&theme)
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
                    .child(
                        icon_button("find-regex", Icon::Regex, i18n::tr("find.regex"))
                            .selected(options.regex)
                            .toggled(options.regex)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.flip(|o| o.regex = !o.regex, cx);
                            })),
                    )
                    .child(
                        icon_button("find-case", Icon::CaseSensitive, i18n::tr("find.case"))
                            .selected(options.case_sensitive)
                            .toggled(options.case_sensitive)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.flip(|o| o.case_sensitive = !o.case_sensitive, cx);
                            })),
                    )
                    .child(
                        icon_button("find-word", Icon::WholeWord, i18n::tr("find.whole_word"))
                            .selected(options.whole_word)
                            .toggled(options.whole_word)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.flip(|o| o.whole_word = !o.whole_word, cx);
                            })),
                    )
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
