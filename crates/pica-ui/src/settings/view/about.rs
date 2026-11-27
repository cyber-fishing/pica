//! The About page, the status page entry, the planned-preferences list of
//! categories without controls, and the empty search result.

use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, SharedString, Styled, div,
    px,
};

use super::SettingsPanel;
use super::guidance::{BuildInfo, STATUS_PAGE_URL};
use crate::components::{Button, ButtonKind};
use crate::i18n;
use crate::theme::Theme;

impl SettingsPanel {
    /// Opens the maintained capability list through the same URL policy links
    /// in notes use; a URL the policy refuses is never handed to the platform.
    pub fn open_status_page(&mut self, cx: &mut Context<Self>) -> bool {
        if pica_markdown::is_safe_url(STATUS_PAGE_URL, false) {
            cx.open_url(STATUS_PAGE_URL);
            true
        } else {
            false
        }
    }

    /// Empties the search field so every category is listed again.
    pub fn clear_search(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        self.search
            .update(cx, |search, cx| search.set_text(String::new(), window, cx));
        self.set_query(String::new(), cx);
    }

    pub(super) fn about_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let shell = Theme::current(cx).shell;
        let build = BuildInfo::current();
        let fact = |label: SharedString, value: String| {
            div()
                .debug_selector({
                    let value = value.clone();
                    move || format!("settings-about:{value}")
                })
                .flex()
                .gap(px(shell.space_sm))
                .child(div().w(px(shell.sidebar_width / 2.0)).child(label))
                .child(div().text_color(shell.text_muted).child(value))
        };
        let muted = |text: SharedString| {
            div()
                .debug_selector({
                    let text = text.clone();
                    move || format!("settings-about:{text}")
                })
                .text_size(px(shell.ui_font_size_small))
                .text_color(shell.text_muted)
                .child(text)
        };
        div()
            .flex()
            .flex_col()
            .gap(px(shell.space_md))
            .child(
                div()
                    .text_color(shell.text_muted)
                    .child(i18n::tr("settings.about")),
            )
            .child(fact(
                i18n::tr("settings.about_version"),
                build.version.to_owned(),
            ))
            .child(fact(i18n::tr("settings.about_platform"), build.platform()))
            .child(muted(i18n::tr("settings.about_status")))
            .child(
                div().child(
                    Button::new("settings-status-page")
                        .label(i18n::tr("settings.about_status_page"))
                        .kind(ButtonKind::Secondary)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_status_page(cx);
                        })),
                ),
            )
            .into_any_element()
    }
}
