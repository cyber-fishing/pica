//! Rendering the Mermaid diagrams of a document into asset files.
//!
//! Discovery uses the same CST as the AST converter. Every diagram is parsed,
//! laid out and (for raster output) rasterized on its own worker thread while
//! the caller keeps polling the export's [`Budget`]. None of those library
//! calls can be interrupted, so when the budget runs out the worker is
//! abandoned: the export stops at once and reports the cause, while the
//! worker finishes its single diagram in the background, bounded by
//! `MAX_RASTER_PIXELS`, and its result is dropped.

use std::path::Path;
use std::sync::{Arc, OnceLock, mpsc};
use std::thread;
use std::time::Duration;

use mermaid_rs_renderer::render::render_svg_with_dimensions;
use mermaid_rs_renderer::{
    LayoutConfig, Theme as MermaidTheme, compute_layout, measure_svg_dimensions,
    parse_mermaid_strict, render_svg,
};
#[cfg(test)]
use pica_buffer::TextSource;
#[cfg(test)]
use pica_markdown::cst::{code_block_text, fenced_code_language};
#[cfg(test)]
use pica_markdown::{RedNode, SyntaxKind, SyntaxTree};
use pica_media::{Container, decode_raster, probe_bytes};
use resvg::{tiny_skia, usvg};

use crate::ast::MermaidPolicy;
use crate::budget::Budget;
use crate::error::ExportError;

const MAX_RASTER_DIM: f32 = 8192.0;
const MAX_RASTER_PIXELS: u64 = 16 * 1024 * 1024;
const MAX_EMBEDDED_DATA_IMAGE_BYTES: usize = 4 * 1024 * 1024;
/// How often a waiting caller looks at its budget.
const POLL_INTERVAL: Duration = Duration::from_millis(5);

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
    "Courier New",
];

static EXPORT_FONTDB: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();

fn shared_export_fontdb() -> Arc<usvg::fontdb::Database> {
    Arc::clone(EXPORT_FONTDB.get_or_init(|| {
        let mut db = usvg::fontdb::Database::new();
        db.load_system_fonts();
        configure_generic_families(&mut db);
        Arc::new(db)
    }))
}

fn has_installed_family(db: &usvg::fontdb::Database, family: &str) -> bool {
    !family.is_empty()
        && db
            .query(&usvg::fontdb::Query {
                families: &[usvg::fontdb::Family::Name(family)],
                ..Default::default()
            })
            .is_some()
}

fn first_installed_family(db: &usvg::fontdb::Database, preferred: &[&str]) -> Option<String> {
    preferred
        .iter()
        .find(|&&name| has_installed_family(db, name))
        .map(|&name| name.to_owned())
}

fn configure_generic_families(db: &mut usvg::fontdb::Database) {
    let any = db
        .faces()
        .find_map(|face| face.families.first().map(|(name, _)| name.clone()));
    let current_sans = db.family_name(&usvg::fontdb::Family::SansSerif).to_owned();
    let sans = if has_installed_family(db, &current_sans) {
        Some(current_sans)
    } else {
        first_installed_family(db, SANS_SERIF_PREFERRED).or_else(|| any.clone())
    };
    if let Some(ref family) = sans {
        db.set_sans_serif_family(family.clone());
    }

    let current_serif = db.family_name(&usvg::fontdb::Family::Serif).to_owned();
    if !has_installed_family(db, &current_serif)
        && let Some(family) = first_installed_family(db, SERIF_PREFERRED).or_else(|| sans.clone())
    {
        db.set_serif_family(family);
    }

    let current_mono = db.family_name(&usvg::fontdb::Family::Monospace).to_owned();
    if !has_installed_family(db, &current_mono)
        && let Some(family) =
            first_installed_family(db, MONOSPACE_PREFERRED).or_else(|| sans.clone())
    {
        db.set_monospace_family(family);
    }

    let current_cursive = db.family_name(&usvg::fontdb::Family::Cursive).to_owned();
    if !has_installed_family(db, &current_cursive)
        && let Some(ref family) = sans
    {
        db.set_cursive_family(family.clone());
    }

    let current_fantasy = db.family_name(&usvg::fontdb::Family::Fantasy).to_owned();
    if !has_installed_family(db, &current_fantasy)
        && let Some(ref family) = sans
    {
        db.set_fantasy_family(family.clone());
    }
}

