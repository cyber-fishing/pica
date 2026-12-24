use std::rc::Rc;

use rune::{Cx, El, InputMode, LiveRegion, ScrollSpec, col, el, icon, row, text, text_input};
use rune_kit::{Button, ButtonVariant, ControlSize, glyphs};

use crate::i18n::tr;
use crate::setting_item::{self, SettingItemMeta};
use crate::settings_sections::SettingsSection;
use crate::theme::WorkbenchTheme;
use crate::ui_kit::button_base;

use super::forms::TypographyField;
use super::panel::SettingsPanel;
use super::{
    SETTINGS_BODY_KEY, SETTINGS_CANCEL_KEY, SETTINGS_CLOSE_KEY, SETTINGS_LOAD_NOTICE_KEY,
    SETTINGS_MESSAGE_KEY, SETTINGS_PANEL_KEY, SETTINGS_PREVIEW_NOTE_KEY, SETTINGS_SAVE_KEY,
    THEME_CHOICES, THEME_GROUP_KEY, TYPOGRAPHY_SAMPLE, TYPOGRAPHY_SAMPLE_KEY,
};

/// Lens into one window's [`SettingsPanel`], shared with [`crate::settings_sections`].
pub(crate) type PanelLens<S> = Rc<dyn for<'a> Fn(&'a mut S) -> &'a mut SettingsPanel>;

impl SettingsPanel {
    pub(crate) fn clear_search_and_focus(&mut self, tx: &mut rune::Tx) {
        self.clear_search();
        tx.scroll_to_instant(SETTINGS_BODY_KEY, 0.0, 0.0);
        tx.scroll_into_view(self.active_section.nav_key());
        tx.focus("settings-search", false);
    }

    fn invalid_field(&self) -> Option<(SettingsSection, &'static str)> {
        let delay = &self.core_form().auto_save_delay;
        if self.draft().files.auto_save == pica_settings::AutoSaveMode::AfterDelay
            && (delay.text().trim().parse::<u32>().is_err()
                || super::AUTO_SAVE_DELAY_SPEC.live_error(delay).is_some())
        {
            return Some((SettingsSection::Files, "settings-autosave-delay-ms"));
        }
        TypographyField::ALL
            .into_iter()
            .find(|&field| {
                let input = self.number_state(field);
                field.parse(input.text()).is_err() || field.spec().live_error(input).is_some()
            })
            .map(|field| (SettingsSection::Typography, field.key()))
    }

    pub(crate) fn has_pending_changes(&self) -> bool {
        self.dirty() || self.error().is_some() || self.invalid_field().is_some()
    }

    /// Keep the save button, menu and keyboard paths identical, including
    /// revealing the first invalid input even when its section is filtered out.
    pub(crate) fn save_interactive(&mut self, tx: &mut rune::Tx) -> bool {
        if !self.has_pending_changes() {
            return true;
        }
        if self.save() {
            tx.announce(tr("settings.settings_saved"), LiveRegion::Polite);
            return true;
        }
        if let Some((section, key)) = self.invalid_field() {
            self.set_active_section(section);
            tx.scroll_into_view(format!("{key}-item"));
            tx.focus_when_shown_in(key, "input", true);
        }
        if let Some(message) = self.error() {
            tx.announce(message.to_owned(), LiveRegion::Assertive);
        }
        false
    }
}

