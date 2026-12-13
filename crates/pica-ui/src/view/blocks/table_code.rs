//! Active table cell projection, footnote grouping, fenced-code extraction, and HTML details cards.

#[allow(unused_imports)]
use super::super::{chrome_tabs::*, document::*, launcher::*, leaves::*, *};
#[allow(unused_imports)]
use super::{
    containers::*, leaf_islands::*, leaf_render::*, math_wrappers::*, review_media::*, semantic::*,
};

/// Builds an [`ActiveCellDisplay`] when the pane's sole selection/caret resides
/// inside one cell of `table_view`, letting the 2D table stay rendered in-place
/// while editing text directly inside `DocumentSession`.
pub(in crate::view) fn build_active_table_cell(
    ctx: &BlockRenderCtx<'_>,
    block_index: usize,
    leaf: &LeafSnapshot,
    table_view: &TableView,
) -> Option<ActiveCellDisplay> {
    if ctx.pane.selections().selections().len() != 1 {
        return None;
    }
    let primary = ctx.pane.selections().primary();
    let sel_start = primary.start();
    let sel_end = primary.end();
    let cell = table_view.cell_at(sel_start)?;
    if table_view.cell_at(sel_end) != Some(cell) {
        return None;
    }
    let cell_range = table_view.cell_range(cell.0, cell.1)?;
    let cell_font = if cell.0 == 0 {
        ctx.sheet.table_header_font
    } else {
        ctx.sheet.table_body_font
    };
    let anchor_h = cell_font.size.max(1.0);

    // Stamp zero-width anchors for revealed `$math$` spans inside this active table cell
    // so `mount_live_math_edit_previews` floats a live preview right below the formula.
    let mut pending_math_anchors: Vec<(BufferOffset, Option<El>)> = if ctx.math_enabled {
        let raw_runs = leaf.to_editor_runs();
        inline_math_spans(ctx.document.text(), &raw_runs)
            .into_iter()
            .enumerate()
            .filter_map(|(span_idx, sp)| {
                if sp.range.end <= cell_range.start || sp.range.start >= cell_range.end {
                    return None;
                }
                if ctx.policy.is_read_only() || !range_touches_reveal(&sp.range, ctx.reveal) {
                    return None;
                }
                let anchor_key = format!(
                    "{}math-inline-anchor-b{block_index}-l{}-s{span_idx}",
                    ctx.key_prefix, leaf.index
                );
                Some((
                    sp.range.start.max(cell_range.start),
                    Some(el().key(anchor_key).size(0.0, anchor_h).a11y_hidden()),
                ))
            })
            .collect()
    } else {
        Vec::new()
    };

    let mut content = String::new();
    let mut spans = Vec::new();
    let mut strikes = Vec::new();
    let mut baseline_offsets = Vec::new();
    let mut span_boxes = Vec::new();
    let mut inline_anchors: Vec<(usize, f32, El)> = Vec::new();
    let mut highlights = Vec::new();
    let mut caret_at = None;
    let mut fallback_after: Option<usize> = None;
    let mut fallback_before: Option<usize> = None;

    for run in &leaf.runs {
        let ov_start = run.range.start.max(cell_range.start);
        let ov_end = run.range.end.min(cell_range.end);
        if ov_start >= ov_end {
            continue;
        }
        let local_off_start = ov_start.get().saturating_sub(run.range.start.get());
        let local_off_end = ov_end.get().saturating_sub(run.range.start.get());
        let slice = run.text.get(local_off_start..local_off_end)?;
        let start = content.len();
        content.push_str(slice);
        let end = content.len();
        for (anchor_off, slot) in &mut pending_math_anchors {
            if *anchor_off >= ov_start
                && *anchor_off <= ov_end
                && let Some(anchor_el) = slot.take()
            {
                let delta = (anchor_off.get() - ov_start.get()).min(end - start);
                let mut at = start + delta;
                while at > start && !content.is_char_boundary(at) {
                    at -= 1;
                }
                inline_anchors.push((at, anchor_h, anchor_el));
            }
        }
        if end > start {
            spans.push(run_span(
                run,
                start..end,
                &leaf.kind,
                ctx.theme,
                &ctx.sheet,
                ctx.is_live,
            ));
            if let Some(off) =
                baseline_offset_for_style(run.style, cell_font.size, cell_font.line_px())
            {
                baseline_offsets.push((start..end, off));
            }
            if run.style.contains(RunStyle::STRIKETHROUGH) && !run.style.contains(RunStyle::SYNTAX)
            {
                strikes.push((start, end, Some(ctx.theme.muted)));
            }
        }
        if caret_at.is_none() {
            if ctx.caret_buffer >= ov_start && ctx.caret_buffer <= ov_end {
                let delta = (ctx.caret_buffer.get() - ov_start.get()).min(end - start);
                let mut at = start + delta;
                while at > start && !content.is_char_boundary(at) {
                    at -= 1;
                }
                caret_at = Some(at);
            } else if ctx.caret_buffer > ov_end {
                fallback_after = Some(end);
            } else if fallback_before.is_none() {
                fallback_before = Some(start);
            }
        }
        let map_buf_range = |range: &Range<BufferOffset>| -> Option<Range<usize>> {
            if range.start >= range.end {
                return None;
            }
            let s_buf = range.start.max(ov_start);
            let e_buf = range.end.min(ov_end);
            if s_buf < e_buf {
                let s = start + (s_buf.get() - ov_start.get());
                let e = start + (e_buf.get() - ov_start.get());
                if e <= end { Some(s..e) } else { None }
            } else {
                None
            }
        };
        if ctx.preedit.is_none()
            && let Some(sel) = map_buf_range(&ctx.selection_buffer)
        {
            highlights.push((sel, ctx.theme.selection));
        }
        for (match_range, is_active) in ctx.find_matches.paint_ranges(&(ov_start..ov_end)) {
            if let Some(m) = map_buf_range(&match_range) {
                highlights.push((
                    m,
                    if is_active {
                        ctx.theme.find_active
                    } else {
                        ctx.theme.find_match
                    },
                ));
            }
        }
    }

    if caret_at.is_none()
        && ctx.caret_buffer >= cell_range.start
        && ctx.caret_buffer <= cell_range.end
    {
        caret_at = fallback_after.or(fallback_before).or(Some(content.len()));
    }
    if let Some(at) = caret_at
        && let Some(text_pre) = ctx.preedit
        && !text_pre.is_empty()
    {
        let pre_len = text_pre.len();
        content.insert_str(at, text_pre);
        shift_spans_and_strikes(&mut spans, &mut strikes, at, pre_len);
        shift_highlights(&mut highlights, at, pre_len);
        shift_ranged_items(&mut baseline_offsets, at, pre_len);
        shift_ranged_items(&mut span_boxes, at, pre_len);
        for (a_at, ..) in &mut inline_anchors {
            if *a_at > at {
                *a_at += pre_len;
            }
        }
        spans.push(
            Span::new(at, at + pre_len)
                .color(ctx.theme.preedit)
                .underline(ctx.theme.preedit),
        );
    }

    Some(ActiveCellDisplay {
        cell,
        text: content,
        spans,
        strikes,
        baseline_offsets,
        span_boxes,
        inline_anchors,
        caret_at,
        highlights,
        caret: ctx.caret.clone(),
        leaf_key: format!(
            "leaf-{}-{}-{}",
            cell_range.start.get(),
            cell_range.end.get(),
            leaf.index
        ),
    })
}