fn export_svg_options() -> usvg::Options<'static> {
    let fontdb = shared_export_fontdb();
    let default_family = fontdb
        .family_name(&usvg::fontdb::Family::SansSerif)
        .to_owned();
    usvg::Options {
        font_family: default_family,
        fontdb,
        font_resolver: usvg::FontResolver {
            select_font: Box::new(|font, db| {
                let mut families: Vec<usvg::fontdb::Family<'_>> =
                    Vec::with_capacity(font.families().len() + 3);
                for family in font.families() {
                    match family {
                        usvg::FontFamily::Serif => families.push(usvg::fontdb::Family::Serif),
                        usvg::FontFamily::SansSerif => {
                            families.push(usvg::fontdb::Family::SansSerif);
                        }
                        usvg::FontFamily::Cursive => families.push(usvg::fontdb::Family::Cursive),
                        usvg::FontFamily::Fantasy => families.push(usvg::fontdb::Family::Fantasy),
                        usvg::FontFamily::Monospace => {
                            families.push(usvg::fontdb::Family::Monospace);
                        }
                        usvg::FontFamily::Named(name) => {
                            let lower = name.trim().to_ascii_lowercase();
                            match lower.as_str() {
                                "system-ui" | "-apple-system" | "blinkmacsystemfont"
                                | "ui-sans-serif" => {
                                    families.push(usvg::fontdb::Family::SansSerif);
                                }
                                "ui-serif" => families.push(usvg::fontdb::Family::Serif),
                                "ui-monospace" | "sfmono-regular" => {
                                    families.push(usvg::fontdb::Family::Monospace);
                                }
                                _ => families.push(usvg::fontdb::Family::Name(name)),
                            }
                        }
                    }
                }
                families.push(usvg::fontdb::Family::SansSerif);
                families.push(usvg::fontdb::Family::Serif);
                families.push(usvg::fontdb::Family::Monospace);
                let stretch = match font.stretch() {
                    usvg::FontStretch::UltraCondensed => usvg::fontdb::Stretch::UltraCondensed,
                    usvg::FontStretch::ExtraCondensed => usvg::fontdb::Stretch::ExtraCondensed,
                    usvg::FontStretch::Condensed => usvg::fontdb::Stretch::Condensed,
                    usvg::FontStretch::SemiCondensed => usvg::fontdb::Stretch::SemiCondensed,
                    usvg::FontStretch::Normal => usvg::fontdb::Stretch::Normal,
                    usvg::FontStretch::SemiExpanded => usvg::fontdb::Stretch::SemiExpanded,
                    usvg::FontStretch::Expanded => usvg::fontdb::Stretch::Expanded,
                    usvg::FontStretch::ExtraExpanded => usvg::fontdb::Stretch::ExtraExpanded,
                    usvg::FontStretch::UltraExpanded => usvg::fontdb::Stretch::UltraExpanded,
                };
                let style = match font.style() {
                    usvg::FontStyle::Normal => usvg::fontdb::Style::Normal,
                    usvg::FontStyle::Italic => usvg::fontdb::Style::Italic,
                    usvg::FontStyle::Oblique => usvg::fontdb::Style::Oblique,
                };
                let query = usvg::fontdb::Query {
                    families: &families,
                    weight: usvg::fontdb::Weight(font.weight()),
                    stretch,
                    style,
                };
                db.query(&query)
                    .or_else(|| db.faces().next().map(|face| face.id))
            }),
            select_fallback: usvg::FontResolver::default_fallback_selector(),
        },
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_string: Box::new(|_, _| None),
            resolve_data: Box::new(|mime, data, _| {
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
                    ("image/png" | "text/plain", Container::Png) => {
                        Some(usvg::ImageKind::PNG(data))
                    }
                    ("image/jpeg" | "image/jpg" | "text/plain", Container::Jpeg) => {
                        Some(usvg::ImageKind::JPEG(data))
                    }
                    ("image/gif" | "text/plain", Container::Gif) => {
                        Some(usvg::ImageKind::GIF(data))
                    }
                    ("image/webp" | "text/plain", Container::WebP) => {
                        Some(usvg::ImageKind::WEBP(data))
                    }
                    _ => None,
                }
            }),
        },
        ..Default::default()
    }
}

