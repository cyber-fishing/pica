//! Sandboxed, single-fontdb SVG rasterizer and RGBA/PNG helpers shared across
//! Markdown media embeds, standalone Resource Viewer SVG previews, Pica app/tray
//! icons, and Mermaid export pipelines.
//!
//! # Security Sandbox
//!
//! - Bounded raw byte length ([`MAX_SVG_BYTES`]), XML nesting depth
//!   ([`MAX_XML_DEPTH`]), and resolved scene node count ([`MAX_SVG_NODES`]).
//! - Custom [`usvg::ImageHrefResolver`] that unconditionally refuses all
//!   non-`data:` references (`file://`, local paths, `http://`, UNC, FIFOs) and
//!   accepts only bounded, header-validated PNG/JPEG/GIF/WebP `data:` images.
//! - Output raster dimensions clamped to [`MAX_RASTER_SIDE`] per edge and
//!   [`MAX_RASTER_PIXELS`] total pixels before allocating any pixmap.
//!
//! # Single Font Database
//!
//! A single process-wide [`OnceLock`] lazily loads system fonts on first
//! text-bearing SVG render (zero startup cost otherwise) and configures
//! concrete installed fallbacks for CSS generic families plus `system-ui` /
//! `-apple-system` / CJK font aliases across macOS, Windows, and Linux.

use std::fs::File;
use std::io::Read as _;
use std::path::Path;
use std::sync::{Arc, OnceLock};

use pica_media::{Container, decode_raster, probe_bytes};
use resvg::tiny_skia::{IntSize, Pixmap, Transform};
use resvg::usvg::{self, FontFamily, FontResolver, ImageHrefResolver, ImageKind, fontdb};

/// Maximum raw SVG byte length accepted for parsing (32 MiB).
pub const MAX_SVG_BYTES: usize = 32 * 1024 * 1024;
/// Maximum XML element nesting depth allowed inside an SVG document.
pub const MAX_XML_DEPTH: usize = 512;
/// Maximum XML and resolved `usvg` scene nodes allowed before rasterization.
pub const MAX_SVG_NODES: usize = 100_000;
/// Maximum output raster side in physical pixels (4096 px per edge).
pub const MAX_RASTER_SIDE: u32 = 4096;
/// Maximum total pixels per rasterized SVG (16M px = 64 MiB RGBA8 ceiling).
pub const MAX_RASTER_PIXELS: u64 = 16 * 1024 * 1024;
const MAX_EMBEDDED_DATA_IMAGE_BYTES: usize = 4 * 1024 * 1024;

const SANS_SERIF_PREFERRED: &[&str] = &[
    "SF Pro Text",
    "SF Pro",
    "Helvetica Neue",
    "PingFang SC",
    "Inter",
    "Segoe UI",
    "Microsoft YaHei",
    "Noto Sans CJK SC",
    "Noto Sans SC",
    "Noto Sans",
    "DejaVu Sans",
    "Liberation Sans",
    "Ubuntu",
    "Cantarell",
    "Arial",
    "Helvetica",
];

const SERIF_PREFERRED: &[&str] = &[
    "New York",
    "Georgia",
    "Times New Roman",
    "Songti SC",
    "Noto Serif CJK SC",
    "Noto Serif SC",
    "Noto Serif",
    "DejaVu Serif",
    "Liberation Serif",
    "Nimbus Roman",
];

const MONOSPACE_PREFERRED: &[&str] = &[
    "SF Mono",
    "Menlo",
    "JetBrains Mono",
    "Cascadia Mono",
    "Consolas",
    "Noto Sans Mono",
    "DejaVu Sans Mono",
    "Liberation Mono",
    "Ubuntu Mono",
    "Courier New",
    "Nimbus Mono PS",
];

const CURSIVE_PREFERRED: &[&str] = &[
    "Apple Chancery",
    "Comic Sans MS",
    "Noto Sans",
    "DejaVu Sans",
    "Liberation Sans",
];

const FANTASY_PREFERRED: &[&str] = &[
    "Papyrus",
    "Impact",
    "Noto Sans",
    "DejaVu Sans",
    "Liberation Sans",
];

