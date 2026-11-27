//! Task-scoped export assets: Mermaid, theme CSS and contained local images.
//!
//! No Markdown parsing happens here. Diagram discovery uses the same CST as the
//! AST converter, and local images are copied into a private temporary directory
//! before Pandoc can read them.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use mermaid_rs_renderer::render::render_svg_with_dimensions;
use mermaid_rs_renderer::{
    LayoutConfig, Theme as MermaidTheme, compute_layout, measure_svg_dimensions,
    parse_mermaid_strict, render_svg,
};
use pica_buffer::TextSource;
use pica_markdown::cst::{child_of_kind, code_block_text, text_without_prefixes};
use pica_markdown::{RedNode, SyntaxKind, SyntaxTree, unescape};
use pica_media::MediaKind;
use resvg::{tiny_skia, usvg};
use serde_json::Value;
use tempfile::TempDir;

use crate::ast::image::percent_decode;
use crate::ast::{AstOptions, MermaidPolicy, PandocDocument, to_pandoc};
use crate::error::ExportError;
use crate::media;
use crate::pandoc::ExportFormat;

const GENERATED_PREFIX: &str = ".pica-generated/";
const MAX_IMAGE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_RASTER_PIXELS: u64 = 16 * 1024 * 1024;

/// The built-in export palettes. Kept independent of GPUI so headless export
/// and MCP use exactly the same resource code.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExportTheme {
    /// Light paper and dark ink.
    #[default]
    Light,
    /// Dark paper and light ink.
    Dark,
}

impl ExportTheme {
    /// Parses `light` or `dark`, case-insensitively.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() {
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            _ => None,
        }
    }

    fn css(self) -> &'static str {
        match self {
            Self::Light => LIGHT_CSS,
            Self::Dark => DARK_CSS,
        }
    }

    fn mermaid(self) -> MermaidTheme {
        match self {
            Self::Light => MermaidTheme::modern(),
            Self::Dark => MermaidTheme::dark(),
        }
    }
}

/// An AST and every generated resource it references. Dropping this value
/// recursively removes the temporary assets after the export has finished.
#[derive(Debug)]
pub struct PreparedExport {
    document: PandocDocument,
    _temporary: TempDir,
    resource_paths: Vec<PathBuf>,
    stylesheets: Vec<PathBuf>,
}

impl PreparedExport {
    /// The JSON AST to pass to [`crate::ExportRequest`].
    #[must_use]
    pub fn document(&self) -> &PandocDocument {
        &self.document
    }

    /// Append these to the source directory in `resource_paths`.
    #[must_use]
    pub fn resource_paths(&self) -> &[PathBuf] {
        &self.resource_paths
    }

    /// Theme CSS files for [`crate::ExportRequest::stylesheets`].
    #[must_use]
    pub fn stylesheets(&self) -> &[PathBuf] {
        &self.stylesheets
    }
}

