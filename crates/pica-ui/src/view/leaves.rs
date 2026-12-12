//! Inline leaf projection, math/footnote widgets, caret slot, and line-number gutters.

#[allow(unused_imports)]
use super::{blocks::*, chrome_tabs::*, document::*, launcher::*, *};

#[allow(clippy::too_many_arguments)]
pub(super) fn leaf_display(
    leaf: &LeafSnapshot,
    caret_buffer: Option<BufferOffset>,
    policy: ProjectionPolicy,
    selection: &Range<BufferOffset>,
    find_matches: &[(Range<BufferOffset>, bool)],
    agent_ranges: &[Range<BufferOffset>],
    comment_highlights: &[crate::sidecar_host::CommentHighlight],
    leaf_diags: &[(
        usize,
        Range<BufferOffset>,
        pica_markdown::DiagnosticSeverity,
        &'static str,
        String,
    )],
    spell_diags: &[&pica_workbench::SpellDiagnostic],
    code_highlights: Option<&[(Range<BufferOffset>, Color)]>,
    inline_replacements: Vec<(Range<BufferOffset>, f32, f32, f32, El)>,
    inline_images: Vec<(Range<BufferOffset>, rune::InlineImage)>,
    inline_anchors: Vec<(BufferOffset, f32, El)>,
    glossary_ctx: Option<(&pica_markdown::GlossaryIndex, DocumentId, usize, &str, &str)>,
    custom_inline_ctx: Option<(&pica_markdown::CompiledSyntaxRules, &[Range<usize>])>,
    inline_annotations: Option<&InlineRichAnnotations>,
    preedit: Option<&str>,
    theme: WorkbenchTheme,
    sheet: &DocumentStyleSheet,
) -> LeafDisplay {
    let is_live = policy.is_rendered();
    let mut content = String::new();
    let mut spans = Vec::new();
    let mut strikes: Vec<(usize, usize, Option<Color>)> = Vec::new();
    let mut text_decorations: Vec<rune::TextDecoration> = Vec::new();
    let mut baseline_offsets: Vec<(Range<usize>, f32)> = Vec::new();
    let mut span_boxes: Vec<(Range<usize>, rune::SpanBox)> = Vec::new();
    let mut caret_at = None;
    let mut fallback_caret_after: Option<usize> = None;
    let mut fallback_caret_before: Option<usize> = None;
    let mut highlights: Vec<(Range<usize>, Color)> = Vec::new();
    let mut inline_widgets: Vec<(usize, f32, f32, f32, El)> = Vec::new();
    let mut pending_inline: Vec<_> = inline_replacements
        .into_iter()
        .map(|(r, w, h, baseline, el)| (r, Some((w, h, baseline, el))))
        .collect();
    struct PendingInlineImage {
        range: Range<BufferOffset>,
        start: Option<usize>,
        end: Option<usize>,
        image: Option<rune::InlineImage>,
    }
    let mut pending_images: Vec<PendingInlineImage> = inline_images
        .into_iter()
        .map(|(range, image)| PendingInlineImage {
            range,
            start: None,
            end: None,
            image: Some(image),
        })
        .collect();
    let mut pending_anchors: Vec<_> = inline_anchors
        .into_iter()
        .map(|(off, h, el)| (off, Some((h, el))))
        .collect();
    let mut glossary_hit_counter = 0_usize;
    let is_completed_task = is_live
        && matches!(
            leaf.containers.iter().rev().find_map(|c| match c {
                Container::ListItem { marker, .. } => Some(*marker),
                _ => None,
            }),
            Some(ListMarker::Task { checked: true, .. })
        );
    let host_box = sheet.block_for_leaf(&leaf.kind);
    let host_font_sz = host_box.font.size;
    let host_line_px = host_box.font.line_px();
    for run in &leaf.runs {
        if let Some((rep_range, slot)) = pending_inline.iter_mut().find(|(rep_range, _)| {
            rep_range.start <= run.range.start && run.range.end <= rep_range.end
        }) {
            if caret_at.is_none()
                && let Some(cb) = caret_buffer
                && cb >= rep_range.start
                && cb <= rep_range.end
            {
                caret_at = Some(content.len());
            }
            if let Some((w, h, baseline, mut el)) = slot.take() {
                let overlaps = |r: &Range<BufferOffset>| -> bool {
                    r.start < rep_range.end && r.end > rep_range.start
                };
                let tint = find_matches
                    .iter()
                    .find(|(mr, _)| overlaps(mr))
                    .map(|(_, active)| {
                        if *active {
                            theme.find_active
                        } else {
                            theme.find_match
                        }
                    })
                    .or_else(|| {
                        (preedit.is_none() && overlaps(selection)).then_some(theme.selection)
                    })
                    .or_else(|| {
                        agent_ranges
                            .iter()
                            .any(overlaps)
                            .then_some(theme.agent_highlight)
                    })
                    .or_else(|| {
                        leaf_diags
                            .iter()
                            .find(|(_, dr, _, _, _)| overlaps(dr))
                            .map(|(_, _, sev, _, _)| severity_color(*sev, theme).alpha(0.14))
                    });
                if let Some(bg_tint) = tint {
                    el = el.fill(bg_tint).radius(3.0);
                }
                inline_widgets.push((content.len(), w, h, baseline, el));
            }
            continue;
        }
        let start = content.len();
        let html_run_proj = inline_annotations
            .filter(|ann| !ann.replacements.is_empty())
            .and_then(|ann| RunProjection::build(&run.range, &run.text, start, &ann.replacements));
        let custom_hits = if html_run_proj.is_none()
            && crate::custom_syntax::run_supports_custom_inline(run.style)
            && let Some((compiled, protected)) = custom_inline_ctx
        {
            compiled.scan_inline(&run.text, run.range.start.get(), protected)
        } else {
            Vec::new()
        };
        let custom_run_map = if let Some(proj) = &html_run_proj {
            content.push_str(&proj.rendered_text);
            None
        } else if !custom_hits.is_empty()
            && let Some((compiled, _)) = custom_inline_ctx
        {
            let map = crate::custom_syntax::build_custom_inline_run_map(
                run.range.start,
                &run.text,
                start,
                compiled,
                &custom_hits,
            );
            let mut cursor = 0_usize;
            for hit in &custom_hits {
                if hit.full_range.start > cursor {
                    let seg_start = content.len();
                    content.push_str(&run.text[cursor..hit.full_range.start]);
                    let seg_end = content.len();
                    if seg_end > seg_start {
                        spans.push(run_span(
                            run,
                            seg_start..seg_end,
                            &leaf.kind,
                            theme,
                            sheet,
                            is_live,
                        ));
                    }
                }
                let span_start = content.len();
                if let Some(rule) = compiled.inline_rule(hit.rule_index) {
                    let resolved =
                        crate::layout_engine::ResolvedCustomInlineStyle::resolve(rule, theme);
                    if let Some(prefix) = resolved.icon_prefix.as_deref() {
                        content.push_str(prefix);
                    }
                    content.push_str(&hit.inner_text);
                    let span_end = content.len();
                    if span_end > span_start {
                        spans.push(run_span(
                            run,
                            span_start..span_end,
                            &leaf.kind,
                            theme,
                            sheet,
                            is_live,
                        ));
                        spans.push(crate::custom_syntax::build_custom_inline_span(
                            span_start..span_end,
                            &resolved,
                            host_font_sz,
                            host_line_px,
                        ));
                    }
                } else {
                    content.push_str(&hit.inner_text);
                }
                cursor = hit.full_range.end;
            }
            if cursor < run.text.len() {
                let seg_start = content.len();
                content.push_str(&run.text[cursor..]);
                let seg_end = content.len();
                if seg_end > seg_start {
                    spans.push(run_span(
                        run,
                        seg_start..seg_end,
                        &leaf.kind,
                        theme,
                        sheet,
                        is_live,
                    ));
                }
            }
            Some(map)
        } else {
            content.push_str(&run.text);
            None
        };
        let end = content.len();
        if end > start
            && let Some(slot) = pending_images
                .iter_mut()
                .find(|p| p.range.start <= run.range.start && run.range.end <= p.range.end)
        {
            if slot.start.is_none() {
                slot.start = Some(start);
            }
            slot.end = Some(end);
        }
        let map_buf_offset = |off: BufferOffset, buf: &str| -> usize {
            if let Some(proj) = &html_run_proj
                && let Some(at) = proj.map_source_offset(off, buf)
            {
                return at;
            }
            if let Some(map) = &custom_run_map
                && let Some(at) = map.map_source_offset(off, buf)
            {
                return at;
            }
            let delta = (off.get() - run.range.start.get()).min(end - start);
            let mut at = start + delta;
            while at > start && !buf.is_char_boundary(at) {
                at -= 1;
            }
            at
        };
        let map_buf_range = |range: &Range<BufferOffset>, buf: &str| -> Option<Range<usize>> {
            if let Some(proj) = &html_run_proj {
                return proj.map_source_range(range, buf);
            }
            if let Some(map) = &custom_run_map {
                return map.map_source_range(range, buf);
            }
            if range.start >= range.end {
                return None;
            }
            let ov_start = range.start.max(run.range.start);
            let ov_end = range.end.min(run.range.end);
            if ov_start < ov_end {
                let mut s = start + (ov_start.get() - run.range.start.get()).min(end - start);
                let mut e = start + (ov_end.get() - run.range.start.get()).min(end - start);
                while s > start && !buf.is_char_boundary(s) {
                    s -= 1;
                }
                while e > s && !buf.is_char_boundary(e) {
                    e -= 1;
                }
                if s < e && e <= end { Some(s..e) } else { None }
            } else {
                None
            }
        };
        for (anchor_off, slot) in &mut pending_anchors {
            if *anchor_off >= run.range.start
                && *anchor_off <= run.range.end
                && let Some((ah, ael)) = slot.take()
            {
                let at = map_buf_offset(*anchor_off, &content);
                inline_widgets.push((at, 0.0, ah, ah * 0.82, ael));
            }
        }
        if end > start {
            if custom_hits.is_empty() {
                let mut sp = run_span(run, start..end, &leaf.kind, theme, sheet, is_live);
                if is_completed_task && !run.style.contains(RunStyle::SYNTAX) {
                    sp = sp.color(theme.muted);
                }
                spans.push(sp);
            }
            if is_live
                && let Some(offset_pt) =
                    baseline_offset_for_style(run.style, host_font_sz, host_line_px)
            {
                baseline_offsets.push((start..end, offset_pt));
            }
            if is_live
                && let Some(ann) = inline_annotations
                && !ann.styles.is_empty()
            {
                let host_color = if is_completed_task {
                    theme.muted
                } else {
                    host_box.color
                };
                for st in &ann.styles {
                    if st.range.end <= run.range.start || st.range.start >= run.range.end {
                        continue;
                    }
                    if let Some(mapped) = map_buf_range(&st.range, &content) {
                        apply_safe_html_style(
                            st.kind,
                            mapped,
                            host_font_sz,
                            host_line_px,
                            host_color,
                            theme,
                            sheet,
                            &mut spans,
                            &mut baseline_offsets,
                            &mut span_boxes,
                        );
                    }
                }
            }
            if (run.style.contains(RunStyle::STRIKETHROUGH) || is_completed_task)
                && !run.style.contains(RunStyle::SYNTAX)
            {
                let sk_color = sheet.strikethrough.color.unwrap_or(theme.muted);
                strikes.push((start, end, Some(sk_color)));
            }
            if let Some((gl, doc_id, blk_idx, key_pfx, wkey)) = glossary_ctx {
                let skip_style = RunStyle::CODE
                    | RunStyle::MATH
                    | RunStyle::LINK
                    | RunStyle::IMAGE
                    | RunStyle::HTML
                    | RunStyle::SYNTAX
                    | RunStyle::FOOTNOTE_REF;
                if !run.style.intersects(skip_style) {
                    let mut push_glossary_hit =
                        |s_off: usize,
                         e_off: usize,
                         entry: &pica_markdown::GlossaryEntry,
                         alpha_mastered: f32,
                         alpha_active: f32| {
                            let underline_color = if entry.mastered {
                                theme.muted.alpha(alpha_mastered)
                            } else {
                                theme.accent.alpha(alpha_active)
                            };
                            spans.push(Span::new(s_off, e_off).underline(underline_color));
                            let anchor = format!(
                                "{key_pfx}glossary-term-b{blk_idx}-l{}-{glossary_hit_counter}",
                                leaf.index
                            );
                            glossary_hit_counter += 1;
                            let wkey_cb = wkey.to_owned();
                            let (tw, th, trigger) =
                                crate::definitions::glossary_trigger_widget::<WorkbenchState>(
                                    anchor,
                                    entry,
                                    host_font_sz,
                                    theme,
                                    move |s, pop, _| {
                                        open_definition_popover(s, &wkey_cb, doc_id, pop);
                                    },
                                );
                            inline_widgets.push((e_off, tw, th, th * 0.85, trigger));
                        };
                    if run.style.contains(RunStyle::TERM_REF) {
                        let canonical_term = gl
                            .term_ref_at(run.range.start)
                            .map_or(run.text.as_str(), |occ| occ.term.as_str());
                        let resolved = gl.lookup(canonical_term).map(|(_, e)| e.clone());
                        let fallback;
                        let entry = match resolved.as_ref() {
                            Some(found) => found,
                            None => {
                                fallback = pica_markdown::GlossaryEntry::simple(
                                    canonical_term.to_owned(),
                                    String::new(),
                                    pica_markdown::GlossarySource::Document,
                                    None,
                                );
                                &fallback
                            }
                        };
                        push_glossary_hit(start, end, entry, 0.45, 0.55);
                    } else {
                        for m in gl.find_term_matches(&run.text) {
                            let term_src = BufferOffset::new(run.range.start.get() + m.start)
                                ..BufferOffset::new(run.range.start.get() + m.end);
                            let Some(mapped) = map_buf_range(&term_src, &content) else {
                                continue;
                            };
                            push_glossary_hit(
                                mapped.start,
                                mapped.end,
                                &gl.entries[m.entry_index],
                                0.42,
                                0.52,
                            );
                        }
                    }
                }
            }
            if let Some(code_spans) = code_highlights {
                for (buf_range, color) in code_spans {
                    let ov_start = buf_range.start.max(run.range.start);
                    let ov_end = buf_range.end.min(run.range.end);
                    if ov_start < ov_end {
                        let s_off = start + (ov_start.get() - run.range.start.get());
                        let e_off = start + (ov_end.get() - run.range.start.get());
                        if e_off <= end {
                            spans.push(Span::new(s_off, e_off).color(*color).mono());
                        }
                    }
                }
            }
        }
        if caret_at.is_none()
            && let Some(cb) = caret_buffer
        {
            if cb >= run.range.start && cb <= run.range.end {
                caret_at = Some(map_buf_offset(cb, &content));
            } else if cb > run.range.end {
                fallback_caret_after = Some(end);
            } else if fallback_caret_before.is_none() {
                fallback_caret_before = Some(start);
            }
        }
        if preedit.is_none()
            && let Some(sel) = map_buf_range(selection, &content)
        {
            highlights.push((sel, theme.selection));
        }
        for (match_range, is_active) in find_matches {
            if let Some(m) = map_buf_range(match_range, &content) {
                highlights.push((
                    m,
                    if *is_active {
                        theme.find_active
                    } else {
                        theme.find_match
                    },
                ));
            }
        }
        for agent_range in agent_ranges {
            if let Some(a) = map_buf_range(agent_range, &content) {
                highlights.push((a, theme.agent_highlight));
            }
        }
        if is_live {
            for ch in comment_highlights {
                if let Some(cr) = map_buf_range(&ch.range, &content) {
                    let (ul_alpha, bg_alpha) = if ch.selected {
                        (0.90, if theme.dark { 0.24 } else { 0.18 })
                    } else if ch.resolved {
                        (0.30, if theme.dark { 0.06 } else { 0.05 })
                    } else {
                        (0.68, if theme.dark { 0.14 } else { 0.11 })
                    };
                    let tone = if ch.resolved {
                        theme.muted
                    } else {
                        theme.warning
                    };
                    spans.push(Span::new(cr.start, cr.end).underline(tone.alpha(ul_alpha)));
                    highlights.push((cr, tone.alpha(bg_alpha)));
                }
            }
        }
        for (_, diag_range, severity, _, _) in leaf_diags {
            if let Some(d) = map_buf_range(diag_range, &content) {
                let sev_color = severity_color(*severity, theme);
                spans.push(Span::new(d.start, d.end).underline(sev_color));
                highlights.push((d, sev_color.alpha(0.10)));
            }
        }
        if preedit.is_none() {
            for sd in spell_diags {
                let buf_range = BufferOffset::new(sd.range.start)..BufferOffset::new(sd.range.end);
                if let Some(mapped) = map_buf_range(&buf_range, &content) {
                    let color = match sd.kind {
                        pica_workbench::SpellDiagKind::Spelling => theme.error.alpha(0.86),
                        pica_workbench::SpellDiagKind::Grammar => theme.info.alpha(0.86),
                    };
                    text_decorations
                        .push(rune::TextDecoration::underline(mapped).wavy().color(color));
                }
            }
        }
    }
    if policy.is_read_only() {
        caret_at = None;
    } else if caret_buffer.is_some() && caret_at.is_none() {
        caret_at = fallback_caret_after
            .or(fallback_caret_before)
            .or(Some(content.len()));
    }
    let mut resolved_inline_images: Vec<(Range<usize>, rune::InlineImage)> = pending_images
        .into_iter()
        .filter_map(|p| {
            let (s, e, img) = (p.start?, p.end?, p.image?);
            (s < e
                && e <= content.len()
                && content.is_char_boundary(s)
                && content.is_char_boundary(e)
                && !content.as_bytes()[s..e].contains(&b'\n'))
            .then_some((s..e, img))
        })
        .collect();
    let preedit_start = caret_at.and_then(|at| {
        preedit.map(|text| {
            content.insert_str(at, text);
            at
        })
    });
    if let Some(start) = preedit_start {
        let len = preedit.map_or(0, str::len);
        shift_spans_and_strikes(&mut spans, &mut strikes, start, len);
        shift_highlights(&mut highlights, start, len);
        shift_ranged_items(&mut baseline_offsets, start, len);
        shift_ranged_items(&mut span_boxes, start, len);
        for (w_at, ..) in &mut inline_widgets {
            if *w_at > start {
                *w_at += len;
            }
        }
        for (img_range, _) in &mut resolved_inline_images {
            if img_range.start >= start {
                img_range.start += len;
                img_range.end += len;
            } else if img_range.end > start {
                img_range.end += len;
            }
        }
        let end = start + len;
        spans.push(
            Span::new(start, end)
                .color(theme.preedit)
                .underline(theme.preedit),
        );
    }
    inline_widgets.sort_by_key(|(at, ..)| *at);
    LeafDisplay {
        text: content,
        spans,
        strikes,
        text_decorations,
        baseline_offsets,
        span_boxes,
        caret_at,
        highlights,
        inline_widgets,
        inline_images: resolved_inline_images,
    }
}

