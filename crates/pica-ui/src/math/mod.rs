//! Native LaTeX math (docs §8.4): RaTeX typesets a formula off the paint
//! thread, the result lands in a bounded cache, and the canvas paints the
//! cached image.
//!
//! `render`, `cache` and `source` are free of gpui; `store` joins them to the
//! image type gpui paints, and `leaf`, `inline` and `view` connect the result
//! to the canvas.

use std::ops::Range;

use pica_buffer::BufferOffset;

pub mod cache;
pub(crate) mod inline;
pub(crate) mod leaf;
pub mod render;
pub mod source;
pub mod store;
mod view;

pub use cache::Slot;
pub use store::{MathImage, MathKey, MathStore, render_key};

pub(crate) type FormulaRenderer = fn(&MathKey) -> Result<MathImage, render::MathError>;

pub(crate) const PLUGIN: crate::official_plugins::OfficialPlugin =
    crate::official_plugins::OfficialPlugin {
        id: "math_preview",
        title_key: "settings.plugin_math_preview",
        description_key: "settings.plugin_math_preview_description",
        category: crate::official_plugins::PluginCategory::Writing,
        use_hint_key: "settings.plugin_math_preview_use",
        contributions: &[crate::official_plugins::Contribution::FormulaRenderer(
            render_key,
        )],
    };

pub(crate) fn active_store(cx: &gpui::App) -> Option<std::rc::Rc<MathStore>> {
    crate::official_plugins::formula_renderer(cx)
        .map(|render| std::rc::Rc::new(MathStore::with_renderer(render)))
}

/// What laying a block out needs to know about formulas.
pub struct MathContext<'a> {
    /// Where typeset formulas are looked up (and requested).
    pub store: Option<&'a MathStore>,
    /// The selections: a formula they touch shows its source.
    pub reveal: &'a [Range<BufferOffset>],
    /// Device pixels per logical pixel.
    pub scale: f32,
}