/// Single process-wide system font database shared by export and UI SVG renderers.
static SVG_FONTDB: OnceLock<Arc<fontdb::Database>> = OnceLock::new();
/// Zero-I/O empty font database reused by SVGs that contain no `<text>` elements.
static EMPTY_SVG_FONTDB: OnceLock<Arc<fontdb::Database>> = OnceLock::new();

/// Converts premultiplied RGBA8 pixels (from `tiny-skia`) into straight RGBA8.
#[must_use]
pub fn unpremultiply_rgba(mut pixels: Vec<u8>) -> Vec<u8> {
    for pixel in pixels.as_chunks_mut::<4>().0 {
        match pixel[3] {
            0 => *pixel = [0; 4],
            255 => {}
            alpha => {
                let a = u32::from(alpha);
                for channel in &mut pixel[..3] {
                    *channel = ((u32::from(*channel) * 255 + a / 2) / a).min(255) as u8;
                }
            }
        }
    }
    pixels
}

/// Encodes straight-alpha RGBA8 pixels into PNG bytes via `tiny-skia`.
///
/// # Errors
///
/// Returns an error string when dimensions are zero/overflow, buffer length
/// mismatches, or PNG encoding fails.
pub fn encode_straight_rgba_png(
    width: u32,
    height: u32,
    straight: &[u8],
) -> Result<Vec<u8>, String> {
    if width == 0 || height == 0 {
        return Err("captured subtree has zero dimensions".to_owned());
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| "captured image dimensions overflowed".to_owned())?;
    if straight.len() != expected {
        return Err(format!(
            "captured RGBA buffer length mismatch ({} != {expected})",
            straight.len()
        ));
    }
    let mut premul = Vec::with_capacity(expected);
    for px in straight.as_chunks::<4>().0 {
        let a = u16::from(px[3]);
        let r = ((u16::from(px[0]) * a + 127) / 255) as u8;
        let g = ((u16::from(px[1]) * a + 127) / 255) as u8;
        let b = ((u16::from(px[2]) * a + 127) / 255) as u8;
        premul.extend_from_slice(&[r, g, b, px[3]]);
    }
    let size = IntSize::from_wh(width, height)
        .ok_or_else(|| format!("invalid PNG dimensions {width}x{height}"))?;
    let pixmap = Pixmap::from_vec(premul, size)
        .ok_or_else(|| "could not wrap captured pixels into pixmap".to_owned())?;
    pixmap
        .encode_png()
        .map_err(|err| format!("PNG encoding failed: {err}"))
}

/// Renders a trusted, text-free internal SVG (e.g. app or tray icon) into a
/// premultiplied `tiny-skia` pixmap without scanning system fonts.
///
/// # Errors
///
/// Returns an error string when SVG parsing or pixmap allocation fails.
pub fn render_trusted_svg_pixmap(svg: &str, width: u32, height: u32) -> Result<Pixmap, String> {
    let opt = usvg::Options::default();
    let tree = usvg::Tree::from_str(svg, &opt).map_err(|err| format!("parse svg: {err}"))?;
    let mut pixmap =
        Pixmap::new(width, height).ok_or_else(|| format!("allocate {width}x{height} pixmap"))?;
    let sx = width as f32 / tree.size().width().max(1.0);
    let sy = height as f32 / tree.size().height().max(1.0);
    resvg::render(&tree, Transform::from_scale(sx, sy), &mut pixmap.as_mut());
    Ok(pixmap)
}

/// Renders a trusted, text-free internal SVG directly into PNG bytes.
///
/// # Errors
///
/// Returns an error string when parsing, allocation, or PNG encoding fails.
pub fn render_trusted_svg_png(svg: &str, width: u32, height: u32) -> Result<Vec<u8>, String> {
    render_trusted_svg_pixmap(svg, width, height)?
        .encode_png()
        .map_err(|err| format!("encode svg png: {err}"))
}

/// Returns the process-wide system font database with configured generic families.
#[must_use]
pub fn shared_svg_fontdb() -> Arc<fontdb::Database> {
    Arc::clone(SVG_FONTDB.get_or_init(build_system_fontdb))
}

#[must_use]
fn empty_svg_fontdb() -> Arc<fontdb::Database> {
    Arc::clone(EMPTY_SVG_FONTDB.get_or_init(|| Arc::new(fontdb::Database::new())))
}

fn build_system_fontdb() -> Arc<fontdb::Database> {
    let mut db = fontdb::Database::new();
    db.load_system_fonts();
    configure_generic_families(&mut db);
    Arc::new(db)
}

