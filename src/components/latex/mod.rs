//! LaTeX display-math parsing and RaTeX SVG rendering helpers.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};

use anyhow::{Context as _, anyhow, bail};
use directories::ProjectDirs;
use gpui::{Hsla, Rgba};
use sha2::{Digest, Sha256};

/// Display-math font multiplier relative to body text.
const DISPLAY_MATH_SCALE: f32 = 1.18;
/// Inline-math font multiplier relative to body text.
const INLINE_MATH_SCALE: f32 = 1.0;

/// Parsed display-math source preserved from Markdown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DisplayMathSource {
    /// Full Markdown source, including `$$` delimiters.
    pub(crate) raw: String,
    /// LaTeX body between the display delimiters.
    pub(crate) body: String,
}

/// Intrinsic SVG dimensions in GPUI logical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LatexSvgSize {
    pub(crate) width: f32,
    pub(crate) height: f32,
}

/// Fits a formula inside the available width without changing its aspect ratio.
pub(crate) fn fit_latex_size(size: LatexSvgSize, available_width: f32) -> LatexSvgSize {
    let scale = (available_width / size.width).min(1.0);
    LatexSvgSize {
        width: size.width * scale,
        height: size.height * scale,
    }
}

/// Result of rendering a LaTeX expression into an SVG cache file.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LatexSvgRender {
    /// Path to the SVG file consumed by GPUI's image element.
    pub(crate) path: PathBuf,
    /// SVG document content, used by export paths.
    pub(crate) svg: String,
    /// Intrinsic dimensions used by native editor layout.
    pub(crate) size: LatexSvgSize,
    /// Distance from the SVG's top edge to the mathematical baseline.
    pub(crate) baseline: f32,
}

/// SVG text and dimensions produced directly by RaTeX layout.
struct LatexSvgOutput {
    svg: String,
    size: LatexSvgSize,
    baseline: f32,
}

/// Maximum retained SVG text in the process-local formula cache.
const LATEX_MEMORY_CACHE_LIMIT_BYTES: usize = 16 * 1024 * 1024;

/// Exact inputs retained to resolve a process-local hash collision safely.
struct LatexMemoryCacheIdentity {
    latex: String,
    color: [u32; 4],
    font_size_bits: u32,
}

/// A cached formula and its last-use tick.
struct LatexMemoryCacheEntry {
    identity: LatexMemoryCacheIdentity,
    rendered: Arc<LatexSvgRender>,
    last_used: u64,
}

/// Byte-bounded LRU cache for formulas already read or generated this process.
#[derive(Default)]
struct LatexMemoryCache {
    entries: HashMap<u64, LatexMemoryCacheEntry>,
    bytes: usize,
    clock: u64,
}

impl LatexMemoryCache {
    fn get(
        &mut self,
        key: u64,
        latex: &str,
        color: [u32; 4],
        font_size_bits: u32,
    ) -> Option<Arc<LatexSvgRender>> {
        self.clock = self.clock.wrapping_add(1);
        let clock = self.clock;
        let entry = self.entries.get_mut(&key)?;
        if entry.identity.latex != latex
            || entry.identity.color != color
            || entry.identity.font_size_bits != font_size_bits
        {
            return None;
        }
        entry.last_used = clock;
        Some(entry.rendered.clone())
    }

    fn insert(
        &mut self,
        key: u64,
        identity: LatexMemoryCacheIdentity,
        rendered: Arc<LatexSvgRender>,
    ) {
        let bytes = rendered.svg.len();
        if bytes > LATEX_MEMORY_CACHE_LIMIT_BYTES {
            return;
        }
        if let Some(previous) = self.entries.remove(&key) {
            self.bytes = self.bytes.saturating_sub(previous.rendered.svg.len());
        }
        while !self.entries.is_empty()
            && self.bytes.saturating_add(bytes) > LATEX_MEMORY_CACHE_LIMIT_BYTES
        {
            let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(key, _)| *key)
            else {
                break;
            };
            if let Some(removed) = self.entries.remove(&oldest) {
                self.bytes = self.bytes.saturating_sub(removed.rendered.svg.len());
            }
        }
        self.clock = self.clock.wrapping_add(1);
        self.bytes += bytes;
        self.entries.insert(
            key,
            LatexMemoryCacheEntry {
                identity,
                rendered,
                last_used: self.clock,
            },
        );
    }
}

static LATEX_MEMORY_CACHE: LazyLock<Mutex<LatexMemoryCache>> =
    LazyLock::new(|| Mutex::new(LatexMemoryCache::default()));

