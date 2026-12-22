use crate::{Settings, StylePresetId};

const SCOPE: &str = ".pica-article.pica-article.pica-article";

#[test]
fn default_settings_emit_nothing() {
    assert_eq!(Settings::default().site_css(), "");
}

#[test]
fn heading_hex_color_beats_gradient_themes() {
    let mut settings = Settings::default();
    settings.styles.h1.color = Some("#AbC123".to_owned());
    let css = settings.site_css();
    assert!(css.starts_with(&format!("{SCOPE} h1 {{ ")), "{css}");
    assert!(css.contains("color: #AbC123; "), "{css}");
    assert!(css.contains("-webkit-text-fill-color: currentcolor; "));
    assert!(css.contains("background-image: none; "));
}

#[test]
fn palette_token_has_fallback_then_light_dark() {
    let mut settings = Settings::default();
    settings.styles.strong.color = Some("amber".to_owned());
    assert_eq!(
        settings.site_css(),
        format!(
            "{SCOPE} strong {{ color: oklch(0.52 0.135 60); \
             color: light-dark(oklch(0.52 0.135 60), oklch(0.79 0.115 70)); }}\n"
        )
    );
}

#[test]
fn typed_text_is_never_emitted() {
    for bad in [
        "red; } body {",
        "</style>",
        "#fff; } *{",
        "#12345g",
        "#ffff",
        "url(x)",
    ] {
        let mut settings = Settings::default();
        let value = Some(bad.to_owned());
        settings.styles.strong.color.clone_from(&value);
        settings.styles.strong.background.clone_from(&value);
        settings.styles.h1.color.clone_from(&value);
        settings.styles.h1.background.clone_from(&value);
        settings.styles.table.accent_color.clone_from(&value);
        settings.styles.thematic_break.color = value;
        assert_eq!(settings.site_css(), "", "{bad}");
    }
}

#[test]
fn non_finite_numbers_are_dropped() {
    let mut settings = Settings::default();
    settings.styles.h1.font_scale = Some(f32::NAN);
    settings.styles.strong.font_scale = Some(f32::INFINITY);
    settings.typography.line_height = f32::NAN;
    assert_eq!(settings.site_css(), "");
}

#[test]
fn every_preset_is_well_formed() {
    for preset in StylePresetId::ALL {
        let mut settings = Settings::default();
        preset.apply_to(&mut settings);
        let css = settings.site_css();
        assert_eq!(css.matches('{').count(), css.matches('}').count());
        assert!(!css.contains("NaN") && !css.contains("inf;"), "{css}");
        assert!(css.lines().all(|line| line.starts_with(SCOPE)), "{css}");
    }
}

#[test]
fn every_target_with_a_color_yields_a_rule() {
    for (target, selector) in [
        ("strong", "strong"),
        ("emphasis", "em"),
        ("inline_code", ":not(pre) > code"),
        ("link", "a"),
        ("strikethrough", "del"),
        ("highlight", "mark"),
        ("h1", "h1"),
        ("h2", "h2"),
        ("h3", "h3"),
        ("h4", "h4"),
        ("paragraph", "p:not("),
        ("quote", "blockquote"),
        ("callout", ".callout"),
        ("code_block", "pre"),
        ("table", "table"),
        ("math_block", ".math.display"),
        ("thematic_break", "hr"),
    ] {
        let mut settings = Settings::default();
        assert!(
            settings
                .styles
                .set_field(target, "color", Some("#123456"))
                .is_ok()
        );
        let css = settings.site_css();
        assert!(
            css.starts_with(&format!("{SCOPE} {selector}")),
            "{target}: {css}"
        );
        assert!(css.contains("#123456"), "{target}: {css}");
    }
}

#[test]
fn margins_clearance_and_sizes_follow_the_app() {
    let mut settings = Settings::default();
    settings.typography.font_size = 20.0;
    settings.styles.h2.font_scale = Some(1.5);
    settings.styles.h2.margin_top = Some(20.0);
    settings.styles.h2.border_left = Some(3.0);
    settings.styles.quote.background = Some("#000".to_owned());
    let css = settings.site_css();
    assert!(css.contains("font-size: 1.25rem; "), "{css}");
    assert!(css.contains("font-size: 1.875rem; "), "{css}");
    assert!(css.contains("padding-left: 11px; "), "{css}");
    assert!(css.contains("padding-top: 6px; padding-right: 16px; "));
    assert!(css.ends_with("> :first-child:first-child:first-child { margin-top: 0; }\n"));
}
