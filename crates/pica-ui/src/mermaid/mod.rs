//! The bundled Mermaid renderer for Markdown code fences in Live mode.

pub mod render;

use crate::fence::{FenceRaster, FenceRenderOptions, FenceRenderer};
use crate::official_plugins::{Contribution, OfficialPlugin};

pub(crate) const PLUGIN: OfficialPlugin = OfficialPlugin {
    id: "mermaid",
    title_key: "settings.plugin_mermaid",
    description_key: "settings.plugin_mermaid_description",
    category: crate::official_plugins::PluginCategory::Writing,
    use_hint_key: "settings.plugin_mermaid_use",
    contributions: &[Contribution::Fence(&RENDERER)],
};

pub(crate) static RENDERER: FenceRenderer = FenceRenderer {
    language: "mermaid",
    error_key: "mermaid.render_failed",
    max_source_bytes: render::MAX_SOURCE_BYTES,
    render: render_fence,
};

fn render_fence(source: &str, options: &FenceRenderOptions) -> Result<FenceRaster, String> {
    let image = render::render(
        source,
        &render::RenderOptions {
            dark: options.dark,
            scale: options.scale,
        },
    )
    .map_err(|error| error.to_string())?;
    Ok(FenceRaster {
        pixels: image.pixels,
        width_px: image.width_px,
        height_px: image.height_px,
        width: image.width,
        height: image.height,
    })
}
