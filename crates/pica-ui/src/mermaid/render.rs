//! Mermaid source to pixels, without any GPUI type. Parsing, layout, SVG
//! serialization and rasterization run in a worker thread with a deadline.
//! The UI treats a late worker as abandoned; its result is never installed.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use mermaid_rs_renderer::render::render_svg_with_dimensions;
use mermaid_rs_renderer::{
    LayoutConfig, Theme as MermaidTheme, compute_layout, measure_svg_dimensions,
    parse_mermaid_strict,
};
use resvg::{tiny_skia, usvg};

/// The longest diagram source accepted, in UTF-8 bytes.
pub const MAX_SOURCE_BYTES: usize = 64 * 1024;
/// The largest serialized SVG accepted, in bytes.
const MAX_SVG_BYTES: usize = 8 * 1024 * 1024;
/// The largest natural or rasterized side, in pixels.
const MAX_SIDE_PX: f32 = 8192.0;
/// The largest raster allocation, in pixels.
const MAX_PIXELS: u64 = 16 * 1024 * 1024;
/// The time after which the editor abandons a render and shows its source.
const RENDER_TIMEOUT: Duration = Duration::from_secs(5);

/// Why a Mermaid diagram could not be rendered.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum MermaidError {
    /// The code body is empty or only whitespace.
    #[error("empty Mermaid diagram")]
    Empty,
    /// The source exceeds the explicit input budget.
    #[error("Mermaid source is {len} bytes long, the limit is {max}")]
    TooLong {
        /// Actual source length.
        len: usize,
        /// Accepted source length.
        max: usize,
    },
    /// The Mermaid sublanguage parser rejected the source.
    #[error("{0}")]
    Parse(String),
    /// Layout produced unusable or excessive dimensions.
    #[error("{0}")]
    Layout(String),
    /// The generated SVG exceeded the output budget.
    #[error("the generated Mermaid SVG exceeds the output size limit")]
    OutputTooLarge,
    /// SVG parsing or rasterization failed.
    #[error("could not rasterise the Mermaid diagram: {0}")]
    Raster(String),
    /// The render exceeded its deadline.
    #[error("Mermaid rendering exceeded its deadline")]
    TimedOut,
    /// A worker could not be started or disconnected unexpectedly.
    #[error("the Mermaid renderer is unavailable: {0}")]
    Worker(String),
    /// Third-party code panicked; the editor rejects only this diagram.
    #[error("the Mermaid renderer failed on this diagram")]
    Internal,
}

/// The visual inputs a diagram depends on. The cache key additionally carries
/// the full Pica theme epoch, even though the renderer currently uses two
/// built-in palettes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RenderOptions {
    /// Use Mermaid's dark palette instead of its modern light palette.
    pub dark: bool,
    /// Device pixels per logical pixel.
    pub scale: f32,
}

/// A statically rasterized Mermaid diagram.
#[derive(Clone, Debug, PartialEq)]
pub struct RenderedMermaid {
    /// Premultiplied RGBA pixels, row by row.
    pub pixels: Vec<u8>,
    /// Raster width in device pixels.
    pub width_px: u32,
    /// Raster height in device pixels.
    pub height_px: u32,
    /// Natural width in logical pixels.
    pub width: f32,
    /// Natural height in logical pixels.
    pub height: f32,
}

/// Renders `source` under an input, output, pixel and time budget.
///
/// # Errors
///
/// Returns a structured error for invalid source, unsupported or excessive
/// diagrams, renderer failure and timeout. A worker that misses the deadline is
/// detached and its eventual result is discarded, so the editor never waits.
pub fn render(source: &str, options: &RenderOptions) -> Result<RenderedMermaid, MermaidError> {
    if source.len() > MAX_SOURCE_BYTES {
        return Err(MermaidError::TooLong {
            len: source.len(),
            max: MAX_SOURCE_BYTES,
        });
    }
    if source.trim().is_empty() {
        return Err(MermaidError::Empty);
    }
    let source = source.to_owned();
    let options = *options;
    run_with_timeout(RENDER_TIMEOUT, move || {
        std::panic::catch_unwind(|| render_unguarded(&source, &options))
            .unwrap_or(Err(MermaidError::Internal))
    })
}

fn run_with_timeout<T>(
    timeout: Duration,
    work: impl FnOnce() -> Result<T, MermaidError> + Send + 'static,
) -> Result<T, MermaidError>
where
    T: Send + 'static,
{
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("pica-mermaid".into())
        .spawn(move || {
            let _ = sender.send(work());
        })
        .map_err(|error| MermaidError::Worker(error.to_string()))?;
    match receiver.recv_timeout(timeout) {
        Ok(result) => result,
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err(MermaidError::TimedOut),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err(MermaidError::Worker(
            "the renderer thread stopped without a result".into(),
        )),
    }
}