fn has_installed_family(db: &fontdb::Database, family: &str) -> bool {
    !family.is_empty()
        && db
            .query(&fontdb::Query {
                families: &[fontdb::Family::Name(family)],
                ..Default::default()
            })
            .is_some()
}

fn first_installed_family(db: &fontdb::Database, preferred: &[&str]) -> Option<String> {
    preferred
        .iter()
        .find(|&&name| has_installed_family(db, name))
        .map(|&name| name.to_owned())
}

fn any_installed_family(db: &fontdb::Database) -> Option<String> {
    db.faces()
        .find_map(|face| face.families.first().map(|(name, _)| name.clone()))
}

fn configure_generic_families(db: &mut fontdb::Database) {
    let any = any_installed_family(db);
    let current_sans = db.family_name(&fontdb::Family::SansSerif).to_owned();
    let sans = if has_installed_family(db, &current_sans) {
        Some(current_sans)
    } else {
        first_installed_family(db, SANS_SERIF_PREFERRED).or_else(|| any.clone())
    };
    if let Some(ref family) = sans {
        db.set_sans_serif_family(family.clone());
    }
    let current_serif = db.family_name(&fontdb::Family::Serif).to_owned();
    if !has_installed_family(db, &current_serif)
        && let Some(family) = first_installed_family(db, SERIF_PREFERRED).or_else(|| sans.clone())
    {
        db.set_serif_family(family);
    }
    let current_mono = db.family_name(&fontdb::Family::Monospace).to_owned();
    if !has_installed_family(db, &current_mono)
        && let Some(family) =
            first_installed_family(db, MONOSPACE_PREFERRED).or_else(|| sans.clone())
    {
        db.set_monospace_family(family);
    }
    let current_cursive = db.family_name(&fontdb::Family::Cursive).to_owned();
    if !has_installed_family(db, &current_cursive)
        && let Some(family) = first_installed_family(db, CURSIVE_PREFERRED).or_else(|| sans.clone())
    {
        db.set_cursive_family(family);
    }
    let current_fantasy = db.family_name(&fontdb::Family::Fantasy).to_owned();
    if !has_installed_family(db, &current_fantasy)
        && let Some(family) = first_installed_family(db, FANTASY_PREFERRED).or_else(|| sans.clone())
    {
        db.set_fantasy_family(family);
    }
}

/// Builds sandboxed [`usvg::Options`] backed by [`shared_svg_fontdb`].
#[must_use]
pub fn svg_parse_options() -> usvg::Options<'static> {
    let fontdb = shared_svg_fontdb();
    let default_family = fontdb.family_name(&fontdb::Family::SansSerif).to_owned();
    usvg::Options {
        font_family: default_family,
        fontdb,
        font_resolver: svg_font_resolver(),
        image_href_resolver: sandboxed_href_resolver(),
        ..Default::default()
    }
}

/// Builds sandboxed [`usvg::Options`] without scanning system fonts, used for
/// pure-geometry SVGs that contain no `<text>` / `<tspan>` / `<textPath>` nodes.
#[must_use]
pub fn svg_parse_options_without_fonts() -> usvg::Options<'static> {
    usvg::Options {
        fontdb: empty_svg_fontdb(),
        image_href_resolver: sandboxed_href_resolver(),
        ..Default::default()
    }
}

fn sandboxed_href_resolver() -> ImageHrefResolver<'static> {
    ImageHrefResolver {
        resolve_string: Box::new(|_, _| None),
        resolve_data: Box::new(|mime, data, _| resolve_sandboxed_data_image(mime, data)),
    }
}

fn resolve_sandboxed_data_image(mime: &str, data: Arc<Vec<u8>>) -> Option<ImageKind> {
    if data.len() > MAX_EMBEDDED_DATA_IMAGE_BYTES {
        return None;
    }
    let probe = probe_bytes(&data)?;
    let _ = decode_raster(&data).ok()?;
    let essence = mime
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match (essence.as_str(), probe.container) {
        ("image/png" | "text/plain", Container::Png) => Some(ImageKind::PNG(data)),
        ("image/jpeg" | "image/jpg" | "text/plain", Container::Jpeg) => Some(ImageKind::JPEG(data)),
        ("image/gif" | "text/plain", Container::Gif) => Some(ImageKind::GIF(data)),
        ("image/webp" | "text/plain", Container::WebP) => Some(ImageKind::WEBP(data)),
        _ => None,
    }
}

