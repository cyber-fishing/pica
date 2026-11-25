//! Painting of the find bar.

use gpui::{
    Context, InteractiveElement, IntoElement, ParentElement, Render, Styled, Window, div, px,
};

use super::{FindBar, FindBarEvent};
use crate::components::{Icon, icon_button};
use crate::i18n;
use crate::theme::Theme;

impl Render for FindBar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::current(cx);
        let shell = theme.shell;
        let options = self.options;
        let (total, active) = self.counts(cx);
        let status = match (&self.error, total, active) {
            (Some(error), _, _) => error.to_string(),
            (None, 0, _) => i18n::tr("find.no_results").to_string(),
            (None, total, Some(active)) => i18n::text(
                "find.of_total",
                &[
                    ("active".to_owned(), active.to_string()),
                    ("total".to_owned(), total.to_string()),
                ],
                &format!("{active} of {total}"),
            )
            .to_string(),
            (None, total, None) => i18n::text(
                "find.found",
                &[("total".to_owned(), total.to_string())],
                &format!("{total} found"),
            )
            .to_string(),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(shell.gap))
            .p(px(shell.panel_padding))
            .bg(shell.chrome_background)
            .border_b_1()
            .border_color(shell.border)
            .text_size(px(shell.ui_font_size))
            .text_color(theme.text)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(shell.gap))
                    .child(
                        div()
                            .flex_1()
                            .debug_selector(|| "find-query".into())
                            .child(self.query.clone()),
                    )
                    .child(div().text_color(theme.text_muted).child(status))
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
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(FindBarEvent::Close))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(shell.gap))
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
