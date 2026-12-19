//! Minimal Pica app icon renderer and live Light/Dark Dock & taskbar adaptation
//! (`rune::set_app_icon_choice(AppIcon::Pair { light, dark })`).
//!
//! Renders the canonical `> #` Pica mark directly from pure SVG via `resvg`:
//! - **Dark**: matte `#141416` tile, vermilion `#FF4D2E` chevron `>`, crisp `#FAFAFA` `#`.
//! - **Light**: porcelain `#F4F4F6` tile, vermilion `#F04426` chevron `>`, obsidian `#18181B` `#`.
//! - **macOS HIG Grid (`macos_inset`)**: uses Apple's standard `824×824` squircle inside a
//!   `1024×1024` canvas (`103×103` inside `128×128`, leaving `12.5px` / `~9.8%` transparent
//!   margin on all 4 sides + soft grounded shadow + subtle hairline rim) so Pica's Dock icon
//!   matches native macOS icons (Terminal, Finder, etc.) pixel-for-pixel instead of appearing
//!   ~24% oversized.
//! - **Pending attention**: a clean red notification dot in the top-right corner
//!   when Agent Review proposals or inline Agent edits await review.

/// Runtime Dock/taskbar icon resolution in physical pixels (512px keeps Retina Dock
/// magnification and `Cmd+Tab` application switcher razor-sharp).
const RUNTIME_ICON_PX: u32 = 512;

/// Builds the full-bleed minimal `> #` SVG source (used on Linux/Windows taskbars and trays).
#[must_use]
pub(crate) fn build_icon_svg(dark: bool, pending_attention: bool) -> String {
    build_icon_svg_for_platform(dark, pending_attention, false)
}

/// Builds the canonical minimal `> #` SVG source for Dark or Light mode, optionally
/// inset to Apple's macOS 11+ Human Interface Guidelines `824/1024` (`103/128`) squircle grid.
#[must_use]
pub(crate) fn build_icon_svg_for_platform(
    dark: bool,
    pending_attention: bool,
    macos_inset: bool,
) -> String {
    let (bg_fill, rim_stroke, rim_opacity, chevron, hash) = if dark {
        ("#141416", "#FFFFFF", "0.11", "#FF4D2E", "#FAFAFA")
    } else {
        ("#F4F4F6", "#000000", "0.08", "#F04426", "#18181B")
    };

    if macos_inset {
        let badge_svg = if pending_attention {
            format!(
                "\n      <circle cx=\"106\" cy=\"22\" r=\"13.5\" fill=\"{bg_fill}\"/>\n      <circle cx=\"106\" cy=\"22\" r=\"10\" fill=\"#FF3B30\"/>"
            )
        } else {
            String::new()
        };

        return format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 128 128">
  <defs>
    <filter id="pica-shadow" x="0" y="0" width="128" height="128" filterUnits="userSpaceOnUse">
      <feGaussianBlur in="SourceGraphic" stdDeviation="1.8"/>
    </filter>
    <clipPath id="pica-squircle">
      <rect x="12.5" y="12.5" width="103" height="103" rx="23"/>
    </clipPath>
  </defs>
  <rect x="12.5" y="14.0" width="103" height="103" rx="23" fill="#000000" fill-opacity="0.22" filter="url(#pica-shadow)"/>
  <g clip-path="url(#pica-squircle)">
    <rect x="12.5" y="12.5" width="103" height="103" rx="23" fill="{bg_fill}"/>
    <g transform="translate(12.5 12.5) scale(0.8046875)">
      <path d="M28 42 L46 64 L28 86" fill="none" stroke="{chevron}" stroke-width="8.5" stroke-linecap="round" stroke-linejoin="round"/>
      <line x1="71" y1="40" x2="63" y2="88" stroke="{hash}" stroke-width="8.5" stroke-linecap="round"/>
      <line x1="91" y1="40" x2="83" y2="88" stroke="{hash}" stroke-width="8.5" stroke-linecap="round"/>
      <line x1="57" y1="55" x2="99" y2="55" stroke="{hash}" stroke-width="8.5" stroke-linecap="round"/>
      <line x1="53" y1="73" x2="95" y2="73" stroke="{hash}" stroke-width="8.5" stroke-linecap="round"/>{badge_svg}
    </g>
  </g>
  <rect x="13" y="13" width="102" height="102" rx="22.5" fill="none" stroke="{rim_stroke}" stroke-opacity="{rim_opacity}" stroke-width="1"/>
</svg>
"##
        );
    }

    let badge_svg = if pending_attention {
        format!(
            "\n  <circle cx=\"106\" cy=\"22\" r=\"13.5\" fill=\"{bg_fill}\"/>\n  <circle cx=\"106\" cy=\"22\" r=\"10\" fill=\"#FF3B30\"/>"
        )
    } else {
        String::new()
    };

    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 128 128">
  <rect width="128" height="128" rx="28" fill="{bg_fill}"/>
  <path d="M28 42 L46 64 L28 86" fill="none" stroke="{chevron}" stroke-width="8.5" stroke-linecap="round" stroke-linejoin="round"/>
  <line x1="71" y1="40" x2="63" y2="88" stroke="{hash}" stroke-width="8.5" stroke-linecap="round"/>
  <line x1="91" y1="40" x2="83" y2="88" stroke="{hash}" stroke-width="8.5" stroke-linecap="round"/>
  <line x1="57" y1="55" x2="99" y2="55" stroke="{hash}" stroke-width="8.5" stroke-linecap="round"/>
  <line x1="53" y1="73" x2="95" y2="73" stroke="{hash}" stroke-width="8.5" stroke-linecap="round"/>{badge_svg}
