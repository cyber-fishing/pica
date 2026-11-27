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

/// The delays offered in the page, in milliseconds. A value written by hand
/// in the settings file between these stays valid and simply shows no choice.
const DELAYS_MS: [u32; 4] = [1_000, 2_000, 5_000, 10_000];

fn mode_label(mode: AutoSaveMode) -> gpui::SharedString {
    match mode {
        AutoSaveMode::Off => i18n::tr("settings.auto_save_off"),
        AutoSaveMode::AfterDelay => i18n::tr("settings.auto_save_after_delay"),
        AutoSaveMode::OnFocusChange => i18n::tr("settings.auto_save_on_focus_change"),
    }
}

fn delay_label(milliseconds: u32) -> gpui::SharedString {
    let seconds = f64::from(milliseconds) / 1000.0;
    i18n::text(
        "settings.auto_save_seconds",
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
        let selected = DELAYS_MS
            .iter()
            .position(|delay| *delay == self.draft.files.auto_save_delay_ms)
            .unwrap_or(usize::MAX);
        div()
            .pl(px(theme.shell.space_md))
            .child(choice_row(
                "auto-save-delay",
                i18n::tr("settings.auto_save_delay"),
                i18n::tr("settings.auto_save_delay_description"),
                DELAYS_MS
                    .iter()
                    .fold(
                        SegmentedControl::new("settings-auto-save-delay"),
                        |control, delay| control.option(delay_label(*delay)),
                    )
                    .selected(selected)
                    .on_change(move |index, _, cx| {
                        if let Some(delay) = DELAYS_MS.get(index) {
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