/// Writes `mermaid-<index>.svg|png` for every Mermaid block in `bodies` into
/// `asset_root/.pica-generated`, checking `budget` before each diagram and
/// while one renders. Returns immediately for [`MermaidPolicy::Code`].
pub(crate) fn render_mermaid_bodies(
    bodies: &[String],
    asset_root: &Path,
    policy: MermaidPolicy,
    theme: &MermaidTheme,
    budget: &Budget,
) -> Result<(), ExportError> {
    render_mermaid_asset_bodies(bodies, policy, theme, budget, |name, bytes| {
        let path = asset_root.join(".pica-generated").join(name);
        std::fs::write(&path, bytes)
            .map_err(|error| ExportError::io("writing a Mermaid diagram", error))
    })
}

pub(crate) fn render_mermaid_asset_bodies(
    bodies: &[String],
    policy: MermaidPolicy,
    theme: &MermaidTheme,
    budget: &Budget,
    mut visit: impl FnMut(String, &[u8]) -> Result<(), ExportError>,
) -> Result<(), ExportError> {
    if policy == MermaidPolicy::Code || bodies.is_empty() {
        return Ok(());
    }
    for (index, body) in bodies.iter().enumerate() {
        budget.check()?;
        let bytes = render_within(body.clone(), policy, theme.clone(), budget)?
            .map_err(|message| ExportError::Mermaid { index, message })?;
        let extension = if policy == MermaidPolicy::Svg {
            "svg"
        } else {
            "png"
        };
        visit(format!("mermaid-{index}.{extension}"), &bytes)?;
    }
    Ok(())
}

/// Writes `mermaid-<index>.svg|png` for every Mermaid block discovered in `tree`
/// into `asset_root/.pica-generated`. Used by unit tests; production pipelines
/// pass AST-collected bodies via [`render_mermaid_bodies`].
#[cfg(test)]
pub(crate) fn render_mermaids(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
    asset_root: &Path,
    policy: MermaidPolicy,
    theme: &MermaidTheme,
    budget: &Budget,
) -> Result<(), ExportError> {
    if policy == MermaidPolicy::Code {
        return Ok(());
    }
    let bodies = mermaid_bodies(tree, source);
    render_mermaid_bodies(&bodies, asset_root, policy, theme, budget)
}

/// Renders one diagram on a worker and waits for it, stopping early when the
/// budget does. The inner error is the renderer's own diagnostic.
fn render_within(
    body: String,
    policy: MermaidPolicy,
    theme: MermaidTheme,
    budget: &Budget,
) -> Result<Result<Vec<u8>, String>, ExportError> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        // The receiver is gone once the export was abandoned; that is fine.
        let _ = sender.send(render_one(&body, policy, &theme));
    });
    loop {
        budget.check()?;
        match receiver.recv_timeout(POLL_INTERVAL) {
            Ok(result) => return Ok(result),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Ok(Err("the Mermaid renderer stopped unexpectedly".to_owned()));
            }
        }
    }
}