/// Scans all CST `SyntaxKind::MathBlock` nodes in document order to compute
/// automatic equation numbers `(1)`, `(2)`, `(3)`..., honoring explicit
/// `\tag{...}` / `\tag*{...}` commands when present.
pub(super) fn collect_math_block_numbers(
    rope: &pica_buffer::Rope,
    syntax: &pica_markdown::SyntaxTree,
) -> std::collections::BTreeMap<usize, String> {
    let mut map = std::collections::BTreeMap::new();
    let mut next_num: usize = 1;
    let mut stack = vec![syntax.root()];
    while let Some(node) = stack.pop() {
        if node.kind() == pica_markdown::SyntaxKind::MathBlock {
            let raw = rope.slice(node.range());
            let label = if let Some(explicit) = extract_latex_tag(raw.as_ref()) {
                explicit
            } else {
                let num = format!("({next_num})");
                next_num += 1;
                num
            };
            map.insert(node.range().start.get(), label);
            continue;
        }
        if !matches!(
            node.kind(),
            pica_markdown::SyntaxKind::Document
                | pica_markdown::SyntaxKind::BlockQuote
                | pica_markdown::SyntaxKind::Callout
                | pica_markdown::SyntaxKind::List
                | pica_markdown::SyntaxKind::ListItem
                | pica_markdown::SyntaxKind::FootnoteDefinition
        ) {
            continue;
        }
        let children: Vec<_> = node.children().collect();
        for child in children.into_iter().rev() {
            if let pica_markdown::RedElement::Node(child_node) = child {
                stack.push(child_node);
            }
        }
    }
    map
}