/// Converts one CST and materializes all resources Pandoc may read.
///
/// Mermaid uses SVG for HTML and EPUB, and a 2× PNG for DOCX, ODT, RTF,
/// PPTX and PDF. Source-oriented LaTeX, Typst, plain and Markdown outputs retain
/// Mermaid code and safe original image paths rather than referencing temporary
/// files that are deleted when the task ends. For compiled/container outputs,
/// local images must resolve to a regular file inside `document_dir`, including
/// after following symlinks, and are capped at 64 MiB before being copied into
/// the temporary directory. Remote images never reach Pandoc through this
/// high-level API.
///
/// # Errors
///
/// Returns a structured Mermaid rendering error, or an I/O error for temporary
/// assets and readable local images.
pub fn prepare_export(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
    document_dir: &Path,
    format: ExportFormat,
    theme: ExportTheme,
) -> Result<PreparedExport, ExportError> {
    let temporary = tempfile::tempdir()
        .map_err(|error| ExportError::io("creating the export asset directory", error))?;
    let generated = temporary.path().join(".pica-generated");
    std::fs::create_dir(&generated)
        .map_err(|error| ExportError::io("creating the generated asset directory", error))?;
    let source_output = matches!(
        format,
        ExportFormat::Latex | ExportFormat::Typst | ExportFormat::Plain | ExportFormat::Markdown
    );
    let mermaid_policy = if source_output {
        // Source-oriented output must not link to assets deleted with this task.
        MermaidPolicy::Code
    } else if matches!(
        format,
        ExportFormat::Docx
            | ExportFormat::Odt
            | ExportFormat::Rtf
            | ExportFormat::Pptx
            | ExportFormat::Pdf
    ) {
        MermaidPolicy::Png
    } else {
        MermaidPolicy::Svg
    };
    let options = AstOptions {
        mermaid: mermaid_policy,
        ..AstOptions::default()
    };
    let mut document = to_pandoc(tree, source, &options);
    render_mermaids(
        tree,
        source,
        temporary.path(),
        mermaid_policy,
        theme.mermaid(),
    )?;
    let mut images = ImageMaterializer::new(
        document_dir,
        temporary.path(),
        if source_output {
            Embedding::LinksOnly
        } else if matches!(format, ExportFormat::Html | ExportFormat::Epub) {
            Embedding::Elements
        } else {
            Embedding::Copies
        },
    )?;
    rewrite_images(document.as_value_mut(), &mut images)?;

    let mut stylesheets = Vec::new();
    if format == ExportFormat::Html {
        let path = temporary.path().join("pica-theme.css");
        std::fs::write(&path, theme.css())
            .map_err(|error| ExportError::io("writing the export theme", error))?;
        stylesheets.push(path);
    }
    Ok(PreparedExport {
        document,
        resource_paths: if source_output {
            Vec::new()
        } else {
            vec![temporary.path().to_path_buf()]
        },
        stylesheets,
        _temporary: temporary,
    })
}

fn render_mermaids(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
    asset_root: &Path,
    policy: MermaidPolicy,
    theme: MermaidTheme,
) -> Result<(), ExportError> {
    let layout_config = LayoutConfig::default();
    for (index, body) in mermaid_bodies(tree, source).into_iter().enumerate() {
        let parsed = parse_mermaid_strict(&body).map_err(|error| ExportError::Mermaid {
            index,
            message: error.to_string(),
        })?;
        let layout = compute_layout(&parsed.graph, &theme, &layout_config);
        let dimensions = measure_svg_dimensions(&layout, &layout_config, None);
        let extension = if policy == MermaidPolicy::Svg {
            "svg"
        } else {
            "png"
        };
        let path = asset_root
            .join(".pica-generated")
            .join(format!("mermaid-{index}.{extension}"));
        if policy == MermaidPolicy::Svg {
            let svg = render_svg(&layout, &theme, &layout_config);
            std::fs::write(&path, svg)
                .map_err(|error| ExportError::io("writing a Mermaid SVG", error))?;
        } else {
            let scaled = (dimensions.width * 2.0, dimensions.height * 2.0);
            let svg = render_svg_with_dimensions(&layout, &theme, &layout_config, Some(scaled));
            let png = rasterize_png(&svg, scaled)
                .map_err(|message| ExportError::Mermaid { index, message })?;
            std::fs::write(&path, png)
                .map_err(|error| ExportError::io("writing a Mermaid PNG", error))?;
        }
    }
    Ok(())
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
        usvg::Tree::from_str(svg, &usvg::Options::default()).map_err(|error| error.to_string())?;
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

fn mermaid_bodies(tree: &SyntaxTree, source: &(impl TextSource + ?Sized)) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![tree.root()];
    while let Some(node) = stack.pop() {
        if node.kind() == SyntaxKind::FencedCodeBlock && is_mermaid(source, &node) {
            out.push(code_block_text(source, &node));
        }
        let mut children: Vec<RedNode> = node.child_nodes().collect();
        children.reverse();
        stack.extend(children);
    }
    out
}

