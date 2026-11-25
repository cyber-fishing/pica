//! Painting of the find bar.

use gpui::{
    Context, InteractiveElement, IntoElement, ParentElement, Render, StatefulInteractiveElement,
    Styled, Window, div, px,
};

use super::{FindBar, FindBarEvent};
use crate::i18n;
use crate::shell::widgets::toggle;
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
                        toggle("find-prev", "↑", false, &theme)
                            .on_click(cx.listener(|this, _, _, cx| this.previous(cx))),
                    )
                    .child(
                        toggle("find-next", "↓", false, &theme)
                            .on_click(cx.listener(|this, _, _, cx| this.next(cx))),
                    )
                    .child(
                        toggle("find-regex", ".*", options.regex, &theme).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.flip(|o| o.regex = !o.regex, cx);
                            },
                        )),
                    )
                    .child(
                        toggle("find-case", "Aa", options.case_sensitive, &theme).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.flip(|o| o.case_sensitive = !o.case_sensitive, cx);
                            }),
                        ),
                    )
                    .child(
                        toggle("find-word", "ab", options.whole_word, &theme).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.flip(|o| o.whole_word = !o.whole_word, cx);
                            }),
                        ),
                    )
                    .child(
                        toggle("find-close", "×", false, &theme)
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
                        toggle("find-replace", i18n::tr("find.replace"), false, &theme)
                            .on_click(cx.listener(|this, _, _, cx| this.replace(cx))),
                    )
                    .child(
                        toggle(
                            "find-replace-all",
                            i18n::tr("find.replace_all"),
                            false,
                            &theme,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.replace_all(cx))),
                    ),
            )
    }
}
