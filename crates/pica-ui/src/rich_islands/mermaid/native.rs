//! The pinned rune-mermaid DrawingModel owns an Rc and cannot leave its layout worker.
//! Use its bare SVG as a transient interchange format for Rune shapes and labels.
//! Only handle the subset emitted by Rune. Keep the raster fallback for other output
//! and cap the number of elements a single diagram can add to the document view.

use std::sync::Arc;

use resvg::tiny_skia::{Pixmap, Transform};
use resvg::usvg;
use resvg::usvg::roxmltree::{Document, Node};
use rune::{Color, El, LineCap, Pixels, Shape, Span, TextStyle, canvas, el, text};
use rune_mermaid::{Hover, try_prepare_drawing};

use super::super::async_store::unpremultiply_rgba;
use super::super::svg_raster::svg_parse_options;
use super::{DiagramStyle, MAX_RASTER_PIXELS, MAX_RASTER_SIDE, MermaidDiagram, RASTER_SCALE};

const MAX_LABELS: usize = 256;
const MAX_PATHS: usize = 2048;
const MAX_SVG_BYTES: usize = 1024 * 1024;

pub(super) enum Artwork {
    Native(Scene),
    Raster(rune::Pixels),
}

pub(super) struct Scene {
    shape: Shape,
    offset: [f32; 2],
    labels: Vec<Label>,
}

struct Label {
    content: String,
    spans: Vec<Span>,
    font: TextStyle,
    color: Color,
    x: f32,
    y: f32,
    width: f32,
}

impl MermaidDiagram {
    /// Renders the live native `rune-mermaid` interactive diagram on the UI
    /// thread (reusing `rune-mermaid`'s built-in thread-local LRU scene cache)
    /// so `Hover::Neighbours` node/edge/neighbor highlighting works natively.
    /// Falls back to the off-thread prepared scene or raster if live preparation
    /// ever returns an error.
    pub(super) fn drawing(&self, w: f32, h: f32) -> El {
        let frame = el().size(w, h);
        if let Ok(model) =
            try_prepare_drawing(&self.source, &self.style, Hover::Neighbours, self.accent)
        {
            let drawing = model.draw(|_| Vec::new());
            let [width, height] = drawing.size;
            if width > 0.0 && height > 0.0 {
                let scale = (w / width).min(h / height);
                let layer = if (scale - 1.0).abs() < 1e-4 {
                    el().absolute(0., 0.).size(width, height).child(drawing.el)
                } else {
                    el().absolute(0., 0.)
                        .size(width, height)
                        .origin(0., 0.)
                        .scale(scale)
                        .child(drawing.el)
                };
                return frame.child(layer);
            }
        }
        match &self.artwork {
            Artwork::Raster(pixels) => frame.pixels(pixels),
            Artwork::Native(scene) => {
                let [dx, dy] = scene.offset;
                let [width, height] = self.size;
                let layer = el()
                    .absolute(0., 0.)
                    .size(width, height)
                    .origin(0., 0.)
                    .scale(w / width)
                    .child(
                        canvas(scene.shape.clone())
                            .absolute(0., 0.)
                            .offset(dx, dy)
                            .size(width - dx, height - dy)
                            .a11y_hidden(),
                    )
                    .children(scene.labels.iter().map(|l| {
                        text(l.content.clone())
                            .font(l.font)
                            .spans(l.spans.clone())
                            .color(l.color)
                            .absolute(0., 0.)
                            .offset(l.x, l.y)
                            .w(l.width + 2.)
                    }));
                frame.child(layer)
            }
        }
    }
}

fn number(node: Node<'_, '_>, key: &str) -> Option<f32> {
    node.attribute(key)?
        .parse::<f32>()
        .ok()
        .filter(|n| n.is_finite())
}

fn paint(node: Node<'_, '_>, key: &str) -> Option<Color> {
    let color = rune::hex(node.attribute(key)?)?;
    let opacity = if key == "fill" {
        "fill-opacity"
    } else {
        "stroke-opacity"
    };
    Some(color.alpha(number(node, opacity).unwrap_or(1.)))
}