</svg>
"##
    )
}

/// Builds a crisp minimal `> #` SVG for the OS menu bar / system tray.
///
/// On macOS (`monochrome_template == true`), renders pure black strokes on a
/// transparent background so `NSStatusItem` template rendering automatically
/// adapts to light and dark menu bars. On Linux / Windows, uses the canonical
/// high-contrast dark tile with vermilion `>` and crisp `#`.
#[must_use]
pub(crate) fn build_tray_icon_svg(monochrome_template: bool) -> String {
    if monochrome_template {
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 128 128">
  <path d="M18 36 L44 64 L18 92" fill="none" stroke="#000000" stroke-width="11" stroke-linecap="round" stroke-linejoin="round"/>
  <line x1="72" y1="32" x2="62" y2="96" stroke="#000000" stroke-width="11" stroke-linecap="round"/>
  <line x1="98" y1="32" x2="88" y2="96" stroke="#000000" stroke-width="11" stroke-linecap="round"/>
  <line x1="54" y1="52" x2="110" y2="52" stroke="#000000" stroke-width="11" stroke-linecap="round"/>
  <line x1="48" y1="76" x2="104" y2="76" stroke="#000000" stroke-width="11" stroke-linecap="round"/>
</svg>
"##
        .to_owned()
    } else {
        build_icon_svg(true, false)
    }
}

/// Renders Pica's menu bar / system tray icon into an RGBA PNG byte buffer.
pub(crate) fn render_tray_icon_png(
    monochrome_template: bool,
    size: u32,
) -> Result<Vec<u8>, String> {
    let svg = build_tray_icon_svg(monochrome_template);
    let opt = resvg::usvg::Options::default();
    let tree = resvg::usvg::Tree::from_str(&svg, &opt)
        .map_err(|err| format!("parse pica tray icon svg: {err}"))?;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(size, size)
        .ok_or_else(|| format!("allocate {size}x{size} tray icon pixmap"))?;
    let sx = size as f32 / tree.size().width().max(1.0);
    let sy = size as f32 / tree.size().height().max(1.0);
    let transform = resvg::tiny_skia::Transform::from_scale(sx, sy);
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    pixmap
        .encode_png()
        .map_err(|err| format!("encode pica tray icon png: {err}"))
}

/// Renders Pica's icon into an RGBA PNG byte buffer at `size × size` pixels.
#[cfg(test)]
pub(crate) fn render_icon_png(
    dark: bool,
    pending_attention: bool,
    size: u32,
) -> Result<Vec<u8>, String> {
    render_icon_png_for_platform(dark, pending_attention, false, size)
}

