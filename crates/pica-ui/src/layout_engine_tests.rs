use super::*;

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