fn svg_font_resolver() -> FontResolver<'static> {
    FontResolver {
        select_font: Box::new(|font, db| {
            let mut families: Vec<fontdb::Family<'_>> =
                Vec::with_capacity(font.families().len() + 4);
            let mut hint: Option<fontdb::Family<'static>> = None;
            for family in font.families() {
                match family {
                    FontFamily::Serif => families.push(fontdb::Family::Serif),
                    FontFamily::SansSerif => families.push(fontdb::Family::SansSerif),
                    FontFamily::Cursive => families.push(fontdb::Family::Cursive),
                    FontFamily::Fantasy => families.push(fontdb::Family::Fantasy),
                    FontFamily::Monospace => families.push(fontdb::Family::Monospace),
                    FontFamily::Named(name) => {
                        let lower = name.trim().to_ascii_lowercase();
                        match lower.as_str() {
                            "system-ui" | "-apple-system" | "blinkmacsystemfont"
                            | "ui-sans-serif" => families.push(fontdb::Family::SansSerif),
                            "ui-serif" => families.push(fontdb::Family::Serif),
                            "ui-monospace" | "sfmono-regular" => {
                                families.push(fontdb::Family::Monospace);
                            }
                            _ => {
                                families.push(fontdb::Family::Name(name));
                                if hint.is_none() {
                                    hint = classify_alias_hint(&lower);
                                }
                            }
                        }
                    }
                }
            }
            if let Some(hint_family) = hint {
                families.push(hint_family);
            }
            families.push(fontdb::Family::SansSerif);
            families.push(fontdb::Family::Serif);
            families.push(fontdb::Family::Monospace);
            let query = fontdb::Query {
                families: &families,
                weight: fontdb::Weight(font.weight()),
                stretch: map_stretch(font.stretch()),
                style: map_style(font.style()),
            };
            db.query(&query)
                .or_else(|| db.faces().next().map(|face| face.id))
        }),
        select_fallback: FontResolver::default_fallback_selector(),
    }
}

fn classify_alias_hint(lower: &str) -> Option<fontdb::Family<'static>> {
    if matches!(
        lower,
        "segoe ui"
            | "helvetica neue"
            | "helvetica"
            | "arial"
            | "inter"
            | "roboto"
            | "pingfang sc"
            | "pingfang tc"
            | "hiragino sans gb"
            | "microsoft yahei"
            | "microsoft jhenghei"
            | "noto sans sc"
            | "noto sans cjk sc"
            | "source han sans sc"
            | "source han sans cn"
            | "wenquanyi micro hei"
            | "heiti sc"
            | "simhei"
            | "sf pro"
            | "sf pro text"
            | "sf pro display"
    ) {
        Some(fontdb::Family::SansSerif)
    } else if matches!(
        lower,
        "sf mono"
            | "menlo"
            | "monaco"
            | "consolas"
            | "courier new"
            | "courier"
            | "jetbrains mono"
            | "fira code"
            | "cascadia mono"
            | "cascadia code"
    ) {
        Some(fontdb::Family::Monospace)
    } else if matches!(
        lower,
        "times new roman" | "times" | "georgia" | "songti sc" | "simsun" | "noto serif sc"
    ) {
        Some(fontdb::Family::Serif)
    } else {
        None
    }
}

fn map_stretch(stretch: usvg::FontStretch) -> fontdb::Stretch {
    match stretch {
        usvg::FontStretch::UltraCondensed => fontdb::Stretch::UltraCondensed,
        usvg::FontStretch::ExtraCondensed => fontdb::Stretch::ExtraCondensed,
        usvg::FontStretch::Condensed => fontdb::Stretch::Condensed,
        usvg::FontStretch::SemiCondensed => fontdb::Stretch::SemiCondensed,
        usvg::FontStretch::Normal => fontdb::Stretch::Normal,
        usvg::FontStretch::SemiExpanded => fontdb::Stretch::SemiExpanded,
        usvg::FontStretch::Expanded => fontdb::Stretch::Expanded,
        usvg::FontStretch::ExtraExpanded => fontdb::Stretch::ExtraExpanded,
        usvg::FontStretch::UltraExpanded => fontdb::Stretch::UltraExpanded,
    }
}

