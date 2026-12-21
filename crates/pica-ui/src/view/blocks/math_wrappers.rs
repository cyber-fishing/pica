//! Live math edit previews, container wrapping (callouts/lists/quotes), and span shifting.

#[allow(unused_imports)]
use super::super::{chrome_tabs::*, document::*, launcher::*, leaves::*, *};
#[allow(unused_imports)]
use super::{
    containers::*, leaf_islands::*, leaf_render::*, review_media::*, semantic::*, table_code::*,
};

pub(in crate::view) fn extract_fenced_code_body_with_start(
    rope: &pica_buffer::Rope,
    range: &Range<BufferOffset>,
) -> (String, BufferOffset) {
    let raw = rope.slice(range.clone()).to_string();
    let mut start_off = 0_usize;
    let mut end_off = raw.len();

    let first_line_end = raw.find('\n').map_or(raw.len(), |idx| idx + 1);
    let first_line = raw[..first_line_end].trim_end_matches(['\r', '\n']);
    if first_line.trim_start().starts_with("```") || first_line.trim_start().starts_with("~~~") {
        start_off = first_line_end;
    }

    let rest = &raw[start_off..end_off];
    let trimmed_end = rest.trim_end_matches(['\r', '\n']);
    let last_line_start = trimmed_end.rfind('\n').map_or(0, |idx| idx + 1);
    let last_line = &trimmed_end[last_line_start..];
    if !trimmed_end.is_empty()
        && (last_line.trim_start().starts_with("```") || last_line.trim_start().starts_with("~~~"))
    {
        end_off = start_off + last_line_start;
    }

    let body = raw[start_off..end_off]
        .trim_end_matches(['\r', '\n'])
        .to_owned();
    let body_start = BufferOffset::new(range.start.get().saturating_add(start_off));
    (body, body_start)
}