pub(in crate::view) fn callout_default_title(kind: &str) -> String {
    match kind.to_ascii_lowercase().as_str() {
        "note" => crate::i18n::tr("callout.note"),
        "tip" => crate::i18n::tr("callout.tip"),
        "important" => crate::i18n::tr("callout.important"),
        "warning" => crate::i18n::tr("callout.warning"),
        "caution" => crate::i18n::tr("callout.caution"),
        other => {
            let mut chars = other.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => crate::i18n::tr("callout.note"),
            }
        }
    }
}

/// Like [`range_touches_reveal`], but excludes a collapsed caret sitting
/// strictly at `leaf_range.end` when the leaf terminates with a line ending
/// (because that offset is on the next line or trailing empty line).
pub(in crate::view) fn leaf_touches_reveal(
    leaf_range: &Range<BufferOffset>,
    text: &pica_buffer::Rope,
    reveal: &[Range<BufferOffset>],
) -> bool {
    crate::document::leaf_touches_reveal(leaf_range, text, reveal)
}

/// Collects all CST `SyntaxKind::FootnoteRef` node ranges inside `leaf_range`
/// beneath top-level block `block_index`.
pub(crate) fn footnote_ref_node_ranges(
    syntax: &pica_markdown::SyntaxTree,
    text: &pica_buffer::Rope,
    block_index: usize,
    leaf_range: &Range<BufferOffset>,
) -> Vec<Range<BufferOffset>> {
    let Some(block) = syntax.top_level_block(block_index) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut stack = vec![block];
    while let Some(node) = stack.pop() {
        let range = node.range();
        if range.end <= leaf_range.start || range.start >= leaf_range.end {
            continue;
        }
        match node.kind() {
            pica_markdown::SyntaxKind::FootnoteRef => {
                if range.start >= leaf_range.start && range.end <= leaf_range.end {
                    out.push(range);
                }
            }
            pica_markdown::SyntaxKind::InlineContent => {
                let resolved = syntax.inline(text, &node);
                let mut children: Vec<_> = resolved.child_nodes().collect();
                stack.extend(children.drain(..).rev());
            }
            pica_markdown::SyntaxKind::FencedCodeBlock
            | pica_markdown::SyntaxKind::IndentedCodeBlock
            | pica_markdown::SyntaxKind::MathBlock
            | pica_markdown::SyntaxKind::HtmlBlock
            | pica_markdown::SyntaxKind::Frontmatter
            | pica_markdown::SyntaxKind::CodeSpan
            | pica_markdown::SyntaxKind::InlineMath
            | pica_markdown::SyntaxKind::InlineHtml
            | pica_markdown::SyntaxKind::Autolink => {}
            _ => {
                let mut children: Vec<_> = node.child_nodes().collect();
                stack.extend(children.drain(..).rev());
            }
        }
    }
    out.sort_by_key(|r| r.start);
    out
}

