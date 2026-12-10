//! Signature sculptural Pica app icon renderer and live macOS Dock / taskbar
//! adaptation (`rune::set_app_icon_choice(AppIcon::Pair { light, dark })`).
//!
//! Renders Apple macOS HIG-proportioned squircle icons directly from pure SVG
//! via `resvg` with zero system-font dependencies:
//! - Automatically adapts between **Light** (ceramic editorial folio) and
//!   **Dark** (velvety obsidian-indigo night folio) via `AppIcon::Pair`.
//! - Live-syncs its color palette with Pica's active [`AccentPalette`]
//!   (`Indigo`, `Amber`, `Coral`, `Violet`, `Cyan`, `Graphite`).
//! - Surfaces a crisp vermilion corner indicator when Agent Review proposals or
//!   inline Agent edits await review, clearing automatically once resolved.

use pica_settings::AccentPalette;

/// Runtime Dock/taskbar icon resolution in physical pixels.
const RUNTIME_ICON_PX: u32 = 256;

#[derive(Clone, Copy)]
struct IconColors {
    bg_top: &'static str,
    bg_mid: &'static str,
    bg_bot: &'static str,
    outer_stroke: &'static str,
    rim_stroke: &'static str,
    rim_opacity: &'static str,
    folio_top: &'static str,
    folio_bot: &'static str,
    folio_stroke: &'static str,
    rule_stroke: &'static str,
    hash_stroke: &'static str,
    ribbon_top: &'static str,
    ribbon_bot: &'static str,
    caret_dot: &'static str,
}

