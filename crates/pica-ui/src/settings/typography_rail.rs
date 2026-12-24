//! Settings -> Typography controls for the left-margin source line number rail
//! and heading level badge placement (#594 Phase 1).

use std::rc::Rc;

use pica_settings::{HeadingBadgeMode, LiveLineNumbersMode};
use rune::{El, col};

use crate::i18n::tr;
use crate::setting_item::{self, SettingItemMeta};
use crate::theme::WorkbenchTheme;

use super::panel::SettingsPanel;
use super::view::PanelLens;

pub(super) fn margin_rail_controls<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let line_num_choices = [
        (
            LiveLineNumbersMode::Off,
            tr("settings.live_line_numbers_off"),
        ),
        (
            LiveLineNumbersMode::FocusHover,
            tr("settings.live_line_numbers_focus_hover"),
        ),
        (
            LiveLineNumbersMode::SubtleAlways,
            tr("settings.live_line_numbers_subtle_always"),
        ),
    ];
    let ln_labels: Vec<String> = line_num_choices.iter().map(|(_, l)| l.clone()).collect();
    let ln_sel = line_num_choices
        .iter()
        .position(|(m, _)| *m == panel.draft().typography.live_line_numbers);
    let ln_lens = Rc::clone(&lens);
    let ln_item = setting_item::segmented_item(
        SettingItemMeta::new(
            "settings-live-line-numbers",
            tr("settings.live_line_numbers"),
        )
        .description(tr("settings.live_line_numbers_description"))
        .stacked(),
        &ln_labels,
        ln_sel,
        Some(480.0),
        theme,
        move |host: &mut S, idx, _tx| {
            if let Some((m, _)) = line_num_choices.get(idx) {
                ln_lens(host).set_live_line_numbers(*m);
            }
        },
    );

    let badge_choices = [
        (
            HeadingBadgeMode::Trailing,
            tr("settings.heading_badge_trailing"),
        ),
        (
            HeadingBadgeMode::MergedMargin,
            tr("settings.heading_badge_merged_margin"),
        ),
        (
            HeadingBadgeMode::Hidden,
            tr("settings.heading_badge_hidden"),
        ),
    ];
    let hb_labels: Vec<String> = badge_choices.iter().map(|(_, l)| l.clone()).collect();
    let hb_sel = badge_choices
        .iter()
        .position(|(m, _)| *m == panel.draft().typography.heading_badge);
    let hb_lens = lens;
    let hb_item = setting_item::segmented_item(
        SettingItemMeta::new("settings-heading-badge", tr("settings.heading_badge"))
            .description(tr("settings.heading_badge_description"))
            .stacked(),
        &hb_labels,
        hb_sel,
        Some(480.0),
        theme,
        move |host: &mut S, idx, _tx| {
            if let Some((m, _)) = badge_choices.get(idx) {
                hb_lens(host).set_heading_badge(*m);
            }
        },
    );

    col()
        .w_full()
        .min_w(0.0)
        .gap(14.0)
        .child(ln_item)
        .child(hb_item)
}
