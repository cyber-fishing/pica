//! LaTeX to pixels, without any gpui type: RaTeX parses and lays the formula
//! out, `ratex-svg` draws it as an SVG whose glyphs are outlines of the
//! embedded KaTeX fonts, and `resvg` rasterises that.
//!
//! Everything here is a pure function of its inputs, so results are
//! reproducible byte for byte and the whole module is unit-testable.

use ratex_layout::{LayoutOptions, layout, to_display_list, validate_layout};
use ratex_svg::{SvgOptions, render_to_svg};
use ratex_types::color::Color;
use ratex_types::math_style::MathStyle;
use resvg::{tiny_skia, usvg};

/// The longest formula source accepted, in bytes.
pub const MAX_SOURCE_BYTES: usize = 16 * 1024;

/// The largest side of a rasterised formula, in device pixels; a formula
/// that would be bigger is refused rather than allocated.
const MAX_SIDE_PX: f32 = 8192.0;

/// The largest total area of a rasterised formula, in device pixels
/// (32 MiB of RGBA).
const MAX_PIXELS: f64 = 8.0 * 1024.0 * 1024.0;

/// Why a formula could not be rendered.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum MathError {
    /// The source is empty or only whitespace.
    #[error("empty formula")]
    Empty,
    /// The source is longer than [`MAX_SOURCE_BYTES`].
    #[error("formula is {len} bytes long, the limit is {max}")]
    TooLong {
        /// The length of the source.
        len: usize,
        /// The limit.
        max: usize,
    },
    /// RaTeX could not parse the source.
    #[error("{0}")]
    Parse(String),
    /// The laid-out formula is too complex or too large to draw.
    #[error("{0}")]
    Layout(String),
    /// The SVG could not be rasterised.
    #[error("could not rasterise the formula: {0}")]
    Raster(String),
    /// The typesetter panicked on this input; the formula is rejected.
    #[error("the typesetter failed on this formula")]
    Internal,
}

/// What to render and how.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RenderOptions {
    /// `true` for display style (`$$ ... $$`), `false` for inline (`$ ... $`).
    pub display: bool,
    /// The font size in logical pixels.
    pub font_size: f32,
    /// The text colour as straight-alpha RGBA bytes.
    pub color: [u8; 4],
    /// Device pixels per logical pixel.
    pub scale: f32,
}

/// A rendered formula.
#[derive(Clone, Debug, PartialEq)]
pub struct RenderedMath {
    /// Premultiplied RGBA pixels, row by row, `width_px * height_px * 4` bytes.
    pub pixels: Vec<u8>,
    /// Width in device pixels.
    pub width_px: u32,
    /// Height in device pixels.
    pub height_px: u32,
    /// Logical width.
    pub width: f32,
    /// Logical height (ascent and descent).
    pub height: f32,
    /// The distance from the top to the baseline, in logical pixels.
    pub baseline: f32,
}

/// Renders `source` with `options`.
///
/// # Errors
///
/// Returns a [`MathError`] for an empty or over-long source, a formula RaTeX
/// rejects or finds too complex, and an image that cannot be allocated.
pub fn render(source: &str, options: &RenderOptions) -> Result<RenderedMath, MathError> {
    if source.len() > MAX_SOURCE_BYTES {
        return Err(MathError::TooLong {
            len: source.len(),
            max: MAX_SOURCE_BYTES,
        });
    }
    if source.trim().is_empty() {
        return Err(MathError::Empty);
    }
    // RaTeX has its own recursion and output budgets, but it is third-party
    // code run on hostile text: a panic must reject the formula, not take the
    // editor down. This is the one place `catch_unwind` is used.
    std::panic::catch_unwind(|| render_unguarded(source, options))
        .unwrap_or(Err(MathError::Internal))
}