fn render_one(body: &str, policy: MermaidPolicy, theme: &MermaidTheme) -> Result<Vec<u8>, String> {
    let layout_config = LayoutConfig::default();
    let parsed = parse_mermaid_strict(body).map_err(|error| error.to_string())?;
    let layout = compute_layout(&parsed.graph, theme, &layout_config);
    if policy == MermaidPolicy::Svg {
        return Ok(render_svg(&layout, theme, &layout_config).into_bytes());
    }
    let dimensions = measure_svg_dimensions(&layout, &layout_config, None);
    let scaled = clamped_raster_dimensions(dimensions.width, dimensions.height, 2.0)?;
    let svg = render_svg_with_dimensions(&layout, theme, &layout_config, Some(scaled));
    rasterize_png(&svg, scaled)
}

fn clamped_raster_dimensions(
    width: f32,
    height: f32,
    preferred_scale: f32,
) -> Result<(f32, f32), String> {
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return Err(format!("invalid raster dimensions {width} x {height}"));
    }
    let max_dim_scale = (MAX_RASTER_DIM / width).min(MAX_RASTER_DIM / height);
    let max_area_scale =
        ((MAX_RASTER_PIXELS as f64) / (f64::from(width) * f64::from(height))).sqrt() as f32;
    let scale = preferred_scale.min(max_dim_scale).min(max_area_scale);
    if !scale.is_finite() || scale <= 0.0 {
        return Err(format!("invalid raster dimensions {width} x {height}"));
    }
    let mut w = (width * scale).floor().clamp(1.0, MAX_RASTER_DIM);
    let mut h = (height * scale).floor().clamp(1.0, MAX_RASTER_DIM);
    while (w as u64) * (h as u64) > MAX_RASTER_PIXELS && w > 1.0 && h > 1.0 {
        w = (w * 0.98).floor().max(1.0);
        h = (h * 0.98).floor().max(1.0);
    }
    Ok((w, h))
}

fn rasterize_png(svg: &str, dimensions: (f32, f32)) -> Result<Vec<u8>, String> {
    let (width, height) = dimensions;
    if !width.is_finite()
        || !height.is_finite()
        || width <= 0.0
        || height <= 0.0
        || width > 8192.0
        || height > 8192.0
    {
        return Err(format!("invalid 2x raster dimensions {width} x {height}"));
    }
    let tree =
        usvg::Tree::from_str(svg, &export_svg_options()).map_err(|error| error.to_string())?;
    let (width, height) = (width.ceil() as u32, height.ceil() as u32);
    if u64::from(width) * u64::from(height) > MAX_RASTER_PIXELS {
        return Err(format!(
            "2x raster exceeds the {MAX_RASTER_PIXELS} pixel limit: {width} x {height}"
        ));
    }
    let mut pixmap = tiny_skia::Pixmap::new(width, height)
        .ok_or_else(|| format!("cannot allocate a {width} x {height} PNG canvas"))?;
    let size = tree.size();
    let fit = tiny_skia::Transform::from_scale(
        width as f32 / size.width().max(f32::EPSILON),
        height as f32 / size.height().max(f32::EPSILON),
    );
    resvg::render(&tree, fit, &mut pixmap.as_mut());
    pixmap.encode_png().map_err(|error| error.to_string())
}

