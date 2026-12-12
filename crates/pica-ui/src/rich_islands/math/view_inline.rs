//! Inline (`$ ... $`) math box and image element builders.

use pica_workbench::render_queue::Slot;
#[cfg(test)]
use rune::row;
use rune::{Color, El, el};
#[cfg(test)]
use rune_kit::{Badge, BadgeVariant};

use super::extract::*;
use super::store::*;
use super::*;

/// Renders a ready inline (`$ ... $`) math formula at an explicit `(font_size, color)`
/// with its exact logical `(width, height, baseline, element)` for native Rune
/// [`rune::InlineBox`] embedding inside paragraphs, table cells, and Outline headings.
#[must_use]
pub(crate) fn inline_math_box_sized(
    store: &MathStore,
    source: &str,
    font_size: f32,
    color: Color,
    scale: f32,
) -> Option<(f32, f32, f32, El)> {
    inline_math_box_sized_mode(store, source, false, font_size, color, scale, false)
}

/// Renders an inline (`$...$`) or inline-display (`$$...$$`) math formula, with optional
/// synchronous `<1ms` rasterization (`immediate == true`) for active-caret micro-popovers.
#[must_use]
pub(crate) fn inline_math_box_sized_mode(
    store: &MathStore,
    source: &str,
    display: bool,
    font_size: f32,
    color: Color,
    scale: f32,
    immediate: bool,
) -> Option<(f32, f32, f32, El)> {
    let trimmed = source.trim();
    if trimmed.is_empty() {
        return None;
    }
    let key = MathKey::new(trimmed, display, font_size, color, scale);
    let slot = if immediate {
        store.lookup_immediate(&key)
    } else {
        store.lookup(&key)
    };
    match slot {
        Slot::Ready(raster) => {
            let w = raster.width.max(1.0);
            let h = raster.height.max(1.0);
            let baseline = raster.baseline.clamp(0.0, h);
            let element = el()
                .role("img")
                .label(trimmed.to_owned())
                .w(w)
                .h(h)
                .pixels(&raster.pixels);
            Some((w, h, baseline, element))
        }
        Slot::Pending | Slot::Failed(_) => None,
    }
}

/// Builds a native Rune [`rune::InlineImage`] for a cached inline formula raster,
/// exposing fractional `ascent` / `descent` baseline metrics and `.bleed(RASTER_MARGIN_PT)`
/// so rendering margin overhangs never inflate the enclosing text line's height.
#[must_use]
pub(crate) fn inline_math_image_sized_mode(
    store: &MathStore,
    source: &str,
    display: bool,
    font_size: f32,
    color: Color,
    scale: f32,
    immediate: bool,
) -> Option<rune::InlineImage> {
    let trimmed = source.trim();
    if trimmed.is_empty() {
        return None;
    }
    let key = MathKey::new(trimmed, display, font_size, color, scale);
    let slot = if immediate {
        store.lookup_immediate(&key)
    } else {
        store.lookup(&key)
    };
    match slot {
        Slot::Ready(raster) => {
            let bleed = RASTER_MARGIN_PT;
            let inner_w = (raster.width - 2.0 * bleed).max(1.0);
            let inner_ascent = (raster.baseline - bleed).max(0.0);
            let inner_descent = (raster.height - raster.baseline - bleed).max(0.0);
            Some(
                rune::InlineImage::new(raster.pixels.clone(), inner_w, inner_ascent, inner_descent)
                    .bleed(bleed)
                    .label(trimmed.to_owned()),
            )
        }
        Slot::Pending | Slot::Failed(_) => None,
    }
}

/// Renders an inline (`$ ... $`) math element reusable in Live paragraphs and Outline headings.
///
/// Returns `None` while the formula is still typesetting (so callers keep displaying
/// crisp inline text without layout jumps) or when `source` is blank. Returns `Some(El)`
/// when the raster is ready or when RaTeX fails (rendering a compact source chip with a
/// muted error badge).
#[cfg(test)]
#[must_use]
pub(crate) fn inline_math_element(
    store: &MathStore,
    source: &str,
    theme: WorkbenchTheme,
    scale: f32,
) -> Option<El> {
    let trimmed = source.trim();
    if trimmed.is_empty() {
        return None;
    }
    let key = MathKey::for_inline(trimmed, theme, scale);
    match store.lookup(&key) {
        Slot::Ready(raster) => Some(
            el().role("img")
                .label(trimmed.to_owned())
                .w(raster.width)
                .h(raster.height)
                .pixels(&raster.pixels),
        ),
        Slot::Pending => None,
        Slot::Failed(err) => {
            let kit = theme.kit();
            let badge = Badge::new("!")
                .variant(BadgeVariant::Warning)
                .mono()
                .build(&kit);
            Some(
                row()
                    .role("img")
                    .label(format!("Invalid formula {trimmed}: {err}"))
                    .help(err.as_ref().to_owned())
                    .px(4.0)
                    .py(1.0)
                    .gap(4.0)
                    .items_center()
                    .fill(theme.sunken)
                    .border(1.0, theme.warning.alpha(0.4))
                    .radius(4.0)
                    .child(badge)
                    .child(
                        text(trimmed)
                            .font(theme.detail)
                            .color(theme.muted)
                            .a11y_hidden(),
                    ),
            )
        }
    }
}
