//! Table row grid builders and inline cell widget (math, image, footnote) resolution.

use std::ops::Range;
use std::rc::Rc;

use pica_editor::{RunStyle, TableOp};
use rune::{Color, El, GridTrack, InlineBox, TextStyle, Tx, col, el, row, text};

use crate::layout_engine::DocumentStyleSheet;
use crate::rich_islands::math::inline_math_box_sized_mode;
use crate::rich_islands::media::MediaSlot;
use crate::theme::WorkbenchTheme;

use super::body::TableRows;
use super::menu::*;
use super::model::*;
use super::view::*;
use super::view_cell::*;

pub(super) fn build_row<S: 'static>(
    rows: &TableRows<S>,
    row_idx: usize,
    active_edit: Option<&ActiveCellDisplay>,
    pres_ctx: Option<&TablePresentationContext<'_>>,
    reserve_corner_trigger: bool,
) -> El {
    let model = &rows.model;
    let is_header = row_idx == 0;
    let (cells, row_spans, row_math, row_images, row_safe_html, font) = if is_header {
        (
            &model.header,
            &model.header_spans,
            &model.header_math,
            &model.header_images,
            &model.header_safe_html,
            rows.sheet.table_header_font,
        )
    } else {
        let index = row_idx - 1;
        (
            &model.body[index],
            &model.body_spans[index],
            &model.body_math[index],
            &model.body_images[index],
            &model.body_safe_html[index],
            rows.sheet.table_body_font,
        )
    };
    let columns = model.columns.max(1);
    let col_widths = &rows.widths;
    let tracks = &rows.tracks;
    let merges = &rows.merges;
    let active_cell = rows.active;
    let preview_op = rows.preview.as_ref();
    let theme = rows.theme;
    let sheet = &rows.sheet;
    let math_ctx = rows.math.as_ref().map(|(store, scale)| TableMathContext {
        store,
        scale: *scale,
    });
    let media_ctx = rows
        .media
        .as_ref()
        .map(|(store, doc_rel)| TableMediaContext { store, doc_rel });
    let glossary = rows.glossary.as_deref();
    let selection = rows.selection.as_ref();
    let callbacks = &rows.callbacks;
    let delete_row_hit = matches!(preview_op, Some(TableOp::DeleteRow { row }) if *row == row_idx);
    let is_last_row = row_idx + 1 == model.rows();

    let row_fill = if delete_row_hit {
        crate::theme::mix_surface(
            theme.paper,
            theme.error,
            if theme.dark { 0.12 } else { 0.14 },
        )
    } else if is_header {
        // A sticky header must mask the moving text behind it. Composite
        // the subtle tint now instead of leaving the row translucent.
        let paper = sheet.table.background.unwrap_or(theme.paper);
        theme
            .paper
            .mix(paper, paper.a)
            .mix(theme.ink, if theme.dark { 0.028 } else { 0.024 })
            .alpha(1.0)
    } else {
        Color::TRANSPARENT
    };

    let bottom_rule = if is_last_row {
        0.0
    } else {
        sheet.table.border_bottom.max(0.0)
    };
    let left_accent = if delete_row_hit { 3.0 } else { 0.0 };

    let mut row_tracks: Vec<GridTrack> = Vec::with_capacity(columns);
    let mut row_children: Vec<El> = Vec::with_capacity(columns);
    let mut col_idx = 0_usize;
    while col_idx < columns {
        let cover = merges
            .iter()
            .find(|m| crate::sidecar_host::merge_covers(m, row_idx, col_idx));
        let (span, is_continuation, anchor_cell, merged_down) = match cover {
            Some(m) if m.col == col_idx => {
                let s = m.col_span.min(columns - col_idx).max(1);
                let cont = row_idx > m.row;
                let down = row_idx + 1 < m.row + m.row_span;
                (s, cont, (m.row, m.col), down)
            }
            Some(_) => {
                col_idx += 1;
                continue;
            }
            None => (1, false, (row_idx, col_idx), false),
        };
        if span == 1 {
            if let Some(t) = tracks.get(col_idx) {
                row_tracks.push(*t);
            }
        } else {
            let span_w: f32 = col_widths[col_idx..col_idx + span].iter().sum();
            row_tracks.push(GridTrack::new(span_w, (span_w / 10.0).max(1.0)));
        }

        if is_continuation {
            row_children.push(build_merged_continuation_cell(
                model,
                row_idx,
                col_idx,
                anchor_cell,
                font,
                theme,
                sheet,
                callbacks,
            ));
        } else {
            let value = cells.get(col_idx).map_or("", String::as_str);
            let spans = row_spans.get(col_idx).map_or(&[][..], Vec::as_slice);
            let cell_math = row_math.get(col_idx).map_or(&[][..], Vec::as_slice);
            let cell_images = row_images.get(col_idx).map_or(&[][..], Vec::as_slice);
            let cell_safe_html = row_safe_html.get(col_idx).map_or(&[][..], Vec::as_slice);
            let cell_edit = active_edit.filter(|e| e.cell == (row_idx, col_idx));
            let extra_pr = reserve_corner_trigger && col_idx + span >= columns;
            let cur_w = col_widths.get(col_idx).copied().unwrap_or(120.0);
            let col_nowrap = rows.nowrap.get(col_idx).copied().unwrap_or(false);
            row_children.push(build_cell(
                model,
                row_idx,
                col_idx,
                is_header,
                value,
                spans,
                cell_math,
                cell_images,
                cell_safe_html,
                align_of(model.alignment(col_idx)),
                font,
                active_cell == Some((row_idx, col_idx)),
                cell_edit,
                preview_op,
                extra_pr,
                col_nowrap,
                span > 1 || merged_down,
                cur_w,
                pres_ctx,
                theme,
                sheet,
                math_ctx,
                media_ctx,
                glossary,
                selection,
                callbacks,
            ));
        }
        col_idx += span;
    }

    row()
        .key(format!("{}-row-{row_idx}", model.element_key()))
        .role("row")
        .row_index(row_idx + 1)
        .w_full()
        .grid_columns(&row_tracks)
        .fill(row_fill)
        .border_sides(
            [0.0, 0.0, bottom_rule, left_accent],
            if delete_row_hit {
                theme.error
            } else if is_header {
                sheet.table.accent_color.alpha(0.85)
            } else {
                sheet.table.accent_color.alpha(0.45)
            },
        )
        .children(row_children)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_merged_continuation_cell<S: 'static>(
    model: &TableModel,
    row_idx: usize,
    col_idx: usize,
    anchor: (usize, usize),
    font: TextStyle,
    theme: WorkbenchTheme,
    sheet: &DocumentStyleSheet,
    callbacks: &TableCallbacks<S>,
) -> El {
    let cell_px = sheet.table.padding_x.max(8.0);
    let cell_py = sheet.table.padding_y.max(5.0);
    let range_click = model.range.clone();
    let on_click = Rc::clone(&callbacks.on_cell_click);
    let range_ctx = model.range.clone();
    let on_ctx = Rc::clone(&callbacks.on_toggle_menu);
    col()
        .key(format!(
            "{}-r{row_idx}-c{col_idx}-merged",
            model.element_key()
        ))
        .role("cell")
        .column_index(col_idx + 1)
        .label(format!(
            "Merged continuation of row {}, column {}",
            anchor.0 + 1,
            anchor.1 + 1
        ))
        .min_w(0.0)
        .min_h((font.line_px() + cell_py * 2.0).max(32.0))
        .px(cell_px)
        .py(cell_py)
        .fill(theme.accent.alpha(if theme.dark { 0.05 } else { 0.03 }))
        .hover(theme.hover)
        .on_press(move |s: &mut S, tx: &mut Tx| {
            on_click(s, range_click.clone(), anchor.0, anchor.1, tx);
        })
        .on_secondary_press(move |s: &mut S, _pos, tx: &mut Tx| {
            on_ctx(s, range_ctx.clone(), (row_idx, col_idx), tx);
        })
}