fn palette_colors(palette: AccentPalette, dark: bool) -> IconColors {
    match (palette, dark) {
        (AccentPalette::Indigo, false) => IconColors {
            bg_top: "#EEF2FF",
            bg_mid: "#DFE7FF",
            bg_bot: "#CBD7FA",
            outer_stroke: "#A9BCFA",
            rim_stroke: "#FFFFFF",
            rim_opacity: "0.85",
            folio_top: "#FFFFFF",
            folio_bot: "#F5F7FF",
            folio_stroke: "#C7D3F8",
            rule_stroke: "#D4DDF8",
            hash_stroke: "#3448B8",
            ribbon_top: "#F26546",
            ribbon_bot: "#D4482D",
            caret_dot: "#F59E3D",
        },
        (AccentPalette::Indigo, true) => IconColors {
            bg_top: "#293669",
            bg_mid: "#1C2447",
            bg_bot: "#131830",
            outer_stroke: "#3E5094",
            rim_stroke: "#9EB2FF",
            rim_opacity: "0.28",
            folio_top: "#232D57",
            folio_bot: "#192040",
            folio_stroke: "#384885",
            rule_stroke: "#2F3D73",
            hash_stroke: "#EFF3FF",
            ribbon_top: "#FF785A",
            ribbon_bot: "#DF4E33",
            caret_dot: "#FFB85C",
        },
        (AccentPalette::Amber, false) => IconColors {
            bg_top: "#FDF6E4",
            bg_mid: "#F7E7C4",
            bg_bot: "#EDD29D",
            outer_stroke: "#DFB874",
            rim_stroke: "#FFFFFF",
            rim_opacity: "0.85",
            folio_top: "#FFFDF8",
            folio_bot: "#FAF3E4",
            folio_stroke: "#E6CFA2",
            rule_stroke: "#EEDDBB",
            hash_stroke: "#8F4F0E",
            ribbon_top: "#E25B41",
            ribbon_bot: "#C13E29",
            caret_dot: "#D9821E",
        },
        (AccentPalette::Amber, true) => IconColors {
            bg_top: "#463119",
            bg_mid: "#2D2012",
            bg_bot: "#1E160D",
            outer_stroke: "#6E4D26",
            rim_stroke: "#F7C986",
            rim_opacity: "0.28",
            folio_top: "#3A2916",
            folio_bot: "#261B0F",
            folio_stroke: "#5E4323",
            rule_stroke: "#4E371E",
            hash_stroke: "#FFF4E0",
            ribbon_top: "#FFAE42",
            ribbon_bot: "#DB7A1F",
            caret_dot: "#FF785A",
        },
        (AccentPalette::Coral, false) => IconColors {
            bg_top: "#FEF1EE",
            bg_mid: "#FCE0DA",
            bg_bot: "#F7C8BF",
            outer_stroke: "#E8A296",
            rim_stroke: "#FFFFFF",
            rim_opacity: "0.85",
            folio_top: "#FFFFFF",
            folio_bot: "#FDF5F3",
            folio_stroke: "#F0C3BA",
            rule_stroke: "#F4D5CE",
            hash_stroke: "#A8332E",
            ribbon_top: "#4C62DB",
            ribbon_bot: "#3447B3",
            caret_dot: "#EB6052",
        },
        (AccentPalette::Coral, true) => IconColors {
            bg_top: "#4E2426",
            bg_mid: "#33181A",
            bg_bot: "#211012",
            outer_stroke: "#7A3A3E",
            rim_stroke: "#FFA8A3",
            rim_opacity: "0.26",
            folio_top: "#411E20",
            folio_bot: "#2B1416",
            folio_stroke: "#683236",
            rule_stroke: "#56292C",
            hash_stroke: "#FFF0EF",
            ribbon_top: "#FF7B72",
            ribbon_bot: "#DA4840",
            caret_dot: "#FFC069",
        },
        (AccentPalette::Violet, false) => IconColors {
            bg_top: "#F5F0FF",
            bg_mid: "#E8DEFD",
            bg_bot: "#D7C6FA",
            outer_stroke: "#B9A0F0",
            rim_stroke: "#FFFFFF",
            rim_opacity: "0.85",
            folio_top: "#FFFFFF",
            folio_bot: "#F8F5FF",
            folio_stroke: "#D4C4F5",
            rule_stroke: "#E0D4F8",
            hash_stroke: "#5735B8",
            ribbon_top: "#F08C3A",
            ribbon_bot: "#D1691F",
            caret_dot: "#8D5CF5",
        },
        (AccentPalette::Violet, true) => IconColors {
            bg_top: "#3B2866",
            bg_mid: "#261A45",
            bg_bot: "#18112E",
            outer_stroke: "#5D429C",
            rim_stroke: "#CCB5FF",
            rim_opacity: "0.28",
            folio_top: "#312157",
            folio_bot: "#20163B",
            folio_stroke: "#503987",
            rule_stroke: "#412E6E",
            hash_stroke: "#F5F0FF",
            ribbon_top: "#C586FF",
            ribbon_bot: "#8E4CE6",
            caret_dot: "#FFB85C",
        },
        (AccentPalette::Cyan, false) => IconColors {
            bg_top: "#ECF9FC",
            bg_mid: "#D7F0F6",
            bg_bot: "#BCE3ED",
            outer_stroke: "#8EC8D8",
            rim_stroke: "#FFFFFF",
            rim_opacity: "0.85",
            folio_top: "#FFFFFF",
            folio_bot: "#F3FBFD",
            folio_stroke: "#BBE0EA",
            rule_stroke: "#CEEBF2",
            hash_stroke: "#16627D",
            ribbon_top: "#F26546",
            ribbon_bot: "#D4482D",
            caret_dot: "#2297B8",
        },
        (AccentPalette::Cyan, true) => IconColors {
            bg_top: "#1E404F",
            bg_mid: "#142B36",
            bg_bot: "#0D1C24",
            outer_stroke: "#30657C",
            rim_stroke: "#90DEF2",
            rim_opacity: "0.28",
            folio_top: "#193643",
            folio_bot: "#11242D",
            folio_stroke: "#29566B",
            rule_stroke: "#214657",
            hash_stroke: "#EAF9FD",
            ribbon_top: "#55D2F2",
            ribbon_bot: "#259CBD",
            caret_dot: "#FFB85C",
        },
        (AccentPalette::Graphite, false) => IconColors {
            bg_top: "#F4F5F8",
            bg_mid: "#E7E9EF",
            bg_bot: "#D6DAE3",
            outer_stroke: "#B9BFC9",
            rim_stroke: "#FFFFFF",
            rim_opacity: "0.88",
            folio_top: "#FFFFFF",
            folio_bot: "#F7F8FA",
            folio_stroke: "#D1D5DE",
            rule_stroke: "#DFE2E9",
            hash_stroke: "#252932",
            ribbon_top: "#F26546",
            ribbon_bot: "#D4482D",
            caret_dot: "#556075",
        },
        (AccentPalette::Graphite, true) => IconColors {
            bg_top: "#333640",
            bg_mid: "#23252C",
            bg_bot: "#17191E",
            outer_stroke: "#4E5363",
            rim_stroke: "#D4D9E6",
            rim_opacity: "0.22",
            folio_top: "#2B2E36",
            folio_bot: "#1E2026",
            folio_stroke: "#444957",
            rule_stroke: "#373B47",
            hash_stroke: "#F4F5F8",
            ribbon_top: "#FF6E52",
            ribbon_bot: "#DC4830",
            caret_dot: "#FFB85C",
        },
    }
}

