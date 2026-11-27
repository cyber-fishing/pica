//! The find bar of a [`PdfView`], styled like the editor's.

use gpui::{Context, InteractiveElement, IntoElement, ParentElement, Styled, div};

use super::PdfView;
use super::find::PdfFind;
use crate::components::{Icon, icon_button};
use crate::findbar::shared;
use crate::i18n;
use crate::theme::Theme;

fn status(find: &PdfFind, page_count: usize) -> String {
    let total = find.matches.total();
    let found = if total == 0 && find.running {
        String::new()
    } else {
        shared::match_status(total, find.current.map(|current| current + 1))
    };
    if !find.running {
        return found;
    }
    let progress = i18n::text(
        "pdf_find.searching",
        &[
            ("done".to_owned(), find.searched.to_string()),
            ("pages".to_owned(), page_count.to_string()),
        ],
        &format!("Searching {} / {page_count}", find.searched),
    );
    if found.is_empty() {
        progress.to_string()
    } else {
        format!("{found} · {progress}")
    }
}

impl PdfView {
    /// The bar, when open.
    pub(super) fn find_bar(&self, cx: &Context<Self>) -> Option<impl IntoElement> {
        let find = self.find.as_ref()?;
        let theme = Theme::current(cx);
        let status = status(find, self.page_count().unwrap_or(0));
        Some(
            shared::frame(&theme).child(
                shared::row(&theme)
                    .child(
                        div()
                            .flex_1()
                            .debug_selector(|| "pdf-find-query".into())
                            .child(find.input.clone()),
                    )
                    .child(shared::status_label(&theme, status))
                    .child(
                        icon_button("pdf-find-prev", Icon::ArrowUp, i18n::tr("find.previous"))
                            .on_click(cx.listener(|this, _, _, cx| this.step_match(-1, cx))),
                    )
                    .child(
                        icon_button("pdf-find-next", Icon::ArrowDown, i18n::tr("find.next"))
                            .on_click(cx.listener(|this, _, _, cx| this.step_match(1, cx))),
                    )
                    .child(
                        icon_button("pdf-find-close", Icon::Close, i18n::tr("find.close"))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.close_find(window, cx)),
                            ),
                    ),
            ),
        )
    }
}