/// Mounts zero-lag (`<1ms`) micro-popovers ONLY for the specific `$math$` span(s)
/// (or `$$ ... $$` math block) actively touched by the caret/selection (`ctx.reveal`).
///
/// Editing normal prose in a paragraph that contains formulas never triggers a
/// popup, and each revealed `$math$` token gets its own compact micro-popover
/// anchored directly below its inline token position rather than one paragraph-wide bar.
pub(in crate::view) fn mount_live_math_edit_previews(
    ctx: &BlockRenderCtx<'_>,
    block_index: usize,
    leaf: &LeafSnapshot,
    overlays: &mut Vec<El>,
) {
    if ctx.policy.is_read_only() {
        return;
    }
    let theme = ctx.theme;

    if matches!(leaf.kind, LeafKind::MathBlock) {
        if !range_touches_reveal(&leaf.range, ctx.reveal) {
            return;
        }
        let body_owned = extract_block_math_body(ctx, leaf);
        let body = body_owned.as_str();
        if body.is_empty() {
            return;
        }
        let eq_label = ctx
            .math_block_numbers
            .get(&leaf.content_range.start.get())
            .or_else(|| ctx.math_block_numbers.get(&leaf.range.start.get()))
            .map(String::as_str);
        let max_card_w = ctx.avail_width.clamp(120.0, 640.0);
        let rendered = block_math_preview_immediate(
            &ctx.host.app.islands.math,
            body,
            theme,
            &ctx.sheet,
            ctx.scale,
            eq_label,
            Some((max_card_w - 2.0).max(120.0)),
        );
        let key = format!("{}math-live-preview-b{block_index}", ctx.key_prefix);
        let anchor_k = format!(
            "{}{}",
            ctx.key_prefix,
            crate::document::indexed_leaf_key(block_index, leaf.index)
        );
        let card = col()
            .key(key)
            .max_w(max_card_w)
            .fill(theme.raised)
            .radius(8.0)
            .border(1.0, theme.rule)
            .box_shadow(Shadow {
                x: 0.0,
                y: 8.0,
                blur: 22.0,
                spread: -4.0,
                color: Color::BLACK.alpha(if theme.dark { 0.38 } else { 0.14 }),
                inset: false,
            })
            .child(rendered);
        overlays.push(
            card.anchored_fit(anchor_k, rune::Side::Bottom, rune::Align::Start, 6.0)
                .anchored_margin(8.0),
        );
        return;
    }

    let raw_runs = leaf.to_editor_runs();
    let spans = inline_math_spans(ctx.document.text(), &raw_runs);
    if spans.is_empty() {
        return;
    }
    let math_size = ctx.sheet.inline_math_size(&leaf.kind);
    let math_color = ctx.sheet.block_for_leaf(&leaf.kind).color;

    // Table cell formulas anchor to the outer table container (`rich-table-*`) rather than an
    // inline token inside the cell so the live preview never occludes the active cell, adjacent
    // rows/columns, headers, or table controls (#536).
    if matches!(leaf.kind, LeafKind::Table) {
        mount_table_live_math_preview(
            ctx,
            block_index,
            leaf,
            spans,
            math_size,
            math_color,
            overlays,
        );
        return;
    }

    for (span_idx, sp) in spans.into_iter().enumerate() {
        if !range_touches_reveal(&sp.range, ctx.reveal) {
            continue;
        }
        let body = ctx.document.text().slice(sp.body).to_string();
        let trimmed = body.trim();
        if trimmed.is_empty() {
            continue;
        }
        let max_pill_w = ctx.avail_width.clamp(120.0, 460.0);
        let (content, pill_min_w, pill_min_h) = if let Some((w, h, _, img_el)) =
            inline_math_box_sized_mode(
                &ctx.host.app.islands.math,
                trimmed,
                sp.display,
                math_size,
                math_color,
                ctx.scale,
                true,
            ) {
            (
                row()
                    .w(w)
                    .h(h)
                    .shrink_by(0.0)
                    .items_center()
                    .child(img_el.shrink_by(0.0)),
                (w + 16.0).min(max_pill_w),
                h + 10.0,
            )
        } else {
            (
                row()
                    .gap(4.0)
                    .items_center()
                    .child(text("LaTeX …").font(theme.mono_sm).color(theme.muted)),
                76.0,
                26.0,
            )
        };
        let key = format!(
            "{}math-live-preview-b{block_index}-l{}-s{span_idx}",
            ctx.key_prefix, leaf.index
        );
        let anchor_k = format!(
            "{}math-inline-anchor-b{block_index}-l{}-s{span_idx}",
            ctx.key_prefix, leaf.index
        );
        let pill = row()
            .key(key)
            .min_w(pill_min_w)
            .max_w(max_pill_w)
            .min_h(pill_min_h)
            .px(8.0)
            .py(5.0)
            .items_center()
            .child(content);
        overlays.push(
            crate::theme::frosted_surface(pill, theme, 6.0)
                .anchored_fit(anchor_k, rune::Side::Bottom, rune::Align::Start, 4.0)
                .anchored_margin(6.0),
        );
    }
}