/// Builds the Rune settings page with dynamically plugged official plugin cards
/// (such as Backup & Sync when the `backup_sync` official plugin is enabled).
pub(crate) fn view_with_plugin_cards<S: 'static>(
    panel: &SettingsPanel,
    cx: &mut Cx<S>,
    backup_card: Option<El>,
    show_close_button: bool,
    close_settings: impl Fn(&mut S, &mut rune::Tx) + 'static,
    lens: impl for<'a> Fn(&'a mut S) -> &'a mut SettingsPanel + 'static,
) -> El {
    let lens: PanelLens<S> = Rc::new(lens);
    let applied = panel.applied_settings();
    let theme = crate::settings_host::theme_for_settings(&applied, cx.system_dark());
    let (width, height) = cx.window_size();
    let compact = width < 960.0;
    let short = height < 710.0;
    let inset = if compact { 18.0 } else { 30.0 };
    let current_theme = panel.draft().appearance.theme;
    let visible_section = panel.effective_section();

    let card = |content: El| col().w_full().min_w(0.0).child(content);

    let mut body = col()
        .key(SETTINGS_BODY_KEY)
        .role("region")
        .label(crate::i18n::tr("settings.title"))
        .w_full()
        .min_w(0.0)
        .grow(1.0)
        .min_h(0.0)
        .px(inset)
        .py(if short { 16.0 } else { 26.0 })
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
            let mut themes = rune_kit::SegmentedControl::new(&theme_labels, theme_selected)
                .label(tr("settings.theme"))
                .segment_size(180.0, 68.0)
                .width(None)
                .on_pick(move |host: &mut S, idx, _tx| {
                    if let Some((setting, _)) = THEME_CHOICES.get(idx).copied() {
                        theme_lens(host).set_theme(setting);
                    }
                });
            if width >= 780.0 {
                for (idx, (setting, _)) in THEME_CHOICES.iter().enumerate() {
                    themes = themes.trailing(idx, theme_preview(*setting, panel, theme));
                }
            }
            let theme_item = setting_item::custom_item(
                SettingItemMeta::new(THEME_GROUP_KEY, tr("settings.theme"))
                    .description(tr("settings.theme_description"))
                    .stacked(),
                col()
                    .w_full()
                    .max_w(660.0)
                    .child(themes.build(&theme.kit()).key(THEME_GROUP_KEY)),
                theme,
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
                .gap(20.0)
                .child(section(
                    crate::i18n::tr("settings.section_typography"),
                    crate::i18n::tr("settings.section_typography_description"),
                    theme,
                ))
                .child(numbers)
                .child(crate::style_customizer::font_families_section(
                    panel,
                    theme,
                    Rc::clone(&lens),
                ))
                .child(sample)
                .child(crate::style_customizer::syntax_studio_typography_link_card(
                    theme,
                    Rc::clone(&lens),
                ))
                .child(super::typography_rail::margin_rail_controls(
                    panel,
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
                .gap(20.0)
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
            body = body.child(crate::usage_stats::statistics_section_view(
                panel,
                short,
                theme,
                Rc::clone(&lens),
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
    let search_input = text_input(&panel.search, theme.ui)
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
        .on_input_change(move |host, tx| {
            search_chg_lens(host).sync_active_section_for_search();
            tx.scroll_to_instant(SETTINGS_BODY_KEY, 0.0, 0.0);
        });
    let mut search_box = row()
        .w_full()
        .h(34.0)
        .px(10.0)
        .gap(8.0)
        .items_center()
        .radius(8.0)
        .fill(theme.paper)
        .child(icon(&glyphs::SEARCH, 15.0).color(theme.muted).a11y_hidden())
        .child(search_input);
    if !panel.search_query().is_empty() {
        let clear = Rc::clone(&lens);
        search_box = search_box.child(
            button_base("settings-clear-search", tr("settings.clear_search"), theme)
                .size(20.0, 20.0)
                .radius(5.0)
                .center()
                .help(tr("settings.clear_search"))
                .on_press(move |host: &mut S, tx: &mut rune::Tx| {
                    clear(host).clear_search_and_focus(tx)
                })
                .child(icon(&glyphs::CIRCLE_X, 14.0).color(theme.muted)),
        );
    }
    let rail = crate::settings_sections::navigation_rail(panel, theme, short, Rc::clone(&lens));
    let kit = theme.kit();
    let scrolled_body = rune_kit::scroll_bar(&kit, SETTINGS_BODY_KEY, "settings-scrollbar", body)
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0);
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
            save_lens(host).save_interactive(tx);
        })
        .build(&kit)
        .key(SETTINGS_SAVE_KEY)
        .preserve_focus_on_press(true)
        .default_button();
    let cancel_lens = Rc::clone(&lens);
    let cancel = Button::new(crate::i18n::tr("settings.discard_changes"))
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Regular)
        .on_press(move |host: &mut S, _tx: &mut rune::Tx| cancel_lens(host).reload())
        .build(&kit)
        .key(SETTINGS_CANCEL_KEY);
    let close = show_close_button.then(|| {
        button_base(SETTINGS_CLOSE_KEY, tr("settings.close_settings"), theme)
            .help(tr("settings.close_settings"))
            .size(28.0, 28.0)
            .center()
            .radius(6.0)
            .on_press(close_settings)
            .child(icon(&glyphs::CLOSE, 15.0).color(theme.muted))
    });
    let sidebar = col()
        .w(if compact { 180.0 } else { 202.0 })
        .shrink_by(0.0)
        .h_full()
        .min_h(0.0)
        .gap(14.0)
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .pl(8.0)
                .child(
                    text(tr("settings.title"))
                        .key("settings-title")
                        .role("heading")
                        .level(1)
                        .font(theme.title)
                        .color(theme.ink),
                )
                .children(close),
        )
        .child(search_box)
        .child(rail);

    let show_actions = panel.has_pending_changes();
    let mut page = col()
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .radius(14.0)
        .clip_rounded(14.0)
        .fill(theme.paper)
        .child(scrolled_body);
    if show_actions {
        footer = footer.child(
            row()
                .w_full()
                .min_w(0.0)
                .flex_wrap()
                .items_center()
                .gap(8.0)
                .child(save)
                .child(cancel)
                .child(
                    text(tr("settings.unsaved_auto_save_hint"))
                        .font(theme.detail)
                        .color(theme.muted)
                        .min_w(0.0)
                        .shrink()
                        .wrap_anywhere(),
                ),
        );
    }
    if show_actions || panel.preview_note().is_some() || panel.status().is_some() {
        page = page.child(footer.px(inset).pb(18.0));
    }
    col()
        .key(SETTINGS_PANEL_KEY)
        .role("region")
        .label(tr("settings.title"))
        .w_full()
        .min_w(0.0)
        .h_full()
        .fill(theme.canvas)
        .px(if compact { 14.0 } else { 24.0 })
        .py(if short { 10.0 } else { 18.0 })
        .items_center()
        .child(
            row()
                .w_full()
                .max_w(1120.0)
                .min_w(0.0)
                .grow(1.0)
                .min_h(0.0)
                .gap(if compact { 14.0 } else { 24.0 })
                .child(sidebar)
                .child(page),
        )
}