/// Renders Pica's icon into an RGBA PNG byte buffer at `size × size` pixels,
/// optionally applying Apple's macOS HIG `824/1024` outer transparent margin.
pub(crate) fn render_icon_png_for_platform(
    dark: bool,
    pending_attention: bool,
    macos_inset: bool,
    size: u32,
) -> Result<Vec<u8>, String> {
    icon_pixmap(dark, pending_attention, macos_inset, size)?
        .encode_png()
        .map_err(|err| format!("encode pica app icon png: {err}"))
}

/// Only rasterise the small in-app mark once per theme, on first use.
pub(crate) fn about_icon(dark: bool) -> Option<&'static rune::Pixels> {
    use std::sync::OnceLock;
    static DARK: OnceLock<Option<rune::Pixels>> = OnceLock::new();
    static LIGHT: OnceLock<Option<rune::Pixels>> = OnceLock::new();
    const SIZE: u32 = 96;
    let cache = if dark { &DARK } else { &LIGHT };
    cache
        .get_or_init(|| {
            let pixels = icon_pixmap(dark, false, false, SIZE).ok()?.take();
            let rgba = crate::rich_islands::async_store::unpremultiply_rgba(pixels);
            Some(rune::Pixels::from_rgba(SIZE, SIZE, rgba))
        })
        .as_ref()
}

fn icon_pixmap(
    dark: bool,
    pending_attention: bool,
    macos_inset: bool,
    size: u32,
) -> Result<resvg::tiny_skia::Pixmap, String> {
    let svg = build_icon_svg_for_platform(dark, pending_attention, macos_inset);
    let opt = resvg::usvg::Options::default();
    let tree = resvg::usvg::Tree::from_str(&svg, &opt)
        .map_err(|err| format!("parse pica app icon svg: {err}"))?;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(size, size)
        .ok_or_else(|| format!("allocate {size}x{size} icon pixmap"))?;
    let sx = size as f32 / tree.size().width().max(1.0);
    let sy = size as f32 / tree.size().height().max(1.0);
    let transform = resvg::tiny_skia::Transform::from_scale(sx, sy);
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    Ok(pixmap)
}

/// Builds a live Light/Dark adaptive [`rune::AppIcon::Pair`].
pub(crate) fn build_runtime_app_icon(pending_attention: bool) -> Result<rune::AppIcon, String> {
    let macos_inset = cfg!(target_os = "macos");
    let light =
        render_icon_png_for_platform(false, pending_attention, macos_inset, RUNTIME_ICON_PX)?;
    let dark = render_icon_png_for_platform(true, pending_attention, macos_inset, RUNTIME_ICON_PX)?;
    Ok(rune::AppIcon::Pair { light, dark })
}