/// Mounts a single non-overlapping live LaTeX preview card for revealed `$...$`
/// span(s) inside an active table cell, anchored outside the entire table container
/// (`rich-table-*`) and bounded inside `document-scroll` (#536).
fn mount_table_live_math_preview(
    ctx: &BlockRenderCtx<'_>,
    block_index: usize,
    leaf: &LeafSnapshot,
    spans: Vec<crate::rich_islands::math::InlineMathSpan>,
    math_size: f32,
    math_color: Color,
    overlays: &mut Vec<El>,
) {
    let theme = ctx.theme;
    let max_card_w = ctx.avail_width.clamp(120.0, 560.0);
    let inner_max_w = (max_card_w - 22.0).max(80.0);

    let mut first_span_idx = None;
    let mut items: Vec<El> = Vec::new();
    let mut natural_w = 0.0_f32;
    let mut max_item_h = 26.0_f32;

    for (span_idx, sp) in spans.into_iter().enumerate() {
        if !range_touches_reveal(&sp.range, ctx.reveal) {
            continue;
        }
        let body = ctx.document.text().slice(sp.body).to_string();
        let trimmed = body.trim();
        if trimmed.is_empty() {
            continue;
        }
        if first_span_idx.is_none() {
            first_span_idx = Some(span_idx);
        }
        if let Some((w, h, _, img_el)) = inline_math_box_sized_mode(
            &ctx.host.app.islands.math,
            trimmed,
            sp.display,
            math_size,
            math_color,
            ctx.scale,
            true,
        ) {
            natural_w = natural_w.max(w);
            max_item_h = max_item_h.max(h + 12.0);
            let lane = row()
                .w(w)
                .h(h)
                .shrink_by(0.0)
                .items_center()
                .child(img_el.shrink_by(0.0));
            if w > inner_max_w {
                items.push(
                    el().key(format!(
                        "{}math-live-preview-scroll-x-b{block_index}-l{}-s{span_idx}",
                        ctx.key_prefix, leaf.index
                    ))
                    .max_w(inner_max_w)
                    .scroll_x()
                    .child(lane),
                );
            } else {
                items.push(lane);
            }
        } else {
            natural_w = natural_w.max(60.0);
            items.push(
                row()
                    .gap(4.0)
                    .items_center()
                    .child(text("LaTeX …").font(theme.mono_sm).color(theme.muted)),
            );
        }
    }

    let Some(first_idx) = first_span_idx else {
        return;
    };

    let key = format!(
        "{}math-live-preview-table-b{block_index}-l{}-s{first_idx}",
        ctx.key_prefix, leaf.index
    );
    let table_key =
        crate::rich_islands::table::table_element_key(ctx.document.revision(), leaf.range.start);
    let scroll_boundary = format!("{}document-scroll", ctx.key_prefix);
    let card_min_w = (natural_w + 22.0).min(max_card_w).max(76.0);

    let mut content = col().gap(6.0).min_w(0.0);
    for item in items {
        content = content.child(item);
    }

    let card = col()
        .key(key)
        .min_w(card_min_w)
        .max_w(max_card_w)
        .min_h(max_item_h)
        .px(10.0)
        .py(6.0)
        .fill(theme.raised)
        .radius(8.0)
        .border(1.0, theme.rule)
        .box_shadow(Shadow {
            x: 0.0,
            y: 6.0,
            blur: 18.0,
            spread: -4.0,
            color: Color::BLACK.alpha(if theme.dark { 0.36 } else { 0.14 }),
            inset: false,
        })
        .child(content);

    overlays.push(
        card.anchored_fit(table_key, rune::Side::Bottom, rune::Align::Start, 6.0)
            .anchored_in(scroll_boundary)
            .anchored_margin(8.0),
    );
}

/// Resolves a block-relative UTF-8 offset into the active document's live
/// [`BufferOffset`] at click time so memoized blocks never capture stale offsets.
pub(in crate::view) fn resolve_block_offset(
    window: &crate::state::WindowViewMut<'_>,
    block_index: usize,
    rel_offset: usize,
) -> Option<BufferOffset> {
    let id = window.active_document()?;
    let doc = window.workspace.document(id)?;
    let start = doc.syntax().top_level_range(block_index)?.start.get();
    let end = doc.text().end().get();
    Some(BufferOffset::new(start.saturating_add(rel_offset).min(end)))
}

