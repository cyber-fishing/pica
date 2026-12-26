//! Settings -> Typography controls for the left-margin source line number rail
//! and heading level badge placement (#594 Phase 1).

use std::rc::Rc;

use pica_settings::{HeadingBadgeMode, LiveLineNumbersMode};
use rune::{Cursor, El, col, row, text};

use crate::i18n::tr;
use crate::setting_item::{self, SettingItemMeta};
use crate::theme::{WorkbenchTheme, focus_color};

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
    let ln_label = tr("settings.live_line_numbers");
    let ln_sel = panel.draft().typography.live_line_numbers;
    let ln_lens = Rc::clone(&lens);
    let mut ln_group = row()
        .key("settings-live-line-numbers")
        .role("radiogroup")
        .label(ln_label.clone())
        .w_full()
        .min_w(0.0)
        .flex_wrap()
        .gap(5.0)
        .items_center();
    for (idx, (mode, label)) in line_num_choices.into_iter().enumerate() {
        let selected = ln_sel == mode;
        let l = Rc::clone(&ln_lens);
        ln_group = ln_group.child(option_chip(
            format!("settings-live-line-numbers/segment{idx}"),
            label,
            selected,
            theme,
            move |host: &mut S| {
                l(host).set_live_line_numbers(mode);
            },
        ));
    }
    let ln_item = setting_item::custom_item(
        SettingItemMeta::new("settings-live-line-numbers", ln_label)
            .description(tr("settings.live_line_numbers_description"))
            .stacked(),
        ln_group,
        theme,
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
    let hb_label = tr("settings.heading_badge");
    let hb_sel = panel.draft().typography.heading_badge;
    let mut hb_group = row()
        .key("settings-heading-badge")
        .role("radiogroup")
        .label(hb_label.clone())
        .w_full()
        .min_w(0.0)
        .flex_wrap()
        .gap(5.0)
        .items_center();
    for (idx, (mode, label)) in badge_choices.into_iter().enumerate() {
        let selected = hb_sel == mode;
        let l = Rc::clone(&lens);
        hb_group = hb_group.child(option_chip(
            format!("settings-heading-badge/segment{idx}"),
            label,
            selected,
            theme,
            move |host: &mut S| {
                l(host).set_heading_badge(mode);
            },
        ));
    }
    let hb_item = setting_item::custom_item(
        SettingItemMeta::new("settings-heading-badge", hb_label)
            .description(tr("settings.heading_badge_description"))
            .stacked(),
        hb_group,
        theme,
    );

    col()
        .w_full()
        .min_w(0.0)
        .gap(14.0)
        .child(ln_item)
        .child(hb_item)
}

fn option_chip<S: 'static>(
    key: String,
    label: String,
    selected: bool,
    theme: WorkbenchTheme,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    row()
        .key(key)
        .role("radio")
        .label(label.clone())
        .checked(selected)
        .focusable(true)
        .h(24.0)
        .px(8.0)
        .center()
        .radius(4.0)
        .cursor(Cursor::Pointer)
        .fill(if selected {
            theme.active_tab
        } else {
            theme.sunken
        })
        .hover(theme.hover)
        .focus_ring(1.5, 1.0, focus_color(theme))
        .on_press(move |host: &mut S, _tx: &mut rune::Tx| on_press(host))
        .child(
            text(label)
                .font(if selected {
                    theme.caption_strong
                } else {
                    theme.caption
                })
                .color(if selected { theme.ink } else { theme.muted })
                .a11y_hidden(),
        )
}