/// Asynchronously renders and applies the adaptive Light/Dark Dock & taskbar
/// icon off the UI thread with a generation fence so stale renders never
/// overwrite newer review-badge toggles.
pub(crate) fn apply_runtime_app_icon_async(pending_attention: bool) {
    static ICON_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    if rune::is_headless() {
        return;
    }
    let expected = ICON_GEN
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        .wrapping_add(1);
    crate::async_slot::spawn_cleanup_or_run("pica-app-icon", move || {
        if let Ok(pair) = build_runtime_app_icon(pending_attention)
            && ICON_GEN.load(std::sync::atomic::Ordering::SeqCst) == expected
        {
            let _ = rune::set_app_icon_choice(pair);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_distinct_light_and_dark_icons_and_red_dot_variant() {
        for pending in [false, true] {
            let pair = build_runtime_app_icon(pending).expect("icon pair renders cleanly");
            let light = pair.shown(false).expect("light icon bytes");
            let dark = pair.shown(true).expect("dark icon bytes");
            assert!(light.starts_with(b"\x89PNG\r\n\x1a\n"));
            assert!(dark.starts_with(b"\x89PNG\r\n\x1a\n"));
            assert_ne!(light, dark, "light and dark icons must visually differ");
        }

        let dark_clean = render_icon_png(true, false, 64).unwrap();
        let dark_dot = render_icon_png(true, true, 64).unwrap();
        assert_ne!(dark_clean, dark_dot);

        let light_clean = render_icon_png(false, false, 64).unwrap();
        let light_dot = render_icon_png(false, true, 64).unwrap();
        assert_ne!(light_clean, light_dot);

        // Dark SVG without dot must stay faithful to the original minimal `> #` mark.
        let dark_svg = build_icon_svg(true, false);
        assert!(dark_svg.contains("fill=\"#141416\""));
        assert!(dark_svg.contains("stroke=\"#FF4D2E\""));
        assert!(dark_svg.contains("stroke=\"#FAFAFA\""));
        assert!(!dark_svg.contains("#FF3B30"));

        let tray_template = render_tray_icon_png(true, 44).unwrap();
        let tray_color = render_tray_icon_png(false, 44).unwrap();
        assert!(tray_template.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(tray_color.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert_ne!(tray_template, tray_color);
    }

    #[test]
    fn macos_inset_icon_respects_apple_hig_transparent_margin() {
        for (dark, dot) in [(true, false), (false, false), (true, true), (false, true)] {
            let png = render_icon_png_for_platform(dark, dot, true, 256).unwrap();
            let pixmap = resvg::tiny_skia::Pixmap::decode_png(&png).expect("valid png");
            // Outer 8px border around all 4 edges must remain 100% transparent (`824/1024` HIG grid
            // leaves ~25px padding at 256x256, with soft shadow & badge well inside the outer 8px).
            for (x, y) in [
                (4, 4),
                (128, 4),
                (251, 4),
                (4, 128),
                (251, 128),
                (4, 251),
                (128, 251),
            ] {
                let px = pixmap.pixel(x, y).expect("in bounds");
                assert_eq!(
                    px.alpha(),
                    0,
                    "expected transparent outer macOS HIG gutter at ({x},{y}) for dark={dark} dot={dot}"
                );
            }
            // Center of the squircle must be 100% opaque.
            assert_eq!(pixmap.pixel(128, 128).unwrap().alpha(), 255);
        }
    }

    fn encode_icns(entries: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
        let body_len: usize = entries.iter().map(|(_, png)| 8 + png.len()).sum();
        let total = 8 + body_len;
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(b"icns");
        out.extend_from_slice(&(total as u32).to_be_bytes());
        for (tag, png) in entries {
            out.extend_from_slice(*tag);
            out.extend_from_slice(&((8 + png.len()) as u32).to_be_bytes());
            out.extend_from_slice(png);
        }
        out
    }

    #[test]
    #[ignore = "regenerates docs/assets/pica.icns and writes preview PNGs on demand"]
    fn write_icon_previews() {
        let icns_specs: [(&[u8; 4], u32); 10] = [
            (b"icp4", 16),
            (b"icp5", 32),
            (b"ic11", 32),
            (b"ic12", 64),
            (b"ic07", 128),
            (b"ic08", 256),
            (b"ic13", 256),
            (b"ic09", 512),
            (b"ic14", 512),
            (b"ic10", 1024),
        ];
        let mut entries = Vec::with_capacity(icns_specs.len());
        for (tag, px) in icns_specs {
            let png = render_icon_png_for_platform(true, false, true, px).unwrap();
            entries.push((tag, png));
        }
        let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let icns_path = repo_root.join("docs/assets/pica.icns");
        std::fs::write(&icns_path, encode_icns(&entries)).unwrap();

        if let Ok(dir) = std::env::var("PICA_ICON_PREVIEW_DIR") {
            let dir = std::path::Path::new(&dir);
            let _ = std::fs::create_dir_all(dir);
            for (name, dark, dot) in [
                ("macos-dark.png", true, false),
                ("macos-light.png", false, false),
                ("macos-dark-dot.png", true, true),
                ("macos-light-dot.png", false, true),
            ] {
                std::fs::write(
                    dir.join(name),
                    render_icon_png_for_platform(dark, dot, true, 512).unwrap(),
                )
                .unwrap();
            }
        }
    }
}