#[cfg(test)]
fn mermaid_bodies(tree: &SyntaxTree, source: &(impl TextSource + ?Sized)) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![tree.root()];
    while let Some(node) = stack.pop() {
        if node.kind() == SyntaxKind::FencedCodeBlock
            && fenced_code_language(source, &node)
                .is_some_and(|language| language.eq_ignore_ascii_case("mermaid"))
        {
            out.push(code_block_text(source, &node));
        }
        let mut children: Vec<RedNode> = node.child_nodes().collect();
        children.reverse();
        stack.extend(children);
    }
    out
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use pica_markdown::{DialectFlags, SyntaxTree};

    use super::{MAX_RASTER_PIXELS, rasterize_png, render_mermaids};
    use crate::ast::MermaidPolicy;
    use crate::budget::Budget;
    use crate::error::ExportError;
    use crate::pandoc::CancelToken;

    #[test]
    fn raster_dimensions_are_bounded_before_allocation() {
        for dimensions in [(0.0, 1.0), (f32::NAN, 1.0), (8193.0, 1.0), (8192.0, 8192.0)] {
            let error = rasterize_png("<svg/>", dimensions).unwrap_err();
            assert!(
                error.contains("dimensions") || error.contains("pixel limit"),
                "{dimensions:?}: {error}"
            );
        }
        assert_eq!(MAX_RASTER_PIXELS, 16 * 1024 * 1024);
    }

    fn render(markdown: &str, budget: &Budget) -> Result<usize, ExportError> {
        let tree = SyntaxTree::parse(markdown, DialectFlags::pica());
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".pica-generated")).unwrap();
        render_mermaids(
            &tree,
            markdown,
            dir.path(),
            MermaidPolicy::Svg,
            &crate::ExportTheme::Light.mermaid(),
            budget,
        )?;
        Ok(std::fs::read_dir(dir.path().join(".pica-generated"))
            .unwrap()
            .count())
    }

    const TWO: &str = "```mermaid\nflowchart LR\n  A --> B\n```\n\n```merm&#97;id extra\nflowchart LR\n  C --> D\n```\n";

    #[test]
    fn every_diagram_is_written_within_budget() {
        let budget = Budget::starting_now(Duration::from_secs(60), &CancelToken::new());
        assert_eq!(render(TWO, &budget).unwrap(), 2);
    }

    #[test]
    fn a_cancelled_export_renders_no_diagram() {
        let cancel = CancelToken::new();
        cancel.cancel();
        let budget = Budget::starting_now(Duration::from_secs(60), &cancel);
        assert!(matches!(render(TWO, &budget), Err(ExportError::Cancelled)));
    }

    #[test]
    fn a_spent_deadline_stops_before_the_first_diagram() {
        let budget = Budget::starting_now(Duration::ZERO, &CancelToken::new());
        assert!(matches!(render(TWO, &budget), Err(ExportError::Timeout)));
    }

    #[test]
    fn rasterize_png_renders_svg_text_and_blocks_external_file_refs() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="240" height="64" viewBox="0 0 240 64">
  <rect width="240" height="64" fill="white"/>
  <image href="file:///etc/passwd" x="0" y="0" width="32" height="32"/>
  <text x="16" y="42" font-size="22" fill="#111111" font-family="system-ui, sans-serif">Mermaid Export</text>
</svg>"##;
        let png = rasterize_png(svg, (240.0, 64.0)).unwrap();
        let decoded = pica_media::decode_raster(&png).unwrap().into_rgba8();
        let mut ink = 0_usize;
        for y in 14..54 {
            for x in 10..230 {
                let p = decoded.get_pixel(x, y);
                if p[3] > 128 && (p[0] < 220 || p[1] < 220 || p[2] < 220) {
                    ink += 1;
                }
            }
        }
        assert!(
            ink >= 100,
            "expected export PNG rasterization to paint text ink pixels, got only {ink}"
        );
    }

    #[test]
    fn mermaid_png_export_paints_node_label_text() {
        let png = super::render_one(
            "flowchart LR\n  A[Start Node] --> B[End Node]\n",
            MermaidPolicy::Png,
            &crate::ExportTheme::Light.mermaid(),
        )
        .unwrap();
        let decoded = pica_media::decode_raster(&png).unwrap().into_rgba8();
        let (w, h) = decoded.dimensions();
        assert!(
            w > 40 && h > 20,
            "unexpected Mermaid PNG dimensions {w}x{h}"
        );
        // Count dark ink pixels (node label text is dark on light theme fill).
        let dark_pixels = decoded
            .pixels()
            .filter(|p| p[3] > 128 && p[0] < 90 && p[1] < 90 && p[2] < 90)
            .count();
        assert!(
            dark_pixels >= 100,
            "expected dark text/stroke ink pixels in Mermaid PNG export, got only {dark_pixels}"
        );
    }
}