/// Groups contiguous `FOOTNOTE_REF` runs that belong to the same CST
/// `SyntaxKind::FootnoteRef` token while keeping adjacent references
/// (`[^a][^b]`) strictly separate.
pub(crate) fn group_footnote_ref_runs(
    runs: &[TextRun],
    cst_ranges: &[Range<BufferOffset>],
) -> Vec<(Range<BufferOffset>, String)> {
    let enclosing_cst = |range: &Range<BufferOffset>| -> Option<usize> {
        let idx = cst_ranges.partition_point(|n| n.end <= range.start);
        cst_ranges
            .get(idx)
            .filter(|n| range.start >= n.start && range.end <= n.end)
            .map(|_| idx)
    };
    let mut groups: Vec<(Option<usize>, Range<BufferOffset>, String)> = Vec::new();
    for r in runs {
        if !r.style.contains(RunStyle::FOOTNOTE_REF) {
            continue;
        }
        let node_id = enclosing_cst(&r.range);
        let should_merge = groups.last().is_some_and(|(last_id, last_r, last_txt)| {
            if last_r.end != r.range.start {
                return false;
            }
            match (last_id, node_id) {
                (Some(a), Some(b)) => *a == b,
                (None, None) => {
                    let trimmed = last_txt.trim();
                    let last_closed = trimmed.starts_with("[^") && trimmed.ends_with(']');
                    !last_closed && !r.text.starts_with("[^")
                }
                _ => false,
            }
        });
        if should_merge && let Some((_, last_r, last_txt)) = groups.last_mut() {
            last_r.end = r.range.end;
            last_txt.push_str(&r.text);
        } else {
            groups.push((node_id, r.range.clone(), r.text.clone()));
        }
    }
    groups
        .into_iter()
        .map(|(_, range, raw)| (range, raw))
        .collect()
}

/// Extracts a segmented [`CodeSource`] for Tree-sitter highlighting from the CST
/// `CodeBody` node and `leaf`'s projected runs so container prefixes (`> `, list
/// indents) and closing fences are excluded and scopes map back accurately.
pub(in crate::view) fn extract_fenced_code_source(
    document: &pica_editor::DocumentSession,
    block_index: usize,
    leaf: &LeafSnapshot,
) -> Option<CodeSource> {
    let block_node = document.syntax().top_level_block(block_index)?;
    let body = code_body_range_in(&block_node, &leaf.content_range)
        .or_else(|| code_body_range_in(&block_node, &leaf.range))?;
    CodeSource::from_styled_ranges(
        document.text(),
        &body,
        leaf.runs.iter().map(|r| (r.range.clone(), r.style)),
    )
}

/// Extracts container-stripped code body text for Mermaid rendering and the
/// code-block Copy button without enforcing Tree-sitter's per-line size limit.
pub(in crate::view) fn extract_code_body_text(
    document: &pica_editor::DocumentSession,
    block_index: usize,
    leaf: &LeafSnapshot,
) -> String {
    if let Some(block_node) = document.syntax().top_level_block(block_index)
        && let Some(body) = code_body_range_in(&block_node, &leaf.content_range)
            .or_else(|| code_body_range_in(&block_node, &leaf.range))
    {
        let mut content = String::new();
        for run in &leaf.runs {
            if !run.style.contains(RunStyle::CODE) || run.style.contains(RunStyle::SYNTAX) {
                continue;
            }
            let buf = run.range.start.max(body.start)..run.range.end.min(body.end);
            if buf.start < buf.end {
                content.push_str(&document.text().slice(buf));
            }
        }
        return content.trim_end_matches(['\r', '\n']).to_owned();
    }
    let mut from_runs = String::new();
    for run in &leaf.runs {
        if run.style.contains(RunStyle::CODE) && !run.style.contains(RunStyle::SYNTAX) {
            from_runs.push_str(&run.text);
        }
    }
    if !from_runs.is_empty() {
        return from_runs.trim_end_matches(['\r', '\n']).to_owned();
    }
    extract_fenced_code_body_with_start(document.text(), &leaf.content_range).0
}

