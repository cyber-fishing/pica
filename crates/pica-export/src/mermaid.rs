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
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use mermaid_rs_renderer::render::render_svg_with_dimensions;
use mermaid_rs_renderer::{
    LayoutConfig, Theme as MermaidTheme, compute_layout, measure_svg_dimensions,
    parse_mermaid_strict, render_svg,
};
use pica_buffer::TextSource;
use pica_markdown::cst::{code_block_text, fenced_code_language};
use pica_markdown::{RedNode, SyntaxKind, SyntaxTree};
use resvg::{tiny_skia, usvg};

use crate::ast::MermaidPolicy;
use crate::budget::Budget;
use crate::error::ExportError;

const MAX_RASTER_PIXELS: u64 = 16 * 1024 * 1024;
/// How often a waiting caller looks at its budget.
const POLL_INTERVAL: Duration = Duration::from_millis(5);

/// Writes `mermaid-<index>.svg|png` for every Mermaid block into
/// `asset_root/.pica-generated`, checking `budget` before each diagram and
/// while one renders.
pub(crate) fn render_mermaids(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
    asset_root: &Path,
    policy: MermaidPolicy,
    theme: &MermaidTheme,
    budget: &Budget,
) -> Result<(), ExportError> {
    render_mermaid_assets(tree, source, policy, theme, budget, |name, bytes| {
        let path = asset_root.join(".pica-generated").join(name);
        std::fs::write(&path, bytes)
            .map_err(|error| ExportError::io("writing a Mermaid diagram", error))
    })
}

pub(crate) fn render_mermaid_assets(
    tree: &SyntaxTree,
    source: &(impl TextSource + ?Sized),
    policy: MermaidPolicy,
    theme: &MermaidTheme,
    budget: &Budget,
    mut visit: impl FnMut(String, &[u8]) -> Result<(), ExportError>,
) -> Result<(), ExportError> {
    for (index, body) in mermaid_bodies(tree, source).into_iter().enumerate() {
        budget.check()?;
        let bytes = render_within(body, policy, theme.clone(), budget)?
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
    let scaled = (dimensions.width * 2.0, dimensions.height * 2.0);
    let svg = render_svg_with_dimensions(&layout, theme, &layout_config, Some(scaled));
    rasterize_png(&svg, scaled)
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
}