// Use the active accent in all three thumbnails. System shows both palettes.
fn theme_preview(
    setting: pica_settings::ThemeSetting,
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
) -> El {
    use pica_settings::ThemeSetting;
    let palette = panel.draft().appearance.accent;
    let left = WorkbenchTheme::with_accent(setting == ThemeSetting::Dark, palette);
    let right = WorkbenchTheme::with_accent(setting != ThemeSetting::Light, palette);
    row()
        .size(64.0, 42.0)
        .radius(6.0)
        .clip_rounded(6.0)
        .border(1.0, theme.rule.alpha(0.5))
        .a11y_hidden()
        .child(
            col()
                .w(20.0)
                .h_full()
                .px(3.0)
                .pt(7.0)
                .gap(4.0)
                .fill(left.canvas)
                .child(el().w_full().h(5.0).radius(2.0).fill(left.accent))
                .child(
                    el().w_full()
                        .h(3.0)
                        .radius(1.5)
                        .fill(left.muted.alpha(0.42)),
                )
                .child(el().w(10.0).h(3.0).radius(1.5).fill(left.muted.alpha(0.42))),
        )
        .child(
            col()
                .grow(1.0)
                .h_full()
                .px(6.0)
                .pt(8.0)
                .gap(4.0)
                .fill(right.paper)
                .child(el().w(18.0).h(4.0).radius(2.0).fill(right.ink))
                .child(
                    el().w_full()
                        .h(3.0)
                        .radius(1.5)
                        .fill(right.muted.alpha(0.46)),
                )
                .child(
                    el().w(24.0)
                        .h(3.0)
                        .radius(1.5)
                        .fill(right.muted.alpha(0.46)),
                )
                .child(el().w(13.0).h(3.0).radius(1.5).fill(right.accent)),
        )
}

fn section_heading(title: String, theme: WorkbenchTheme) -> El {
    let h2_size = (theme.title.size * 0.80).max(theme.heading_md.size + 1.5);
    let h2_lh = (h2_size * 1.35).round();
    text(title)
        .role("heading")
        .level(2)
        .font(rune::TextStyle::new(h2_size, 580.0).lh(h2_lh))
        .color(theme.ink)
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
    let lens: PanelLens<S> = Rc::new(lens);
    let close = Rc::clone(&lens);
    view_with_plugin_cards(
        panel,
        cx,
        None,
        true,
        move |host, _| close(host).set_open(false),
        move |host| lens(host),
    )
}
