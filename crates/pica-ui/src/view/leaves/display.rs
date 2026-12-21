//! Inline leaf text projection (`leaf_display`) and document-order math equation numbering.

use std::collections::BTreeMap;
use std::ops::Range;

use pica_buffer::{BufferOffset, TextSource as _};
use pica_editor::{Container, FindHighlights, ListMarker, ProjectionPolicy, RunStyle};
use pica_workspace::DocumentId;
use rune::{Color, El, Span};

use super::styling::run_span;
use crate::document::LeafSnapshot;
use crate::editor_decorations::severity_color;
use crate::layout_engine::DocumentStyleSheet;
use crate::rich_islands::math::extract_latex_tag;
use crate::state::WorkbenchState;
use crate::theme::WorkbenchTheme;
use crate::view::LeafDisplay;
use crate::view::blocks::{shift_highlights, shift_spans_and_strikes};
use crate::view::document::open_definition_popover;
use crate::view::inline_html::{
    InlineRichAnnotations, RunProjection, apply_safe_html_style, baseline_offset_for_style,
    shift_ranged_items,
};

#[allow(clippy::too_many_arguments)]
pub(in crate::view) fn leaf_display(
    leaf: &LeafSnapshot,
    caret_buffer: Option<BufferOffset>,
    policy: ProjectionPolicy,
    selection: &Range<BufferOffset>,
    find_matches: &FindHighlights,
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
    preedit: Option<crate::input_modality::PreeditDisplay<'_>>,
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
    let mut marked_visual: Option<Range<usize>> = None;
    let mut fallback_caret_after: Option<usize> = None;
    let mut fallback_caret_before: Option<usize> = None;
    let mut highlights: Vec<(Range<usize>, Color)> = Vec::new();
    let mut selection_mark = None;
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
                    .paint_ranges(rep_range)
                    .map(|(_, active)| active)
                    .reduce(|a, b| a || b)
                    .map(|active| {
                        if active {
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
                            let underline_color = theme.muted.alpha(if entry.mastered {
                                alpha_mastered
                            } else {
                                alpha_active
                            });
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
        if let Some(sel) = map_buf_range(selection, &content) {
            if preedit.is_some() {
                marked_visual = Some(match marked_visual {
                    Some(prev) => prev.start.min(sel.start)..prev.end.max(sel.end),
                    None => sel,
                });
            } else {
                if run.range.contains(&selection.start) {
                    selection_mark = Some(highlights.len());
                }
                highlights.push((sel, theme.selection));
            }
        }
        for (match_range, is_active) in find_matches.paint_ranges(&run.range) {
            if let Some(m) = map_buf_range(&match_range, &content) {
                highlights.push((
                    m,
                    if is_active {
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
                        pica_workbench::SpellDiagKind::Grammar => theme.accent.alpha(0.75),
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
    let preedit_splice = caret_at.and_then(|at| {
        preedit.map(|pre| {
            let (start, removed) = match marked_visual {
                Some(r)
                    if r.start < r.end
                        && r.end <= content.len()
                        && content.is_char_boundary(r.start)
                        && content.is_char_boundary(r.end) =>
                {
                    content.replace_range(r.clone(), pre.text);
                    (r.start, r.end - r.start)
                }
                _ => {
                    content.insert_str(at, pre.text);
                    (at, 0)
                }
            };
            (start, removed, pre)
        })
    });
    if let Some((start, removed, pre)) = preedit_splice {
        let len = pre.text.len();
        if removed > 0 {
            let old_end = start + removed;
            let remap = |off: usize| -> usize {
                if off <= start {
                    off
                } else if off < old_end {
                    start + len
                } else {
                    off - removed + len
                }
            };
            fn remap_ranged<T>(items: &mut Vec<(Range<usize>, T)>, f: impl Fn(usize) -> usize) {
                items.retain_mut(|(r, _)| {
                    r.start = f(r.start);
                    r.end = f(r.end);
                    r.start < r.end
                });
            }
            spans.retain_mut(|s| {
                s.start = remap(s.start as usize) as u32;
                s.end = remap(s.end as usize) as u32;
                s.start < s.end
            });
            strikes.retain_mut(|(s, e, _)| {
                *s = remap(*s);
                *e = remap(*e);
                *s < *e
            });
            remap_ranged(&mut highlights, remap);
            remap_ranged(&mut baseline_offsets, remap);
            remap_ranged(&mut span_boxes, remap);
            remap_ranged(&mut resolved_inline_images, remap);
            for (w_at, ..) in &mut inline_widgets {
                if *w_at > start {
                    *w_at = remap(*w_at);
                }
            }
        } else {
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
        }
        pre.push_styled_spans(start, theme, &mut spans, &mut highlights);
        caret_at = Some(start + pre.caret_byte());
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
        selection_mark,
        inline_widgets,
        inline_images: resolved_inline_images,
    }
}

/// Scans all CST `SyntaxKind::MathBlock` nodes in document order to compute
/// automatic equation numbers `(1)`, `(2)`, `(3)`..., honoring explicit
/// `\tag{...}` / `\tag*{...}` commands when present.
pub(in crate::view) fn collect_math_block_numbers(
    rope: &pica_buffer::Rope,
    syntax: &pica_markdown::SyntaxTree,
) -> BTreeMap<usize, String> {
    let mut map = BTreeMap::new();
    let mut next_num: usize = 1;
    if !syntax.dialect().math
        || (rope.find_literal("$$").is_none() && rope.find_literal("\\[").is_none())
    {
        return map;
    }
    let root = syntax.root();
    let mut blocks = root.child_nodes();
    let mut stack = Vec::new();
    while let Some(node) = stack.pop().or_else(|| blocks.next()) {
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
        let first = stack.len();
        stack.extend(node.child_nodes());
        stack[first..].reverse();
    }
    map
}