pub(super) use crate::rich_islands::math::extract_latex_tag;

/// Formats right-aligned tabular line numbers for a code block or Source leaf.
#[allow(clippy::too_many_arguments)]
pub(super) fn build_line_numbers_column(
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

pub(super) struct CodeBlockOverlayCtx {
    pub doc_id: DocumentId,
    pub fold_key: Option<String>,
    pub code_wrap: bool,
    pub folded: bool,
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub(super) fn leaf_element(
    key_prefix: &str,
    block_index: usize,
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
    code_copy: Option<(DocumentId, String, bool)>,
    code_lang_picker: Option<(DocumentId, usize, String)>,
    code_overlay: Option<CodeBlockOverlayCtx>,
    source_start_line: Option<usize>,
    user_sans_family: Option<&str>,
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
        crate::document::indexed_leaf_key(block_index, leaf.index)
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
    let mut element = text(content)
        .key(leaf_k.clone())
        .label(label)
        .font(font)
        .color(text_color)
        .w_full()
        .min_h(font.line_px())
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
        let (slot, bar) =
            caret_slot_with_offset(theme, font, blink_on, &live_fill, onscreen, offset_xy);
        element = element.inline(visual_at, slot, bar);
    }
    for (range, color) in highlights {
        element = element.text_highlight(TextHighlight::new(range, color));
    }

    let mut out = if is_live && let LeafKind::CodeBlock { language } = &leaf.kind {
        let cb = sheet.code_block;
        let mut card = col()
            .w_full()
            .radius(cb.radius)
            .clip_rounded(cb.radius)
            .fill(cb.background.unwrap_or(theme.sunken))
            .border(1.0, cb.accent_color);
        let lang_label = language
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("code");
        let card_bg = cb.background.unwrap_or(theme.sunken);
        let lang_widget = if let Some((doc_id, rel_off, cur_lang)) = code_lang_picker
            && let Some(wkey) = window_key
        {
            let btn_key = format!("{key_prefix}code-lang-btn-b{block_index}-{}", leaf.index);
            let anchor_cb = btn_key.clone();
            let wkey_cb = wkey.to_owned();
            let cur_lang_cb = cur_lang.clone();
            let display_lang = if cur_lang.trim().is_empty() {
                crate::i18n::tr("code.language_plain")
            } else {
                cur_lang
            };
            button_base(btn_key, crate::i18n::tr("code.change_language"), theme)
                .preserve_focus_on_press(true)
                .h(20.0)
                .px(6.0)
                .gap(4.0)
                .items_center()
                .radius(4.0)
                .on_press(move |s: &mut WorkbenchState, tx: &mut rune::Tx| {
                    if let Some(w) = s.windows.get_mut(&wkey_cb) {
                        let already_open = w
                            .sub
                            .code_lang_popover
                            .as_ref()
                            .is_some_and(|p| p.anchor_key == anchor_cb);
                        if already_open {
                            w.sub.code_lang_popover = None;
                        } else {
                            w.sub.code_lang_popover =
                                Some(crate::workbench_host::CodeLanguagePopover {
                                    doc_id,
                                    block_index,
                                    rel_offset: rel_off,
                                    anchor_key: anchor_cb.clone(),
                                    current_language: cur_lang_cb.clone(),
                                    filter: rune::TextEdit::default(),
                                });
                            tx.focus("code-lang-filter-input", false);
                        }
                    }
                })
                .child(
                    text(display_lang)
                        .font(theme.mono_sm)
                        .color(theme.muted)
                        .a11y_hidden(),
                )
                .child(
                    text("▾")
                        .font(theme.micro)
                        .color(theme.muted.alpha(0.75))
                        .a11y_hidden(),
                )
        } else {
            text(lang_label.to_owned())
                .font(theme.mono_sm)
                .color(theme.muted)
                .truncate()
        };
        let mut header = row()
            .w_full()
            .min_w(0.0)
            .gap(6.0)
            .px(cb.padding_x)
            .py(5.0)
            .items_center()
            .justify_between()
            .fill(card_bg)
            .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.4))
            .child(lang_widget.min_w(0.0).shrink());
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
        let mut header_trailing = row().shrink_by(0.0).items_center().gap(4.0);
        if let Some(ov) = &code_overlay
            && let Some(wkey) = window_key
        {
            let wrap_label = if ov.code_wrap {
                crate::i18n::tr("code.nowrap")
            } else {
                crate::i18n::tr("code.wrap")
            };
            let wkey_w = wkey.to_owned();
            let doc_id_w = ov.doc_id;
            let fk_w = ov.fold_key.clone();
            let next_wrap = !ov.code_wrap;
            let wrap_btn = button_base(
                format!("{key_prefix}code-wrap-btn-b{block_index}"),
                wrap_label.clone(),
                theme,
            )
            .preserve_focus_on_press(true)
            .h(20.0)
            .px(6.0)
            .items_center()
            .radius(4.0)
            .fill(if ov.code_wrap {
                theme.accent.alpha(if theme.dark { 0.22 } else { 0.14 })
            } else {
                Color::TRANSPARENT
            })
            .on_press(move |s: &mut WorkbenchState, _: &mut rune::Tx| {
                if !persist_block_overlay(
                    s,
                    &wkey_w,
                    doc_id_w,
                    fk_w.as_deref(),
                    Some(next_wrap),
                    None,
                ) {
                    s.with_window_mut(&wkey_w, |w| {
                        let pair = (doc_id_w, block_index);
                        if !w.sub.ephemeral_code_wrap.remove(&pair) {
                            w.sub.ephemeral_code_wrap.insert(pair);
                        }
                    });
                }
            })
            .child(
                text(wrap_label)
                    .font(if ov.code_wrap {
                        theme.caption_strong
                    } else {
                        theme.micro
                    })
                    .color(if ov.code_wrap {
                        theme.accent
                    } else {
                        theme.muted
                    })
                    .a11y_hidden(),
            );
            header_trailing = header_trailing.child(wrap_btn);

            let fold_label = if ov.folded {
                crate::i18n::tr("code.unfold")
            } else {
                crate::i18n::tr("code.fold")
            };
            let wkey_f = wkey.to_owned();
            let doc_id_f = ov.doc_id;
            let fk_f = ov.fold_key.clone();
            let next_fold = !ov.folded;
            let fold_btn = button_base(
                format!("{key_prefix}code-fold-btn-b{block_index}"),
                fold_label.clone(),
                theme,
            )
            .preserve_focus_on_press(true)
            .h(20.0)
            .px(6.0)
            .items_center()
            .radius(4.0)
            .fill(if ov.folded {
                theme.accent.alpha(if theme.dark { 0.22 } else { 0.14 })
            } else {
                Color::TRANSPARENT
            })
            .on_press(move |s: &mut WorkbenchState, _: &mut rune::Tx| {
                if !persist_block_overlay(
                    s,
                    &wkey_f,
                    doc_id_f,
                    fk_f.as_deref(),
                    None,
                    Some(next_fold),
                ) {
                    s.with_window_mut(&wkey_f, |w| {
                        let pair = (doc_id_f, block_index);
                        if !w.sub.ephemeral_folded_code.remove(&pair) {
                            w.sub.ephemeral_folded_code.insert(pair);
                        }
                    });
                }
            })
            .child(
                text(fold_label)
                    .font(if ov.folded {
                        theme.caption_strong
                    } else {
                        theme.micro
                    })
                    .color(if ov.folded { theme.accent } else { theme.muted })
                    .a11y_hidden(),
            );
            header_trailing = header_trailing.child(fold_btn);
        }
        if let Some((doc_id, copy_body, is_copied)) = code_copy {
            let copy_label = if is_copied {
                crate::i18n::tr("editor.copied_code")
            } else {
                crate::i18n::tr("editor.copy_code")
            };
            let copy_btn = button_base(
                format!("{key_prefix}code-copy-btn-b{block_index}"),
                copy_label.clone(),
                theme,
            )
            .preserve_focus_on_press(true)
            .h(20.0)
            .px(7.0)
            .items_center()
            .radius(4.0)
            .fill(if is_copied {
                theme.accent.alpha(if theme.dark { 0.22 } else { 0.14 })
            } else {
                Color::TRANSPARENT
            })
            .on_press(move |s: &mut WorkbenchState, tx: &mut rune::Tx| {
                tx.copy(copy_body.clone());
                let until = tx.clock() + 1.6;
                let wkey = WorkbenchState::event_key(tx).to_owned();
                if let Some(w) = s.windows.get_mut(&wkey) {
                    w.copied_code_block = Some((doc_id, block_index, until));
                }
                tx.wake_at(until);
            })
            .child(
                text(copy_label)
                    .font(if is_copied {
                        theme.caption_strong
                    } else {
                        theme.micro
                    })
                    .color(if is_copied { theme.accent } else { theme.muted })
                    .a11y_hidden(),
            );
            header_trailing = header_trailing.child(copy_btn);
        }
        header = header.child(header_trailing);
        card = card.child(header);
        if code_folded {
            let summary_text =
                crate::i18n::tr_fmt!("code.folded_lines", count => content_line_count);
            let mut summary = row()
                .key(format!("{key_prefix}code-folded-summary-b{block_index}"))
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
                let doc_id_u = ov.doc_id;
                let fk_u = ov.fold_key.clone();
                summary = summary.focusable(true).on_press(
                    move |s: &mut WorkbenchState, _: &mut rune::Tx| {
                        if !persist_block_overlay(
                            s,
                            &wkey_u,
                            doc_id_u,
                            fk_u.as_deref(),
                            None,
                            Some(false),
                        ) {
                            s.with_window_mut(&wkey_u, |w| {
                                w.sub.ephemeral_folded_code.remove(&(doc_id_u, block_index));
                            });
                        }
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
            let body = row().w_full().min_w(0.0).child(gutter).child(code_body);
            card.child(body)
        }
    } else if is_live && let LeafKind::Heading { level } = leaf.kind {
        let hb = sheet.heading(level);
        let clamped_level = level.clamp(1, 6);
        let level_label = format!("H{clamped_level}");
        let badge_h = 16.0_f32;
        let top_pad = ((hb.font.line_px() - badge_h) * 0.5).max(0.0);
        let (badge_fill, badge_border, badge_ink) =
            theme.heading_badge_colors(clamped_level, leaf_revealed);
        let mut badge_pill = row()
            .key(format!("heading-level-{block_index}-{}", leaf.index))
            .role("note")
            .label(format!("Heading level {clamped_level}"))
            .w(24.0)
            .h(badge_h)
            .center()
            .radius(4.0)
            .fill(badge_fill)
            .border(1.0, badge_border)
            .child(
                text(level_label)
                    .font(theme.mono_xs)
                    .color(badge_ink)
                    .a11y_hidden(),
            );
        if let Some(wkey) = window_key {
            let wkey_cb = wkey.to_owned();
            let rel_off = leaf
                .content_range
                .start
                .get()
                .saturating_sub(block_start.get());
            badge_pill = badge_pill
                .cursor(Cursor::Pointer)
                .hover(theme.hover)
                .on_press(move |s: &mut WorkbenchState, tx: &mut rune::Tx| {
                    use crate::state::WindowHost as _;
                    let _ = s.route(&wkey_cb, |w| {
                        if let Some(at) = resolve_block_offset(w, block_index, rel_off) {
                            w.select_buffer_range(at..at, false);
                        }
                    });
                    tx.focus(EDITOR_KEY, false);
                });
        }
        let heading_row = row()
            .w_full()
            .min_w(0.0)
            .items_start()
            .gap(8.0)
            .child(col().pt(top_pad).shrink_by(0.0).child(badge_pill))
            .child(col().grow(1.0).min_w(0.0).child(element));
        let mut box_el = col()
            .key(format!("heading-frame-{block_index}-{}", leaf.index))
            .w_full()
            .min_w(0.0);
        if hb.padding_x > 0.0 {
            box_el = box_el.px(hb.padding_x);
        }
        if hb.padding_y > 0.0 {
            box_el = box_el.py(hb.padding_y);
        } else if hb.border_bottom > 0.0 {
            box_el = box_el.pb(8.0);
        }
        if let Some(bg) = hb.background {
            box_el = box_el.fill(bg).radius(hb.radius);
        }
        if hb.border_left > 0.0 || hb.border_bottom > 0.0 {
            box_el = box_el.border_sides(
                [0.0, 0.0, hb.border_bottom, hb.border_left],
                hb.accent_color,
            );
        }
        box_el.child(heading_row)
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
            .map(|n| n.to_string())
            .collect();
        let gutter_color = if caret_at.is_some() {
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
            .w_full()
            .min_w(0.0)
            .gap(12.0)
            .child(gutter)
            .child(source_body)
    } else {
        element
    };
    if !leaf_diags.is_empty()
        && let Some(wkey) = window_key
    {
        let mut diag_row = row()
            .w_full()
            .min_w(0.0)
            .justify_start()
            .flex_wrap()
            .gap(6.0)
            .items_center()
            .pt(3.0);
        for &(diag_idx, ref _diag_range, severity, code, ref msg) in leaf_diags {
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

/// Builds a zero-advance keyed inline slot and an unclipped pinned 2 pt caret bar.
///
/// The inline box reserves `0.0` horizontal width and `font.size` height centered
/// on the glyph metrics (`InlineAlign::TextCenter`), so mounting or moving the
/// caret never shifts glyphs horizontally or expands line height. Blinking drives
/// `live_fill` (`theme.accent` ↔ `Color::TRANSPARENT`) directly without rebuilding
/// `view()`, and `on_visible_any` pauses offscreen blink wakeups.
pub(crate) fn caret_slot(
    theme: WorkbenchTheme,
    font: TextStyle,
    blink_on: bool,
    live_fill: &rune::Live<Color>,
    onscreen: std::rc::Rc<std::cell::Cell<bool>>,
) -> (InlineBox, El) {
    caret_slot_with_offset(theme, font, blink_on, live_fill, onscreen, [0.0, 0.0])
}

pub(crate) fn caret_slot_with_offset(
    theme: WorkbenchTheme,
    font: TextStyle,
    blink_on: bool,
    live_fill: &rune::Live<Color>,
    onscreen: std::rc::Rc<std::cell::Cell<bool>>,
    offset_xy: [f32; 2],
) -> (InlineBox, El) {
    let slot_h = font.size.max(1.0);
    let caret_h = (font.size * 1.2).min(font.line_px()).max(slot_h);
    let top_offset = -((caret_h - slot_h) * 0.5) + offset_xy[1];
    let fill = if blink_on {
        theme.accent
    } else {
        Color::TRANSPARENT
    };
    let slot = InlineBox::new(0.0, slot_h).align(InlineAlign::TextCenter);
    let bar = el()
        .key(EDITOR_CARET)
        .no_scroll_anchor()
        .motion(rune::Spring::NONE)
        .size(2.0, caret_h)
        .pin(Some(offset_xy[0]), Some(top_offset), None, None)
        .radius(1.0)
        .fill(fill)
        .live_fill(live_fill)
        .on_visible_any(move |visible, tx| {
            onscreen.set(visible);
            tx.live_only();
        })
        .ime_cursor()
        .a11y_hidden();
    let wrapper = el()
        .key("editor-caret-slot")
        .no_scroll_anchor()
        .motion(rune::Spring::NONE)
        .size(0.0, slot_h)
        .child(bar)
        .a11y_hidden();
    (slot, wrapper)
}

pub(crate) fn leaf_font(
    leaf: &LeafSnapshot,
    is_live: bool,
    in_quote: bool,
    theme: WorkbenchTheme,
    sheet: &DocumentStyleSheet,
) -> TextStyle {
    if !is_live {
        return theme.source;
    }
    match leaf.kind {
        LeafKind::Heading { level } => sheet.heading(level).font,
        LeafKind::CodeBlock { .. } | LeafKind::Frontmatter | LeafKind::HtmlBlock => {
            sheet.code_block.font
        }
        LeafKind::Paragraph if in_quote => sheet.quote.font,
        _ => sheet.paragraph.font,
    }
}

pub(super) fn run_span(
    run: &TextRun,
    range: Range<usize>,
    kind: &LeafKind,
    theme: WorkbenchTheme,
    sheet: &DocumentStyleSheet,
    is_live: bool,
) -> Span {
    let host_box = sheet.block_for_leaf(kind);
    let host_size = if is_live {
        host_box.font.size
    } else {
        theme.source.size
    };
    let host_lh = if is_live {
        host_box.font.line_px()
    } else {
        theme.source.line_px()
    };
    styled_run_span(
        run.style,
        Some(run.class),
        range,
        host_size,
        host_lh,
        matches!(kind, LeafKind::Heading { .. }),
        matches!(kind, LeafKind::CodeBlock { .. }),
        theme,
        sheet,
        is_live,
    )
    .0
}

/// Canonical `RunStyle -> Span` projection shared across live document leaves
/// (`view/leaves.rs`), interactive 2D GFM tables (`rich_islands/table.rs`), and
/// rich definition popovers (`definitions.rs`).
///
/// Returns `(span, strike_color, baseline_offset)` where `strike_color` is
/// `Some(color)` when the run should also register a Rune strikethrough range,
/// and `baseline_offset` is `Some(points)` when the run should shift its
/// vertical baseline (`^sup^` raised positive, `~sub~` lowered negative).
#[allow(clippy::too_many_arguments)]
#[must_use]
pub(crate) fn styled_run_span(
    style: RunStyle,
    class: Option<TokenClass>,
    range: Range<usize>,
    host_size: f32,
    host_lh: f32,
    is_heading: bool,
    is_code_block: bool,
    theme: WorkbenchTheme,
    sheet: &DocumentStyleSheet,
    is_live: bool,
) -> (Span, Option<Color>, Option<f32>) {
    let mut span = Span::new(range.start, range.end);
    let is_syntax = style.contains(RunStyle::SYNTAX);

    if style.contains(RunStyle::STRONG) && !is_syntax {
        let st = sheet.strong;
        if is_live {
            span = st.apply_to_span(
                span.weight(st.weight.unwrap_or(680.0)),
                host_size,
                Some(theme.ink),
                st.safe_radius(host_lh),
            );
        } else {
            span = span.weight(st.weight.unwrap_or(680.0));
        }
    } else if is_heading {
        span = span.bold();
    }

    if style.contains(RunStyle::EMPHASIS) && !is_syntax {
        let em = sheet.emphasis;
        if is_live {
            span = em.apply_to_span(span, host_size, None, em.safe_radius(host_lh));
        } else if em.italic {
            span = span.italic();
        }
    } else if style.contains(RunStyle::EMPHASIS) {
        span = span.italic();
    }

    if style.contains(RunStyle::CODE)
        || style.contains(RunStyle::MATH)
        || style.contains(RunStyle::HTML)
    {
        span = span.mono();
        if is_live && !is_code_block && style.contains(RunStyle::CODE) && !is_syntax {
            let ic = sheet.inline_code;
            span = ic.apply_to_span(
                span.size(ic.resolved_size(host_size)),
                host_size,
                None,
                ic.safe_radius(host_lh),
            );
        }
    }
    if style.contains(RunStyle::FOOTNOTE_REF) && !is_syntax {
        span = span
            .size((host_size * 0.80).max(10.0))
            .weight(600.0)
            .color(theme.accent);
        if is_live {
            span = span.bg(theme.accent.alpha(0.12), 2.0);
        }
    } else if (style.contains(RunStyle::SUPERSCRIPT) || style.contains(RunStyle::SUBSCRIPT))
        && !is_syntax
    {
        span = span.size(script_font_size(host_size));
    }
    if style.contains(RunStyle::LINK) {
        let lk = sheet.link;
        let lk_color = lk.color.unwrap_or(theme.accent);
        span = span.color(lk_color);
        if lk.underline {
            span = span.underline(lk_color);
        }
        if let Some(bg) = lk.background {
            span = span.bg(bg, lk.safe_radius(host_lh));
        }
    } else if !style.contains(RunStyle::FOOTNOTE_REF)
        && let Some(token_class) = class
    {
        let color = match token_class {
            TokenClass::Text | TokenClass::Heading | TokenClass::Table | TokenClass::Code => None,
            TokenClass::Marker | TokenClass::Delimiter | TokenClass::LinkTarget => {
                Some(theme.muted)
            }
            TokenClass::Math | TokenClass::Link => Some(theme.accent),
            TokenClass::Frontmatter | TokenClass::Html => Some(theme.preedit),
        };
        if let Some(color) = color {
            span = span.color(color);
        }
    }
    let mut strike = None;
    if style.contains(RunStyle::STRIKETHROUGH) && !is_syntax {
        let sk_color = sheet.strikethrough.color.unwrap_or(theme.muted);
        span = span.color(sk_color);
        strike = Some(sk_color);
    }
    if style.contains(RunStyle::HIGHLIGHT) && !is_syntax {
        let hl = sheet.highlight;
        if is_live {
            span = hl.apply_to_span(span, host_size, Some(theme.ink), hl.safe_radius(host_lh));
        } else if let Some(bg) = hl.background {
            span = span.bg(bg.alpha(0.55), 2.0);
        }
    }
    if is_syntax {
        span = span.color(theme.muted);
    }
    let baseline = if is_live {
        baseline_offset_for_style(style, host_size, host_lh)
    } else {
        None
    };
    (span, strike, baseline)
}
