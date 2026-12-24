//! Individual interactive table cell rendering (active edit + rich passive cells).

use std::ops::Range;
use std::rc::Rc;

use pica_buffer::BufferOffset;
use pica_editor::{RunStyle, TableOp};
use rune::{
    Align, Cursor, El, InlineBox, PointerButton, Span, TextHighlight, TextStyle, Tx, col, el, row,
    text,
};

use crate::layout_engine::DocumentStyleSheet;
use crate::theme::{WorkbenchTheme, focus_color};
use crate::view::apply_safe_html_style;

use super::INSERT_PREVIEW_BAR_PT;
use super::menu::*;
use super::model::*;
use super::view::*;
use super::view_rows::*;

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub(super) fn build_cell<S: 'static>(
    model: &TableModel,
    row_idx: usize,
    col_idx: usize,
    is_header: bool,
    value: &str,
    cell_spans: &[CellRunSpan],
    cell_math: &[CellMathSpan],
    cell_images: &[CellImageSpan],
    cell_safe_html: &[CellSafeHtmlSpan],
    align: Align,
    font: TextStyle,
    is_active: bool,
    cell_edit: Option<&ActiveCellDisplay>,
    preview_op: Option<&TableOp>,
    reserve_right_pad: bool,
    col_nowrap: bool,
    is_merged_anchor: bool,
    current_col_width: f32,
    pres_ctx: Option<&TablePresentationContext<'_>>,
    theme: WorkbenchTheme,
    sheet: &DocumentStyleSheet,
    math_ctx: Option<TableMathContext<'_>>,
    media_ctx: Option<TableMediaContext<'_>>,
    glossary: Option<&pica_markdown::GlossaryIndex>,
    selection: Option<&Range<BufferOffset>>,
    callbacks: &TableCallbacks<S>,
) -> El {
    let label = if !value.is_empty() {
        value.to_owned()
    } else if let Some(img) = cell_images.first() {
        if !img.alt.is_empty() {
            img.alt.clone()
        } else {
            img.destination
                .rsplit('/')
                .next()
                .unwrap_or(&img.destination)
                .to_owned()
        }
    } else {
        format!("Empty cell, row {}, column {}", row_idx + 1, col_idx + 1)
    };

    let cell_buf_range = model.cell_ranges.get(row_idx).and_then(|r| r.get(col_idx));
    let inactive_sel = selection.filter(|sel| {
        cell_edit.is_none()
            && sel.start < sel.end
            && (cell_buf_range.is_some_and(|cr| sel.start < cr.end && sel.end > cr.start)
                || (sel.start <= model.range.start && sel.end >= model.range.end))
    });

    let col_tint = match preview_op {
        Some(TableOp::DeleteColumn { column }) if *column == col_idx => {
            Some(crate::theme::mix_surface(
                theme.paper,
                theme.error,
                if theme.dark { 0.12 } else { 0.15 },
            ))
        }
        Some(TableOp::SetAlignment { column, .. }) if *column == col_idx => {
            Some(crate::theme::mix_surface(
                theme.paper,
                theme.accent,
                if theme.dark { 0.11 } else { 0.13 },
            ))
        }
        _ => inactive_sel.map(|_| theme.selection.alpha(if theme.dark { 0.32 } else { 0.24 })),
    };

    let insert_left = matches!(preview_op, Some(TableOp::InsertColumn { at }) if *at == col_idx);
    let insert_right = matches!(
        preview_op,
        Some(TableOp::InsertColumn { at }) if *at == model.columns && col_idx + 1 == model.columns
    );

    let cell_key = format!("{}-r{row_idx}-c{col_idx}", model.element_key());
    let cell_text_key = format!("{cell_key}-text");
    let cell_links_raw: Vec<(Range<usize>, String)> = cell_spans
        .iter()
        .filter_map(|cs| cs.link.as_ref().map(|d| (cs.range.clone(), d.clone())))
        .collect();

    let range_click = model.range.clone();
    let on_click = Rc::clone(&callbacks.on_cell_click);
    let on_follow_for_press = callbacks.on_follow_link.clone();
    let single_link_dest = (cell_links_raw.len() == 1).then(|| cell_links_raw[0].1.clone());
    let has_multi_links = cell_links_raw.len() > 1;
    let range_ctx = model.range.clone();
    let on_ctx = Rc::clone(&callbacks.on_toggle_menu);

    let cell_px = sheet.table.padding_x.max(8.0);
    let cell_py = sheet.table.padding_y.max(5.0);
    let mut cell = col()
        .key(cell_key.clone())
        .role(if is_header { "columnheader" } else { "cell" })
        .column_index(col_idx + 1)
        .label(label)
        .min_w(0.0)
        .min_h((font.line_px() + cell_py * 2.0).max(32.0))
        .pl(cell_px)
        .pr(if reserve_right_pad {
            cell_px.max(34.0)
        } else {
            cell_px
        })
        .py(cell_py)
        .clip_soft(0.0)
        .hover(theme.hover)
        .on_secondary_press(move |s: &mut S, _pos, tx: &mut Tx| {
            on_ctx(s, range_ctx.clone(), (row_idx, col_idx), tx);
        });
    // Only attach cell-entry click when not already editing this cell; otherwise
    // pointer release after clicking/selecting inside the cell leaf would reset
    // the caret back to byte 0 (#550).
    if cell_edit.is_none() {
        cell = cell.on_press(move |s: &mut S, tx: &mut Tx| {
            let mods = tx.mods();
            let mod_down = if cfg!(any(target_os = "macos", target_os = "ios")) {
                mods.cmd && !mods.ctrl
            } else {
                mods.ctrl
            };
            if mod_down && let Some(follow) = &on_follow_for_press {
                if let Some(dest) = &single_link_dest {
                    follow(s, dest, tx);
                    return;
                }
                if has_multi_links {
                    return;
                }
            }
            on_click(s, range_click.clone(), row_idx, col_idx, tx);
        });
    }
    if inactive_sel.is_some() {
        cell = cell.focus_selected(true).a11y_selected(true);
    }

    if let Some(tint) = col_tint {
        cell = cell.fill(tint);
    } else if is_merged_anchor {
        cell = cell.fill(theme.accent.alpha(if theme.dark { 0.06 } else { 0.04 }));
    }

    if insert_left {
        cell = cell.border_sides([0.0, 0.0, 0.0, INSERT_PREVIEW_BAR_PT], theme.accent);
    } else if insert_right {
        cell = cell.border_sides([0.0, INSERT_PREVIEW_BAR_PT, 0.0, 0.0], theme.accent);
    } else if is_active {
        cell = cell.outline(1.5, -1.5, focus_color(theme));
    }

    if let Some(edit) = cell_edit {
        let cjk_styles = crate::theme::cjk_punctuation_span_styles(&edit.text, &edit.spans, None);
        let mut t = text(edit.text.clone())
            .key(edit.leaf_key.clone())
            .font(font)
            .color(theme.ink)
            .align(align)
            .w_full()
            .wrap_anywhere()
            .spans(edit.spans.clone())
            .strikes(edit.strikes.iter().copied());
        if !cjk_styles.is_empty() {
            t = t.span_styles(cjk_styles);
        }
        if !edit.baseline_offsets.is_empty() {
            t = t.span_baseline_offsets(edit.baseline_offsets.clone());
        }
        if !edit.span_boxes.is_empty() {
            t = t.span_boxes(edit.span_boxes.clone());
        }
        for (at, ah, anchor_el) in &edit.inline_anchors {
            t = t.inline(
                *at,
                InlineBox::new(0.0, *ah).baseline(*ah * 0.82),
                anchor_el.clone(),
            );
        }
        if let Some(at) = edit.caret_at
            && let crate::view::CaretDisplay::Visible {
                blink_on,
                live_fill,
                onscreen,
                modality,
                show_caret_badges,
                ..
            } = &edit.caret
        {
            let (slot, bar) = crate::view::caret_slot(
                theme,
                font,
                *blink_on,
                live_fill,
                std::rc::Rc::clone(onscreen),
                *modality,
                *show_caret_badges,
            );
            t = t.inline(at, slot, bar);
        }
        for (range, color) in &edit.highlights {
            t = t.text_highlight(TextHighlight::new(range.clone(), *color));
        }
        cell = cell.child(t);
    } else if !value.is_empty() || !cell_images.is_empty() {
        let (display_text, mut inline_boxes, remapped_spans, remapped_safe_html) =
            resolve_cell_inline_widgets(
                model,
                row_idx,
                col_idx,
                &cell_key,
                value,
                cell_spans,
                cell_math,
                cell_images,
                cell_safe_html,
                font,
                theme,
                sheet,
                math_ctx,
                media_ctx,
                glossary,
                callbacks,
            );

        let mut spans = Vec::with_capacity(remapped_spans.len());
        let mut strikes = Vec::new();
        let mut baseline_offsets: Vec<(Range<usize>, f32)> = Vec::new();
        let mut span_boxes: Vec<(Range<usize>, rune::SpanBox)> = Vec::new();
        let mut glossary_hit_counter = 0_usize;
        let remapped_links: Vec<(Range<usize>, String)> = remapped_spans
            .iter()
            .filter_map(|cs| cs.link.as_ref().map(|d| (cs.range.clone(), d.clone())))
            .collect();

        for cs in &remapped_spans {
            let (sp, strike, baseline) = crate::view::styled_run_span(
                cs.style,
                None,
                cs.range.clone(),
                font.size,
                font.line_px(),
                false,
                false,
                theme,
                sheet,
                true,
            );
            if let Some(sk_color) = strike {
                strikes.push((cs.range.start, cs.range.end, Some(sk_color)));
            }
            if let Some(off) = baseline {
                baseline_offsets.push((cs.range.clone(), off));
            }
            spans.push(sp);

            // Glossary term chips (`[[term:...]]`) inside table cells with working popovers.
            if cs.style.contains(RunStyle::TERM_REF)
                && let Some(open_def) = &callbacks.on_open_definition
                && cs.range.end <= display_text.len()
            {
                let display_slice = &display_text[cs.range.clone()];
                let canonical = glossary
                    .and_then(|gl| gl.term_ref_at(cs.buf_range.start))
                    .map_or(display_slice, |occ| occ.term.as_str());
                let resolved = glossary
                    .and_then(|gl| gl.lookup(canonical))
                    .map(|(_, e)| e.clone());
                let fallback;
                let entry = match resolved.as_ref() {
                    Some(found) => found,
                    None => {
                        fallback = pica_markdown::GlossaryEntry::simple(
                            canonical.to_owned(),
                            String::new(),
                            pica_markdown::GlossarySource::Document,
                            None,
                        );
                        &fallback
                    }
                };
                let underline_color = if entry.mastered {
                    theme.muted.alpha(0.45)
                } else {
                    theme.accent.alpha(0.55)
                };
                spans.push(Span::new(cs.range.start, cs.range.end).underline(underline_color));
                let anchor = format!("glossary-term-{cell_key}-{glossary_hit_counter}");
                glossary_hit_counter += 1;
                let cb = Rc::clone(open_def);
                let (tw, th, trigger) = crate::definitions::glossary_trigger_widget::<S>(
                    anchor,
                    entry,
                    font.size,
                    theme,
                    move |s, pop, tx| cb(s, pop, tx),
                );
                inline_boxes.push((
                    cs.range.end,
                    InlineBox::new(tw, th).baseline(th * 0.85),
                    trigger,
                ));
            }
        }
        // Auto-matched workspace/document glossary terms inside plain cell text.
        if let Some(gl) = glossary
            && !gl.entries.is_empty()
            && let Some(open_def) = &callbacks.on_open_definition
            && !display_text.is_empty()
        {
            let skip_style = RunStyle::CODE
                | RunStyle::MATH
                | RunStyle::LINK
                | RunStyle::IMAGE
                | RunStyle::HTML
                | RunStyle::FOOTNOTE_REF
                | RunStyle::TERM_REF;
            for m in gl.find_term_matches(&display_text) {
                let blocked = remapped_spans.iter().any(|cs| {
                    cs.style.intersects(skip_style)
                        && cs.range.start < m.end
                        && cs.range.end > m.start
                });
                if blocked {
                    continue;
                }
                let entry = &gl.entries[m.entry_index];
                let underline_color = if entry.mastered {
                    theme.muted.alpha(0.42)
                } else {
                    theme.accent.alpha(0.52)
                };
                spans.push(Span::new(m.start, m.end).underline(underline_color));
                let anchor = format!("glossary-term-{cell_key}-{glossary_hit_counter}");
                glossary_hit_counter += 1;
                let cb = Rc::clone(open_def);
                let (tw, th, trigger) = crate::definitions::glossary_trigger_widget::<S>(
                    anchor,
                    entry,
                    font.size,
                    theme,
                    move |s, pop, tx| cb(s, pop, tx),
                );
                inline_boxes.push((m.end, InlineBox::new(tw, th).baseline(th * 0.85), trigger));
            }
        }
        for hs in &remapped_safe_html {
            apply_safe_html_style(
                hs.kind,
                hs.range.clone(),
                font.size,
                font.line_px(),
                sheet.table.color,
                theme,
                sheet,
                &mut spans,
                &mut baseline_offsets,
                &mut span_boxes,
            );
        }

        // For multi-link cells, attach precise pointer hit-testing via `tx.text_offset_at`
        // so `Cmd/Ctrl+Click` opens whichever specific link was clicked.
        if remapped_links.len() > 1
            && let Some(on_follow) = &callbacks.on_follow_link
        {
            let links_cb = remapped_links.clone();
            let follow_cb = Rc::clone(on_follow);
            let tkey_cb = cell_text_key.clone();
            cell = cell.on_any_press(move |_s: &mut S, button, ev, tx: &mut Tx| {
                if button != PointerButton::Primary {
                    return;
                }
                let inside = (0.0..=ev.w).contains(&ev.x) && (0.0..=ev.h).contains(&ev.y);
                if !inside {
                    return;
                }
                let mods = tx.mods();
                let mod_down = if cfg!(any(target_os = "macos", target_os = "ios")) {
                    mods.cmd && !mods.ctrl
                } else {
                    mods.ctrl
                };
                if !mod_down {
                    return;
                }
                let links_inner = links_cb.clone();
                let follow_inner = Rc::clone(&follow_cb);
                tx.text_offset_at(
                    tkey_cb.clone(),
                    ev.window_x,
                    ev.window_y,
                    move |s: &mut S, at, tx| {
                        let target = at
                            .and_then(|off| {
                                links_inner
                                    .iter()
                                    .find(|(r, _)| off >= r.start && off <= r.end)
                                    .map(|(_, d)| d.as_str())
                            })
                            .or_else(|| links_inner.first().map(|(_, d)| d.as_str()));
                        if let Some(dest) = target {
                            follow_inner(s, dest, tx);
                        }
                    },
                );
            });
        }
        if !remapped_links.is_empty() && callbacks.on_follow_link.is_some() {
            cell = cell.cursor(Cursor::Pointer);
        }

        if display_text.is_empty() && !inline_boxes.is_empty() {
            // Standalone image/math/widget cell with no text (e.g. empty-alt `![](img.png)`):
            // mount directly so the cell is crisp, non-blank, and never relies on dummy chars.
            let mut widget_row = row().w_full().min_w(0.0).gap(4.0).items_center();
            widget_row = match align {
                Align::Center => widget_row.justify_center(),
                Align::End => widget_row.justify_end(),
                Align::Start => widget_row.justify_start(),
            };
            for (_, _, widget) in inline_boxes {
                widget_row = widget_row.child(widget);
            }
            cell = cell.child(widget_row);
        } else {
            inline_boxes.sort_by_key(|(at, ..)| *at);
            let cjk_styles = crate::theme::cjk_punctuation_span_styles(&display_text, &spans, None);
            let mut t = text(display_text.clone())
                .key(cell_text_key)
                .font(font)
                .color(sheet.table.color)
                .align(align)
                .w_full();
            t = if col_nowrap {
                t.min_w(0.0).truncate()
            } else {
                t.wrap_anywhere()
            };
            if inline_boxes.is_empty() {
                t = t.a11y_hidden();
            }
            if !spans.is_empty() {
                t = t.spans(spans);
            }
            if !cjk_styles.is_empty() {
                t = t.span_styles(cjk_styles);
            }
            if !baseline_offsets.is_empty() {
                t = t.span_baseline_offsets(baseline_offsets);
            }
            if !span_boxes.is_empty() {
                t = t.span_boxes(span_boxes);
            }
            if !strikes.is_empty() {
                t = t.strikes(strikes);
            }
            if let Some(sel) = inactive_sel
                && !display_text.is_empty()
            {
                let mut highlight = TextHighlight::new(0..display_text.len(), theme.selection);
                if let Some(cell) = cell_buf_range.filter(|range| range.contains(&sel.start)) {
                    if let Some(part) = selected_bytes(&display_text, cell, sel, &remapped_spans) {
                        highlight = TextHighlight::new(part, theme.selection);
                    }
                    highlight = highlight.key(format!(
                        "{}{}",
                        model.pane_prefix(),
                        crate::view::SELECTION_MARK
                    ));
                }
                t = t.text_highlight(highlight);
            }
            for (at, slot, widget) in inline_boxes {
                t = t.inline(at, slot, widget);
            }
            cell = cell.child(t);
        }
    }
    if is_header
        && let Some(pres) = pres_ctx.filter(|p| p.can_persist)
        && let Some(on_pres) = &callbacks.on_presentation
    {
        let grip = build_col_resize_grip(
            model,
            pres.table_key,
            col_idx,
            current_col_width,
            theme,
            on_pres,
            callbacks.on_live_resize.as_ref(),
        );
        cell = cell.child(
            el().key(format!("{}-col-resize-slot-{col_idx}", model.element_key()))
                .pin(None, Some(0.0), Some(0.0), Some(0.0))
                .w(6.0)
                .child(grip),
        );
    }
    cell
}

/// Map a selection within one unchanged run. Widgets, escapes and markup
/// may change byte lengths, in which case the cell remains the safe target.
fn selected_bytes(
    text: &str,
    cell: &Range<BufferOffset>,
    selection: &Range<BufferOffset>,
    spans: &[CellRunSpan],
) -> Option<Range<usize>> {
    let (source, display) = if let Some(span) = spans
        .iter()
        .find(|span| span.buf_range.contains(&selection.start))
    {
        (&span.buf_range, span.range.clone())
    } else {
        (cell, 0..text.len())
    };
    if source.end.get() - source.start.get() != display.len() || selection.end > source.end {
        return None;
    }
    let start = display.start + (selection.start.get() - source.start.get());
    let end = display.start + (selection.end.get() - source.start.get());
    text.get(start..end).map(|_| start..end)
}