/// Returns `true` when `leaf` represents a `SyntaxKind::FencedCodeBlock` (as opposed to
/// a 4-space `IndentedCodeBlock`), checking both top-level and nested container blocks.
pub(super) fn is_fenced_code_leaf(
    document: &pica_editor::DocumentSession,
    block_index: usize,
    leaf: &LeafSnapshot,
) -> bool {
    let Some(block_node) = document.syntax().top_level_block(block_index) else {
        return false;
    };
    let mut stack = vec![block_node];
    while let Some(node) = stack.pop() {
        let range = node.range();
        if range.end <= leaf.content_range.start || range.start >= leaf.content_range.end {
            continue;
        }
        match node.kind() {
            pica_markdown::SyntaxKind::FencedCodeBlock => return true,
            pica_markdown::SyntaxKind::IndentedCodeBlock => return false,
            _ => {
                for child in node.child_nodes() {
                    stack.push(child);
                }
            }
        }
    }
    false
}

/// Renders one collapsible `<details>` / `<summary>` card when `safe_inline_html` is enabled.
pub(super) fn render_html_details_card(
    ctx: &BlockRenderCtx<'_>,
    details: &HtmlDetailsBlock,
    expanded: bool,
) -> El {
    let theme = ctx.theme;
    let doc_id = ctx.id;
    let start_idx = details.start_block_index;
    let edit_offset = BufferOffset::new(details.opener_byte_range.start);
    let summary_text = if details.summary.trim().is_empty() {
        crate::i18n::tr("editor.details_default_summary")
    } else {
        details.summary.clone()
    };
    let chevron = if expanded { "▾" } else { "▸" };
    let toggle_btn = button_base(
        format!("{}html-details-toggle-{start_idx}", ctx.key_prefix),
        summary_text.clone(),
        theme,
    )
    .grow(1.0)
    .min_w(0.0)
    .items_center()
    .gap(8.0)
    .on_press(ctx.wk.on_win_tx(move |w, _| {
        toggle_doc_block_flag(&mut w.sub.toggled_details_blocks, doc_id, start_idx);
    }))
    .child(
        text(chevron)
            .shrink_by(0.0)
            .font(theme.label_sm)
            .color(theme.accent)
            .a11y_hidden(),
    )
    .child(
        text(summary_text)
            .grow(1.0)
            .min_w(0.0)
            .font(
                TextStyle::new(ctx.sheet.paragraph.font.size, 600.0).lh(ctx
                    .sheet
                    .paragraph
                    .font
                    .line_px()),
            )
            .color(theme.ink)
            .wrap_anywhere(),
    );

    let mut header = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(8.0)
        .child(toggle_btn);
    if !ctx.policy.is_read_only() {
        let edit_label = crate::i18n::tr("custom_syntax.edit_block_source");
        header = header.child(
            button_base(
                format!("{}html-details-edit-{start_idx}", ctx.key_prefix),
                edit_label.clone(),
                theme,
            )
            .shrink_by(0.0)
            .px(6.0)
            .py(2.0)
            .radius(4.0)
            .on_press(ctx.wk.on_tx(move |s, k, tx| {
                focus_fixed_offset(s, k, edit_offset, tx);
            }))
            .child(text(edit_label).font(theme.micro).color(theme.muted)),
        );
    }

    let mut card = col()
        .key(format!("{}html-details-card-{start_idx}", ctx.key_prefix))
        .w_full()
        .min_w(0.0)
        .px(12.0)
        .py(8.0)
        .gap(8.0)
        .radius(8.0)
        .fill(theme.sunken.alpha(if theme.dark { 0.55 } else { 0.65 }))
        .border(1.0, theme.rule.alpha(0.7))
        .child(header);

    if expanded && !details.inline_body.trim().is_empty() {
        let math_ctx = ctx
            .math_enabled
            .then_some((&ctx.host.app.islands.math, ctx.scale));
        card = card.child(
            col()
                .key(format!("{}html-details-body-{start_idx}", ctx.key_prefix))
                .w_full()
                .min_w(0.0)
                .pt(2.0)
                .child(crate::custom_syntax::render_markdown_snippet::<
                    WorkbenchState,
                >(
                    &details.inline_body,
                    Some(ctx.compiled_custom_syntax),
                    ctx.sheet.paragraph.font,
                    ctx.sheet.paragraph.color,
                    theme,
                    &ctx.sheet,
                    math_ctx,
                    Some(make_follow_link_callback()),
                )),
        );
    }
    card
}
