//! WCAG checks for the real semantic tokens and their composited surfaces.

use gpui::{Hsla, Rgba, rgb};

use super::{Palette, Theme};

const NORMAL_TEXT_CONTRAST: f32 = 4.5;

fn rgba(color: Hsla) -> Rgba {
    Rgba::from(color)
}

/// Source-over composition onto one of the opaque theme surfaces.
fn over(foreground: Hsla, background: Rgba) -> Rgba {
    let foreground = rgba(foreground);
    assert_eq!(background.a, 1.0, "theme surfaces are opaque");
    let alpha = foreground.a;
    Rgba {
        r: foreground.r * alpha + background.r * (1.0 - alpha),
        g: foreground.g * alpha + background.g * (1.0 - alpha),
        b: foreground.b * alpha + background.b * (1.0 - alpha),
        a: 1.0,
    }
}

fn linear_channel(channel: f32) -> f32 {
    if channel <= 0.04045 {
        channel / 12.92
    } else {
        ((channel + 0.055) / 1.055).powf(2.4)
    }
}

/// WCAG 2.x relative luminance; HSL lightness is deliberately not involved.
fn relative_luminance(color: Rgba) -> f32 {
    0.2126 * linear_channel(color.r)
        + 0.7152 * linear_channel(color.g)
        + 0.0722 * linear_channel(color.b)
}

fn contrast(foreground: Hsla, background: Rgba) -> f32 {
    let foreground = relative_luminance(over(foreground, background));
    let background = relative_luminance(background);
    let (lighter, darker) = if foreground >= background {
        (foreground, background)
    } else {
        (background, foreground)
    };
    (lighter + 0.05) / (darker + 0.05)
}

fn assert_readable(theme: &Theme, foreground: Hsla, role: &str) {
    let mode = if theme.is_dark() { "dark" } else { "light" };
    let shell = theme.shell;
    let bases = [
        ("paper", rgba(theme.editor_background)),
        ("raised/tooltip", rgba(shell.surface)),
        ("sunken/field/control", rgba(shell.control_background)),
    ];
    for (base_name, base) in bases {
        let states = [
            ("normal", None),
            ("hover", Some(shell.row_hover)),
            ("selected", Some(shell.row_active)),
            ("disabled primary", Some(shell.accent.opacity(0.15))),
            ("notice", Some(shell.notice_background)),
            ("zebra", Some(theme.table_zebra)),
        ];
        for (state, overlay) in states {
            let surface = overlay.map_or(base, |overlay| over(overlay, base));
            let ratio = contrast(foreground, surface);
            assert!(
                ratio >= NORMAL_TEXT_CONTRAST,
                "{mode}: {role}, {state} on {base_name}: {ratio:.3}:1 is below \
                 {NORMAL_TEXT_CONTRAST}:1"
            );
        }
    }
}

#[test]
fn informational_text_meets_wcag_on_every_composited_surface() {
    for theme in [Theme::light(), Theme::dark()] {
        assert_readable(&theme, theme.text, "primary text");
        assert_readable(&theme, theme.text_muted, "editor secondary text");
        assert_readable(
            &theme,
            theme.shell.text_muted,
            "placeholder, tooltip shortcut, search detail, settings help and disabled label",
        );
        assert_eq!(theme.text_muted.a, 1.0);
        assert_eq!(theme.shell.text_muted.a, 1.0);
        let on_accent = contrast(theme.shell.on_accent, rgba(theme.shell.accent));
        assert!(
            on_accent >= NORMAL_TEXT_CONTRAST,
            "text on accent: {on_accent:.3}:1"
        );
    }
}

#[test]
fn focus_and_danger_are_legible_on_selected_and_raised_surfaces() {
    for theme in [Theme::light(), Theme::dark()] {
        let shell = theme.shell;
        let navigation = rgba(shell.sidebar_background);
        let selected = over(shell.row_active, navigation);
        assert!(contrast(shell.focus_ring, navigation) >= 3.0);
        assert!(contrast(shell.focus_ring, selected) >= 3.0);
        assert!(contrast(shell.danger, rgba(shell.surface)) >= 3.0);
    }
}

#[test]
fn readable_text_and_non_text_decoration_have_distinct_tokens() {
    for palette in [Palette::light(), Palette::dark()] {
        let theme = Theme::from_palette(&palette);
        assert_ne!(palette.readable_muted, palette.decorative_faint);
        assert_eq!(theme.text_muted, palette.readable_muted);
        assert_eq!(theme.shell.text_muted, palette.readable_muted);
        assert_eq!(theme.syntax.comment, palette.readable_muted);
        assert_eq!(theme.rule, palette.decorative_faint);
        assert_eq!(theme.quote_bar, palette.decorative_faint);
        assert_eq!(theme.table_rule, palette.decorative_faint);
        assert_eq!(theme.shell.border, palette.decorative_faint);
    }
}

#[test]
fn primary_accent_and_diagnostic_swatches_do_not_drift() {
    for (palette, expected) in [
        (
            Palette::light(),
            [
                0x26231f, 0x2f6fd0, 0xffffff, 0x2f6fd0, 0x2e8b57, 0xc98a12, 0xc8453b, 0x8b5cf6,
                0x168a96,
            ],
        ),
        (
            Palette::dark(),
            [
                0xe6e2d9, 0x6aa1f0, 0x14130f, 0x6aa1f0, 0x58b583, 0xe0aa3e, 0xe56b60, 0xb49af5,
                0x62c5d1,
            ],
        ),
    ] {
        let actual = [
            palette.ink,
            palette.accent,
            palette.on_accent,
            palette.blue,
            palette.green,
            palette.amber,
            palette.red,
            palette.purple,
            palette.cyan,
        ];
        let expected = expected.map(|value| rgb(value).into());
        assert_eq!(actual, expected);
    }
}
