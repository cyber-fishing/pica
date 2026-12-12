use std::rc::Rc;

use rune::{Cx, El, InputMode, LiveRegion, ScrollSpec, col, icon, row, text, text_input};
use rune_kit::{Button, ButtonVariant, ControlSize, glyphs};

use crate::setting_item::{self, SettingItemMeta};
use crate::settings_sections::SettingsSection;
use crate::theme::WorkbenchTheme;

use super::forms::TypographyField;
use super::panel::SettingsPanel;
use super::{
    SETTINGS_BODY_KEY, SETTINGS_CANCEL_KEY, SETTINGS_CLOSE_KEY, SETTINGS_LOAD_NOTICE_KEY,
    SETTINGS_MESSAGE_KEY, SETTINGS_PANEL_KEY, SETTINGS_PREVIEW_NOTE_KEY, SETTINGS_SAVE_KEY,
    THEME_CHOICES, THEME_GROUP_KEY, TYPOGRAPHY_SAMPLE, TYPOGRAPHY_SAMPLE_KEY,
};

/// Lens into one window's [`SettingsPanel`], shared with [`crate::settings_sections`].
pub(crate) type PanelLens<S> = Rc<dyn for<'a> Fn(&'a mut S) -> &'a mut SettingsPanel>;

/// Builds the Rune settings page with dynamically plugged official plugin cards
/// (such as Backup & Sync when the `backup_sync` official plugin is enabled).
pub(crate) fn view_with_plugin_cards<S: 'static>(
    panel: &SettingsPanel,
    cx: &mut Cx<S>,
    backup_card: Option<El>,
    lens: impl for<'a> Fn(&'a mut S) -> &'a mut SettingsPanel + 'static,
) -> El {
    let lens: PanelLens<S> = Rc::new(lens);
    let applied = panel.applied_settings();
    let theme = crate::settings_host::theme_for_settings(&applied, cx.system_dark());
    let current_theme = panel.draft().appearance.theme;
    let visible_section = panel.effective_section();

    let card = |content: El| {
        col()
            .w_full()
            .min_w(0.0)
            .max_w(720.0)
            .px(20.0)
            .py(16.0)
            .gap(14.0)
            .radius(10.0)
            .fill(theme.paper)
            .child(content)
    };

    let mut body = col()
        .key(SETTINGS_BODY_KEY)
        .role("region")
        .label(crate::i18n::tr("settings.title"))
        .w_full()
        .min_w(0.0)
        .grow(1.0)
        .min_h(0.0)
        .pr(12.0)
        .pb(20.0)
        .gap(14.0)
        .scroll(ScrollSpec::default());

    match visible_section {
        Some(SettingsSection::Appearance) => {
            let theme_labels: Vec<String> = THEME_CHOICES
                .iter()
                .map(|(_, key)| crate::i18n::tr(key))
                .collect();
            let theme_selected = THEME_CHOICES
                .iter()
                .position(|(setting, _)| *setting == current_theme);
            let theme_lens = Rc::clone(&lens);
            let theme_item = setting_item::segmented_item(
                SettingItemMeta::new(THEME_GROUP_KEY, crate::i18n::tr("settings.theme"))
                    .description(crate::i18n::tr("settings.theme_description"))
                    .stacked(),
                &theme_labels,
                theme_selected,
                Some(360.0),
                theme,
                move |host: &mut S, idx, _tx| {
                    if let Some((setting, _)) = THEME_CHOICES.get(idx).copied() {
                        theme_lens(host).set_theme(setting);
                    }
                },
            );
            body = body.child(
                card(
                    col()
                        .w_full()
                        .min_w(0.0)
                        .gap(14.0)
                        .child(section_heading(
                            crate::i18n::tr("settings.section_appearance"),
                            theme,
                        ))
                        .child(theme_item)
                        .child(crate::style_customizer::accent_picker_section(
                            panel,
                            theme,
                            Rc::clone(&lens),
                        )),
                )
                .key("settings-card-appearance"),
            );
        }
        Some(SettingsSection::Typography) => {
            let mut numbers = col().w_full().min_w(0.0).gap(12.0);
            for field in TypographyField::ALL {
                let edit_lens = Rc::clone(&lens);
                let change_lens = Rc::clone(&lens);
                let commit_lens = Rc::clone(&lens);
                numbers = numbers.child(setting_item::number_item(
                    SettingItemMeta::new(field.key(), field.label()),
                    panel.number_state(field),
                    None,
                    field.spec(),
                    theme,
                    move |host| edit_lens(host).number_state_mut(field),
                    move |host, value, _tx| {
                        if value.is_some() {
                            change_lens(host).preview_draft();
                        }
                    },
                    move |host, value, _tx| {
                        if value.is_some() {
                            commit_lens(host).preview_draft();
                        }
                    },
                ));
            }
            let sample = col()
                .w_full()
                .min_w(0.0)
                .gap(applied.typography.paragraph_spacing.max(0.0))
                .child(
                    text(TYPOGRAPHY_SAMPLE)
                        .key(TYPOGRAPHY_SAMPLE_KEY)
                        .font(theme.source)
                        .color(theme.ink)
                        .wrap_anywhere(),
                )
                .child(
                    text(crate::i18n::tr("settings.typography_preview"))
                        .font(theme.detail)
                        .color(theme.muted)
                        .a11y_hidden(),
                );
            let wide_typography_card = col()
                .key("settings-card-typography")
                .w_full()
                .min_w(0.0)
                .max_w(1180.0)
                .px(20.0)
                .py(18.0)
                .gap(16.0)
                .radius(10.0)
                .fill(theme.paper)
                .border(1.0, theme.rule)
                .child(section(
                    crate::i18n::tr("settings.section_typography"),
                    crate::i18n::tr("settings.section_typography_description"),
                    theme,
                ))
                .child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .flex_wrap()
                        .items_start()
                        .gap(20.0)
                        .child(col().grow(1.0).min_w(260.0).gap(10.0).child(numbers))
                        .child(
                            col()
                                .grow(1.0)
                                .min_w(260.0)
                                .gap(10.0)
                                .child(crate::style_customizer::font_families_section(
                                    panel,
                                    theme,
                                    Rc::clone(&lens),
                                ))
                                .child(sample),
                        ),
                )
                .child(crate::style_customizer::syntax_studio_typography_link_card(
                    theme,
                    Rc::clone(&lens),
                ));
            body = body.child(wide_typography_card);
        }
        Some(SettingsSection::CustomSyntax) => {
            let custom_syntax_card = col()
                .key("settings-card-custom-syntax")
                .w_full()
                .min_w(0.0)
                .max_w(1180.0)
                .px(20.0)
                .py(18.0)
                .gap(14.0)
                .radius(10.0)
                .fill(theme.paper)
                .border(1.0, theme.rule)
                .child(crate::settings_sections::custom_syntax_section(
                    panel,
                    theme,
                    Rc::clone(&lens),
                ));
            body = body.child(custom_syntax_card);
        }
        Some(SettingsSection::General) => {
            body = body.child(
                card(crate::settings_sections::general_section(
                    panel,
                    theme,
                    Rc::clone(&lens),
                ))
                .key("settings-card-general"),
            );
        }
        Some(SettingsSection::Editor) => {
            body = body.child(
                card(crate::settings_sections::editor_section(
                    panel,
                    theme,
                    Rc::clone(&lens),
                ))
                .key("settings-card-editor"),
            );
        }
        Some(SettingsSection::Files) => {
            body = body.child(
                card(crate::settings_sections::files_section(
                    panel,
                    theme,
                    Rc::clone(&lens),
                ))
                .key("settings-card-files"),
            );
        }
        Some(SettingsSection::Backup) => {
            if let Some(backup) = backup_card {
                body = body.child(backup);
            }
        }
        Some(SettingsSection::Export) => {
            body = body.child(
                card(crate::settings_sections::export_section(
                    panel,
                    theme,
                    Rc::clone(&lens),
                ))
                .key("settings-card-export"),
            );
        }
        Some(SettingsSection::AiPrompts) => {
            body = body.child(
                card(crate::settings_sections::ai_prompts_section(
                    panel,
                    theme,
                    Rc::clone(&lens),
                ))
                .key("settings-card-ai-prompts"),
            );
        }
        Some(SettingsSection::Keybindings) => {
            body = body.child(
                card(crate::settings_sections::keybindings_section(
                    panel,
                    theme,
                    Rc::clone(&lens),
                ))
                .key("settings-card-keybindings"),
            );
        }
        Some(SettingsSection::Plugins) => {
            body = body.child(
                crate::settings_sections::plugins_section(panel, theme, Rc::clone(&lens))
                    .key("settings-card-plugins"),
            );
        }
        Some(SettingsSection::Statistics) => {
            let stats_lens = Rc::clone(&lens);
            let gc_lens = Rc::clone(&lens);
            let toggle_keep_lens = Rc::clone(&lens);
            let collect_lens = Rc::clone(&lens);
            let clean_empty_lens = Rc::clone(&lens);
            body = body.child(crate::usage_stats::statistics_section_view(
                panel.usage_insights(),
                panel.show_media_first,
                theme,
                move |host| stats_lens(host).requests_mut().stats_refresh = true,
                move |host| gc_lens(host).requests_mut().media_vault_gc = true,
                move |host| toggle_keep_lens(host).toggle_media_collect_keep_originals(),
                move |host| collect_lens(host).request_media_collect(),
                move |host| clean_empty_lens(host).requests_mut().clean_empty_dirs = true,
            ));
        }
        Some(SettingsSection::About) => {
            body = body.child(
                card(crate::settings_sections::about_section(
                    panel,
                    theme,
                    Rc::clone(&lens),
                ))
                .key("settings-card-about"),
            );
        }
        None => {
            body = body.child(
                card(crate::ui_kit::empty_state(
                    "settings-search-empty",
                    crate::i18n::tr("settings.search_no_results"),
                    Some(crate::i18n::tr("settings.search_no_results_hint")),
                    theme,
                ))
                .key("settings-card-empty"),
            );
        }
    }
    if let Some(notice) = panel.notice() {
        body = body.child(
            text(notice.message)
                .key(SETTINGS_LOAD_NOTICE_KEY)
                .font(theme.detail)
                .color(theme.muted)
                .wrap_anywhere(),
        );
    }

    let search_lens = Rc::clone(&lens);
    let search_chg_lens = Rc::clone(&lens);
    let search_input = text_input(&panel.search, theme.detail)
        .key("settings-search")
        .role("searchbox")
        .label(crate::i18n::tr("settings.search"))
        .placeholder(crate::i18n::tr("settings.search_placeholder"), theme.muted)
        .single_line()
        .input_mode(InputMode::Search)
        .color(theme.ink)
        .caret(theme.accent, theme.selection)
        .grow(1.0)
        .min_w(0.0)
        .py(5.0)
        .on_edit(move |host| search_lens(host).search_edit())
        .on_input_change(move |host, _tx| {
            search_chg_lens(host).sync_active_section_for_search();
        });
    let search_box = row()
        .w(200.0)
        .min_w(140.0)
        .h(30.0)
        .px(10.0)
        .gap(6.0)
        .items_center()
        .radius(6.0)
        .fill(theme.paper)
        .child(icon(&glyphs::SEARCH, 13.0).color(theme.muted).a11y_hidden())
        .child(search_input);

    let rail = crate::settings_sections::navigation_rail(panel, theme, Rc::clone(&lens));
    let kit = theme.kit();
    let scrolled_body = rune_kit::scroll_bar(&kit, SETTINGS_BODY_KEY, "settings-scrollbar", body)
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0);
    let content_split = row()
        .w_full()
        .min_w(0.0)
        .grow(1.0)
        .min_h(0.0)
        .gap(16.0)
        .child(rail)
        .child(scrolled_body);

    let mut footer = col().w_full().pt(12.0).gap(8.0);
    if let Some(note) = panel.preview_note() {
        footer = footer.child(
            text(note)
                .key(SETTINGS_PREVIEW_NOTE_KEY)
                .font(theme.detail)
                .color(theme.muted)
                .wrap_anywhere(),
        );
    }
    if let Some(error) = panel.error() {
        footer = footer.child(
            text(error.to_owned())
                .key(SETTINGS_MESSAGE_KEY)
                .role("alert")
                .font(theme.detail)
                .color(theme.error)
                .wrap_anywhere(),
        );
    } else if let Some(status) = panel.status() {
        footer = footer.child(
            text(status.to_owned())
                .key(SETTINGS_MESSAGE_KEY)
                .role("status")
                .font(theme.detail)
                .color(theme.saved)
                .wrap_anywhere(),
        );
    }

    let save_lens = Rc::clone(&lens);
    let save = Button::new(crate::i18n::tr("settings.save_settings"))
        .variant(ButtonVariant::Submit)
        .control_size(ControlSize::Regular)
        .on_press(move |host: &mut S, tx: &mut rune::Tx| {
            let panel = save_lens(host);
            if panel.save() {
                tx.announce(
                    crate::i18n::tr("settings.settings_saved"),
                    LiveRegion::Polite,
                );
            } else if let Some(error) = panel.error() {
                let message = error.to_owned();
                tx.announce(message, LiveRegion::Assertive);
            }
        })
        .build(&kit)
        .key(SETTINGS_SAVE_KEY)
        .preserve_focus_on_press(true)
        .default_button();
    let cancel_lens = Rc::clone(&lens);
    let cancel = Button::new(crate::i18n::tr("components.cancel"))
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Regular)
        .on_press(move |host: &mut S, _tx: &mut rune::Tx| cancel_lens(host).reload())
        .build(&kit)
        .key(SETTINGS_CANCEL_KEY);
    let close_lens = Rc::clone(&lens);
    let close = Button::new(crate::i18n::tr("settings.close_settings"))
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Regular)
        .on_press(move |host: &mut S, _tx: &mut rune::Tx| close_lens(host).set_open(false))
        .build(&kit)
        .key(SETTINGS_CLOSE_KEY);

    let invalid = TypographyField::ALL
        .iter()
        .any(|&f| f.spec().live_error(panel.number_state(f)).is_some());
    let show_actions = panel.dirty() || invalid || panel.error().is_some();
    let mut root = col()
        .key(SETTINGS_PANEL_KEY)
        .role("region")
        .label(crate::i18n::tr("settings.title"))
        .w_full()
        .min_w(0.0)
        .h_full()
        .fill(theme.canvas)
        .px(24.0)
        .py(20.0)
        .gap(16.0)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(12.0)
                .child(
                    text(crate::i18n::tr("settings.title"))
                        .key("settings-title")
                        .role("heading")
                        .level(1)
                        .font(theme.title)
                        .color(theme.ink),
                )
                .child(
                    row()
                        .min_w(0.0)
                        .flex_wrap()
                        .items_center()
                        .gap(10.0)
                        .child(search_box)
                        .child(
                            text(if panel.dirty() {
                                crate::i18n::tr("shell.unsaved_changes")
                            } else {
                                crate::i18n::tr("shell.up_to_date")
                            })
                            .font(theme.detail)
                            .color(theme.muted)
                            .a11y_hidden(),
                        )
                        .child(close),
                ),
        )
        .child(content_split);
    if show_actions {
        footer = footer.child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(save)
                .child(cancel),
        );
    }
    if show_actions || panel.preview_note().is_some() || panel.status().is_some() {
        root = root.child(footer);
    }
    root
}

fn section_heading(title: String, theme: WorkbenchTheme) -> El {
    text(title).font(theme.heading_sm).color(theme.ink)
}

fn section(title: String, description: String, theme: WorkbenchTheme) -> El {
    col()
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .child(section_heading(title, theme))
        .child(
            text(description)
                .font(theme.detail)
                .color(theme.muted)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere(),
        )
}

/// Builds the Rune settings page for one window.
///
/// `lens` locates this window's panel inside the host state; it is called from
/// press and text-change handlers. The page previews through the shared
/// session and only Save persists.
#[cfg(test)]
pub(crate) fn view<S: 'static>(
    panel: &SettingsPanel,
    cx: &mut Cx<S>,
    lens: impl for<'a> Fn(&'a mut S) -> &'a mut SettingsPanel + 'static,
) -> El {
    view_with_plugin_cards(panel, cx, None, lens)
}