/// Builds the sculptural 1024×1024 Apple HIG squircle SVG for Pica.
///
/// Uses pure vector paths and gradients (no text nodes), guaranteeing crisp,
/// identical rendering across macOS, Linux, and Windows at every resolution.
#[must_use]
pub(crate) fn build_icon_svg(
    palette: AccentPalette,
    dark: bool,
    pending_attention: bool,
) -> String {
    let c = palette_colors(palette, dark);
    let badge_svg = if pending_attention {
        // Crisp Apple-style top-right editorial attention dot with subtle halo ring.
        r##"
  <g>
    <circle cx="844" cy="180" r="102" fill="#000000" opacity="0.18"/>
    <circle cx="844" cy="172" r="94" fill="#FFFFFF" opacity="0.94"/>
    <circle cx="844" cy="172" r="72" fill="url(#pica-badge)"/>
    <circle cx="826" cy="154" r="18" fill="#FFFFFF" opacity="0.32"/>
  </g>"##
    } else {
        ""
    };

    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024" width="1024" height="1024">
  <defs>
    <linearGradient id="pica-bg" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0%" stop-color="{bg_top}"/>
      <stop offset="52%" stop-color="{bg_mid}"/>
      <stop offset="100%" stop-color="{bg_bot}"/>
    </linearGradient>
    <linearGradient id="pica-folio" x1="0" y1="0" x2="0.12" y2="1">
      <stop offset="0%" stop-color="{folio_top}"/>
      <stop offset="100%" stop-color="{folio_bot}"/>
    </linearGradient>
    <linearGradient id="pica-ribbon" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0%" stop-color="{ribbon_top}"/>
      <stop offset="100%" stop-color="{ribbon_bot}"/>
    </linearGradient>
    <linearGradient id="pica-badge" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0%" stop-color="#FF6B57"/>
      <stop offset="100%" stop-color="#DC382C"/>
    </linearGradient>
  </defs>

  <!-- Soft macOS HIG grounded drop shadow -->
  <rect x="104" y="122" width="816" height="816" rx="188" fill="#000000" opacity="0.18"/>
  <rect x="96" y="106" width="832" height="832" rx="192" fill="#000000" opacity="0.10"/>

  <!-- Main macOS squircle body -->
  <rect x="96" y="92" width="832" height="832" rx="192" fill="url(#pica-bg)" stroke="{outer_stroke}" stroke-width="8"/>

  <!-- Subtle top inner glass specular rim -->
  <rect x="108" y="104" width="808" height="808" rx="182" fill="none" stroke="{rim_stroke}" stroke-width="5" opacity="{rim_opacity}"/>

  <!-- Layered editorial folio sheet -->
  <rect x="218" y="206" width="588" height="632" rx="68" fill="#000000" opacity="0.14"/>
  <rect x="218" y="190" width="588" height="632" rx="68" fill="url(#pica-folio)" stroke="{folio_stroke}" stroke-width="6"/>

  <!-- Quiet typesetting guide rules at the foot of the folio -->
  <line x1="306" y1="690" x2="646" y2="690" stroke="{rule_stroke}" stroke-width="18" stroke-linecap="round"/>
  <line x1="306" y1="744" x2="538" y2="744" stroke="{rule_stroke}" stroke-width="18" stroke-linecap="round"/>

  <!-- Signature notched editorial bookmark ribbon -->
  <path d="M 656 190 L 742 190 L 742 350 L 699 316 L 656 350 Z" fill="url(#pica-ribbon)"/>

  <!-- Sculptural slanted Markdown '#' emblem -->
  <g stroke="{hash_stroke}" stroke-width="58" stroke-linecap="round" stroke-linejoin="round" fill="none">
    <line x1="432" y1="322" x2="378" y2="596"/>
    <line x1="572" y1="322" x2="518" y2="596"/>
    <line x1="322" y1="414" x2="626" y2="414"/>
    <line x1="298" y1="510" x2="602" y2="510"/>
  </g>

  <!-- Warm typographic cursor dot on the bottom-right typesetting line -->
  <circle cx="696" cy="744" r="24" fill="{caret_dot}"/>
{badge_svg}
</svg>
"##,
        bg_top = c.bg_top,
        bg_mid = c.bg_mid,
        bg_bot = c.bg_bot,
        outer_stroke = c.outer_stroke,
        rim_stroke = c.rim_stroke,
        rim_opacity = c.rim_opacity,
        folio_top = c.folio_top,
        folio_bot = c.folio_bot,
        folio_stroke = c.folio_stroke,
        rule_stroke = c.rule_stroke,
        hash_stroke = c.hash_stroke,
        ribbon_top = c.ribbon_top,
        ribbon_bot = c.ribbon_bot,
        caret_dot = c.caret_dot,
        badge_svg = badge_svg,
    )
}

