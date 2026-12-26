//! Native `rune-mermaid` diagram drawing and standalone SVG export helpers.

use rune::{El, el};
use rune_mermaid::{Hover, try_prepare_drawing};

use super::MermaidDiagram;

impl MermaidDiagram {
    /// Renders the live native `rune-mermaid` interactive diagram on the UI
    /// thread (reusing `rune-mermaid`'s built-in thread-local LRU scene cache)
    /// so `Hover::Neighbours` node/edge/neighbor highlighting works natively.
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
        frame
    }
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