fn is_mermaid(source: &(impl TextSource + ?Sized), block: &RedNode) -> bool {
    child_of_kind(block, SyntaxKind::InfoString).is_some_and(|info| {
        unescape(text_without_prefixes(source, &info).trim())
            .split(char::is_whitespace)
            .next()
            .is_some_and(|language| language.eq_ignore_ascii_case("mermaid"))
    })
}

/// What the target writer does with local files.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Embedding {
    /// Source-oriented output: images keep their original paths and nothing is
    /// copied; audio and video become links.
    LinksOnly,
    /// Compiled output without media elements: images are copied into the
    /// task directory; audio and video become links.
    Copies,
    /// HTML-family output: images are copied, audio and video are copied and
    /// referenced from `<audio>` / `<video>` elements.
    Elements,
}

struct ImageMaterializer {
    document_root: PathBuf,
    asset_root: PathBuf,
    next: usize,
    copied: HashMap<PathBuf, String>,
    embedding: Embedding,
}

impl ImageMaterializer {
    fn new(
        document_dir: &Path,
        asset_root: &Path,
        embedding: Embedding,
    ) -> Result<Self, ExportError> {
        let document_root = document_dir
            .canonicalize()
            .map_err(|error| ExportError::io("resolving the document directory", error))?;
        if !document_root.is_dir() {
            return Err(ExportError::invalid_argument(
                "the document directory is not a directory",
            ));
        }
        Ok(Self {
            document_root,
            asset_root: asset_root.to_path_buf(),
            next: 0,
            copied: HashMap::new(),
            embedding,
        })
    }

    /// The canonical file a destination names, when it is a regular file
    /// inside the document directory.
    fn resolve(&self, url: &str) -> Option<PathBuf> {
        let raw_path = url.split(['?', '#']).next().unwrap_or_default();
        if raw_path.is_empty() {
            return None;
        }
        let real = self
            .document_root
            .join(percent_decode(raw_path))
            .canonicalize()
            .ok()?;
        (real.starts_with(&self.document_root) && real.is_file()).then_some(real)
    }

    /// Copies `real` into the task directory under a generated name, or
    /// `None` when it exceeds the size cap.
    fn copy(&mut self, real: PathBuf, stem: &str) -> Result<Option<String>, ExportError> {
        if let Some(existing) = self.copied.get(&real) {
            return Ok(Some(existing.clone()));
        }
        let metadata = std::fs::metadata(&real)
            .map_err(|error| ExportError::io("inspecting a local image", error))?;
        if metadata.len() > MAX_IMAGE_BYTES {
            return Ok(None);
        }
        let bytes = std::fs::read(&real)
            .map_err(|error| ExportError::io("reading a local image", error))?;
        if bytes.len() as u64 > MAX_IMAGE_BYTES {
            return Ok(None);
        }
        let extension = real
            .extension()
            .and_then(|extension| extension.to_str())
            .filter(|extension| {
                !extension.is_empty()
                    && extension.len() <= 8
                    && extension.bytes().all(|byte| byte.is_ascii_alphanumeric())
            })
            .unwrap_or("bin");
        let name = format!("{GENERATED_PREFIX}{stem}-{}.{extension}", self.next);
        self.next += 1;
        std::fs::write(self.asset_root.join(&name), bytes)
            .map_err(|error| ExportError::io("materializing a local image", error))?;
        self.copied.insert(real, name.clone());
        Ok(Some(name))
    }
}

