//! Leaf element rendering: code cards, line-number gutters, headings, source rows,
//! and inline diagnostic squiggle chips.

use std::ops::Range;

use pica_buffer::BufferOffset;
use pica_editor::LeafKind;
use pica_workspace::DocumentId;
use rune::{Color, Cursor, El, InlineBox, Shadow, TextHighlight, TextStyle, col, el, row, text};

use super::styling::{caret_slot_with_offset, leaf_font};
use super::{code_actions, heading};
use crate::document::LeafSnapshot;
use crate::editor_decorations::{QuickFixPopover, diagnostic_squiggle, severity_color};
use crate::layout_engine::DocumentStyleSheet;
use crate::state::WorkbenchState;
use crate::theme::WorkbenchTheme;
use crate::ui_kit::button_base;
use crate::view::blocks::{BlockControl, DisplayChange};
use crate::view::{CaretDisplay, LeafDisplay, SELECTION_MARK};

/// Formats right-aligned tabular line numbers for a code block or Source leaf.
#[allow(clippy::too_many_arguments)]
pub(in crate::view) fn build_line_numbers_column(
    key: String,
    lines: &[String],
    font: TextStyle,
    color: Color,
    border_color: Color,
    bg_color: Color,
    min_width: f32,
    pad_y: f32,
) -> El {
    let max_chars = lines
        .iter()
        .map(|s| s.chars().count())
        .max()
        .unwrap_or(1)
        .max(2);
    let gutter_w = ((max_chars as f32) * (font.size * 0.62) + 18.0).max(min_width);
    let joined = lines
        .iter()
        .map(|s| format!("{s:>max_chars$}"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut col_el = col()
        .key(key)
        .w(gutter_w)
        .shrink_by(0.0)
        .pr(10.0)
        .pl(6.0)
        .py(pad_y)
        .items_end()
        .border_sides([0.0, 1.0, 0.0, 0.0], border_color);
    if bg_color.a > 0.0 {
        col_el = col_el.fill(bg_color);
    }
    col_el.child(text(joined).font(font).color(color).a11y_hidden())
}

pub(in crate::view) struct CodeBlockOverlayCtx {
    pub control: BlockControl,
    pub relative: usize,
    pub range: Range<BufferOffset>,
    pub copied: bool,
    pub code_wrap: bool,
    pub folded: bool,
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub(in crate::view) fn leaf_element(
    key_prefix: &str,
    block_index: usize,
    stable_id: u64,
    block_start: BufferOffset,
    leaf: &LeafSnapshot,
    display: LeafDisplay,
    theme: WorkbenchTheme,
    sheet: &DocumentStyleSheet,
    is_live: bool,
    leaf_revealed: bool,
    in_quote: bool,
    caret: CaretDisplay,
    leaf_diags: &[(
        usize,
        Range<BufferOffset>,
        pica_markdown::DiagnosticSeverity,
        &'static str,
        String,
    )],
    window_key: Option<&str>,
    diag_target: (DocumentId, pica_editor::PaneId),
    _inline_tools: bool,
    code_lang_picker: Option<(DocumentId, usize, String)>,
    code_overlay: Option<CodeBlockOverlayCtx>,
    code_rich_actions: Option<(bool, El)>,
    source_start_line: Option<usize>,
    source_bookmarked_lines: &[usize],
    user_sans_family: Option<&str>,
    heading_fold: Option<heading::HeadingFoldSlot<'_>>,
    heading_badge_mode: pica_settings::HeadingBadgeMode,
    rail_visible: bool,
    is_read_only: bool,
) -> El {
    let LeafDisplay {
        text: content,
        spans,
        strikes,
        text_decorations,
        baseline_offsets,
        span_boxes,
        caret_at,
        highlights,
        selection_mark,
        inline_widgets,
        inline_images,
    } = display;
    let content_line_count = content.bytes().filter(|&b| b == b'\n').count() + 1;
    let revealed_fence_lines: Vec<String> =
        if is_live && leaf_revealed && matches!(leaf.kind, LeafKind::CodeBlock { .. }) {
            let raw_lines: Vec<&str> = content.split('\n').collect();
            let last_idx = raw_lines.len().saturating_sub(1);
            let starts_fence = raw_lines.first().is_some_and(|l| {
                l.trim_start().starts_with("```") || l.trim_start().starts_with("~~~")
            });
            let ends_fence = last_idx > 0
                && raw_lines.last().is_some_and(|l| {
                    l.trim_start().starts_with("```") || l.trim_start().starts_with("~~~")
                });
            let mut line_num = 1_usize;
            raw_lines
                .iter()
                .enumerate()
                .map(|(i, _)| {
                    if (i == 0 && starts_fence) || (i == last_idx && ends_fence) {
                        "·".to_owned()
                    } else {
                        let s = line_num.to_string();
                        line_num += 1;
                        s
                    }
                })
                .collect()
        } else {
            Vec::new()
        };
    let block_box = if is_live && in_quote && matches!(leaf.kind, LeafKind::Paragraph) {
        sheet.quote
    } else {
        sheet.block_for_leaf(&leaf.kind)
    };
    let font = leaf_font(leaf, is_live, in_quote, theme, sheet);
    let text_color = if is_live { block_box.color } else { theme.ink };
    let label = format!("Markdown {:?}: {}", leaf.kind, content);
    let leaf_k = format!(
        "{key_prefix}{}",
        crate::document::stable_leaf_key(stable_id, leaf.index)
    );
    let is_live_code_block = is_live && matches!(leaf.kind, LeafKind::CodeBlock { .. });
    let is_nonwrapping_source = source_start_line.is_some()
        && content_line_count > 1
        && matches!(
            leaf.kind,
            LeafKind::CodeBlock { .. }
                | LeafKind::MathBlock
                | LeafKind::Frontmatter
                | LeafKind::Table
                | LeafKind::HtmlBlock
        );
    let cjk_punct_styles = if !is_live
        || is_live_code_block
        || matches!(
            leaf.kind,
            LeafKind::CodeBlock { .. }
                | LeafKind::MathBlock
                | LeafKind::Frontmatter
                | LeafKind::HtmlBlock
        ) {
        Vec::new()
    } else {
        crate::theme::cjk_punctuation_span_styles(&content, &spans, user_sans_family)
    };
    let caret_prev_byte =
        caret_at.and_then(|at| (at > 0 && at < content.len()).then(|| content.as_bytes()[at - 1]));
    let is_live_blank = is_live && matches!(leaf.kind, LeafKind::Blank);
    let effective_font = if is_live_blank {
        font.lh(sheet.single_blank_line_height())
    } else {
        font
    };
    let mut element = text(content)
        .key(leaf_k.clone())
        .motion(rune::Spring::NONE)
        .instant_changes()
        .label(label)
        .font(effective_font)
        .color(text_color)
        .w_full()
        .min_h(effective_font.line_px())
        .spans(spans)
        .strikes(strikes);
    if !cjk_punct_styles.is_empty() {
        element = element.span_styles(cjk_punct_styles);
    }
    if !baseline_offsets.is_empty() {
        element = element.span_baseline_offsets(baseline_offsets);
    }
    if !span_boxes.is_empty() {
        element = element.span_boxes(span_boxes);
    }
    if !text_decorations.is_empty() {
        element = element.text_decorations(text_decorations);
    }
    let code_wrap = is_live_code_block && code_overlay.as_ref().is_some_and(|o| o.code_wrap);
    let code_folded =
        is_live_code_block && !leaf_revealed && code_overlay.as_ref().is_some_and(|o| o.folded);
    // Preserve 1:1 visual alignment with line-number gutters for Live code blocks
    // (unless soft-wrap is toggled on) and structured multi-line Source blocks,
    // while prose paragraphs and wrapped code blocks soft-wrap naturally.
    if (!is_live_code_block || code_wrap) && !is_nonwrapping_source {
        element = element.wrap_anywhere();
    }
    for (range, img) in inline_images {
        element = element.inline_image(range, img);
    }
    for (at, w, h, baseline, widget) in inline_widgets {
        element = element.inline(at, InlineBox::new(w, h).baseline(baseline), widget);
    }
    if let Some(at) = caret_at
        && let CaretDisplay::Visible {
            blink_on,
            live_fill,
            onscreen,
            upstream_right_dx,
            modality,
            show_caret_badges,
        } = caret
    {
        let (visual_at, offset_xy) = if let Some(right_dx) = upstream_right_dx
            && let Some(prev_b) = caret_prev_byte
            && prev_b != b'\n'
        {
            if prev_b == b' ' {
                (at - 1, [0.0, 0.0])
            } else {
                (at, [right_dx, -font.line_px()])
            }
        } else {
            (at, [0.0, 0.0])
        };
        let (slot, bar) = caret_slot_with_offset(
            theme,
            font,
            blink_on,
            &live_fill,
            onscreen,
            offset_xy,
            modality,
            show_caret_badges,
        );
        element = element.inline(visual_at, slot, bar);
    }
    for (index, (range, color)) in highlights.into_iter().enumerate() {
        let mut highlight = TextHighlight::new(range, color);
        if selection_mark == Some(index) {
            highlight = highlight.key(format!("{key_prefix}{SELECTION_MARK}"));
        }
        element = element.text_highlight(highlight);
    }

    let bk = format!("b{block_index}-{}", leaf.index);
    let mut out = if is_live && let LeafKind::CodeBlock { language } = &leaf.kind {
        let cb = sheet.code_block;
        let (code_focused, code_action_bar) = match code_rich_actions {
            Some((focused, bar)) => (focused, Some(bar)),
            None => (false, None),
        };
        let mut card = col()
            .key(format!("{key_prefix}code-card-{bk}"))
            .motion(rune::Spring::NONE)
            .instant_changes()
            .w_full()
            .radius(cb.radius)
            .clip_rounded(cb.radius)
            .fill(cb.background.unwrap_or(theme.sunken));
        if code_focused {
            card = card.border(1.0, theme.accent.alpha(0.55));
        } else if cb.accent_color.a > 0.0 {
            card = card.border(1.0, cb.accent_color);
        }
        let lang_label = language
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("code");
        let card_bg = cb.background.unwrap_or(theme.sunken);
        let lang_widget = if let Some((doc_id, rel_off, cur_lang)) = code_lang_picker
            && let Some(wkey) = window_key
        {
            code_actions::language_button(
                format!("{key_prefix}code-lang-btn-b{block_index}-{}", leaf.index),
                wkey,
                doc_id,
                block_index,
                rel_off,
                cur_lang,
                theme,
            )
        } else {
            text(lang_label.to_owned())
                .key(format!("{key_prefix}code-lang-label-{bk}"))
                .font(theme.mono_sm)
                .color(theme.muted)
                .truncate()
        };
        let mut header = row()
            .key(format!("{key_prefix}code-header-{bk}"))
            .w_full()
            .min_w(0.0)
            .flex_wrap()
            .gap(6.0)
            .px(cb.padding_x)
            .py(5.0)
            .items_center()
            .justify_between()
            .fill(card_bg)
            .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.28))
            .child(lang_widget.min_w(24.0).shrink());
        if content_line_count >= 10 {
            header = header.sticky_top(0.0).stuck_shadow(Shadow {
                x: 0.0,
                y: 1.0,
                blur: 4.0,
                spread: 0.0,
                color: Color::BLACK.alpha(if theme.dark { 0.28 } else { 0.08 }),
                inset: false,
            });
        }
        let mut header_trailing = row()
            .key(format!("{key_prefix}code-header-actions-{bk}"))
            .min_w(0.0)
            .shrink()
            .flex_wrap()
            .items_center()
            .gap(2.0);
        if let Some(ov) = &code_overlay
            && let Some(wkey) = window_key
        {
            header_trailing = header_trailing
                .child(code_actions::wrap_button(
                    key_prefix,
                    wkey,
                    block_index,
                    ov,
                    code_focused,
                    theme,
                ))
                .child(code_actions::fold_button(
                    key_prefix,
                    wkey,
                    block_index,
                    ov,
                    code_focused,
                    theme,
                ))
                .child(code_actions::copy_button(
                    key_prefix,
                    block_index,
                    ov,
                    code_focused,
                    theme,
                ));
        }
        if let Some(bar) = code_action_bar {
            header_trailing = header_trailing.child(bar);
        }
        header = header.child(header_trailing);
        card = card
            .hover_group()
            .hover_delays(
                std::time::Duration::ZERO,
                std::time::Duration::from_millis(140),
            )
            .child(header);
        if code_folded {
            let summary_text =
                crate::i18n::tr_fmt!("code.folded_lines", count => content_line_count);
            let mut summary = row()
                .key(code_overlay.as_ref().map_or_else(
                    || format!("{key_prefix}code-folded-summary-b{block_index}"),
                    |ov| ov.key(key_prefix, "code-folded-summary", block_index),
                ))
                .role("button")
                .label(summary_text.clone())
                .w_full()
                .min_w(0.0)
                .px(cb.padding_x)
                .py(8.0)
                .items_center()
                .gap(6.0)
                .cursor(Cursor::Pointer)
                .hover(theme.hover)
                .child(
                    text("▸")
                        .font(theme.caption)
                        .color(theme.muted)
                        .a11y_hidden(),
                )
                .child(
                    text(summary_text)
                        .font(theme.caption)
                        .color(theme.muted)
                        .truncate()
                        .shrink()
                        .a11y_hidden(),
                );
            if let Some(ov) = &code_overlay
                && let Some(wkey) = window_key
            {
                let wkey_u = wkey.to_owned();
                let relative = ov.relative;
                let control = ov.control.clone();
                summary = summary.focusable(true).on_press(
                    move |s: &mut WorkbenchState, tx: &mut rune::Tx| {
                        control.apply(
                            s,
                            &wkey_u,
                            block_index,
                            DisplayChange::CodeFold(false, relative),
                            tx,
                        );
                    },
                );
            }
            card.child(summary)
        } else if code_wrap {
            let wrapped_body = col()
                .key(format!(
                    "{key_prefix}code-wrap-b{block_index}-{}",
                    leaf.index
                ))
                .w_full()
                .min_w(0.0)
                .px(cb.padding_x)
                .py(cb.padding_y)
                .child(element);
            card.child(wrapped_body)
        } else {
            let code_line_labels: Vec<String> = if leaf_revealed && !revealed_fence_lines.is_empty()
            {
                revealed_fence_lines
            } else {
                (1..=content_line_count).map(|n| n.to_string()).collect()
            };
            let gutter = build_line_numbers_column(
                format!("{key_prefix}code-line-gutter-b{block_index}-{}", leaf.index),
                &code_line_labels,
                font,
                theme.muted.alpha(0.60),
                theme.rule.alpha(0.38),
                theme.ink.alpha(0.015),
                34.0,
                cb.padding_y,
            );
            let code_body = el()
                .key(format!("code-scroll-x-{leaf_k}"))
                .grow(1.0)
                .min_w(0.0)
                .px(cb.padding_x)
                .py(cb.padding_y)
                .scroll_x()
                .child(element);
            let body = row()
                .key(format!("{key_prefix}code-body-row-{bk}"))
                .w_full()
                .min_w(0.0)
                .child(gutter)
                .child(code_body);
            card.child(body)
        }
    } else if is_live && let LeafKind::Heading { level } = leaf.kind {
        heading::frame(
            key_prefix,
            element,
            block_index,
            block_start,
            leaf,
            level,
            theme,
            sheet,
            leaf_revealed,
            window_key,
            heading_fold,
            heading_badge_mode,
            rail_visible,
            is_read_only,
        )
    } else if is_live
        && !in_quote
        && matches!(leaf.kind, LeafKind::Paragraph)
        && (block_box.background.is_some()
            || block_box.border_left > 0.0
            || block_box.padding_x > 0.0
            || block_box.padding_y > 0.0)
    {
        let mut p = col()
            .w_full()
            .px(block_box.padding_x)
            .py(block_box.padding_y)
            .radius(block_box.radius);
        if let Some(bg) = block_box.background {
            p = p.fill(bg);
        }
        if block_box.border_left > 0.0 {
            p = p.border_sides(
                [0.0, 0.0, 0.0, block_box.border_left],
                block_box.accent_color,
            );
        }
        p.child(element)
    } else if let Some(start_line) = source_start_line {
        let line_labels: Vec<String> = (start_line..start_line + content_line_count)
            .map(|n| {
                if source_bookmarked_lines.contains(&n) {
                    format!("◆ {n}")
                } else {
                    n.to_string()
                }
            })
            .collect();
        let gutter_color = if !source_bookmarked_lines.is_empty() {
            theme.accent
        } else if caret_at.is_some() {
            theme.ink.alpha(0.82)
        } else {
            theme.muted.alpha(0.62)
        };
        let gutter = build_line_numbers_column(
            format!(
                "{key_prefix}source-line-gutter-b{block_index}-{}",
                leaf.index
            ),
            &line_labels,
            font,
            gutter_color,
            theme.rule.alpha(0.42),
            Color::TRANSPARENT,
            40.0,
            0.0,
        );
        let source_body = if is_nonwrapping_source {
            el().key(format!("source-scroll-x-{leaf_k}"))
                .grow(1.0)
                .min_w(0.0)
                .scroll_x()
                .child(element)
        } else {
            col().grow(1.0).min_w(0.0).child(element)
        };
        row()
            .key(format!("{key_prefix}source-row-{bk}"))
            .motion(rune::Spring::NONE)
            .instant_changes()
            .w_full()
            .min_w(0.0)
            .gap(12.0)
            .child(gutter)
            .child(source_body)
    } else {
        element
    };
    let chip_diags: Vec<_> = if matches!(leaf.kind, LeafKind::Blank) {
        Vec::new()
    } else {
        leaf_diags
            .iter()
            .filter(|(_, _, _, code, _)| !code.starts_with("VML"))
            .collect()
    };
    if !chip_diags.is_empty()
        && let Some(wkey) = window_key
    {
        let mut diag_row = row()
            .w_full()
            .min_w(0.0)
            .justify_start()
            .flex_wrap()
            .gap(6.0)
            .items_center()
            .pt(3.0)
            .no_scroll_anchor();
        for &(diag_idx, ref _diag_range, severity, code, ref msg) in chip_diags {
            let anchor = format!("diag-squiggle-{leaf_k}-{diag_idx}");
            let anchor_cb = anchor.clone();
            let wkey_cb = wkey.to_owned();
            let sev_color = severity_color(severity, theme);
            diag_row = diag_row.child(
                button_base(anchor, format!("{code}: {msg}"), theme)
                    .max_w(440.0)
                    .min_w(0.0)
                    .gap(6.0)
                    .px(7.0)
                    .py(2.0)
                    .radius(4.0)
                    .items_center()
                    .fill(sev_color.alpha(if theme.dark { 0.13 } else { 0.08 }))
                    .hover_fill(sev_color.alpha(if theme.dark { 0.22 } else { 0.15 }))
                    .on_press(move |s: &mut WorkbenchState, _: &mut rune::Tx| {
                        if let Some(w) = s.windows.get_mut(&wkey_cb) {
                            w.sub.quickfix_popover = Some(QuickFixPopover {
                                anchor_key: anchor_cb.clone(),
                                doc_id: diag_target.0,
                                pane_id: diag_target.1,
                                diagnostic_index: diag_idx,
                            });
                        }
                    })
                    .child(diagnostic_squiggle(14.0, severity, theme).shrink_by(0.0))
                    .child(
                        text(msg.clone())
                            .font(theme.caption)
                            .color(sev_color)
                            .truncate()
                            .min_w(0.0)
                            .shrink(),
                    ),
            );
        }
        out = col()
            .w_full()
            .min_w(0.0)
            .gap(2.0)
            .child(out)
            .child(diag_row);
    }
    out
}