/// Parse a raw `$$...$$` Markdown block into the LaTeX body it contains.
pub(crate) fn parse_display_math_source(raw: &str) -> Option<DisplayMathSource> {
    let raw = raw.trim_matches('\n').to_string();
    let lines = raw.split('\n').collect::<Vec<_>>();
    if lines.is_empty() {
        return None;
    }

    if lines.len() == 1 {
        let line = strip_display_indent(lines[0])?.trim_end();
        let body_and_close = line.strip_prefix("$$")?;
        let close = body_and_close.find("$$")?;
        let body = body_and_close[..close].trim().to_string();
        return Some(DisplayMathSource { raw, body });
    }

    let opener = strip_display_indent(lines[0])?.trim_end();
    let closer = lines.last()?.trim();
    if opener != "$$" || closer != "$$" {
        return None;
    }

    let body = lines[1..lines.len() - 1].join("\n");
    Some(DisplayMathSource { raw, body })
}

/// Display font size used for rendered display-math blocks.
pub(crate) fn display_math_font_size(base_font_size: f32) -> f32 {
    base_font_size * DISPLAY_MATH_SCALE
}

/// Display font size used for rendered inline math.
pub(crate) fn inline_math_font_size(base_font_size: f32) -> f32 {
    base_font_size * INLINE_MATH_SCALE
}

/// Render a display-math source into a cached SVG file.
pub(crate) fn render_display_math_svg(
    source: &DisplayMathSource,
    text_color: Hsla,
    font_size: f32,
) -> anyhow::Result<Arc<LatexSvgRender>> {
    render_latex_svg_to_cache(&source.body, text_color, font_size)
}

/// Render an inline LaTeX body into a cached SVG file.
pub(crate) fn render_inline_math_svg(
    latex: &str,
    text_color: Hsla,
    font_size: f32,
) -> anyhow::Result<Arc<LatexSvgRender>> {
    render_latex_svg_to_cache(latex, text_color, font_size)
}

/// Reuses an in-memory SVG, then a disk SVG, before invoking RaTeX.
fn render_latex_svg_to_cache(
    latex: &str,
    text_color: Hsla,
    font_size: f32,
) -> anyhow::Result<Arc<LatexSvgRender>> {
    let color = latex_memory_color_key(text_color);
    let font_size_bits = font_size.to_bits();
    let memory_key = latex_memory_cache_key(latex, color, font_size_bits);
    {
        let mut cache = LATEX_MEMORY_CACHE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(rendered) = cache.get(memory_key, latex, color, font_size_bits) {
            return Ok(rendered);
        }
    }

    // SHA-256 and color formatting are only needed for the stable disk filename.
    // Memory hits use a cheap process-local hash and verify exact inputs above.
    let key = latex_cache_key(latex, text_color, font_size);
    let path = latex_cache_dir()?.join(format!("{key}.svg"));
    let rendered = Arc::new(render_latex_svg_to_cache_at_path(
        latex,
        text_color,
        font_size,
        path,
        render_latex_svg_output,
    )?);
    LATEX_MEMORY_CACHE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(
            memory_key,
            LatexMemoryCacheIdentity {
                latex: latex.to_string(),
                color,
                font_size_bits,
            },
            rendered.clone(),
        );
    Ok(rendered)
}

type LatexRenderer = fn(&str, Hsla, f32) -> anyhow::Result<LatexSvgOutput>;

fn render_latex_svg_to_cache_at_path(
    latex: &str,
    text_color: Hsla,
    font_size: f32,
    path: PathBuf,
    renderer: LatexRenderer,
) -> anyhow::Result<LatexSvgRender> {
    if path.exists() {
        let svg = fs::read_to_string(&path)
            .with_context(|| format!("failed to read LaTeX SVG cache '{}'", path.display()))?;
        let (size, baseline) = latex_svg_metrics(&svg)?;
        return Ok(LatexSvgRender {
            path,
            svg,
            size,
            baseline,
        });
    }

    let output = renderer(latex, text_color, font_size)?;
    fs::write(&path, &output.svg)
        .with_context(|| format!("failed to write LaTeX SVG cache '{}'", path.display()))?;
    Ok(LatexSvgRender {
        path,
        svg: output.svg,
        size: output.size,
        baseline: output.baseline,
    })
}

/// Render a LaTeX expression into self-contained SVG text.
pub(crate) fn render_latex_to_svg(
    latex: &str,
    text_color: Hsla,
    font_size: f32,
) -> anyhow::Result<String> {
    render_latex_svg_output(latex, text_color, font_size).map(|output| output.svg)
}