/// Renders Pica's icon into an RGBA PNG byte buffer at `size × size` pixels.
pub(crate) fn render_icon_png(
    palette: AccentPalette,
    dark: bool,
    pending_attention: bool,
    size: u32,
) -> Result<Vec<u8>, String> {
    let svg = build_icon_svg(palette, dark, pending_attention);
    let opt = resvg::usvg::Options::default();
    let tree = resvg::usvg::Tree::from_str(&svg, &opt)
        .map_err(|err| format!("parse pica app icon svg: {err}"))?;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(size, size)
        .ok_or_else(|| format!("allocate {size}x{size} icon pixmap"))?;
    let sx = size as f32 / tree.size().width().max(1.0);
    let sy = size as f32 / tree.size().height().max(1.0);
    let transform = resvg::tiny_skia::Transform::from_scale(sx, sy);
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    pixmap
        .encode_png()
        .map_err(|err| format!("encode pica app icon png: {err}"))
}

/// Builds a live Light/Dark adaptive [`rune::AppIcon::Pair`] for `palette`.
pub(crate) fn build_runtime_app_icon(
    palette: AccentPalette,
    pending_attention: bool,
) -> Result<rune::AppIcon, String> {
    let light = render_icon_png(palette, false, pending_attention, RUNTIME_ICON_PX)?;
    let dark = render_icon_png(palette, true, pending_attention, RUNTIME_ICON_PX)?;
    Ok(rune::AppIcon::Pair { light, dark })
}

