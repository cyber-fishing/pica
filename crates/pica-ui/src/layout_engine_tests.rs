use super::*;
use pica_markdown::{CustomBlockRule, CustomInlineRule};

#[test]
fn line_height_never_overlaps_even_under_extreme_inline_and_heading_scales() {
    let theme = WorkbenchTheme::new(true);
    let typography = TypographySettings {
        font_size: 18.0,
        line_height: 1.2, // minimum legal line height
        ..TypographySettings::default()
    };
    let mut styles = SyntaxStylesSettings::default();
    styles.strong.font_scale = Some(1.25);
    styles.strong.background = Some("amber".to_owned());
    styles.h1.font_scale = Some(2.5);
    styles.h1.line_height = Some(1.15);

    let sheet = DocumentStyleSheet::resolve(theme, &typography, &styles);

    // Paragraph must expand line_height above 1.25x bold + pill headroom so lines never overlap.
    let bold_px = sheet.strong.resolved_size(sheet.paragraph.font.size);
    assert!(
        sheet.paragraph.font.line_px() >= bold_px + 5.0,
        "paragraph line_px ({}) must exceed scaled bold size ({bold_px}) with headroom",
        sheet.paragraph.font.line_px()
    );

    // H1 at 2.5x must still maintain >= 1.22x line height.
    assert!(sheet.h1.font.size >= 40.0);
    assert!(
        sheet.h1.font.line_px() >= sheet.h1.font.size * 1.22,
        "H1 line_px ({}) must exceed 1.22 * size ({})",
        sheet.h1.font.line_px(),
        sheet.h1.font.size
    );
    // First block collapses margin_top cleanly to 0.
    assert_eq!(sheet.h1.effective_margin_top(true), 0.0);
    assert!(sheet.h1.effective_margin_top(false) > 0.0);
    assert!(sheet.h1.single_line_outer_height(false) > sheet.h1.single_line_outer_height(true));
    assert!(sheet.h1.single_line_outer_height(true) >= sheet.h1.font.line_px());
}

#[test]
fn borders_and_backgrounds_enforce_minimum_text_clearance() {
    let theme = WorkbenchTheme::new(false);
    let typography = TypographySettings::default();
    let mut styles = SyntaxStylesSettings::default();
    styles.quote.border_left = Some(6.0);
    styles.quote.padding_x = Some(0.0); // hostile zero padding
    styles.paragraph.background = Some("indigo".to_owned());
    styles.paragraph.padding_x = Some(0.0);
    styles.paragraph.padding_y = Some(0.0);

    let sheet = DocumentStyleSheet::resolve(theme, &typography, &styles);
    assert!(
        sheet.quote.padding_x >= 14.0,
        "left border (6px) must force padding_x >= 14px; got {}",
        sheet.quote.padding_x
    );
    assert!(
        sheet.paragraph.padding_x >= 10.0 && sheet.paragraph.padding_y >= 6.0,
        "background fill must enforce non-zero padding; got ({}, {})",
        sheet.paragraph.padding_x,
        sheet.paragraph.padding_y
    );
}

#[test]
fn strong_defaults_to_distinct_color_and_accepts_custom_hex_and_tokens() {
    let dark = WorkbenchTheme::new(true);
    let light = WorkbenchTheme::new(false);
    let typo = TypographySettings::default();

    let dark_sheet = DocumentStyleSheet::resolve(dark, &typo, &SyntaxStylesSettings::default());
    assert_ne!(dark_sheet.strong.color, Some(dark.ink));

    let light_sheet = DocumentStyleSheet::resolve(light, &typo, &SyntaxStylesSettings::default());
    assert_ne!(light_sheet.strong.color, Some(light.ink));

    let mut custom = SyntaxStylesSettings::default();
    custom.strong.color = Some("#FF6B4A".to_owned());
    let custom_sheet = DocumentStyleSheet::resolve(dark, &typo, &custom);
    assert_eq!(
        custom_sheet.strong.color,
        crate::theme::parse_hex_color("#FF6B4A")
    );
}