fn map_style(style: usvg::FontStyle) -> fontdb::Style {
    match style {
        usvg::FontStyle::Normal => fontdb::Style::Normal,
        usvg::FontStyle::Italic => fontdb::Style::Italic,
        usvg::FontStyle::Oblique => fontdb::Style::Oblique,
    }
}

/// Decoded straight-alpha RGBA8 pixels and resolved intrinsic SVG dimensions.
pub struct RasterizedSvg {
    /// Straight-alpha sRGB RGBA8 pixels (`pixel_size[0] * pixel_size[1] * 4` bytes).
    pub rgba: Vec<u8>,
    /// Rasterized physical pixel dimensions `[width, height]`.
    pub pixel_size: [u32; 2],
    /// Intrinsic logical SVG dimensions `[width, height]` from `usvg::Tree::size`.
    pub intrinsic_size: [f32; 2],
}

impl RasterizedSvg {
    /// Byte size of the decoded RGBA8 pixel buffer.
    #[must_use]
    pub fn byte_len(&self) -> usize {
        self.rgba.len()
    }
}

/// Parses raw UTF-8 SVG bytes under the security sandbox without allocating pixels.
///
/// # Errors
///
/// Returns an error string when the SVG exceeds size/depth/node limits or fails to parse.
pub fn parse_svg_tree(bytes: &[u8]) -> Result<usvg::Tree, String> {
    if bytes.len() > MAX_SVG_BYTES {
        return Err(format!("SVG exceeds the {MAX_SVG_BYTES}-byte limit"));
    }
    let text = std::str::from_utf8(bytes).map_err(|_| "SVG is not valid UTF-8".to_owned())?;
    let xml_opt = usvg::roxmltree::ParsingOptions {
        allow_dtd: true,
        nodes_limit: MAX_SVG_NODES as u32,
        ..Default::default()
    };
    let doc = usvg::roxmltree::Document::parse_with_options(text, xml_opt)
        .map_err(|err| format!("parse SVG XML: {err}"))?;
    let has_text = check_xml_bounds(&doc)?;
    let options = if has_text {
        svg_parse_options()
    } else {
        svg_parse_options_without_fonts()
    };
    let tree =
        usvg::Tree::from_xmltree(&doc, &options).map_err(|err| format!("parse SVG: {err}"))?;
    check_tree_node_budget(&tree)?;
    Ok(tree)
}

fn check_xml_bounds(doc: &usvg::roxmltree::Document<'_>) -> Result<bool, String> {
    let mut stack = vec![(doc.root(), 0_usize)];
    let mut visited = 0_usize;
    let mut has_text = false;
    while let Some((node, depth)) = stack.pop() {
        if depth > MAX_XML_DEPTH {
            return Err(format!(
                "SVG exceeds maximum XML nesting depth of {MAX_XML_DEPTH}"
            ));
        }
        visited += 1;
        if visited > MAX_SVG_NODES {
            return Err(format!("SVG exceeds maximum node count of {MAX_SVG_NODES}"));
        }
        if node.is_element() {
            let tag = node.tag_name().name();
            if tag.eq_ignore_ascii_case("text")
                || tag.eq_ignore_ascii_case("tspan")
                || tag.eq_ignore_ascii_case("textpath")
            {
                has_text = true;
            }
        }
        for child in node.children() {
            if child.is_element() {
                stack.push((child, depth + 1));
            }
        }
    }
    Ok(has_text)
}

fn check_tree_node_budget(tree: &usvg::Tree) -> Result<(), String> {
    let mut count = 0_usize;
    let mut stack: Vec<&usvg::Group> = vec![tree.root()];
    while let Some(group) = stack.pop() {
        for node in group.children() {
            count += 1;
            if count > MAX_SVG_NODES {
                return Err(format!("SVG exceeds maximum node count of {MAX_SVG_NODES}"));
            }
            match node {
                usvg::Node::Group(g) => {
                    if let Some(clip) = g.clip_path() {
                        stack.push(clip.root());
                    }
                    if let Some(mask) = g.mask() {
                        stack.push(mask.root());
                    }
                    stack.push(g);
                }
                usvg::Node::Text(t) => stack.push(t.flattened()),
                usvg::Node::Path(_) | usvg::Node::Image(_) => {}
            }
        }
    }
    Ok(())
}

