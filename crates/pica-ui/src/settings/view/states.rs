//! The empty states of the settings page: a category whose preferences are
//! not built yet, and a search that matches nothing.

use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, px,
};

use super::{SettingsPanel, SettingsSection};
use crate::components::Button;
use crate::i18n;
use crate::theme::{ShellTheme, Theme};

/// The status and scope lines under a category's title.
pub(super) fn guidance_lines(
    section: SettingsSection,
    shell: &ShellTheme,
) -> impl Iterator<Item = gpui::Div> {
    let (size, color) = (px(shell.ui_font_size_small), shell.text_muted);
    section
        .state()
        .into_iter()
        .chain(section.scope())
        .map(move |line| {
            div()
                .debug_selector({
                    let line = line.clone();
                    move || format!("settings-guidance:{line}")
                })
                .text_size(size)
                .text_color(color)
                .child(line)
        })
}

impl SettingsPanel {
    /// Editor capabilities that were incorrectly presented as planned work.
    /// They are real product features, not switches or formatting-rule fields.
    pub(super) fn editor_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let shell = Theme::current(cx).shell;
        let items = [
            i18n::tr("settings.editor_code_available"),
            i18n::tr("settings.editor_format_available"),
        ];
        div()
            .id("settings-editor-capabilities")
            .role(gpui::Role::List)
            .aria_label(i18n::tr("settings.editor_available_title"))
            .flex()
            .flex_col()
            .gap(px(shell.space_sm))
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(i18n::tr("settings.editor_available_title")),
            )
            .children(items.into_iter().enumerate().map(|(index, item)| {
                div()
                    .id(("settings-editor-capability", index))
                    .debug_selector({
                        let item = item.clone();
                        move || format!("settings-editor-capability:{item}")
                    })
                    .role(gpui::Role::ListItem)
                    .child(SharedString::from(format!("• {item}")))
            }))
            .child(
                div()
                    .text_size(px(shell.ui_font_size_small))
                    .text_color(shell.text_muted)
                    .child(i18n::tr("settings.editor_preferences_note")),
            )
            .into_any_element()
    }

    /// The honest empty state of a category whose preferences are not built.
    pub(super) fn planned_section(
        &self,
        section: SettingsSection,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let shell = Theme::current(cx).shell;
        let items = section.planned().unwrap_or_default();
        div()
            .id("settings-planned")
            .role(gpui::Role::List)
            .aria_label(i18n::tr("settings.planned_title"))
            .flex()
            .flex_col()
            .gap(px(shell.space_sm))
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(i18n::tr("settings.planned_title")),
            )
            .children(items.into_iter().enumerate().map(|(index, item)| {
                div()
                    .id(("settings-planned-item", index))
                    .debug_selector({
                        let item = item.clone();
                        move || format!("settings-planned-item:{item}")
                    })
                    .role(gpui::Role::ListItem)
                    .text_color(shell.text_muted)
                    .child(SharedString::from(format!("• {item}")))
            }))
            .into_any_element()
    }

    /// Shown instead of a category when the search matches nothing.
    pub(super) fn no_results(&self, cx: &mut Context<Self>) -> AnyElement {
        let shell = Theme::current(cx).shell;
        let query = self.query.trim().to_owned();
        let message = i18n::text(
            "settings.no_results",
            &[("query".to_owned(), query.clone())],
            &format!("No settings match \"{query}\"."),
        );
        div()
            .id("settings-no-results")
            .debug_selector({
                let message = message.clone();
                move || format!("settings-no-results:{message}")
            })
            .role(gpui::Role::Status)
            .aria_label(message.clone())
            .flex()
            .flex_col()
            .gap(px(shell.space_sm))
            .child(message)
            .child(
                div().child(
                    Button::new("settings-clear-search")
                        .label(i18n::tr("settings.clear_search"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.clear_search(window, cx);
                            this.focus(window, cx);
                        })),
                ),
            )
            .into_any_element()
    }
}
