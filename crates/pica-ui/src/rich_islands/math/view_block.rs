//! Block (`$$ ... $$`) math island views, equation numbering/tags, and floating edit previews.

use std::sync::Arc;

use pica_workbench::render_queue::Slot;
use rune::{El, col, el, row, text};

use crate::rich_islands::async_store::{island_error_shell, island_warning_badge};
use crate::theme::WorkbenchTheme;

use super::extract::*;
use super::raster::*;
use super::store::*;

/// Renders a display (`$$ ... $$`) math block element using resolved stylesheet
/// box metrics (`font_size`, `color`, `background`, `padding_x`, `padding_y`, `radius`).
#[cfg(test)]
#[must_use]
pub(crate) fn block_math_element_styled(
    store: &MathStore,
    source: &str,
    theme: WorkbenchTheme,
    sheet: &crate::layout_engine::DocumentStyleSheet,
    scale: f32,
) -> El {
    block_math_element_styled_numbered(store, source, theme, sheet, scale, None, None, None)
}

/// Finds the next balanced `\tag{...}` or `\tag*{...}` directive in `slice`,
/// returning `(start, end, starred, trimmed_label)`. Tracks nested braces
/// (such as `\tag{\text{Eq. 1}}` or `\tag{a_{1}}`) and skips escaped `\{` / `\}`.
pub(super) fn next_latex_tag(slice: &str) -> Option<(usize, usize, bool, &str)> {
    let (starred, start, prefix_len) = match (slice.find("\\tag*{"), slice.find("\\tag{")) {
        (Some(a), Some(b)) if a < b => (true, a, "\\tag*{".len()),
        (Some(a), None) => (true, a, "\\tag*{".len()),
        (_, Some(b)) => (false, b, "\\tag{".len()),
        (None, None) => return None,
    };
    let inner_start = start + prefix_len;
    let rest = slice.get(inner_start..)?;
    let mut depth = 1_usize;
    let mut escaped = false;
    let mut close = None;
    for (idx, ch) in rest.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' => escaped = true,
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    close = Some(idx);
                    break;
                }
            }
            _ => {}
        }
    }
    let close = close?;
    Some((
        start,
        inner_start + close + 1,
        starred,
        rest[..close].trim(),
    ))
}

/// Extracts all explicit `\tag{...}` / `\tag*{...}` equation labels from
/// display-math TeX in document order, formatted as `(label)` / `label`
/// joined by `", "`.
#[must_use]
pub(crate) fn extract_latex_tag(raw: &str) -> Option<String> {
    let mut tags = Vec::new();
    let mut cursor = 0_usize;
    while let Some(slice) = raw.get(cursor..)
        && let Some((_, end, starred, inner)) = next_latex_tag(slice)
    {
        if !inner.is_empty() {
            if starred {
                tags.push(inner.to_owned());
            } else {
                tags.push(format!("({inner})"));
            }
        }
        cursor += end;
    }
    (!tags.is_empty()).then(|| tags.join(", "))
}

/// Strips all explicit `\tag{...}` and `\tag*{...}` directives from display-math
/// TeX before sending it to RaTeX when Pica renders the right-aligned equation
/// tag slot itself (prevents RaTeX from printing duplicate or unparsed tags).
#[must_use]
pub(crate) fn strip_latex_tag(source: &str) -> std::borrow::Cow<'_, str> {
    if next_latex_tag(source).is_none() {
        return std::borrow::Cow::Borrowed(source);
    }
    let mut out = String::with_capacity(source.len());
    let mut cursor = 0_usize;
    while let Some(slice) = source.get(cursor..)
        && let Some((start, end, _, _)) = next_latex_tag(slice)
    {
        let before = slice[..start].trim_end_matches([' ', '\t']);
        let before = if cursor == 0 {
            before
        } else {
            before.trim_start_matches([' ', '\t'])
        };
        if !before.is_empty() {
            if !out.is_empty() && !out.ends_with('\n') && !before.starts_with('\n') {
                out.push(' ');
            }
            out.push_str(before);
        }
        cursor += end;
    }
    if let Some(tail) = source.get(cursor..) {
        let tail = tail.trim_start_matches([' ', '\t']);
        if !tail.is_empty() {
            if !out.is_empty() && !out.ends_with('\n') && !tail.starts_with('\n') {
                out.push(' ');
            }
            out.push_str(tail);
        }
    }
    std::borrow::Cow::Owned(out)
}