/// Rasterizes raw SVG bytes into straight-alpha RGBA8 pixels scaled to fit
/// `target_pt` logical points at HiDPI `scale`, preserving aspect ratio.
///
/// # Errors
///
/// Returns an error string when parsing, dimension checks, or pixmap allocation fails.
pub fn rasterize_svg_bytes(
    bytes: &[u8],
    target_pt: f32,
    scale: f32,
) -> Result<RasterizedSvg, String> {
    let tree = parse_svg_tree(bytes)?;
    rasterize_parsed_tree(&tree, target_pt, scale)
}

/// Reads an SVG file from `path` under [`MAX_SVG_BYTES`] and rasterizes it.
///
/// # Errors
///
/// Returns an error string when file access, size limits, parsing, or allocation fails.
pub fn rasterize_svg_file(
    path: &Path,
    target_pt: f32,
    scale: f32,
) -> Result<RasterizedSvg, String> {
    let file = File::open(path).map_err(|err| format!("open SVG file: {err}"))?;
    let meta = file
        .metadata()
        .map_err(|err| format!("stat SVG file: {err}"))?;
    if !meta.is_file() {
        return Err("SVG path is not a regular file".to_owned());
    }
    if meta.len() > MAX_SVG_BYTES as u64 {
        return Err(format!("SVG exceeds the {MAX_SVG_BYTES}-byte limit"));
    }
    let mut bytes = Vec::with_capacity((meta.len() as usize).min(MAX_SVG_BYTES));
    file.take((MAX_SVG_BYTES as u64).saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|err| format!("read SVG file: {err}"))?;
    if bytes.len() > MAX_SVG_BYTES {
        return Err(format!("SVG exceeds the {MAX_SVG_BYTES}-byte limit"));
    }
    rasterize_svg_bytes(&bytes, target_pt, scale)
}

fn rasterize_parsed_tree(
    tree: &usvg::Tree,
    target_pt: f32,
    scale: f32,
) -> Result<RasterizedSvg, String> {
    let size = tree.size();
    let logical_w = size.width();
    let logical_h = size.height();
    if !logical_w.is_finite() || !logical_h.is_finite() || logical_w <= 0.0 || logical_h <= 0.0 {
        return Err(format!("invalid SVG size {logical_w}x{logical_h}"));
    }
    let safe_scale = if scale.is_finite() {
        scale.clamp(1.0, 4.0)
    } else {
        1.0
    };
    let long_side = logical_w.max(logical_h);
    let target_px = if target_pt.is_finite() && target_pt > 0.0 {
        (target_pt * safe_scale)
            .ceil()
            .clamp(1.0, MAX_RASTER_SIDE as f32)
    } else {
        (long_side * safe_scale)
            .ceil()
            .clamp(1.0, MAX_RASTER_SIDE as f32)
    };
    let mut k = target_px / long_side;
    let est_w = (logical_w * k).ceil().max(1.0);
    let est_h = (logical_h * k).ceil().max(1.0);
    if est_w * est_h > MAX_RASTER_PIXELS as f32 {
        k *= ((MAX_RASTER_PIXELS as f32) / (est_w * est_h)).sqrt();
    }
    let px_w = ((logical_w * k).round() as u32).clamp(1, MAX_RASTER_SIDE);
    let px_h = ((logical_h * k).round() as u32).clamp(1, MAX_RASTER_SIDE);
    if u64::from(px_w) * u64::from(px_h) > MAX_RASTER_PIXELS {
        return Err(format!("SVG raster {px_w}x{px_h} exceeds pixel budget"));
    }
    let mut pixmap =
        Pixmap::new(px_w, px_h).ok_or_else(|| format!("allocate {px_w}x{px_h} SVG pixmap"))?;
    let sx = px_w as f32 / logical_w;
    let sy = px_h as f32 / logical_h;
    resvg::render(tree, Transform::from_scale(sx, sy), &mut pixmap.as_mut());
    Ok(RasterizedSvg {
        rgba: unpremultiply_rgba(pixmap.take()),
        pixel_size: [px_w, px_h],
        intrinsic_size: [logical_w, logical_h],
    })
}

#[cfg(test)]
#[path = "svg_raster_tests.rs"]
mod tests;
