//! Custom block container rendering (`:::card`, `:::fold`, `:::proof`, `:::columns`)
//! following `#583` quiet editorial disclosure layout rules.

use pica_buffer::BufferOffset;
use pica_markdown::{CompiledSyntaxRules, CustomBlockMatch};
use rune::{Color, El, Tx, col, el, row, text};

use crate::layout_engine::{DocumentStyleSheet, ResolvedCustomBlockBox};
use crate::rich_islands::math::MathStore;
use crate::theme::WorkbenchTheme;
use crate::ui_kit::button_base;

use super::{FollowLinkCallback, render_custom_inline_text, render_markdown_snippet};

/// Renders one custom block container (`:::card`, `:::fold`, `:::columns`, or
/// single-line directive) in Live/Reading mode with full standard Markdown body
/// rendering, anti-overlap geometry, optional collapsible toggle, left/top
/// accent bars, responsive columns, optional RaTeX [`MathStore`], and
/// `Cmd/Ctrl+Click` link navigation callbacks.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_custom_block_card_rich<S: 'static>(
    key_prefix: &str,
    key: String,
    matched: &CustomBlockMatch,
    compiled: &CompiledSyntaxRules,
    is_collapsed: bool,
    is_read_only: bool,
    avail_width: f32,
    theme: WorkbenchTheme,
    sheet: &DocumentStyleSheet,
    math: Option<(&MathStore, f32)>,
    on_follow_link: Option<FollowLinkCallback<S>>,
    on_toggle: impl Fn(&mut S, usize, &mut Tx) + 'static,
    on_edit: impl Fn(&mut S, BufferOffset, &mut Tx) + 'static,
) -> El {
    let box_style =
        ResolvedCustomBlockBox::resolve(&matched.effective_rule, theme, sheet.paragraph);
    let block_idx = matched.start_block_index;
    let edit_offset = BufferOffset::new(matched.byte_range.start);

    let use_columns = !is_collapsed
        && !matched.body.trim().is_empty()
        && box_style.columns > 1
        && matched.column_slices.len() > 1
        && avail_width >= 460.0;
    let bare_disclosure = box_style.collapsible
        && matched.effective_rule.background.is_none()
        && matched.effective_rule.border_color.is_none();
    let bare_cols = use_columns && matched.effective_rule.background.is_none();
    let radius = if box_style.accent_bar_color.is_none() && !use_columns && !bare_disclosure {
        box_style.border_radius
    } else {
        0.0
    };
    let fill = if bare_cols || bare_disclosure {
        Color::TRANSPARENT
    } else {
        box_style.background
    };
    let mut card = col().key(key).w_full().min_w(0.0).radius(radius).fill(fill);
    if let Some(max_w) = box_style.max_width {
        card = card.max_w(max_w.min(avail_width.max(220.0)));
    }
    if bare_disclosure {
        if is_collapsed {
            card = card.border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.32));
        } else {
            let bar_color = box_style.accent_bar_color.unwrap_or(theme.rule).alpha(0.65);
            card = card.border_sides([0.0, 0.0, 0.0, 2.0], bar_color);
        }
    } else if !use_columns {
        let stroke_alpha = match box_style.border_style {
            pica_markdown::BorderLineStyle::Solid => 1.0,
            pica_markdown::BorderLineStyle::Dashed => 0.72,
            pica_markdown::BorderLineStyle::Dotted => 0.56,
        };
        if let Some(border_color) = box_style.border_color {
            let color = border_color.alpha(border_color.a * stroke_alpha);
            if box_style.border_sides.iter().any(|&w| w > 0.0) {
                card = card.border_sides(box_style.border_sides, color);
            } else {
                card = card.border(1.0, color);
            }
        }
        if let Some(bar_color) = box_style.accent_bar_color {
            card = card.border_sides([0.0, 0.0, 0.0, 2.0], bar_color);
        }
        if box_style.top_bar {
            let top_color = box_style
                .accent_bar_color
                .or(box_style.border_color)
                .unwrap_or(theme.rule);
            card = card.child(el().w_full().h(1.5).fill(top_color));
        }
    }

    let inner_px = if bare_cols || (bare_disclosure && is_collapsed) {
        0.0
    } else if bare_disclosure {
        12.0
    } else {
        box_style.padding_x
    };
    let inner_py = if bare_cols || bare_disclosure {
        4.0
    } else {
        box_style.padding_y
    };
    let mut inner = col().w_full().min_w(0.0).px(inner_px).py(inner_py).gap(8.0);

    let has_header = box_style.collapsible || !matched.title.trim().is_empty();
    if has_header {
        let title_str = if matched.title.trim().is_empty() {
            matched.effective_rule.name.clone()
        } else {
            matched.title.clone()
        };
        let accent = box_style.accent_bar_color.unwrap_or(theme.muted);

        let mut header_left = if box_style.collapsible {
            button_base(
                format!("{key_prefix}custom-syntax-card-toggle-{block_idx}"),
                title_str.clone(),
                theme,
            )
            .on_press(move |s: &mut S, tx: &mut Tx| {
                on_toggle(s, block_idx, tx);
            })
        } else {
            row()
        }
        .grow(1.0)
        .min_w(0.0)
        .items_center()
        .gap(8.0);
        if box_style.collapsible {
            let chevron = if is_collapsed { "▸" } else { "▾" };
            header_left = header_left.child(
                text(chevron)
                    .shrink_by(0.0)
                    .font(box_style.header_font)
                    .color(accent),
            );
        }
        header_left =
            header_left.child(col().grow(1.0).min_w(0.0).child(render_custom_inline_text(
                &title_str,
                compiled,
                box_style.header_font,
                theme.ink,
                theme,
            )));

        let mut header_row = row()
            .key(format!("{key_prefix}custom-syntax-card-header-{block_idx}"))
            .w_full()
            .min_w(0.0)
            .items_center()
            .gap(8.0)
            .child(header_left);

        if !is_read_only {
            let edit_label = crate::i18n::tr("custom_syntax.edit_block_source");
            header_row = header_row.child(
                button_base(
                    format!("{key_prefix}custom-syntax-card-edit-{block_idx}"),
                    edit_label.clone(),
                    theme,
                )
                .shrink_by(0.0)
                .px(6.0)
                .py(2.0)
                .radius(4.0)
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    on_edit(s, edit_offset, tx);
                })
                .child(text(edit_label).font(theme.micro).color(theme.muted)),
            );
        }
        inner = inner.child(header_row);
    }

    if !is_collapsed && !matched.body.trim().is_empty() {
        if use_columns {
            let mut cols_row = row()
                .key(format!("{key_prefix}custom-syntax-card-cols-{block_idx}"))
                .w_full()
                .min_w(0.0)
                .items_start()
                .gap(16.0);
            for (col_idx, slice) in matched.column_slices.iter().enumerate() {
                let mut col_el = col()
                    .key(format!(
                        "{key_prefix}custom-syntax-card-col-{block_idx}-{col_idx}"
                    ))
                    .grow(1.0)
                    .min_w(0.0)
                    .py(2.0);
                if col_idx > 0 {
                    col_el = col_el
                        .pl(16.0)
                        .border_sides([0.0, 0.0, 0.0, 1.0], theme.rule);
                }
                cols_row = cols_row.child(col_el.child(render_markdown_snippet::<S>(
                    slice,
                    Some(compiled),
                    box_style.body_font,
                    theme.ink,
                    theme,
                    sheet,
                    math,
                    on_follow_link.clone(),
                )));
            }
            inner = inner.child(cols_row);
        } else {
            inner = inner.child(render_markdown_snippet::<S>(
                &matched.body,
                Some(compiled),
                box_style.body_font,
                theme.ink,
                theme,
                sheet,
                math,
                on_follow_link,
            ));
        }
    }

    card = card.child(inner);
    col()
        .w_full()
        .min_w(0.0)
        .py(box_style.margin_y * 0.5)
        .child(card)
}