/// Renders a display (`$$ ... $$`) math block with an optional right-aligned
/// automatic equation number such as `(1)`, `(2)`, or explicit `\tag{...}`.
///
/// When `avail_width` is supplied, wide equations first collapse the left balancing
/// spacer and then proportionally scale down (up to `0.76×`) before falling back to
/// horizontal scrolling, preventing multi-line equations from clipping mid-symbol.
#[allow(clippy::too_many_arguments)]
#[must_use]
pub(crate) fn block_math_element_styled_numbered(
    store: &MathStore,
    source: &str,
    theme: WorkbenchTheme,
    sheet: &crate::layout_engine::DocumentStyleSheet,
    scale: f32,
    eq_label: Option<&str>,
    eq_key: Option<String>,
    avail_width: Option<f32>,
) -> El {
    block_math_element_impl(
        store,
        None,
        source,
        theme,
        sheet,
        scale,
        eq_label,
        eq_key,
        avail_width,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
#[must_use]
pub(crate) fn block_math_element_styled_slot(
    store: &MathStore,
    slot_key: Option<&str>,
    source: &str,
    theme: WorkbenchTheme,
    sheet: &crate::layout_engine::DocumentStyleSheet,
    scale: f32,
    eq_label: Option<&str>,
    eq_key: Option<String>,
    avail_width: Option<f32>,
) -> El {
    block_math_element_impl(
        store,
        slot_key,
        source,
        theme,
        sheet,
        scale,
        eq_label,
        eq_key,
        avail_width,
        false,
    )
}

/// Immediate (`<1ms`) styled display-math document block renderer for synchronous
/// full-width previews (such as the Style Studio showcase) that preserve full
/// `MathBlock` surface chrome (background, border, radius).
#[allow(clippy::too_many_arguments)]
#[must_use]
pub(crate) fn block_math_element_styled_immediate(
    store: &MathStore,
    source: &str,
    theme: WorkbenchTheme,
    sheet: &crate::layout_engine::DocumentStyleSheet,
    scale: f32,
    eq_label: Option<&str>,
    avail_width: Option<f32>,
) -> El {
    block_math_element_impl(
        store,
        None,
        source,
        theme,
        sheet,
        scale,
        eq_label,
        None,
        avail_width,
        true,
    )
}

/// Immediate (`<1ms`) display-math renderer for the single active `$$ ... $$` block
/// floating Live Preview overlay (`anchored_fit`) under the caret.
///
/// Computes an explicit content-fitted width clamped to `avail_width` so the
/// formula never collapses to `0px` inside shrink-to-fit overlays, enables
/// horizontal scrolling only inside a fixed-width lane when the formula genuinely
/// overflows, and omits duplicate inner box chrome because the outer overlay card
/// owns the solid surface fill and border.
#[allow(clippy::too_many_arguments)]
#[must_use]
pub(crate) fn block_math_preview_immediate(
    store: &MathStore,
    source: &str,
    theme: WorkbenchTheme,
    sheet: &crate::layout_engine::DocumentStyleSheet,
    scale: f32,
    eq_label: Option<&str>,
    avail_width: Option<f32>,
) -> El {
    let render_source = if eq_label.is_some() {
        strip_latex_tag(source)
    } else {
        std::borrow::Cow::Borrowed(source)
    };
    let trimmed = render_source.trim();
    let mb = sheet.math_block;
    let key = MathKey::new(trimmed, true, mb.font.size, mb.color, scale);
    let slot = store.lookup_immediate(&key);
    block_math_floating_preview_from_slot(slot, trimmed, theme, sheet, eq_label, avail_width)
}

pub(super) fn preview_tag_width(tag: &str) -> f32 {
    let glyph_w: f32 = tag
        .chars()
        .map(|c| if c.is_ascii() { 7.8 } else { 13.0 })
        .sum();
    (glyph_w + 10.0).clamp(40.0, 140.0)
}

pub(super) fn estimate_preview_text_width(text_str: &str, font_size: f32) -> f32 {
    text_str
        .chars()
        .map(|c| {
            if c.is_ascii() {
                font_size * 0.62
            } else {
                font_size * 1.05
            }
        })
        .sum()
}

pub(super) fn build_floating_preview_tag(tag: &str, tag_w: f32, theme: WorkbenchTheme) -> El {
    row()
        .key("math-preview-eq-num")
        .w(tag_w)
        .min_w(tag_w)
        .max_w(tag_w)
        .shrink_by(0.0)
        .justify_end()
        .items_center()
        .child(
            text(tag.to_owned())
                .max_w(tag_w)
                .min_w(0.0)
                .font(rune::TextStyle::new(12.5, 440.0).lh(16.0).mono())
                .color(theme.muted.alpha(0.88))
                .truncate()
                .a11y_hidden(),
        )
}

pub(super) fn block_math_floating_preview_from_slot(
    slot: Slot<Arc<MathRaster>>,
    trimmed: &str,
    theme: WorkbenchTheme,
    sheet: &crate::layout_engine::DocumentStyleSheet,
    eq_label: Option<&str>,
    avail_width: Option<f32>,
) -> El {
    let mb = sheet.math_block;
    let font_size = mb.font.size;
    let max_box_w = avail_width.unwrap_or(620.0).floor().max(120.0);
    let pad_x = mb.padding_x.clamp(12.0, 16.0).round();
    let pad_y = mb.padding_y.clamp(8.0, 12.0).round();
    let gap = 10.0;
    let inner_max_w = (max_box_w - pad_x * 2.0).floor().max(96.0);
    let max_tag_w = (inner_max_w - 72.0 - gap).clamp(36.0, 140.0);
    let tag_w = eq_label.map_or(0.0, |tag| preview_tag_width(tag).min(max_tag_w).ceil());
    let tag_cost = if eq_label.is_some() { tag_w + gap } else { 0.0 };
    let max_lane_w = (inner_max_w - tag_cost).floor().max(48.0);

    match slot {
        Slot::Ready(raster) => {
            let fit_ratio = if raster.width > max_lane_w && raster.width > 1.0 {
                (max_lane_w / raster.width).clamp(0.76, 1.0)
            } else {
                1.0
            };
            let raw_draw_w = (raster.width * fit_ratio).max(1.0);
            let overflows_x = raw_draw_w > max_lane_w + 0.5;
            let draw_w = if overflows_x {
                raw_draw_w
            } else {
                raw_draw_w.min(max_lane_w)
            };
            let draw_h = (raster.height * fit_ratio).max(1.0);
            let min_lane_w = 48.0_f32.min(max_lane_w);
            let lane_w = if overflows_x {
                max_lane_w
            } else {
                draw_w.ceil().clamp(min_lane_w, max_lane_w)
            };
            let target_w = (pad_x * 2.0 + lane_w + tag_cost).min(max_box_w);

            let raster_el = el()
                .key("math-raster-px")
                .w(draw_w)
                .h(draw_h)
                .shrink_by(0.0)
                .pixels(&raster.pixels)
                .a11y_hidden();

            let lane = if overflows_x {
                row()
                    .key("math-preview-scroll-x")
                    .w(lane_w)
                    .min_w(lane_w)
                    .max_w(lane_w)
                    .shrink_by(0.0)
                    .items_center()
                    .scroll_x()
                    .child(raster_el)
            } else {
                row()
                    .w(lane_w)
                    .min_w(lane_w)
                    .max_w(lane_w)
                    .shrink_by(0.0)
                    .justify_center()
                    .items_center()
                    .child(raster_el)
            };

            let mut container = row()
                .role("img")
                .label(match eq_label {
                    Some(tag) => format!("Math formula {tag}: {trimmed}"),
                    None => format!("Math formula: {trimmed}"),
                })
                .w(target_w)
                .px(pad_x)
                .py(pad_y)
                .items_center()
                .child(lane);
            if let Some(tag) = eq_label {
                container = container
                    .gap(gap)
                    .child(build_floating_preview_tag(tag, tag_w, theme));
            }
            container
        }
        Slot::Pending => {
            let est_text_w = estimate_preview_text_width(trimmed, theme.source.size);
            let min_lane_w = 120.0_f32.min(max_lane_w);
            let lane_w = est_text_w.ceil().clamp(min_lane_w, max_lane_w);
            let target_w = (pad_x * 2.0 + lane_w + tag_cost).min(max_box_w);

            let lane = row()
                .w(lane_w)
                .min_w(lane_w)
                .max_w(lane_w)
                .shrink_by(0.0)
                .justify_center()
                .items_center()
                .child(
                    text(trimmed)
                        .max_w(lane_w)
                        .min_w(0.0)
                        .font(theme.source)
                        .color(theme.muted)
                        .truncate()
                        .a11y_hidden(),
                );

            let mut container = row()
                .role("img")
                .label(format!("Typesetting math formula: {trimmed}"))
                .busy(true)
                .w(target_w)
                .min_h((font_size * 1.8).max(32.0))
                .px(pad_x)
                .py(pad_y)
                .items_center()
                .child(lane);
            if let Some(tag) = eq_label {
                container = container
                    .gap(gap)
                    .child(build_floating_preview_tag(tag, tag_w, theme));
            }
            container
        }
        Slot::Failed(err) => {
            let badge = text("LaTeX").font(theme.mono_xs).color(theme.warning);
            let src_display = if trimmed.is_empty() {
                "(empty formula)"
            } else {
                trimmed
            };
            let err_line_w = 64.0 + estimate_preview_text_width(err.as_ref(), theme.detail.size);
            let src_line_w = estimate_preview_text_width(src_display, theme.source.size);
            let desired_w = err_line_w.max(src_line_w) + pad_x * 2.0;
            let target_w = desired_w.ceil().clamp(220.0_f32.min(max_box_w), max_box_w);
            col()
                .role("region")
                .label(format!("Math formula error: {err}"))
                .w(target_w)
                .px(pad_x)
                .py(pad_y)
                .gap(6.0)
                .child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .gap(8.0)
                        .items_center()
                        .child(badge)
                        .child(
                            text(err.as_ref())
                                .font(theme.detail)
                                .color(theme.muted)
                                .wrap_anywhere()
                                .min_w(0.0)
                                .shrink(),
                        ),
                )
                .child(
                    text(src_display)
                        .w_full()
                        .min_w(0.0)
                        .font(theme.source)
                        .color(theme.ink)
                        .wrap_anywhere(),
                )
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn block_math_element_impl(
    store: &MathStore,
    slot_key: Option<&str>,
    source: &str,
    theme: WorkbenchTheme,
    sheet: &crate::layout_engine::DocumentStyleSheet,
    scale: f32,
    eq_label: Option<&str>,
    eq_key: Option<String>,
    avail_width: Option<f32>,
    immediate: bool,
) -> El {
    let render_source = if eq_label.is_some() {
        strip_latex_tag(source)
    } else {
        std::borrow::Cow::Borrowed(source)
    };
    let trimmed = render_source.trim();
    let mb = sheet.math_block;
    let font_size = mb.font.size;
    let key = MathKey::new(trimmed, true, font_size, mb.color, scale);
    let pending_bg = mb
        .background
        .unwrap_or_else(|| theme.sunken.alpha(if theme.dark { 0.32 } else { 0.26 }));
    let approx_tag_w = eq_label.map_or(0.0, |tag| {
        ((tag.chars().count() as f32) * 7.6 + 8.0).clamp(40.0, 128.0)
    });
    let inner_avail = avail_width.map(|aw| (aw - mb.padding_x * 2.0).max(120.0));
    let build_numbered_row = |center_child: El, content_w: Option<f32>| -> El {
        let scroll_lane = row()
            .grow(1.0)
            .min_w(0.0)
            .items_center()
            .scroll_x()
            .child(el().grow(1.0).min_w(0.0))
            .child(center_child)
            .child(el().grow(1.0).min_w(0.0));
        if let Some(tag) = eq_label {
            let left_spacer_w = match (inner_avail, content_w) {
                (Some(iw), Some(cw)) => {
                    let free = iw - (approx_tag_w + 6.0) - cw;
                    if free >= approx_tag_w + 6.0 {
                        approx_tag_w
                    } else {
                        (free * 0.5).clamp(0.0, approx_tag_w)
                    }
                }
                _ => approx_tag_w,
            };
            let mut tag_el = row()
                .min_w(approx_tag_w.min(40.0))
                .max_w(128.0)
                .shrink_by(0.0)
                .justify_end()
                .items_center()
                .child(
                    text(tag.to_owned())
                        .font(rune::TextStyle::new(12.5, 440.0).lh(16.0).mono())
                        .color(theme.muted.alpha(0.88))
                        .truncate()
                        .a11y_hidden(),
                );
            if let Some(k) = eq_key {
                tag_el = tag_el.key(k);
            }
            let mut r = row().w_full().min_w(0.0).items_center().gap(6.0);
            if left_spacer_w >= 1.0 {
                r = r.child(el().w(left_spacer_w).shrink());
            }
            r.child(scroll_lane).child(tag_el)
        } else {
            scroll_lane
        }
    };
    let slot = if immediate {
        store.lookup_immediate(&key)
    } else if let Some(sk) = slot_key {
        store.lookup_for_slot(sk, &key)
    } else {
        store.lookup(&key)
    };
    match slot {
        Slot::Ready(raster) => {
            let max_lane_w = inner_avail.map(|iw| {
                let tag_cost = if eq_label.is_some() {
                    approx_tag_w + 8.0
                } else {
                    0.0
                };
                (iw - tag_cost).max(96.0)
            });
            let fit_ratio = match max_lane_w {
                Some(lane_w) if raster.width > lane_w && raster.width > 1.0 => {
                    (lane_w / raster.width).clamp(0.76, 1.0)
                }
                _ => 1.0,
            };
            let draw_w = (raster.width * fit_ratio).max(1.0);
            let draw_h = (raster.height * fit_ratio).max(1.0);
            let mut box_el = row()
                .motion(rune::Spring::NONE)
                .role("img")
                .label(match eq_label {
                    Some(tag) => format!("Math formula {tag}: {trimmed}"),
                    None => format!("Math formula: {trimmed}"),
                })
                .w_full()
                .px(mb.padding_x)
                .py(mb.padding_y)
                .items_center()
                .radius(mb.radius);
            if let Some(bg) = mb.background {
                box_el = box_el.fill(bg);
            }
            if mb.accent_color.a > 0.0 {
                box_el = box_el.border(1.0, mb.accent_color);
            }
            box_el.child(build_numbered_row(
                el().key("math-raster-px")
                    .motion(rune::Spring::NONE)
                    .w(draw_w)
                    .h(draw_h)
                    .shrink_by(0.0)
                    .pixels(&raster.pixels)
                    .a11y_hidden(),
                Some(draw_w),
            ))
        }
        Slot::Pending => {
            let mut box_el = row()
                .role("img")
                .label(format!("Typesetting math formula: {trimmed}"))
                .busy(true)
                .w_full()
                .min_h((font_size * 1.8).max(32.0))
                .px(mb.padding_x)
                .py(mb.padding_y.min(10.0))
                .items_center()
                .fill(pending_bg)
                .radius(mb.radius);
            if mb.accent_color.a > 0.0 {
                box_el = box_el.border(1.0, mb.accent_color);
            }
            box_el.child(build_numbered_row(
                text(trimmed)
                    .font(theme.source)
                    .color(theme.muted)
                    .a11y_hidden(),
                None,
            ))
        }
        Slot::Failed(err) => {
            let badge = island_warning_badge("LaTeX", theme);
            island_error_shell(
                None,
                format!("Math formula error: {err}"),
                theme.warning.alpha(0.45),
                mb.radius,
                mb.padding_x,
                mb.padding_y.min(10.0),
                theme,
            )
            .child(
                row().w_full().gap(8.0).items_center().child(badge).child(
                    text(err.as_ref())
                        .font(theme.detail)
                        .color(theme.muted)
                        .wrap_anywhere()
                        .shrink(),
                ),
            )
            .child(
                text(if trimmed.is_empty() {
                    "(empty formula)"
                } else {
                    trimmed
                })
                .font(theme.source)
                .color(theme.ink)
                .wrap_anywhere(),
            )
        }
    }
}

/// Renders a display (`$$ ... $$`) math block element using default typography metrics.
#[cfg(test)]
#[must_use]
pub(crate) fn block_math_element(
    store: &MathStore,
    source: &str,
    theme: WorkbenchTheme,
    scale: f32,
) -> El {
    let sheet = crate::layout_engine::DocumentStyleSheet::resolve(
        theme,
        &pica_settings::TypographySettings::default(),
        &pica_settings::SyntaxStylesSettings::default(),
    );
    block_math_element_styled(store, source, theme, &sheet, scale)
}