fn path(shape: Shape, node: Node<'_, '_>) -> Option<Shape> {
    let d = node.attribute("d")?;
    if node.attribute("stroke").is_none() {
        return Some(shape.fill_svg(d, paint(node, "fill")?));
    }
    if node.attribute("fill") != Some("none") {
        return None;
    }
    let cap = match node.attribute("stroke-linecap")? {
        "butt" => LineCap::Butt,
        "round" => LineCap::Round,
        "square" => LineCap::Square,
        _ => return None,
    };
    Some(shape.stroke_svg(
        d,
        number(node, "stroke-width")?,
        cap,
        paint(node, "stroke")?,
    ))
}

fn line(
    node: Node<'_, '_>,
    style: Node<'_, '_>,
    offset: [f32; 2],
    base: TextStyle,
) -> Option<Label> {
    let mut content = String::new();
    let mut spans = Vec::new();
    for part in node.children() {
        let start = content.len();
        content.push_str(part.text()?);
        if !part.is_text() {
            if !part.has_tag_name("tspan")
                || !part.attribute("font-family")?.starts_with("ui-monospace")
            {
                return None;
            }
            spans.push(
                Span::new(start, content.len())
                    .mono()
                    .size(number(part, "font-size")?),
            );
        }
    }
    let size = number(style, "font-size")?;
    let mut font = TextStyle::new(size, number(style, "font-weight").unwrap_or(400.))
        .lh(base.line_height + (size - base.size) * 2.);
    font.italic = style.attribute("font-style") == Some("italic");
    if style.attribute("font-family")?.starts_with("ui-monospace") {
        font.family = rune::tok::Family::Mono;
    }
    let (mut width, _) = rune::text::measure(&content, &spans, font, None);
    // Rune breaks wrapped lines before applying inline monospace runs. Don't
    // let the wider glyphs extend past the original line and into other nodes.
    if node != style && !spans.is_empty() {
        let (plain, _) = rune::text::measure(&content, &[], font, None);
        if width > plain + 2. {
            spans.clear();
            width = plain;
        }
    }
    let baseline = rune::text::measure_lines(&content, font, None).first()?.1;
    let anchor = match style.attribute("text-anchor") {
        Some("middle") => 0.5,
        Some("end") => 1.,
        None | Some("start") => 0.,
        _ => return None,
    };
    Some(Label {
        content,
        spans,
        font,
        color: paint(style, "fill")?,
        x: offset[0] + number(node, "x")? - width * anchor,
        y: offset[1] + number(node, "y")? - baseline,
        width,
    })
}

pub(super) fn prepare(
    source: Arc<str>,
    svg: &str,
    style: DiagramStyle,
    accent: Color,
) -> Option<MermaidDiagram> {
    if svg.len() > MAX_SVG_BYTES {
        return None;
    }
    let doc = Document::parse(svg).ok()?;
    let root = doc.root_element();
    let size = [number(root, "width")?, number(root, "height")?];
    let mut shape = Shape::new();
    let mut labels = Vec::new();
    let mut offset = [0., 0.];
    let mut group = None;
    for node in root.descendants().skip(1).filter(Node::is_element) {
        if node.has_tag_name("tspan") {
            continue;
        }
        if node.has_tag_name("g") && group.is_none() {
            group = Some(node);
            if let Some(transform) = node.attribute("transform") {
                let (x, y) = transform
                    .strip_prefix("translate(")?
                    .strip_suffix(')')?
                    .split_once(' ')?;
                offset = [x.parse().ok()?, y.parse().ok()?];
            }
            continue;
        }
        if node.has_attribute("transform") {
            return None;
        }
        match node.tag_name().name() {
            "path" if group.is_some() && node.parent() == group && shape.ops.len() < MAX_PATHS => {
                shape = path(shape, node)?;
            }
            "text" => {
                let shift = if node.parent() == group {
                    offset
                } else {
                    [0., 0.]
                };
                if node.has_attribute("y") {
                    labels.push(line(node, node, shift, style.font)?);
                } else {
                    for child in node.children().filter(Node::is_element) {
                        labels.push(line(child, node, shift, style.font)?);
                        if labels.len() > MAX_LABELS {
                            return None;
                        }
                    }
                }
                if labels.len() > MAX_LABELS {
                    return None;
                }
            }
            _ => return None,
        }
    }
    group?;
    // Rune emits M/L polylines. Reserve twice the XML size for point buffers and
    // their spare capacity, in addition to the operation and label allocations.
    let cost_bytes = svg.len() * 2
        + shape.ops.capacity() * size_of::<rune::shape::Op>()
        + labels.capacity() * size_of::<Label>()
        + labels
            .iter()
            .map(|l| l.content.capacity() + l.spans.capacity() * size_of::<Span>())
            .sum::<usize>();
    Some(MermaidDiagram {
        source,
        style,
        accent,
        artwork: Artwork::Native(Scene {
            shape,
            offset,
            labels,
        }),
        size,
        surface: style.surface,
        cost_bytes,
    })
}