fn render_unguarded(source: &str, options: &RenderOptions) -> Result<RenderedMath, MathError> {
    let ast = ratex_parser::parse(source).map_err(|error| MathError::Parse(error.to_string()))?;
    let style = if options.display {
        MathStyle::Display
    } else {
        MathStyle::Text
    };
    let [r, g, b, a] = options.color.map(|channel| f32::from(channel) / 255.0);
    let layout_options = LayoutOptions::default()
        .with_style(style)
        .with_color(Color::new(r, g, b, a));
    let boxed = layout(&ast, &layout_options);
    validate_layout(&boxed).map_err(MathError::Layout)?;
    let list = to_display_list(&boxed);

    let scale = options.scale.max(0.1);
    // With no padding one SVG user unit is one device pixel.
    let em = f64::from(options.font_size.max(1.0) * scale);
    let svg = render_to_svg(
        &list,
        &SvgOptions {
            font_size: em,
            padding: 0.0,
            stroke_width: 1.5 * f64::from(scale),
            embed_glyphs: true,
            font_dir: String::new(),
        },
    );
    let width_px = (list.width * em).ceil().max(1.0) as f32;
    let height_px = ((list.height + list.depth) * em).ceil().max(1.0) as f32;
    if exceeds_pixel_budget(width_px, height_px) {
        return Err(MathError::Layout(format!(
            "the formula would be {width_px} by {height_px} pixels"
        )));
    }
    let pixels = rasterise(&svg, width_px as u32, height_px as u32)?;
    Ok(RenderedMath {
        pixels,
        width_px: width_px as u32,
        height_px: height_px as u32,
        width: width_px / scale,
        height: height_px / scale,
        baseline: (list.height * em) as f32 / scale,
    })
}

/// Whether a raster of this size breaks the side or the total-area limit.
/// The area limit matters on its own: two sides under [`MAX_SIDE_PX`] can
/// still multiply into hundreds of megabytes.
fn exceeds_pixel_budget(width_px: f32, height_px: f32) -> bool {
    width_px > MAX_SIDE_PX
        || height_px > MAX_SIDE_PX
        || f64::from(width_px) * f64::from(height_px) > MAX_PIXELS
}