fn rewrite_images(value: &mut Value, images: &mut ImageMaterializer) -> Result<(), ExportError> {
    match value {
        Value::Object(map) => {
            if map.get("t").and_then(Value::as_str) == Some("Image") {
                *value = lower_image(map, images)?;
                return Ok(());
            }
            for child in map.values_mut() {
                rewrite_images(child, images)?;
            }
        }
        Value::Array(items) => {
            for child in items {
                rewrite_images(child, images)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// The node one `Image` becomes, by what its target really contains.
fn lower_image(
    map: &mut serde_json::Map<String, Value>,
    images: &mut ImageMaterializer,
) -> Result<Value, ExportError> {
    let content = map.get("c").cloned().unwrap_or(Value::Null);
    let url = content[2][0].as_str().unwrap_or_default().to_owned();
    let title = content[2][1].as_str().unwrap_or_default().to_owned();
    let unchanged = || serde_json::json!({"t": "Image", "c": content});
    if url.starts_with(&format!("{GENERATED_PREFIX}mermaid-"))
        && images.asset_root.join(&url).is_file()
    {
        return Ok(unchanged());
    }
    let alt = content[1].clone();
    let span = || serde_json::json!({"t": "Span", "c": [["", [], []], alt]});
    let real = images.resolve(&url);
    let kind = real.as_deref().and_then(media::probe_file);
    if let (Some(real), Some(kind @ (MediaKind::Audio | MediaKind::Video))) = (&real, kind) {
        let embedded = if images.embedding == Embedding::Elements {
            images.copy(real.clone(), "media")?
        } else {
            None
        };
        return Ok(media::lower(kind, &alt, &url, &title, embedded.as_deref()));
    }
    if images.embedding == Embedding::LinksOnly {
        return Ok(unchanged());
    }
    // Everything that is not audio or video is copied as it was before: the
    // sniffer knows few image formats (TIFF, AVIF, HEIC, ICO, ... are not among
    // them) and pandoc decides what it can place.
    let Some(real) = real else {
        return Ok(span());
    };
    match images.copy(real, "image")? {
        Some(generated) => {
            let mut node = content;
            node[2][0] = Value::String(generated);
            Ok(serde_json::json!({"t": "Image", "c": node}))
        }
        None => Ok(span()),
    }
}

const LIGHT_CSS: &str = r#":root{color-scheme:light}html{background:#fbfaf7;color:#26231f;font-family:system-ui,-apple-system,"Segoe UI",sans-serif;line-height:1.6}body{max-width:820px;margin:0 auto;padding:32px}a{color:#2f6fd0}code,pre{font-family:ui-monospace,"SFMono-Regular",Consolas,monospace;background:#f0eee8}pre{padding:12px;overflow:auto}blockquote{border-left:3px solid #d5d1c7;margin-left:0;padding-left:16px;color:#625e56}table{border-collapse:collapse;width:100%}th,td{border:1px solid #d5d1c7;padding:6px 10px}th{background:#f0eee8}.callout{border-left:4px solid #2f6fd0;background:#f0eee8;padding:12px;margin:16px 0}.callout-title{font-weight:600}.callout-tip,.callout-success{border-color:#2e8b57}.callout-warning,.callout-caution{border-color:#c98a12}.callout-danger,.callout-error{border-color:#c8453b}img,svg{max-width:100%;height:auto}"#;

const DARK_CSS: &str = r#":root{color-scheme:dark}html{background:#1c1b19;color:#e6e2d9;font-family:system-ui,-apple-system,"Segoe UI",sans-serif;line-height:1.6}body{max-width:820px;margin:0 auto;padding:32px}a{color:#6aa1f0}code,pre{font-family:ui-monospace,"SFMono-Regular",Consolas,monospace;background:#262522}pre{padding:12px;overflow:auto}blockquote{border-left:3px solid #45423c;margin-left:0;padding-left:16px;color:#aaa49a}table{border-collapse:collapse;width:100%}th,td{border:1px solid #45423c;padding:6px 10px}th{background:#262522}.callout{border-left:4px solid #6aa1f0;background:#262522;padding:12px;margin:16px 0}.callout-title{font-weight:600}.callout-tip,.callout-success{border-color:#58b583}.callout-warning,.callout-caution{border-color:#e0aa3e}.callout-danger,.callout-error{border-color:#e56b60}img,svg{max-width:100%;height:auto}"#;

#[cfg(test)]
mod tests {
    use super::{MAX_RASTER_PIXELS, rasterize_png};

    #[test]
    #[allow(clippy::unwrap_used)]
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
}
