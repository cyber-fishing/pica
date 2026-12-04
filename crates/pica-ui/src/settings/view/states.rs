//! The empty states of the settings page: a category whose preferences are
//! not built yet, and a search that matches nothing.

use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, px,
};

use pica_settings::MarkdownViewMode;

use super::{SettingsPanel, SettingsSection, choice_row};
use crate::components::{Button, SegmentedControl};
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
    /// The default view for newly opened Markdown documents.
    pub(super) fn editor_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::current(cx);
        let panel = cx.weak_entity();
        let selected =
            usize::from(self.draft.editor.default_markdown_view == MarkdownViewMode::Source);
        choice_row(
            "default-markdown-view",
            i18n::tr("settings.default_markdown_view"),
            i18n::tr("settings.default_markdown_view_description"),
            SegmentedControl::new("settings-default-markdown-view")
                .option(i18n::tr("settings.markdown_view_live"))
                .option(i18n::tr("settings.markdown_view_source"))
                .selected(selected)
                .on_change(move |index, _, cx| {
                    let mode = if index == 1 {
                        MarkdownViewMode::Source
                    } else {
                        MarkdownViewMode::Live
                    };
                    let _ = panel.update(cx, |panel, cx| panel.set_default_markdown_view(mode, cx));
                })
                .into_any_element(),
            &theme,
            cx.listener(|panel, _, _, cx| {
                panel.set_default_markdown_view(MarkdownViewMode::default(), cx)
            }),
        )
    }

    fn set_default_markdown_view(&mut self, mode: MarkdownViewMode, cx: &mut Context<Self>) {
        self.draft.editor.default_markdown_view = mode;
        self.clear_resolved_conflicts();
        cx.notify();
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