#[test]
fn custom_inline_font_scale_and_block_clearance_expand_line_height_safely() {
    let theme = WorkbenchTheme::new(false);
    let typography = TypographySettings {
        font_size: 16.0,
        line_height: 1.2,
        ..TypographySettings::default()
    };
    let rules = CustomSyntaxRuleSet {
        inline: vec![CustomInlineRule {
            id: "large-pill".to_owned(),
            name: "Big Tag".to_owned(),
            font_scale: Some(1.30),
            background: Some("amber".to_owned()),
            ..CustomInlineRule::default()
        }],
        block: vec![CustomBlockRule {
            padding_x: Some(0.0),
            padding_y: Some(0.0),
            accent_bar_color: Some("indigo".to_owned()),
            top_bar: Some(true),
            ..CustomBlockRule::preset_card()
        }],
    };
    let sheet = DocumentStyleSheet::resolve_with_custom_syntax(
        theme,
        &typography,
        &SyntaxStylesSettings::default(),
        &rules,
    );
    let inline_style = ResolvedCustomInlineStyle::resolve(&rules.inline[0], theme);
    let scaled_px = inline_style.resolved_size(sheet.paragraph.font.size);
    assert!(
        sheet.paragraph.font.line_px() >= scaled_px + 4.0,
        "paragraph line_px ({}) must exceed custom inline size ({scaled_px}) with headroom",
        sheet.paragraph.font.line_px()
    );

    let block_box = ResolvedCustomBlockBox::resolve(&rules.block[0], theme, sheet.paragraph);
    assert!(block_box.padding_x >= 14.0);
    assert!(block_box.padding_y >= 10.0);
    assert!(block_box.top_bar);
    assert!(block_box.accent_bar_color.is_some());
}

#[test]
fn css_margin_collapsing_eliminates_double_block_gaps() {
    let theme = WorkbenchTheme::new(true);
    let typo = TypographySettings::default();
    let sheet = DocumentStyleSheet::resolve(theme, &typo, &SyntaxStylesSettings::default());
    let src = "# Heading 1\n\n## Heading 2\n\n> A quote\n\n```rust\nlet x = 1;\n```\n\n\n### After double blank\n";
    let rope = pica_buffer::Rope::from(src);
    let syntax = pica_markdown::SyntaxTree::parse(&rope, pica_markdown::DialectFlags::pica());

    let mut heading2_idx = None;
    let mut code_idx = None;
    let mut heading3_idx = None;
    for i in 0..syntax.top_level_count() {
        let kind = syntax.top_level_kind(i);
        if kind == Some(pica_markdown::SyntaxKind::Heading) && i > 0 && heading2_idx.is_none() {
            heading2_idx = Some(i);
        } else if kind == Some(pica_markdown::SyntaxKind::FencedCodeBlock) {
            code_idx = Some(i);
        } else if kind == Some(pica_markdown::SyntaxKind::Heading) && heading2_idx.is_some() {
            heading3_idx = Some(i);
        }
    }
    let h2_idx = heading2_idx.expect("H2 block");
    let c_idx = code_idx.expect("code block");
    let h3_idx = heading3_idx.expect("H3 block");

    // Block 0 collapses margin_top to 0.
    assert_eq!(sheet.h1.collapsed_margin_top(true, 0.0), 0.0);

    // H1 -> (single blank) -> H2: prev_mb + collapsed_mt == max(h1.mb, h2.mt) < h1.mb + h2.mt.
    for policy in [
        pica_editor::ProjectionPolicy::LiveWysiwyg,
        pica_editor::ProjectionPolicy::Reading,
    ] {
        let (first, prev_mb) =
            sheet.preceding_block_margin_bottom(&syntax, &rope, h2_idx, policy, false, 0.0);
        assert!(!first);
        assert!((prev_mb - sheet.h1.margin_bottom).abs() < 0.01);
        let mt = sheet.h2.collapsed_margin_top(first, prev_mb);
        let combined = prev_mb + mt;
        let expected = sheet.h1.margin_bottom.max(sheet.h2.margin_top);
        assert!(
            (combined - expected).abs() < 0.01,
            "H1->H2 collapsed gap must equal max(mb, mt)={expected}, got {combined}"
        );
        assert!(combined < sheet.h1.margin_bottom + sheet.h2.margin_top);

        // Quote -> (single blank) -> CodeBlock collapses cleanly.
        let (c_first, q_mb) =
            sheet.preceding_block_margin_bottom(&syntax, &rope, c_idx, policy, false, 0.0);
        assert!(!c_first);
        assert!((q_mb - sheet.quote.margin_bottom).abs() < 0.01);
        let c_mt = sheet.code_block.collapsed_margin_top(c_first, q_mb);
        assert!(
            ((q_mb + c_mt) - sheet.quote.margin_bottom.max(sheet.code_block.margin_top)).abs()
                < 0.01
        );

        // Double blank line (\n\n\n) before H3 does NOT collapse against code block's mb.
        let (h3_first, before_h3_mb) =
            sheet.preceding_block_margin_bottom(&syntax, &rope, h3_idx, policy, false, 0.0);
        assert!(!h3_first);
        assert_eq!(before_h3_mb, 0.0);
        assert_eq!(
            sheet.h3.collapsed_margin_top(h3_first, before_h3_mb),
            sheet.h3.margin_top
        );
    }
}