fn render_latex_svg_output(
    latex: &str,
    text_color: Hsla,
    font_size: f32,
) -> anyhow::Result<LatexSvgOutput> {
    let parsed = ratex_parser::parse(latex).map_err(|err| anyhow!("{err}"))?;
    let layout = ratex_layout::layout(&parsed, &ratex_layout::LayoutOptions::default());
    let display_list = ratex_layout::to_display_list(&layout);
    let font_size = f64::from(font_size.max(1.0));
    // Inline formulas should not inflate the surrounding text line merely to
    // provide SVG whitespace; the editor's line-height already supplies it.
    let padding = f64::from((font_size as f32 * 0.12).max(2.0));
    let size = LatexSvgSize {
        width: (display_list.width * font_size + 2.0 * padding) as f32,
        height: (display_list.total_height() * font_size + 2.0 * padding) as f32,
    };
    let baseline = (display_list.height * font_size + padding) as f32;
    let mut svg = ratex_svg::render_to_svg(
        &display_list,
        &ratex_svg::SvgOptions {
            font_size,
            padding,
            embed_glyphs: true,
            ..ratex_svg::SvgOptions::default()
        },
    );
    svg = recolor_default_black(&svg, &svg_color(text_color));
    svg = svg.replacen(
        "<svg ",
        &format!(
            "<svg data-latex-baseline=\"{}\" ",
            trim_float(f64::from(baseline))
        ),
        1,
    );
    Ok(LatexSvgOutput {
        svg,
        size,
        baseline,
    })
}

/// Recovers intrinsic dimensions and the mathematical baseline from cached SVG.
fn latex_svg_metrics(svg: &str) -> anyhow::Result<(LatexSvgSize, f32)> {
    let root_start = svg
        .find("<svg")
        .ok_or_else(|| anyhow!("LaTeX SVG cache did not contain an SVG root"))?;
    let root_end = svg[root_start..]
        .find('>')
        .map(|index| root_start + index)
        .ok_or_else(|| anyhow!("LaTeX SVG cache had an unterminated SVG root"))?;
    let root = &svg[root_start..root_end];
    let attribute = |name: &str| {
        root.split(&format!("{name}=\""))
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .ok_or_else(|| anyhow!("LaTeX SVG cache did not contain {name}"))
    };
    let values = attribute("viewBox")?
        .split(|ch: char| ch.is_ascii_whitespace() || ch == ',')
        .filter(|part| !part.is_empty())
        .map(str::parse::<f32>)
        .collect::<Result<Vec<_>, _>>()?;
    if values.len() != 4 || !values[2].is_finite() || !values[3].is_finite() {
        bail!("LaTeX SVG cache contained an invalid viewBox");
    }
    let size = LatexSvgSize {
        width: values[2].max(1.0),
        height: values[3].max(1.0),
    };
    let baseline = attribute("data-latex-baseline")?.parse::<f32>()?;
    if !baseline.is_finite() || !(0.0..=size.height).contains(&baseline) {
        bail!("LaTeX SVG cache contained an invalid baseline");
    }
    Ok((size, baseline))
}

/// Stable, versioned cache key for formula content and visual parameters.
pub(crate) fn latex_cache_key(latex: &str, text_color: Hsla, font_size: f32) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"pica-latex-svg-v4\0");
    hasher.update((latex.len() as u64).to_le_bytes());
    hasher.update(latex.as_bytes());
    let color = svg_color(text_color);
    hasher.update((color.len() as u64).to_le_bytes());
    hasher.update(color.as_bytes());
    hasher.update(font_size.to_bits().to_le_bytes());
    let digest = hasher.finalize();
    let mut key = String::with_capacity(digest.len() * 2);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for byte in digest {
        key.push(HEX[usize::from(byte >> 4)] as char);
        key.push(HEX[usize::from(byte & 0x0f)] as char);
    }
    key
}

fn latex_memory_color_key(color: Hsla) -> [u32; 4] {
    let color = Rgba::from(color);
    [
        color.r.to_bits(),
        color.g.to_bits(),
        color.b.to_bits(),
        color.a.to_bits(),
    ]
}

/// Fast process-local key; the exact formula inputs are checked on every hit.
fn latex_memory_cache_key(latex: &str, color: [u32; 4], font_size_bits: u32) -> u64 {
    let mut hasher = DefaultHasher::new();
    latex.hash(&mut hasher);
    color.hash(&mut hasher);
    font_size_bits.hash(&mut hasher);
    hasher.finish()
}

/// Removes up to three leading spaces from a display-math delimiter line.
fn strip_display_indent(line: &str) -> Option<&str> {
    let indent = line.bytes().take_while(|byte| *byte == b' ').count();
    (indent <= 3).then_some(&line[indent..])
}