pub(super) type RemappedCellWidgets = (
    String,
    Vec<(usize, InlineBox, El)>,
    Vec<CellRunSpan>,
    Vec<CellSafeHtmlSpan>,
);

#[allow(clippy::too_many_arguments)]
pub(super) fn resolve_cell_inline_widgets<S: 'static>(
    model: &TableModel,
    row_idx: usize,
    col_idx: usize,
    cell_key: &str,
    value: &str,
    cell_spans: &[CellRunSpan],
    cell_math: &[CellMathSpan],
    cell_images: &[CellImageSpan],
    cell_safe_html: &[CellSafeHtmlSpan],
    font: TextStyle,
    theme: WorkbenchTheme,
    sheet: &DocumentStyleSheet,
    math_ctx: Option<TableMathContext<'_>>,
    media_ctx: Option<TableMediaContext<'_>>,
    glossary: Option<&pica_markdown::GlossaryIndex>,
    callbacks: &TableCallbacks<S>,
) -> RemappedCellWidgets {
    // Resolve ready inline math widgets, inline image thumbnails, and clickable
    // footnote chips (`[^id]`) for this cell in ascending byte order.
    let mut ready_widgets: Vec<(Range<usize>, f32, f32, f32, El)> = Vec::new();
    if let Some(mc) = math_ctx
        && !cell_math.is_empty()
    {
        for (idx, m) in cell_math.iter().enumerate() {
            if let Some((w, h, baseline, el)) = inline_math_box_sized_mode(
                mc.store,
                &m.source,
                m.display,
                font.size,
                sheet.table.color,
                mc.scale,
                false,
            ) {
                let math_key = format!("{}-r{row_idx}-c{col_idx}-math-{idx}", model.element_key());
                ready_widgets.push((
                    m.range.clone(),
                    w + 4.0,
                    h,
                    baseline,
                    row().key(math_key).px(2.0).items_center().child(el),
                ));
            }
        }
    }
    if !cell_images.is_empty() {
        for (img_idx, img) in cell_images.iter().enumerate() {
            let img_key = format!("{cell_key}-img-{img_idx}");
            let img_label = if !img.alt.is_empty() {
                img.alt.clone()
            } else {
                img.destination
                    .rsplit('/')
                    .next()
                    .unwrap_or(&img.destination)
                    .to_owned()
            };
            let slot = media_ctx.and_then(|mc| mc.store.snapshot(mc.doc_rel, &img.destination));
            let (w, h, baseline, widget) = match slot {
                Some(MediaSlot::ImageReady { pixels, size, .. }) => {
                    let nat_w = (size[0] as f32).max(1.0);
                    let nat_h = (size[1] as f32).max(1.0);
                    let max_w = img
                        .width_px
                        .map_or(160.0_f32, |px| (px as f32).clamp(24.0, 240.0));
                    let max_h = 96.0_f32;
                    let scale = (max_w / nat_w).min(max_h / nat_h).min(1.0);
                    let tw = (nat_w * scale).max(20.0).round();
                    let th = (nat_h * scale).max(20.0).round();
                    let thumb = el()
                        .key(img_key)
                        .role("img")
                        .label(img_label)
                        .w(tw)
                        .h(th)
                        .radius(4.0)
                        .clip_rounded(4.0)
                        .pixels(&pixels);
                    (
                        tw + 4.0,
                        th,
                        th * 0.85,
                        row().px(2.0).items_center().child(thumb),
                    )
                }
                _ => {
                    let chip_text = img_label.clone();
                    let est_w = (chip_text
                        .chars()
                        .map(|c| if (c as u32) >= 0x1100 { 12.0 } else { 7.0 })
                        .sum::<f32>()
                        + 14.0)
                        .clamp(48.0, 180.0);
                    let chip_h = (font.line_px()).max(20.0);
                    let chip = row()
                        .key(img_key)
                        .role("img")
                        .label(img_label)
                        .w(est_w)
                        .h(chip_h)
                        .px(6.0)
                        .items_center()
                        .radius(4.0)
                        .fill(theme.sunken)
                        .child(
                            text(chip_text)
                                .font(theme.caption)
                                .color(theme.muted)
                                .truncate()
                                .min_w(0.0)
                                .shrink()
                                .a11y_hidden(),
                        );
                    (
                        est_w + 4.0,
                        chip_h,
                        chip_h * 0.82,
                        row().px(2.0).items_center().child(chip),
                    )
                }
            };
            ready_widgets.push((img.range.clone(), w, h, baseline, widget));
        }
    }
    if let Some(open_def) = &callbacks.on_open_definition {
        let mut fn_groups: Vec<Range<usize>> = Vec::new();
        for cs in cell_spans {
            if !cs.style.contains(RunStyle::FOOTNOTE_REF) || cs.range.end > value.len() {
                continue;
            }
            if ready_widgets
                .iter()
                .any(|(r, ..)| r.start < cs.range.end && r.end > cs.range.start)
            {
                continue;
            }
            let raw_piece = &value[cs.range.clone()];
            let should_merge = fn_groups.last().is_some_and(|last_r| {
                if last_r.end != cs.range.start {
                    return false;
                }
                let last_trimmed = value[last_r.clone()].trim();
                let last_closed = last_trimmed.starts_with("[^") && last_trimmed.ends_with(']');
                !last_closed && !raw_piece.starts_with("[^")
            });
            if should_merge && let Some(last_r) = fn_groups.last_mut() {
                last_r.end = cs.range.end;
            } else {
                fn_groups.push(cs.range.clone());
            }
        }
        for (fn_idx, fn_range) in fn_groups.into_iter().enumerate() {
            let anchor_key = format!(
                "footnote-ref-{}-r{row_idx}-c{col_idx}-{fn_idx}",
                model.element_key()
            );
            let cb = Rc::clone(open_def);
            if let Some((w, h, baseline, pill)) = crate::definitions::footnote_chip_for_raw(
                &value[fn_range.clone()],
                anchor_key,
                glossary,
                font.size,
                theme,
                move |s, pop, tx| cb(s, pop, tx),
            ) {
                ready_widgets.push((fn_range, w, h, baseline, pill));
            }
        }
    }
    ready_widgets.sort_by_key(|(r, ..)| r.start);

    type RemappedCellWidgets = (
        String,
        Vec<(usize, InlineBox, El)>,
        Vec<CellRunSpan>,
        Vec<CellSafeHtmlSpan>,
    );
    let (display_text, inline_boxes, remapped_spans, remapped_safe_html): RemappedCellWidgets =
        if ready_widgets.is_empty() {
            (
                value.to_owned(),
                Vec::new(),
                cell_spans.to_vec(),
                cell_safe_html.to_vec(),
            )
        } else {
            let mut out = String::with_capacity(value.len());
            let mut boxes = Vec::with_capacity(ready_widgets.len());
            let mut removed: Vec<(usize, usize)> = Vec::with_capacity(ready_widgets.len());
            let mut cursor = 0_usize;
            for (range, w, h, baseline, widget_el) in ready_widgets {
                if range.start < cursor || range.end > value.len() {
                    continue;
                }
                out.push_str(&value[cursor..range.start]);
                let at = out.len();
                boxes.push((at, InlineBox::new(w, h).baseline(baseline), widget_el));
                if range.end > range.start {
                    removed.push((range.start, range.end - range.start));
                }
                cursor = range.end;
            }
            out.push_str(&value[cursor..]);
            let remap = |pos: usize| -> usize {
                let mut shift = 0_usize;
                for &(rstart, rlen) in &removed {
                    if pos >= rstart + rlen {
                        shift += rlen;
                    } else if pos > rstart {
                        shift += pos - rstart;
                    }
                }
                pos.saturating_sub(shift).min(out.len())
            };
            let shifted: Vec<CellRunSpan> = cell_spans
                .iter()
                .filter_map(|cs| {
                    let s = remap(cs.range.start);
                    let e = remap(cs.range.end);
                    (s < e).then(|| CellRunSpan {
                        range: s..e,
                        buf_range: cs.buf_range.clone(),
                        style: cs.style,
                        link: cs.link.clone(),
                    })
                })
                .collect();
            let shifted_html: Vec<CellSafeHtmlSpan> = cell_safe_html
                .iter()
                .filter_map(|hs| {
                    let s = remap(hs.range.start);
                    let e = remap(hs.range.end);
                    (s < e).then_some(CellSafeHtmlSpan {
                        range: s..e,
                        kind: hs.kind,
                    })
                })
                .collect();
            (out, boxes, shifted, shifted_html)
        };

    (
        display_text,
        inline_boxes,
        remapped_spans,
        remapped_safe_html,
    )
}