#[test]
fn calm_default_syntax_palette_preserves_contrast_hierarchy_and_neutral_prose() {
    use crate::theme::CalloutFamily;

    let lum = |c: Color| 0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b;
    let composite = |fg: Color, bg: Color| {
        let a = fg.a.clamp(0.0, 1.0);
        Color {
            r: fg.r * a + bg.r * (1.0 - a),
            g: fg.g * a + bg.g * (1.0 - a),
            b: fg.b * a + bg.b * (1.0 - a),
            a: 1.0,
        }
    };
    let contrast = |fg: Color, bg: Color| {
        let l1 = lum(fg).max(lum(bg));
        let l2 = lum(fg).min(lum(bg));
        (l1 + 0.05) / (l2 + 0.05)
    };
    let to_srgb = |x: f32| {
        let c = x.clamp(0.0, 1.0);
        if c <= 0.003_130_8 {
            12.92 * c
        } else {
            1.055 * c.powf(1.0 / 2.4) - 0.055
        }
    };
    let srgb_spread = |c: Color| {
        let (r, g, b) = (to_srgb(c.r), to_srgb(c.g), to_srgb(c.b));
        r.max(g).max(b) - r.min(g).min(b)
    };

    for dark in [false, true] {
        let theme = WorkbenchTheme::new(dark);
        let sheet = DocumentStyleSheet::default_for_theme(theme);

        // Headings and bold stand out through pure ink depth (never dimmer in dark mode).
        if dark {
            assert!(lum(theme.syntax.heading) > lum(theme.ink));
            assert!(lum(theme.strong) > lum(theme.ink));
        } else {
            assert!(lum(theme.syntax.heading) < lum(theme.ink));
            assert!(lum(theme.strong) < lum(theme.ink));
        }

        // Bold, headings, inline code, keywords, and quote bar stay neutral (Issue #583).
        assert!(srgb_spread(theme.strong) < 0.04, "strong must stay neutral");
        assert!(
            srgb_spread(theme.syntax.heading) < 0.04,
            "heading must stay neutral"
        );
        assert!(
            srgb_spread(theme.syntax.code) < 0.05,
            "inline code must stay neutral"
        );
        assert!(
            srgb_spread(theme.syntax.keyword) < 0.04,
            "keyword must stay neutral"
        );
        assert!(
            srgb_spread(sheet.quote.accent_color) < 0.04,
            "quote rule must stay neutral"
        );
        // Single restrained accent shared across links and code literals.
        assert_eq!(theme.syntax.string, theme.syntax.link);
        assert_eq!(theme.syntax.number, theme.syntax.link);
        // Open editorial defaults: no side-accent callout bar, no outer code card border,
        // and opaque calibrated washes avoiding dark linear-light glare.
        assert_eq!(sheet.callout.border_left, 0.0);
        assert_eq!(sheet.code_block.accent_color, Color::TRANSPARENT);
        assert_eq!(sheet.inline_code.background.map(|c| c.a), Some(1.0));
        assert_eq!(sheet.highlight.background.map(|c| c.a), Some(1.0));
        assert!(sheet.quote.background.is_none());
        assert!(sheet.math_block.background.is_none());
        assert!(sheet.h1.border_bottom > 0.0);
        assert!(sheet.h1.font.size > sheet.h2.font.size);
        assert!(sheet.h2.font.size > sheet.h3.font.size);
        assert!(sheet.h3.font.size > sheet.h4.font.size);

        // Every syntax token meets WCAG AA (>= 4.5:1) over both paper and sunken code surfaces.
        let tokens = [
            ("strong", theme.strong),
            ("heading", theme.syntax.heading),
            ("link", theme.syntax.link),
            ("code", theme.syntax.code),
            ("comment", theme.syntax.comment),
            ("keyword", theme.syntax.keyword),
            ("string", theme.syntax.string),
            ("number", theme.syntax.number),
            ("type", theme.syntax.ty),
            ("function", theme.syntax.function),
            ("property", theme.syntax.property),
            ("operator", theme.syntax.operator),
            ("delimiter", theme.syntax.syntax_delimiter),
        ];
        for (name, color) in tokens {
            for (surf_name, surface) in [("paper", theme.paper), ("sunken", theme.sunken)] {
                let ratio = contrast(composite(color, surface), surface);
                assert!(
                    ratio >= 4.5,
                    "syntax token {name} over {surf_name} (dark={dark}) contrast {ratio:.2} < 4.5"
                );
            }
        }

        // Every callout title accent stays legible over its own callout surface fill.
        for family in [
            CalloutFamily::Info,
            CalloutFamily::Success,
            CalloutFamily::Warning,
            CalloutFamily::Danger,
        ] {
            let (accent, fill) = theme.callout_colors(family);
            let bg = composite(fill, theme.paper);
            let ratio = contrast(composite(accent, bg), bg);
            assert!(
                ratio >= 4.5,
                "callout {family:?} (dark={dark}) contrast {ratio:.2} < 4.5"
            );
        }
    }
}

