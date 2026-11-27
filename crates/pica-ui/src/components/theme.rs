//! Derives the component library's theme from the installed Pica [`Theme`].
//!
//! The direction is one way: `Palette → Theme → ShellTheme → component
//! theme`. Components never write a colour back, and nothing in Pica reads
//! the component theme.

use std::rc::Rc;

use gpui::{App, Hsla, Rgba};
use gpui_kit::component::{Theme as ComponentTheme, ThemeConfig};
use serde_json::{Map, Value, json};

use crate::theme::Theme;

/// gpui-component sizes control text as `text_sm`, 0.875 of its base size.
/// The base is chosen so that text lands on [`ShellTheme::ui_font_size`].
///
/// [`ShellTheme::ui_font_size`]: crate::ShellTheme::ui_font_size
const CONTROL_TEXT_RATIO: f32 = 0.875;

/// Re-derives the component theme from `theme`. Does nothing before
/// [`init`](super::init), so headless tests that never open a component pay
/// nothing.
pub fn sync_theme(theme: &Theme, cx: &mut App) {
    if !cx.has_global::<ComponentTheme>() {
        return;
    }
    // The document is built from typed tokens, so a rejection is a bug in
    // `config_json` (covered by the tests below), never a user condition.
    let parsed = serde_json::from_value::<ThemeConfig>(config_json(theme));
    debug_assert!(
        parsed.is_ok(),
        "component theme rejected: {:?}",
        parsed.as_ref().err()
    );
    let Ok(config) = parsed else { return };
    let config = Rc::new(config);
    ComponentTheme::update(cx, |component| component.apply_config(&config));
}

/// The theme document gpui-component reads, in its published theme-file
/// format. Colours left out are derived by the library from these.
pub(super) fn config_json(theme: &Theme) -> Value {
    let shell = &theme.shell;
    let (name, mode) = if theme.is_dark() {
        ("Pica Dark", "dark")
    } else {
        ("Pica Light", "light")
    };
    let colors: Map<String, Value> = [
        ("background", theme.editor_background),
        ("foreground", shell.text),
        ("border", shell.border),
        ("input.border", shell.border),
        ("ring", shell.focus_ring),
        ("caret", theme.caret),
        ("selection.background", theme.selection),
        ("link", theme.link),
        ("overlay", shell.overlay),
        ("muted.background", shell.control_background),
        ("muted.foreground", shell.text_muted),
        ("primary.background", shell.accent),
        ("primary.foreground", shell.on_accent),
        ("secondary.background", shell.control_background),
        ("secondary.foreground", shell.text),
        ("secondary.hover.background", shell.row_hover),
        ("accent.background", shell.row_hover),
        ("accent.foreground", shell.text),
        ("popover.background", shell.surface),
        ("popover.foreground", shell.text),
        ("list.active.background", shell.row_active),
        ("list.hover.background", shell.row_hover),
        ("danger.background", shell.danger),
        ("danger.foreground", shell.on_accent),
        ("warning.background", shell.warning),
        ("warning.foreground", shell.on_accent),
        ("success.background", shell.success),
        ("success.foreground", shell.on_accent),
        ("info.background", shell.info),
        ("info.foreground", shell.on_accent),
        ("switch.background", shell.border),
        ("switch.thumb.background", shell.surface),
        ("sidebar.background", shell.sidebar_background),
        ("sidebar.foreground", shell.text),
        ("sidebar.border", shell.border),
        ("tab_bar.background", shell.chrome_background),
        ("status_bar.background", shell.chrome_background),
        ("title_bar.background", shell.chrome_background),
        ("base.red", shell.danger),
        ("base.yellow", shell.warning),
        ("base.green", shell.success),
        ("base.blue", shell.info),
        ("base.cyan", theme.syntax.ty),
        ("base.magenta", theme.syntax.math),
    ]
    .into_iter()
    .map(|(key, color)| (key.to_owned(), Value::String(hex(color))))
    .collect();
    json!({
        "name": name,
        "mode": mode,
        "font.family": theme.ui_font.as_ref(),
        "font.size": shell.ui_font_size / CONTROL_TEXT_RATIO,
        "mono_font.family": theme.mono_font.as_ref(),
        "mono_font.size": shell.ui_font_size,
        // The library stores radii as whole pixels.
        "radius": whole(shell.radius_md),
        "radius.lg": whole(shell.radius_lg),
        "shadow": true,
        "colors": colors,
    })
}

fn whole(length: f32) -> u32 {
    // Radii are small positive token values, so the cast cannot truncate.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "radius tokens are small non-negative lengths"
    )]
    let pixels = length.round().max(0.0) as u32;
    pixels
}

/// `#rrggbbaa`, the form gpui parses.
fn hex(color: Hsla) -> String {
    let Rgba { r, g, b, a } = Rgba::from(color);
    format!(
        "#{:02x}{:02x}{:02x}{:02x}",
        channel(r),
        channel(g),
        channel(b),
        channel(a)
    )
}

fn channel(value: f32) -> u8 {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the value is clamped to 0..=255 first"
    )]
    let byte = (value.clamp(0.0, 1.0) * 255.0).round() as u8;
    byte
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_round_trip_through_hex() {
        let color: Hsla = gpui::rgba(0x2f6f_d038).into();
        assert_eq!(hex(color), "#2f6fd038");
        let parsed: Hsla = Rgba::try_from(hex(color).as_str())
            .expect("gpui parses its own hex")
            .into();
        assert!((parsed.h - color.h).abs() < 0.01);
        assert!((parsed.a - color.a).abs() < 0.01);
    }

    #[test]
    fn the_document_parses_for_both_themes() {
        for theme in [Theme::light(), Theme::dark()] {
            let value = config_json(&theme);
            let config: ThemeConfig =
                serde_json::from_value(value.clone()).expect("a valid theme file");
            assert_eq!(config.mode.is_dark(), theme.is_dark());
            assert_eq!(
                value["colors"]["muted.foreground"],
                json!(hex(theme.shell.text_muted)),
                "placeholder, tooltip and disabled labels inherit the readable token"
            );
            assert_eq!(
                value["colors"]["popover.foreground"],
                json!(hex(theme.shell.text))
            );
            assert_eq!(
                value["colors"]["primary.background"],
                json!(hex(theme.shell.accent))
            );
            assert_eq!(
                value["colors"]["danger.background"],
                json!(hex(theme.shell.danger))
            );
        }
    }

    #[test]
    fn control_text_lands_on_the_chrome_font_size() {
        let theme = Theme::light();
        let base = config_json(&theme)["font.size"].as_f64().expect("a number");
        #[allow(clippy::cast_possible_truncation, reason = "a small font size")]
        let small = (base as f32) * CONTROL_TEXT_RATIO;
        assert!((small - theme.shell.ui_font_size).abs() < 0.01);
    }
}
