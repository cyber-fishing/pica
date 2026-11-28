//! The Files section's auto-save rows: when edited documents are saved by
//! themselves, and after how long an idle document is.

use gpui::{AnyElement, Context, IntoElement, ParentElement, Styled, div, px};
use pica_settings::{AUTO_SAVE_DELAY_DEFAULT, AutoSaveMode, FilesSettings};

use super::{SettingsPanel, choice_row};
use crate::components::SegmentedControl;
use crate::i18n;
use crate::theme::Theme;

const MODES: [AutoSaveMode; 3] = [
    AutoSaveMode::Off,
    AutoSaveMode::AfterDelay,
    AutoSaveMode::OnFocusChange,
];

/// The delays offered in the page, in milliseconds. A valid value written by
/// hand in the settings file between these is shown as an extra "custom"
/// choice, so the current delay is always visible.
const DELAYS_MS: [u32; 4] = [1_000, 2_000, 5_000, 10_000];

fn mode_label(mode: AutoSaveMode) -> gpui::SharedString {
    match mode {
        AutoSaveMode::Off => i18n::tr("settings.auto_save_off"),
        AutoSaveMode::AfterDelay => i18n::tr("settings.auto_save_after_delay"),
        AutoSaveMode::OnFocusChange => i18n::tr("settings.auto_save_on_focus_change"),
    }
}

/// The delays to offer: the presets, plus `current` (in order) when it is
/// not one of them.
fn delay_choices(current: u32) -> Vec<u32> {
    let mut choices = DELAYS_MS.to_vec();
    if let Err(at) = choices.binary_search(&current) {
        choices.insert(at, current);
    }
    choices
}

fn delay_label(milliseconds: u32) -> gpui::SharedString {
    let seconds = f64::from(milliseconds) / 1000.0;
    let key = if DELAYS_MS.contains(&milliseconds) {
        "settings.auto_save_seconds"
    } else {
        "settings.auto_save_custom_seconds"
    };
    i18n::text(
        key,
        &[("seconds".to_owned(), seconds.to_string())],
        &format!("{seconds} s"),
    )
}

impl SettingsPanel {
    /// Selects the draft auto-save mode; it applies when the draft is saved.
    pub fn set_auto_save(&mut self, mode: AutoSaveMode, cx: &mut Context<Self>) {
        self.draft.files.auto_save = mode;
        self.clear_resolved_conflicts();
        self.status = None;
        self.error = None;
        cx.notify();
    }

    /// Selects the draft auto-save delay in milliseconds.
    pub fn set_auto_save_delay(&mut self, milliseconds: u32, cx: &mut Context<Self>) {
        self.draft.files.auto_save_delay_ms = milliseconds;
        self.clear_resolved_conflicts();
        self.status = None;
        self.error = None;
        cx.notify();
    }

    /// Whether the auto-save rows match the current settings filter.
    pub(super) fn auto_save_matches(&self, query: &str) -> bool {
        [
            "settings.auto_save",
            "settings.auto_save_description",
            "settings.auto_save_delay",
            "settings.auto_save_delay_description",
            "settings.auto_save_off",
            "settings.auto_save_after_delay",
            "settings.auto_save_on_focus_change",
        ]
        .into_iter()
        .any(|key| i18n::tr(key).to_lowercase().contains(query))
    }

    pub(super) fn auto_save_rows(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = Theme::current(cx);
        let mut rows = vec![self.auto_save_mode_row(&theme, cx)];
        if self.draft.files.auto_save == AutoSaveMode::AfterDelay {
            rows.push(self.auto_save_delay_row(&theme, cx));
        }
        rows
    }

    fn auto_save_mode_row(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let changed = cx.weak_entity();
        let selected = MODES
            .iter()
            .position(|mode| *mode == self.draft.files.auto_save)
            .unwrap_or(0);
        choice_row(
            "auto-save",
            i18n::tr("settings.auto_save"),
            i18n::tr("settings.auto_save_description"),
            MODES
                .iter()
                .fold(
                    SegmentedControl::new("settings-auto-save"),
                    |control, mode| control.option(mode_label(*mode)),
                )
                .selected(selected)
                .on_change(move |index, _, cx| {
                    if let Some(mode) = MODES.get(index) {
                        let _ = changed.update(cx, |this, cx| this.set_auto_save(*mode, cx));
                    }
                })
                .into_any_element(),
            theme,
            cx.listener(|this, _, _, cx| {
                this.set_auto_save(FilesSettings::default().auto_save, cx);
            }),
        )
    }

    fn auto_save_delay_row(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let changed = cx.weak_entity();
        let current = self.draft.files.auto_save_delay_ms;
        let choices = delay_choices(current);
        let selected = choices
            .iter()
            .position(|delay| *delay == current)
            .unwrap_or_default();
        let on_change_choices = choices.clone();
        div()
            .pl(px(theme.shell.space_md))
            .child(choice_row(
                "auto-save-delay",
                i18n::tr("settings.auto_save_delay"),
                i18n::tr("settings.auto_save_delay_description"),
                choices
                    .iter()
                    .fold(
                        SegmentedControl::new("settings-auto-save-delay"),
                        |control, delay| control.option(delay_label(*delay)),
                    )
                    .selected(selected)
                    .on_change(move |index, _, cx| {
                        if let Some(delay) = on_change_choices.get(index) {
                            let _ =
                                changed.update(cx, |this, cx| this.set_auto_save_delay(*delay, cx));
                        }
                    })
                    .into_any_element(),
                theme,
                cx.listener(|this, _, _, cx| {
                    this.set_auto_save_delay(AUTO_SAVE_DELAY_DEFAULT, cx);
                }),
            ))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_preset_delay_adds_no_choice() {
        assert_eq!(delay_choices(2_000), DELAYS_MS);
    }

    #[test]
    fn a_valid_custom_delay_is_shown_in_order() {
        assert_eq!(delay_choices(3_000), [1_000, 2_000, 3_000, 5_000, 10_000]);
        assert_eq!(delay_choices(500), [500, 1_000, 2_000, 5_000, 10_000]);
        assert_eq!(delay_choices(60_000), [1_000, 2_000, 5_000, 10_000, 60_000]);
    }
}