/// Creates the per-user LaTeX SVG cache, falling back to the temp directory.
fn latex_cache_dir() -> anyhow::Result<PathBuf> {
    let root = ProjectDirs::from("com", "shihuaidexianyu", "Pica")
        .map(|dirs| dirs.cache_dir().to_path_buf())
        .unwrap_or_else(|| std::env::temp_dir().join("Pica"));
    let dir = root.join("latex-svg");
    fs::create_dir_all(&dir)
        .with_context(|| format!("failed to create LaTeX SVG cache '{}'", dir.display()))?;
    Ok(dir)
}

/// Formats a GPUI color for replacement in RaTeX's SVG output.
fn svg_color(color: Hsla) -> String {
    let color = Rgba::from(color);
    format!(
        "rgba({},{},{},{})",
        color_channel(color.r),
        color_channel(color.g),
        color_channel(color.b),
        trim_float(f64::from(color.a.clamp(0.0, 1.0)))
    )
}

/// Clamps and rounds a normalized color component to an 8-bit channel.
fn color_channel(channel: f32) -> u8 {
    (channel.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// Formats opacity to three decimals without trailing zeroes.
fn trim_float(value: f64) -> String {
    let formatted = format!("{value:.3}");
    formatted
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_string()
}

/// Replaces RaTeX's default black fill with the theme text color.
fn recolor_default_black(svg: &str, color: &str) -> String {
    svg.replace("rgba(0,0,0,1)", color)
        .replace("rgba(0, 0, 0, 1)", color)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::rgba;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static TEST_RENDERER_CALLS: AtomicUsize = AtomicUsize::new(0);

    fn counting_renderer(
        latex: &str,
        color: Hsla,
        font_size: f32,
    ) -> anyhow::Result<LatexSvgOutput> {
        TEST_RENDERER_CALLS.fetch_add(1, Ordering::SeqCst);
        render_latex_svg_output(latex, color, font_size)
    }

    #[test]
    fn parses_single_line_display_math() {
        let parsed = parse_display_math_source("$$x^2$$").expect("display math");
        assert_eq!(parsed.body, "x^2");
        assert_eq!(parsed.raw, "$$x^2$$");
    }

    #[test]
    fn parses_multiline_display_math() {
        let parsed = parse_display_math_source("$$\n\\int_0^1 x^2 dx\n$$").expect("display math");
        assert_eq!(parsed.body, "\\int_0^1 x^2 dx");
    }

    #[test]
    fn rejects_unclosed_display_math() {
        assert!(parse_display_math_source("$$\n\\frac{1}{2}").is_none());
    }

    #[test]
    fn cache_key_changes_with_theme_inputs() {
        let first = latex_cache_key("\\frac{1}{2}", Hsla::from(rgba(0xffffffff)), 18.0);
        let second = latex_cache_key("\\frac{1}{2}", Hsla::from(rgba(0x000000ff)), 18.0);
        assert_ne!(first, second);
        assert_eq!(first.len(), 64);
        assert!(first.bytes().all(|byte| byte.is_ascii_hexdigit()));
    }

    #[test]
    fn display_math_fit_preserves_aspect_ratio_without_upscaling() {
        let size = LatexSvgSize {
            width: 200.0,
            height: 80.0,
        };
        assert_eq!(fit_latex_size(size, 200.0), size);
        assert_eq!(fit_latex_size(size, 400.0), size);
        assert_eq!(
            fit_latex_size(size, 100.0),
            LatexSvgSize {
                width: 100.0,
                height: 40.0,
            }
        );
    }

    #[test]
    fn disk_cache_hit_skips_latex_rendering() {
        TEST_RENDERER_CALLS.store(0, Ordering::SeqCst);
        let temp = tempfile::tempdir().expect("temp cache");
        let path = temp.path().join("formula.svg");
        let color = Hsla::from(rgba(0xffffffff));
        let first = render_latex_svg_to_cache_at_path(
            "\\frac{1}{2}",
            color,
            18.0,
            path.clone(),
            counting_renderer,
        )
        .expect("first render");
        let second =
            render_latex_svg_to_cache_at_path("\\frac{1}{2}", color, 18.0, path, counting_renderer)
                .expect("cache hit");

        assert_eq!(TEST_RENDERER_CALLS.load(Ordering::SeqCst), 1);
        assert_eq!(first.path, second.path);
        assert_eq!(first.svg, second.svg);
        assert!((first.size.width - second.size.width).abs() < 0.01);
        assert!((first.size.height - second.size.height).abs() < 0.01);
        assert!((first.baseline - second.baseline).abs() < 0.01);
    }

    #[test]
    fn memory_cache_reuses_the_same_shared_render() {
        let mut cache = LatexMemoryCache::default();
        let rendered = Arc::new(LatexSvgRender {
            path: PathBuf::from("formula.svg"),
            svg: "<svg viewBox=\"0 0 10 20\"></svg>".to_string(),
            size: LatexSvgSize {
                width: 10.0,
                height: 20.0,
            },
            baseline: 15.0,
        });
        let latex = "\\frac{1}{2}";
        let color = latex_memory_color_key(Hsla::from(rgba(0xffffffff)));
        let font_size_bits = 18.0f32.to_bits();
        let key = latex_memory_cache_key(latex, color, font_size_bits);
        cache.insert(
            key,
            LatexMemoryCacheIdentity {
                latex: latex.to_string(),
                color,
                font_size_bits,
            },
            rendered.clone(),
        );
        let cached = cache
            .get(key, latex, color, font_size_bits)
            .expect("memory cache hit");
        assert!(Arc::ptr_eq(&rendered, &cached));
        assert_eq!(cache.bytes, cached.svg.len());
    }

    #[test]
    fn memory_cache_does_not_trust_hash_without_matching_inputs() {
        let mut cache = LatexMemoryCache::default();
        let rendered = Arc::new(LatexSvgRender {
            path: PathBuf::from("formula.svg"),
            svg: "<svg viewBox=\"0 0 10 20\"></svg>".to_string(),
            size: LatexSvgSize {
                width: 10.0,
                height: 20.0,
            },
            baseline: 15.0,
        });
        cache.insert(
            7,
            LatexMemoryCacheIdentity {
                latex: "x".to_string(),
                color: latex_memory_color_key(Hsla::from(rgba(0xffffffff))),
                font_size_bits: 18.0f32.to_bits(),
            },
            rendered,
        );
        assert!(
            cache
                .get(
                    7,
                    "y",
                    latex_memory_color_key(Hsla::from(rgba(0xffffffff))),
                    18.0f32.to_bits(),
                )
                .is_none()
        );
    }

    #[test]
    fn display_math_font_size_scales_base_text_size() {
        assert!((display_math_font_size(20.0) - 23.6).abs() < 0.001);
    }

    #[test]
    fn inline_math_font_size_scales_base_text_size() {
        assert_eq!(inline_math_font_size(20.0), 20.0);
    }

    #[test]
    fn simple_inline_formula_does_not_inflate_body_line_height() {
        let font_size = 16.0;
        let output = render_latex_svg_output("x", Hsla::from(rgba(0xffffffff)), font_size)
            .expect("inline formula");
        assert!(
            output.size.height <= font_size * 1.7,
            "formula height {} exceeded the body line",
            output.size.height
        );
    }

    #[test]
    fn inline_formula_metrics_preserve_baseline_and_depth() {
        let color = Hsla::from(rgba(0xffffffff));
        let alpha = render_latex_svg_output("\\alpha", color, 16.0).expect("alpha");
        let gamma = render_latex_svg_output("\\gamma", color, 16.0).expect("gamma");
        let alpha_depth = alpha.size.height - alpha.baseline;
        let gamma_depth = gamma.size.height - gamma.baseline;

        assert!(alpha.baseline > 0.0 && alpha.baseline < alpha.size.height);
        assert!(gamma_depth > alpha_depth + 0.5);
        let (_, cached_baseline) = latex_svg_metrics(&gamma.svg).expect("cached baseline");
        assert!((cached_baseline - gamma.baseline).abs() < 0.01);
    }

    #[test]
    fn renders_basic_formula_svg_with_matching_intrinsic_size() {
        let output = render_latex_svg_output("\\frac{1}{2}", Hsla::from(rgba(0xffffffff)), 18.0)
            .expect("svg");
        assert!(output.svg.contains("<svg"));
        assert!(output.svg.contains("</svg>"));
        assert!(output.size.width > 1.0);
        assert!(output.size.height > 1.0);
        let (cached_size, cached_baseline) =
            latex_svg_metrics(&output.svg).expect("cached dimensions");
        assert!((cached_size.width - output.size.width).abs() < 0.01);
        assert!((cached_size.height - output.size.height).abs() < 0.01);
        assert!((cached_baseline - output.baseline).abs() < 0.01);
    }

    #[test]
    fn invalid_latex_returns_error() {
        assert!(render_latex_to_svg("\\frac{a}", Hsla::from(rgba(0xffffffff)), 18.0).is_err());
    }
}