fn rasterise(svg: &str, width: u32, height: u32) -> Result<Vec<u8>, MathError> {
    let tree = usvg::Tree::from_str(svg, &usvg::Options::default())
        .map_err(|error| MathError::Raster(error.to_string()))?;
    let mut pixmap = tiny_skia::Pixmap::new(width, height)
        .ok_or_else(|| MathError::Raster(format!("no {width} by {height} canvas")))?;
    // The SVG declares its size in `pt`, which usvg reads as 4/3 pixel; the
    // view box is in device pixels, so scale the tree down to the canvas.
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

    fn options(display: bool) -> RenderOptions {
        RenderOptions {
            display,
            font_size: 20.0,
            color: [10, 20, 30, 255],
            scale: 2.0,
        }
    }

    fn ink(math: &RenderedMath) -> usize {
        math.pixels
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[3] > 0)
            .count()
    }

    #[test]
    fn formulas_render_to_a_plausible_image() {
        let formulas = [
            "x^2",
            r"\frac{a}{b}",
            r"\sum_{i=1}^{n} i",
            r"\int_0^\infty e^{-x^2}\,dx",
            r"\begin{pmatrix} a & b \\ c & d \end{pmatrix}",
            r"\alpha + \beta = \Gamma",
            r"\sqrt{x^2+y^2}",
        ];
        for source in formulas {
            let math = render(source, &options(true)).expect(source);
            assert_eq!(
                math.pixels.len(),
                (math.width_px * math.height_px * 4) as usize
            );
            assert!(ink(&math) > 30, "{source} has ink");
            assert!(
                math.width > 5.0 && math.width < 400.0,
                "{source}: {}",
                math.width
            );
            assert!(
                math.height > 5.0 && math.height < 200.0,
                "{source}: {}",
                math.height
            );
            assert!(
                math.baseline > 0.0 && math.baseline <= math.height,
                "{source}"
            );
        }
    }

    #[test]
    fn the_ink_fills_the_image_so_nothing_is_cropped_or_padded() {
        let math = render(
            r"\int_0^\infty e^{-x^2}\,dx = \frac{\sqrt{\pi}}{2}",
            &options(true),
        )
        .expect("formula");
        let (w, h) = (math.width_px as usize, math.height_px as usize);
        let inked = |index: usize| math.pixels.get(index * 4 + 3).is_some_and(|a| *a > 0);
        let columns: Vec<usize> = (0..w)
            .filter(|x| (0..h).any(|y| inked(y * w + x)))
            .collect();
        let rows: Vec<usize> = (0..h)
            .filter(|y| (0..w).any(|x| inked(y * w + x)))
            .collect();
        let (first, last) = (
            columns.first().copied().unwrap_or(0),
            columns.last().copied().unwrap_or(0),
        );
        assert!(first < 6 && last + 6 >= w, "columns {first}..{last} of {w}");
        let (top, bottom) = (
            rows.first().copied().unwrap_or(0),
            rows.last().copied().unwrap_or(0),
        );
        assert!(top < 8 && bottom + 8 >= h, "rows {top}..{bottom} of {h}");
    }

    #[test]
    fn a_fraction_is_taller_than_a_letter_and_display_is_taller_than_inline() {
        let letter = render("x", &options(false)).expect("x");
        let fraction = render(r"\frac{a}{b}", &options(false)).expect("fraction");
        assert!(fraction.height > letter.height * 1.5);
        let sum = r"\sum_{i=1}^{n} i";
        let inline = render(sum, &options(false)).expect("inline");
        let display = render(sum, &options(true)).expect("display");
        assert!(display.height > inline.height);
    }

    #[test]
    fn size_follows_the_font_size_and_pixels_follow_the_scale() {
        let small = render("x+y", &options(false)).expect("small");
        let big = render(
            "x+y",
            &RenderOptions {
                font_size: 40.0,
                ..options(false)
            },
        )
        .expect("big");
        assert!(big.width > small.width * 1.8);
        let one = render(
            "x+y",
            &RenderOptions {
                scale: 1.0,
                ..options(false)
            },
        )
        .expect("1x");
        assert!(
            (one.width - small.width).abs() < 1.0,
            "logical size is scale independent"
        );
        assert!(small.width_px > one.width_px);
    }

    #[test]
    fn the_pixel_budget_limits_each_side_and_the_total_area() {
        assert!(!exceeds_pixel_budget(8192.0, 1024.0), "exactly 8 Mpx");
        assert!(exceeds_pixel_budget(8192.0, 1025.0), "area over budget");
        assert!(
            exceeds_pixel_budget(4000.0, 4000.0),
            "both sides are legal, the area is not"
        );
        assert!(exceeds_pixel_budget(8193.0, 1.0), "a side over the limit");
        assert!(!exceeds_pixel_budget(1.0, 1.0));
    }

    #[test]
    fn the_text_colour_is_applied() {
        let math = render(
            "x",
            &RenderOptions {
                color: [255, 0, 0, 255],
                ..options(true)
            },
        )
        .expect("red");
        let strong = math
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[3] == 255)
            .all(|p| p[0] > 200 && p[1] < 40 && p[2] < 40);
        assert!(strong, "opaque pixels are red");
    }

    #[test]
    fn invalid_input_is_an_error_value() {
        for source in [r"\frac{", r"\nosuchcommand{x}", r"\left( x", "x^"] {
            assert!(
                matches!(render(source, &options(true)), Err(MathError::Parse(_))),
                "{source:?}"
            );
        }
        assert_eq!(render("", &options(true)), Err(MathError::Empty));
        assert_eq!(render(" \n\t", &options(true)), Err(MathError::Empty));
        let long = "x".repeat(MAX_SOURCE_BYTES + 1);
        assert_eq!(
            render(&long, &options(true)),
            Err(MathError::TooLong {
                len: MAX_SOURCE_BYTES + 1,
                max: MAX_SOURCE_BYTES
            })
        );
    }

    #[test]
    fn pathological_input_does_not_panic() {
        let nested = format!("{}x{}", r"\frac{".repeat(2000), "}{1}".repeat(2000));
        let _ = render(&nested, &options(true));
        let braces = "{".repeat(10_000);
        let _ = render(&braces, &options(true));
        let huge = r"\Huge ".repeat(500) + r"\sum_{" + &"a".repeat(8000) + "}^{b} x";
        let _ = render(&huge, &options(true));
    }

    #[test]
    fn the_same_input_gives_identical_bytes() {
        let a = render(r"\int_0^1 x\,dx", &options(true)).expect("a");
        let b = render(r"\int_0^1 x\,dx", &options(true)).expect("b");
        assert_eq!(a, b);
    }

    #[test]
    fn cjk_text_either_renders_or_fails_cleanly() {
        match render(r"\text{中文} + x", &options(true)) {
            Ok(math) => assert!(ink(&math) > 0),
            Err(error) => assert!(!error.to_string().is_empty()),
        }
    }
}