/// Extracts the clean LaTeX body of a `MathBlock` leaf directly from its
/// projected [`TextRun`]s, stripping fence delimiters (`$$`, `\[`, `\]`) and
/// enclosing container prefixes (`> `, list indentation) on every line.
pub(in crate::view) fn block_math_body_from_text_runs(runs: &[TextRun]) -> Option<String> {
    let mut out = String::new();
    for run in runs
        .iter()
        .filter(|r| r.style.contains(RunStyle::MATH) && !r.style.contains(RunStyle::SYNTAX))
    {
        out.push_str(&run.text);
    }
    let trimmed = out.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// Wraps a rendered leaf in Live-mode Callout cards, Blockquote left rails,
/// Bullet/Ordered/Task list gutters, nested list continuation indents, and
/// Footnote definition labels derived strictly from `pica-editor::Container`.
#[allow(clippy::too_many_arguments)]
pub(in crate::view) fn wrap_containers(
    key_prefix: &str,
    block_index: usize,
    block_start: BufferOffset,
    leaf: &LeafSnapshot,
    inner: El,
    theme: WorkbenchTheme,
    sheet: &DocumentStyleSheet,
    glossary: &pica_markdown::GlossaryIndex,
    is_live: bool,
    skip_outermost_container: bool,
) -> El {
    if !is_live || leaf.containers.is_empty() {
        return inner;
    }
    let leaf_lh = sheet.block_for_leaf(&leaf.kind).font.line_px();
    let bullet_top_pad = ((leaf_lh - theme.body.line_px()) * 0.5).max(1.0);
    let mut out = inner;
    for (idx, container) in leaf.containers.iter().enumerate().rev() {
        if skip_outermost_container && idx == 0 {
            continue;
        }
        match container {
            Container::ListItem {
                marker: ListMarker::Task { checked, at },
                first: true,
            } => {
                let rel_off = at.get().saturating_sub(block_start.get());
                let was_checked = *checked;
                let checked_ink = rune::oklch(if theme.dark { 0.68 } else { 0.36 }, 0.008, 255.0);
                let checkbox = row()
                    .key(format!(
                        "{key_prefix}task-checkbox-b{block_index}-{rel_off}"
                    ))
                    .role("checkbox")
                    .checked(was_checked)
                    .preserve_focus_on_press(true)
                    .label(if was_checked {
                        "Completed task"
                    } else {
                        "Incomplete task"
                    })
                    .size(16.0, 16.0)
                    .center()
                    .radius(3.5)
                    .cursor(Cursor::Pointer)
                    .fill(if was_checked {
                        checked_ink
                    } else {
                        Color::TRANSPARENT
                    })
                    .border(
                        1.5,
                        if was_checked {
                            checked_ink
                        } else {
                            theme.muted
                        },
                    )
                    .on_press(move |s: &mut WorkbenchState, tx: &mut rune::Tx| {
                        let k = WorkbenchState::event_key(tx).to_owned();
                        s.route(&k, |w| {
                            if let Some(box_at) = resolve_block_offset(w, block_index, rel_off) {
                                w.toggle_task_at(box_at);
                            }
                        });
                        tx.focus(s.active_editor_key(&k), false);
                    })
                    .child(
                        text(if was_checked { "✓" } else { "" })
                            .font(theme.caption_strong)
                            .color(theme.paper),
                    );
                let cb_top_pad = ((leaf_lh - 16.0) * 0.5).max(2.0);
                out = row()
                    .w_full()
                    .gap(8.0)
                    .items_start()
                    .child(el().pt(cb_top_pad).child(checkbox))
                    .child(el().grow(1.0).min_w(0.0).child(out));
            }
            Container::ListItem {
                marker: ListMarker::Bullet,
                first: true,
            } => {
                let depth = leaf.containers[..idx]
                    .iter()
                    .filter(|c| matches!(c, Container::ListItem { .. }))
                    .count();
                let glyph = match depth {
                    0 => "•",
                    1 => "◦",
                    _ => "▪",
                };
                out = row()
                    .w_full()
                    .gap(4.0)
                    .items_start()
                    .child(
                        row().w(20.0).justify_center().pt(bullet_top_pad).child(
                            text(glyph)
                                .font(theme.body)
                                .color(theme.muted)
                                .a11y_hidden(),
                        ),
                    )
                    .child(el().grow(1.0).min_w(0.0).child(out));
            }
            Container::ListItem {
                marker: ListMarker::Ordered { number, delimiter },
                first: true,
            } => {
                out = row()
                    .w_full()
                    .gap(6.0)
                    .items_start()
                    .child(
                        row().min_w(22.0).justify_end().pt(bullet_top_pad).child(
                            text(format!("{number}{delimiter}"))
                                .font(theme.body)
                                .color(theme.muted)
                                .a11y_hidden(),
                        ),
                    )
                    .child(el().grow(1.0).min_w(0.0).child(out));
            }
            Container::ListItem {
                marker,
                first: false,
            } => {
                let indent_px = if matches!(marker, ListMarker::Ordered { .. }) {
                    28.0
                } else {
                    24.0
                };
                out = col().w_full().min_w(0.0).pl(indent_px).child(out);
            }
            Container::Footnote { id, first: true } => {
                // `pica-editor` folds `[^id]: ` when unrevealed/Reading and reveals it
                // when editing; render a compact quiet label only while `[^id]:` is folded
                // so the badge never duplicates the revealed syntax marker.
                let marker_revealed = leaf
                    .runs
                    .first()
                    .is_some_and(|r| r.text.trim_start().starts_with("[^"));
                let content = if marker_revealed {
                    out
                } else {
                    let badge_label = glossary
                        .footnote(id)
                        .and_then(|f| f.number)
                        .map_or_else(|| format!("[{id}]"), |n| format!("{n}."));
                    row()
                        .w_full()
                        .min_w(0.0)
                        .gap(6.0)
                        .items_start()
                        .child(
                            row()
                                .key(format!(
                                    "{key_prefix}footnote-def-badge-b{block_index}-{}",
                                    leaf.index
                                ))
                                .min_w(20.0)
                                .justify_end()
                                .shrink_by(0.0)
                                .pt(bullet_top_pad)
                                .child(
                                    text(badge_label)
                                        .font(theme.caption_strong)
                                        .color(theme.muted)
                                        .a11y_hidden(),
                                ),
                        )
                        .child(col().grow(1.0).min_w(0.0).child(out))
                };
                out = col()
                    .w_full()
                    .min_w(0.0)
                    .pl(12.0)
                    .py(1.0)
                    .border_sides([0.0, 0.0, 0.0, 2.0], theme.rule.alpha(0.75))
                    .child(content);
            }
            Container::Footnote { first: false, .. } => {
                out = col()
                    .w_full()
                    .min_w(0.0)
                    .pl(12.0)
                    .border_sides([0.0, 0.0, 0.0, 2.0], theme.rule.alpha(0.45))
                    .child(out);
            }
            Container::Quote => {
                out = col()
                    .w_full()
                    .min_w(0.0)
                    .pl(16.0)
                    .border_sides(
                        [0.0, 0.0, 0.0, sheet.quote.border_left.max(1.5)],
                        sheet.quote.accent_color,
                    )
                    .child(out);
            }
            Container::Callout { kind, .. } => {
                let family = CalloutFamily::from_kind(kind);
                let (accent, default_fill) = theme.callout_colors(family);
                let cb = sheet.callout;
                let mut card = col()
                    .w_full()
                    .min_w(0.0)
                    .px(cb.padding_x)
                    .py(cb.padding_y.min(10.0))
                    .radius(cb.radius)
                    .fill(cb.background.unwrap_or(default_fill));
                if cb.border_left > 0.0 {
                    card = card.border_sides([0.0, 0.0, 0.0, cb.border_left], accent.alpha(0.50));
                }
                out = card.child(out);
            }
        }
    }
    out
}

pub(in crate::view) fn shift_spans_and_strikes(
    spans: &mut Vec<Span>,
    strikes: &mut Vec<(usize, usize, Option<Color>)>,
    at: usize,
    len: usize,
) {
    if len == 0 {
        return;
    }
    if let Ok(at_u32) = u32::try_from(at)
        && let Ok(len_u32) = u32::try_from(len)
    {
        let mut shifted = Vec::with_capacity(spans.len() + 2);
        for mut span in spans.drain(..) {
            if span.end <= at_u32 {
                shifted.push(span);
            } else if span.start >= at_u32 {
                span.start = span.start.saturating_add(len_u32);
                span.end = span.end.saturating_add(len_u32);
                shifted.push(span);
            } else {
                let mut tail = span.clone();
                span.end = at_u32;
                tail.start = at_u32.saturating_add(len_u32);
                tail.end = tail.end.saturating_add(len_u32);
                shifted.push(span);
                shifted.push(tail);
            }
        }
        *spans = shifted;
    }
    let mut shifted_strikes = Vec::with_capacity(strikes.len() + 1);
    for (s, e, color) in strikes.drain(..) {
        if e <= at {
            shifted_strikes.push((s, e, color));
        } else if s >= at {
            shifted_strikes.push((s + len, e + len, color));
        } else {
            shifted_strikes.push((s, at, color));
            shifted_strikes.push((at + len, e + len, color));
        }
    }
    *strikes = shifted_strikes;
}

/// Shifts rendered text highlight ranges (Find, Agent, diagnostic backgrounds)
/// around an inline IME preedit inserted at `at` with UTF-8 byte length `len`.
///
/// Mirrors [`shift_spans_and_strikes`]: ranges ending at or before `at` stay
/// unchanged, ranges starting at or after `at` shift right by `len`, and any
/// range straddling `at` splits cleanly around the preedit so diagnostic
/// backgrounds stay aligned with diagnostic underlines.
pub(in crate::view) fn shift_highlights(
    highlights: &mut Vec<(Range<usize>, Color)>,
    at: usize,
    len: usize,
) {
    if len == 0 || highlights.is_empty() {
        return;
    }
    let mut shifted = Vec::with_capacity(highlights.len() + 1);
    for (range, color) in highlights.drain(..) {
        if range.end <= at {
            shifted.push((range, color));
        } else if range.start >= at {
            shifted.push(((range.start + len)..(range.end + len), color));
        } else {
            shifted.push((range.start..at, color));
            shifted.push(((at + len)..(range.end + len), color));
        }
    }
    *highlights = shifted;
}