/// Rune 21b8b99 unescapes quoted node text before recognizing line breaks.
/// Translate only single escaped breaks in quoted flowchart labels for layout.
pub(super) fn flowchart_breaks(source: &str) -> std::borrow::Cow<'_, str> {
    let header = source
        .lines()
        .map(str::trim)
        .find(|s| !s.is_empty() && !s.starts_with("%%"))
        .and_then(|line| line.split_whitespace().next());
    if !matches!(header, Some("graph" | "flowchart")) || !source.contains("\\n") {
        return source.into();
    }
    let mut out = String::with_capacity(source.len());
    let mut quoted = false;
    let mut chars = source.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => quoted = !quoted,
            '\n' => quoted = false,
            '\\' if quoted => {
                if chars.next_if_eq(&'n').is_some() {
                    out.push_str("<br/>");
                } else {
                    out.push(ch);
                    out.extend(chars.next());
                }
                continue;
            }
            _ => {}
        }
        out.push(ch);
    }
    out.into()
}

/// Renders a Mermaid diagram directly into a standalone vector SVG string
/// matching Pica's active theme palette.
pub(crate) fn render_mermaid_svg(
    raw: &str,
    theme: crate::theme::WorkbenchTheme,
) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("empty Mermaid diagram".to_owned());
    }
    if raw.len() > super::MAX_SOURCE_BYTES {
        return Err(format!(
            "Mermaid source exceeds {} bytes",
            super::MAX_SOURCE_BYTES
        ));
    }
    let style = theme.mermaid_style(super::LAYOUT_WIDTH).min_scale(1.0);
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let source = flowchart_breaks(trimmed);
        let model = try_prepare_drawing(&source, &style, Hover::Off, theme.accent)
            .map_err(|err| err.to_string())?;
        Ok(model.to_svg())
    }))
    .map_err(|_| "Mermaid SVG export panicked".to_owned())?
}

pub(super) fn rasterize_mermaid_svg(
    source: Arc<str>,
    svg: &str,
    style: DiagramStyle,
    accent: Color,
) -> Result<MermaidDiagram, String> {
    let opt = svg_parse_options();
    let tree =
        usvg::Tree::from_str(svg, &opt).map_err(|err| format!("parse Mermaid SVG: {err}"))?;
    let logical_w = tree.size().width().max(1.0);
    let logical_h = tree.size().height().max(1.0);

    let max_side_scale = (MAX_RASTER_SIDE as f32) / logical_w.max(logical_h);
    let area = (logical_w * logical_h).max(1.0);
    let area_scale = ((MAX_RASTER_PIXELS as f32) / area).sqrt();
    let scale = RASTER_SCALE.min(max_side_scale).min(area_scale).max(0.25);

    let px_w = ((logical_w * scale).ceil() as u32).clamp(1, MAX_RASTER_SIDE);
    let px_h = ((logical_h * scale).ceil() as u32).clamp(1, MAX_RASTER_SIDE);
    if u64::from(px_w) * u64::from(px_h) > MAX_RASTER_PIXELS {
        return Err(format!("Mermaid raster {px_w}x{px_h} exceeds pixel budget"));
    }

    let mut pixmap =
        Pixmap::new(px_w, px_h).ok_or_else(|| format!("allocate {px_w}x{px_h} Mermaid pixmap"))?;
    let sx = px_w as f32 / logical_w;
    let sy = px_h as f32 / logical_h;
    resvg::render(&tree, Transform::from_scale(sx, sy), &mut pixmap.as_mut());

    let src = pixmap.take();
    let cost_bytes = src.len();
    let straight = unpremultiply_rgba(src);

    let pixels = Pixels::from_rgba(px_w, px_h, straight);
    Ok(MermaidDiagram {
        source,
        style,
        accent,
        artwork: Artwork::Raster(pixels),
        size: [logical_w, logical_h],
        surface: style.surface,
        cost_bytes,
    })
}
