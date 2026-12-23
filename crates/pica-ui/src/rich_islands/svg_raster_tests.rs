#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;

/// Counts pixels inside `[x0..x1, y0..y1]` that differ noticeably from opaque white.
fn count_non_white_pixels(raster: &RasterizedSvg, x0: u32, y0: u32, x1: u32, y1: u32) -> usize {
    let [w, h] = raster.pixel_size;
    let x1 = x1.min(w);
    let y1 = y1.min(h);
    let mut ink = 0_usize;
    for y in y0.min(h)..y1 {
        for x in x0.min(w)..x1 {
            let idx = ((y * w + x) * 4) as usize;
            let [r, g, b, a] = [
                raster.rgba[idx],
                raster.rgba[idx + 1],
                raster.rgba[idx + 2],
                raster.rgba[idx + 3],
            ];
            if a > 128 && (r < 220 || g < 220 || b < 220) {
                ink += 1;
            }
        }
    }
    ink
}

#[test]
fn svg_text_and_tspan_paint_ink_for_sans_serif_system_ui_and_monospace() {
    for (label, family_attr) in [
        ("default-omitted", ""),
        ("sans-serif", r#"font-family="sans-serif""#),
        (
            "system-ui-stack",
            r#"font-family="system-ui, -apple-system, BlinkMacSystemFont, 'Segoe UI', 'PingFang SC', 'Microsoft YaHei'""#,
        ),
        ("system-ui-only", r#"font-family="system-ui""#),
        (
            "monospace",
            r#"font-family="ui-monospace, SFMono-Regular, Menlo, Consolas, monospace""#,
        ),
    ] {
        let svg = format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="320" height="80" viewBox="0 0 320 80">
  <rect width="320" height="80" fill="white"/>
  <text x="16" y="48" font-size="24" fill="#111111" {family_attr}>Hello <tspan font-weight="bold">Pica SVG</tspan></text>
</svg>"##
        );
        let raster = rasterize_svg_bytes(svg.as_bytes(), 320.0, 1.0)
            .unwrap_or_else(|err| panic!("{label}: failed to rasterize: {err}"));
        assert_eq!(raster.pixel_size, [320, 80]);
        assert_eq!(raster.intrinsic_size, [320.0, 80.0]);

        let ink = count_non_white_pixels(&raster, 10, 16, 300, 64);
        assert!(
            ink >= 120,
            "{label}: expected visible text ink pixels in text box, got only {ink}"
        );
    }
}

#[test]
fn svg_cjk_text_paints_ink_when_system_cjk_font_is_available() {
    let db = shared_svg_fontdb();
    let has_cjk_family = db.faces().any(|face| {
        face.families.iter().any(|(name, _)| {
            let lower = name.to_ascii_lowercase();
            lower.contains("cjk")
                || lower.contains("pingfang")
                || lower.contains("yahei")
                || lower.contains("uming")
                || lower.contains("ukai")
                || lower.contains("wenquanyi")
                || lower.contains("hiragino")
                || lower.contains("simsun")
                || lower.contains("simhei")
                || lower.contains("droid sans fallback")
                || lower.contains("noto sans sc")
        })
    });
    if !has_cjk_family {
        return;
    }

    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="320" height="80" viewBox="0 0 320 80">
  <rect width="320" height="80" fill="white"/>
  <text x="20" y="50" font-size="26" fill="#000000" font-family="PingFang SC, Microsoft YaHei, system-ui, sans-serif">架构图 核心引擎</text>
</svg>"##;
    let raster = rasterize_svg_bytes(svg.as_bytes(), 320.0, 1.0).unwrap();
    let ink = count_non_white_pixels(&raster, 14, 16, 300, 66);
    assert!(
        ink >= 200,
        "expected CJK text to paint visible ink pixels, got only {ink}"
    );
}

#[test]
fn sandbox_blocks_external_file_hrefs_deep_nesting_and_oversized_dimensions() {
    // 1. External local file / file:// image references MUST never read from disk.
    let dir = tempfile::tempdir().unwrap();
    let secret_png = dir.path().join("secret.png");
    let red_png = crate::test_support::MINIMAL_PNG_BYTES;
    std::fs::write(&secret_png, red_png).unwrap();

    let path_str = secret_png.display().to_string();
    let svg_ext = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="64" height="64">
  <rect width="64" height="64" fill="white"/>
  <image href="file:///etc/passwd" x="0" y="0" width="32" height="32"/>
  <image xlink:href="{path_str}" x="0" y="0" width="64" height="64"/>
  <image href="file://{path_str}" x="0" y="0" width="64" height="64"/>
</svg>"#
    );
    let raster = rasterize_svg_bytes(svg_ext.as_bytes(), 64.0, 1.0).unwrap();
    let non_white = count_non_white_pixels(&raster, 0, 0, 64, 64);
    assert_eq!(
        non_white, 0,
        "external file/file:// <image> references must be blocked without reading disk"
    );

    // 2. Deeply nested XML beyond MAX_XML_DEPTH is rejected cleanly.
    let mut deep =
        String::from(r#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10">"#);
    for _ in 0..=MAX_XML_DEPTH + 4 {
        deep.push_str("<g>");
    }
    deep.push_str(r#"<rect width="10" height="10"/>"#);
    for _ in 0..=MAX_XML_DEPTH + 4 {
        deep.push_str("</g>");
    }
    deep.push_str("</svg>");
    let depth_err = rasterize_svg_bytes(deep.as_bytes(), 64.0, 1.0)
        .err()
        .expect("excessive XML nesting must fail");
    assert!(
        depth_err.contains("nesting depth"),
        "unexpected depth error: {depth_err}"
    );

    // 3. Oversized SVG coordinates and requested target sizes clamp cleanly without OOM.
    let huge_svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="999999" height="999999" viewBox="0 0 999999 999999">
  <rect width="999999" height="999999" fill="#224488"/>
</svg>"##;
    let clamped = rasterize_svg_bytes(huge_svg.as_bytes(), 50_000.0, 4.0).unwrap();
    assert!(clamped.pixel_size[0] <= MAX_RASTER_SIDE);
    assert!(clamped.pixel_size[1] <= MAX_RASTER_SIDE);
    assert!(
        u64::from(clamped.pixel_size[0]) * u64::from(clamped.pixel_size[1]) <= MAX_RASTER_PIXELS
    );
}

#[test]
fn text_free_svg_skips_system_font_lookup_while_text_svg_requests_fonts() {
    let pure_shape_svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="80" viewBox="0 0 120 80">
  <rect width="120" height="80" fill="white"/>
  <rect x="12" y="16" width="96" height="48" rx="8" fill="#23324d"/>
  <circle cx="60" cy="40" r="14" fill="#4f74ad"/>
</svg>"##;
    let doc_shape = usvg::roxmltree::Document::parse(pure_shape_svg).unwrap();
    assert_eq!(
        check_xml_bounds(&doc_shape),
        Ok(false),
        "pure-geometry SVG must skip system font scanning"
    );
    let tree = usvg::Tree::from_xmltree(&doc_shape, &svg_parse_options_without_fonts()).unwrap();
    let raster = rasterize_parsed_tree(&tree, 120.0, 1.0).unwrap();
    assert!(
        count_non_white_pixels(&raster, 12, 16, 108, 64) > 1000,
        "pure-geometry SVG must paint shape pixels without loading system fonts"
    );

    for (label, svg) in [
        (
            "plain-text",
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="60" height="30"><text x="4" y="20">Hi</text></svg>"#,
        ),
        (
            "defs-text",
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="60" height="30"><defs><text id="t">Hi</text></defs><use href="#t"/></svg>"##,
        ),
        (
            "namespaced-text",
            r#"<svg:svg xmlns:svg="http://www.w3.org/2000/svg" width="60" height="30"><svg:text x="4" y="20">Hi</svg:text></svg:svg>"#,
        ),
    ] {
        let doc = usvg::roxmltree::Document::parse(svg).unwrap();
        assert_eq!(
            check_xml_bounds(&doc),
            Ok(true),
            "{label}: SVG with text elements must opt into system font lookup"
        );
    }
}