#[test]
fn page_rail_enforces_zero_jitter_and_narrow_backoff_across_modes() {
    use pica_editor::ProjectionPolicy;
    use pica_settings::LiveLineNumbersMode;

    for viewport_w in [460.0_f32, 540.0, 640.0, 900.0, 1280.0, 1800.0] {
        for page_margin in [16.0_f32, 44.0, 96.0, 140.0] {
            for max_line_width in [480.0_f32, 688.0, 1080.0] {
                let mut t_off = TypographySettings {
                    page_margin,
                    max_line_width,
                    live_line_numbers: LiveLineNumbersMode::Off,
                    ..TypographySettings::default()
                };
                let r_off =
                    ResolvedPageRail::solve(viewport_w, &t_off, ProjectionPolicy::LiveWysiwyg);
                t_off.live_line_numbers = LiveLineNumbersMode::FocusHover;
                let r_focus =
                    ResolvedPageRail::solve(viewport_w, &t_off, ProjectionPolicy::LiveWysiwyg);
                t_off.live_line_numbers = LiveLineNumbersMode::SubtleAlways;
                let r_always =
                    ResolvedPageRail::solve(viewport_w, &t_off, ProjectionPolicy::LiveWysiwyg);

                assert!(
                    (r_always.content_x - r_off.content_x).abs() < 0.01
                        && (r_focus.content_x - r_off.content_x).abs() < 0.01,
                    "zero-jitter violated at vw={viewport_w}, pm={page_margin}, mlw={max_line_width}: off={} always={}",
                    r_off.content_x,
                    r_always.content_x
                );
                assert!(
                    (r_always.content_w - r_off.content_w).abs() < 0.01,
                    "content width shifted when toggling rail: off={} always={}",
                    r_off.content_w,
                    r_always.content_w
                );
                if r_always.rail_visible {
                    assert!(r_always.content_w >= 420.0);
                    assert!(r_always.left_outer_pad >= 8.0);
                }
            }
        }
    }

    // RawSource already has its full per-line source gutter so Live rail stays off.
    let t_always = TypographySettings {
        live_line_numbers: LiveLineNumbersMode::SubtleAlways,
        ..TypographySettings::default()
    };
    let raw = ResolvedPageRail::solve(1280.0, &t_always, ProjectionPolicy::RawSource);
    assert!(!raw.rail_visible);
    assert_eq!(raw.rail_total(), 0.0);
}

#[test]
fn layout_margin_sniper_finds_zero_negative_safety_margins_and_anchor_stays_in_first_line() {
    let report = super::sniper::run_layout_margin_sniper(0x594_2026_u64, 6, 12, 5);
    assert!(report.evaluated >= 200, "sniper must explore broadly");
    assert!(
        report.global_min_margin >= 0.0,
        "Layout Margin Sniper discovered negative safety margin {:.3} on {:?}",
        report.global_min_margin,
        report.top_tightest.first()
    );

    // Explicitly verify `anchor_top_offset` sits strictly inside `collapsed_mt + padding_y + line_px`.
    let sheet = DocumentStyleSheet::default_for_theme(WorkbenchTheme::new(false));
    for lvl in 1..=4 {
        let hb = sheet.heading(lvl);
        let mt = hb.collapsed_margin_top(false, sheet.paragraph.margin_bottom);
        let y = hb.anchor_top_offset(16.0, mt);
        assert!(
            y >= mt + hb.padding_y,
            "anchor must not float in top margin"
        );
        assert!(
            y + 16.0 <= mt + hb.padding_y + hb.font.line_px() + 0.01,
            "anchor must stay within first heading line"
        );
    }
}