/// Asynchronously renders and applies the adaptive Light/Dark Dock & taskbar
/// icon off the UI thread so startup and Settings accent changes never block.
pub(crate) fn apply_runtime_app_icon_async(palette: AccentPalette, pending_attention: bool) {
    if rune::is_headless() {
        return;
    }
    let _ = rune::task::spawn("pica-app-icon", move || {
        if let Ok(pair) = build_runtime_app_icon(palette, pending_attention) {
            let _ = rune::set_app_icon_choice(pair);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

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

    fn encode_ico(entries: &[(u32, Vec<u8>)]) -> Vec<u8> {
        let count = entries.len() as u16;
        let header_size = 6 + entries.len() * 16;
        let mut out = Vec::new();
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(&1_u16.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        let mut offset = header_size as u32;
        for (size, png) in entries {
            let dim = if *size >= 256 { 0_u8 } else { *size as u8 };
            out.push(dim);
            out.push(dim);
            out.push(0);
            out.push(0);
            out.extend_from_slice(&1_u16.to_le_bytes());
            out.extend_from_slice(&32_u16.to_le_bytes());
            out.extend_from_slice(&(png.len() as u32).to_le_bytes());
            out.extend_from_slice(&offset.to_le_bytes());
            offset += png.len() as u32;
        }
        for (_, png) in entries {
            out.extend_from_slice(png);
        }
        out
    }

    #[test]
    fn renders_valid_light_and_dark_png_pairs_for_every_accent_palette() {
        let palettes = [
            AccentPalette::Indigo,
            AccentPalette::Amber,
            AccentPalette::Coral,
            AccentPalette::Violet,
            AccentPalette::Cyan,
            AccentPalette::Graphite,
        ];
        for palette in palettes {
            for pending in [false, true] {
                let pair =
                    build_runtime_app_icon(palette, pending).expect("icon pair renders cleanly");
                let light = pair.shown(false).expect("light icon bytes");
                let dark = pair.shown(true).expect("dark icon bytes");
                assert!(light.starts_with(b"\x89PNG\r\n\x1a\n"));
                assert!(dark.starts_with(b"\x89PNG\r\n\x1a\n"));
                assert_ne!(
                    light, dark,
                    "light and dark Dock icons must visually differ ({palette:?})"
                );
            }
        }
        // Pending review badge must visibly alter the rendered Dock icon.
        let clean = render_icon_png(AccentPalette::Indigo, true, false, 64).unwrap();
        let badged = render_icon_png(AccentPalette::Indigo, true, true, 64).unwrap();
        assert_ne!(clean, badged);

        let icns = encode_icns(&[(b"icp6", clean.clone())]);
        assert_eq!(&icns[0..4], b"icns");
        let ico = encode_ico(&[(64, clean)]);
        assert_eq!(&ico[0..4], &[0, 0, 1, 0]);
    }

    /// Run explicitly (`cargo test -p pica-rune-ui regenerate_bundle_icon_assets -- --ignored`)
    /// to regenerate `docs/assets/pica.{svg,icns,ico}` from the canonical SVG source.
    #[test]
    #[ignore = "writes docs/assets/pica.{svg,icns,ico} on demand"]
    fn regenerate_bundle_icon_assets() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let assets = root.join("docs/assets");

        let svg = build_icon_svg(AccentPalette::Indigo, true, false);
        std::fs::write(assets.join("pica.svg"), &svg).unwrap();

        let icns_specs: [(&[u8; 4], u32); 7] = [
            (b"icp4", 16),
            (b"icp5", 32),
            (b"icp6", 64),
            (b"ic07", 128),
            (b"ic08", 256),
            (b"ic09", 512),
            (b"ic10", 1024),
        ];
        let icns_entries: Vec<(&[u8; 4], Vec<u8>)> = icns_specs
            .iter()
            .map(|(tag, sz)| {
                (
                    *tag,
                    render_icon_png(AccentPalette::Indigo, true, false, *sz).unwrap(),
                )
            })
            .collect();
        std::fs::write(assets.join("pica.icns"), encode_icns(&icns_entries)).unwrap();

        let ico_sizes = [16_u32, 24, 32, 48, 64, 128, 256];
        let ico_entries: Vec<(u32, Vec<u8>)> = ico_sizes
            .iter()
            .map(|&sz| {
                (
                    sz,
                    render_icon_png(AccentPalette::Indigo, true, false, sz).unwrap(),
                )
            })
            .collect();
        std::fs::write(assets.join("pica.ico"), encode_ico(&ico_entries)).unwrap();

        let preview = std::path::Path::new("/tmp/pica-tab-icon-visual");
        let _ = std::fs::create_dir_all(preview);
        std::fs::write(
            preview.join("icon-indigo-dark.png"),
            render_icon_png(AccentPalette::Indigo, true, false, 256).unwrap(),
        )
        .unwrap();
        std::fs::write(
            preview.join("icon-indigo-light.png"),
            render_icon_png(AccentPalette::Indigo, false, false, 256).unwrap(),
        )
        .unwrap();
        std::fs::write(
            preview.join("icon-indigo-dark-badge.png"),
            render_icon_png(AccentPalette::Indigo, true, true, 256).unwrap(),
        )
        .unwrap();
        std::fs::write(
            preview.join("icon-amber-dark.png"),
            render_icon_png(AccentPalette::Amber, true, false, 256).unwrap(),
        )
        .unwrap();
    }
}