fn render_unguarded(
    source: &str,
    options: &RenderOptions,
) -> Result<RenderedMermaid, MermaidError> {
    if !options.scale.is_finite() || options.scale <= 0.0 {
        return Err(MermaidError::Layout(format!(
            "invalid device scale {}",
            options.scale
        )));
    }
    let parsed =
        parse_mermaid_strict(source).map_err(|error| MermaidError::Parse(error.to_string()))?;
    let theme = if options.dark {
        MermaidTheme::dark()
    } else {
        MermaidTheme::modern()
    };
    let layout_config = LayoutConfig::default();
    let layout = compute_layout(&parsed.graph, &theme, &layout_config);
    let dimensions = measure_svg_dimensions(&layout, &layout_config, None);
    let (width_px, height_px) =
        checked_dimensions(dimensions.width, dimensions.height, options.scale)?;
    let scaled = (
        dimensions.width * options.scale,
        dimensions.height * options.scale,
    );
    let svg = render_svg_with_dimensions(&layout, &theme, &layout_config, Some(scaled));
    if svg.len() > MAX_SVG_BYTES {
        return Err(MermaidError::OutputTooLarge);
    }
    let pixels = rasterise(&svg, width_px, height_px)?;
    Ok(RenderedMermaid {
        pixels,
        width_px,
        height_px,
        width: dimensions.width,
        height: dimensions.height,
    })
}

fn checked_dimensions(width: f32, height: f32, scale: f32) -> Result<(u32, u32), MermaidError> {
    if !width.is_finite()
        || !height.is_finite()
        || width <= 0.0
        || height <= 0.0
        || width > MAX_SIDE_PX
        || height > MAX_SIDE_PX
    {
        return Err(MermaidError::Layout(format!(
            "invalid Mermaid dimensions {width} x {height}"
        )));
    }
    let scaled_width = width * scale;
    let scaled_height = height * scale;
    if !scaled_width.is_finite()
        || !scaled_height.is_finite()
        || scaled_width > MAX_SIDE_PX
        || scaled_height > MAX_SIDE_PX
    {
        return Err(MermaidError::Layout(format!(
            "the Mermaid raster would be {scaled_width} by {scaled_height} pixels"
        )));
    }
    let width_px = scaled_width.ceil().max(1.0) as u32;
    let height_px = scaled_height.ceil().max(1.0) as u32;
    if u64::from(width_px) * u64::from(height_px) > MAX_PIXELS {
        return Err(MermaidError::Layout(format!(
            "the Mermaid raster exceeds the {MAX_PIXELS} pixel limit: {width_px} x {height_px}"
        )));
    }
    Ok((width_px, height_px))
}

fn fonts() -> Arc<usvg::fontdb::Database> {
    static FONTS: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    FONTS
        .get_or_init(|| {
            let mut fonts = usvg::fontdb::Database::new();
            fonts.load_system_fonts();
            Arc::new(fonts)
        })
        .clone()
}

fn rasterise(svg: &str, width: u32, height: u32) -> Result<Vec<u8>, MermaidError> {
    let options = usvg::Options {
        fontdb: fonts(),
        ..usvg::Options::default()
    };
    let tree = usvg::Tree::from_str(svg, &options)
        .map_err(|error| MermaidError::Raster(error.to_string()))?;
    let mut pixmap = tiny_skia::Pixmap::new(width, height)
        .ok_or_else(|| MermaidError::Raster(format!("no {width} by {height} canvas")))?;
    let size = tree.size();
    let fit = tiny_skia::Transform::from_scale(
        width as f32 / size.width().max(f32::EPSILON),
        height as f32 / size.height().max(f32::EPSILON),
    );
    resvg::render(&tree, fit, &mut pixmap.as_mut());
    Ok(pixmap.take())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options() -> RenderOptions {
        RenderOptions {
            dark: false,
            scale: 1.5,
        }
    }

    #[test]
    fn flowcharts_and_cjk_labels_render_to_bounded_pixels() {
        for source in [
            "flowchart LR; A[Start]-->B[Finish]",
            "flowchart TD; A[开始 🙂]-->B[结束]",
        ] {
            let diagram = render(source, &options()).expect(source);
            assert!(diagram.width > 0.0 && diagram.height > 0.0);
            assert_eq!(
                diagram.pixels.len(),
                (diagram.width_px * diagram.height_px * 4) as usize
            );
            assert!(
                diagram
                    .pixels
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .any(|pixel| pixel[3] > 0)
            );
        }
    }

    #[test]
    fn invalid_and_overlong_inputs_are_error_values() {
        assert_eq!(render(" \n", &options()), Err(MermaidError::Empty));
        let long = "x".repeat(MAX_SOURCE_BYTES + 1);
        assert_eq!(
            render(&long, &options()),
            Err(MermaidError::TooLong {
                len: MAX_SOURCE_BYTES + 1,
                max: MAX_SOURCE_BYTES,
            })
        );
        assert!(matches!(
            render("this is not a Mermaid diagram", &options()),
            Err(MermaidError::Parse(_))
        ));
    }

    #[test]
    fn oversized_or_non_finite_rasters_are_rejected_before_allocation() {
        for dimensions in [
            (0.0, 10.0),
            (f32::NAN, 10.0),
            (MAX_SIDE_PX + 1.0, 10.0),
            (4096.0, 4096.0),
        ] {
            assert!(checked_dimensions(dimensions.0, dimensions.1, 2.0).is_err());
        }
        assert_eq!(checked_dimensions(100.0, 50.0, 2.0), Ok((200, 100)));
    }

    #[test]
    fn a_slow_worker_times_out_without_blocking_the_caller() {
        let result = run_with_timeout(Duration::from_millis(1), || {
            std::thread::sleep(Duration::from_millis(30));
            Ok(())
        });
        assert_eq!(result, Err(MermaidError::TimedOut));
    }
}
