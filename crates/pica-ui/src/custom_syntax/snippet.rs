//! Markdown snippet rendering used inside custom syntax block containers
//! (`:::card`, `:::fold`, `:::proof`, `:::columns`) and `<details>` bodies.

use std::ops::Range;
use std::rc::Rc;

use pica_buffer::{BufferOffset, Rope, TextSource as _};
use pica_editor::{
    Container, LeafKind, ListMarker, ProjectionPolicy, RunStyle, ViewportProjection,
};
use pica_markdown::{CompiledSyntaxRules, DialectFlags, SyntaxTree};
use rune::{Color, El, InlineBox, Span, TextStyle, Tx, col, el, row, text};

use crate::layout_engine::{DocumentStyleSheet, ResolvedCustomInlineStyle};
use crate::rich_islands::math::{
    MathStore, block_math_body_text, block_math_element_styled_numbered,
    inline_math_box_sized_mode, inline_math_spans,
};
use crate::theme::WorkbenchTheme;

use super::{build_custom_inline_span, run_supports_custom_inline};

/// Shared callback signature for `Cmd/Ctrl+Click` link following inside
/// rendered Markdown snippets and custom syntax cards.
pub(crate) type FollowLinkCallback<S> = Rc<dyn Fn(&mut S, &str, &mut Tx)>;

type PendingMathSpan = (Range<BufferOffset>, Option<(f32, f32, f32, El)>);

/// Renders a Markdown snippet (body of `:::card`/`:::fold`/`:::columns` or `<details>`)
/// using Pica's single `SyntaxTree` + `ViewportProjection(Reading)` + `present_block`
/// pipeline, layering standard Markdown (headings, bold/italic/code/strike/highlight,
/// superscript/subscript baseline offsets, links with `Cmd/Ctrl+Click`, bullet/ordered/task
/// lists, blockquotes, code blocks, thematic breaks, RaTeX math, decoded HTML entities,
/// and safe inline HTML) with optional compiled custom inline syntax rules.
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub(crate) fn render_markdown_snippet<S: 'static>(
    raw: &str,
    compiled: Option<&CompiledSyntaxRules>,
    base_font: TextStyle,
    base_color: Color,
    theme: WorkbenchTheme,
    sheet: &DocumentStyleSheet,
    math: Option<(&MathStore, f32)>,
    on_follow_link: Option<FollowLinkCallback<S>>,
) -> El {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return el().w_full().h(0.0);
    }
    let rope = Rope::from(trimmed);
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
    let vp = ViewportProjection::new(&rope, &tree, ProjectionPolicy::Reading, &[], None);
    let protected = compiled
        .filter(|c| !c.inline_rules().is_empty())
        .map(|_| pica_markdown::collect_protected_ranges(&tree, &rope))
        .unwrap_or_default();

    let mut stack = col().w_full().min_w(0.0).gap(6.0);
    let block_count = tree.top_level_count();
    let mut rendered_any = false;

    for blk_idx in 0..block_count {
        let Some(block) = pica_editor::present_block(&rope, &tree, &vp, blk_idx) else {
            continue;
        };
        for leaf in &block.leaves {
            if matches!(leaf.kind, LeafKind::Blank) {
                continue;
            }
            if matches!(leaf.kind, LeafKind::Definition | LeafKind::HtmlBlock)
                && leaf.runs.is_empty()
            {
                continue;
            }
            let leaf_el = if matches!(leaf.kind, LeafKind::ThematicBreak) {
                el().w_full().h(1.0).my(4.0).fill(theme.rule.alpha(0.75))
            } else if matches!(leaf.kind, LeafKind::MathBlock) {
                let body = block_math_body_text(&rope, &leaf.runs).unwrap_or_default();
                if let Some((store, scale)) = math
                    && !body.trim().is_empty()
                {
                    block_math_element_styled_numbered(
                        store,
                        body.trim(),
                        theme,
                        sheet,
                        scale,
                        None,
                        None,
                        None,
                    )
                } else {
                    text(body)
                        .w_full()
                        .min_w(0.0)
                        .font(sheet.code_block.font)
                        .color(theme.accent)
                        .wrap_anywhere()
                }
            } else if matches!(leaf.kind, LeafKind::CodeBlock { .. }) {
                let mut code_text = String::new();
                for r in &leaf.runs {
                    if !r.style.contains(RunStyle::SYNTAX) {
                        code_text.push_str(&rope.slice(r.range.clone()));
                    }
                }
                col()
                    .w_full()
                    .min_w(0.0)
                    .px(10.0)
                    .py(7.0)
                    .radius(sheet.code_block.radius)
                    .fill(sheet.code_block.background.unwrap_or(theme.sunken))
                    .child(
                        text(code_text.trim_end_matches(['\r', '\n']).to_owned())
                            .w_full()
                            .min_w(0.0)
                            .font(sheet.code_block.font)
                            .color(sheet.code_block.color)
                            .wrap_anywhere(),
                    )
            } else {
                render_snippet_leaf::<S>(
                    &rope,
                    &tree,
                    blk_idx,
                    leaf,
                    compiled,
                    &protected,
                    base_font,
                    base_color,
                    theme,
                    sheet,
                    math,
                    on_follow_link.clone(),
                )
            };

            let wrapped = wrap_snippet_containers(leaf, leaf_el, base_font, theme);
            stack = stack.child(wrapped);
            rendered_any = true;
        }
    }

    if !rendered_any {
        return text(trimmed.to_owned())
            .w_full()
            .min_w(0.0)
            .font(base_font)
            .color(base_color)
            .wrap_anywhere();
    }
    stack
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn render_snippet_leaf<S: 'static>(
    rope: &Rope,
    tree: &SyntaxTree,
    block_index: usize,
    leaf: &pica_editor::Leaf,
    compiled: Option<&CompiledSyntaxRules>,
    protected: &[Range<usize>],
    base_font: TextStyle,
    base_color: Color,
    theme: WorkbenchTheme,
    sheet: &DocumentStyleSheet,
    math: Option<(&MathStore, f32)>,
    on_follow_link: Option<FollowLinkCallback<S>>,
) -> El {
    let font = match leaf.kind {
        LeafKind::Heading { level } => {
            let scale = match level {
                1 => 1.28,
                2 => 1.18,
                3 => 1.10,
                _ => 1.04,
            };
            TextStyle::new((base_font.size * scale).round(), 650.0)
                .lh(((base_font.size * scale) * 1.38).round())
        }
        _ => base_font,
    };
    let host_size = font.size;
    let host_lh = font.line_px();
    let is_heading = matches!(leaf.kind, LeafKind::Heading { .. });
    let is_completed_task = matches!(
        leaf.containers.iter().rev().find_map(|c| match c {
            Container::ListItem { marker, .. } => Some(*marker),
            _ => None,
        }),
        Some(ListMarker::Task { checked: true, .. })
    );

    let annotations = crate::view::collect_inline_rich_annotations(
        tree,
        rope,
        block_index,
        &leaf.range,
        &[],
        true,
    );
    let mut pending_math: Vec<PendingMathSpan> = if let Some((store, scale)) = math {
        inline_math_spans(rope, &leaf.runs)
            .into_iter()
            .filter_map(|sp| {
                let body = rope.slice(sp.body).to_string();
                let box_el = inline_math_box_sized_mode(
                    store, &body, sp.display, host_size, base_color, scale, true,
                )?;
                Some((sp.range, Some(box_el)))
            })
            .collect()
    } else {
        Vec::new()
    };

    let mut content = String::new();
    let mut spans: Vec<Span> = Vec::new();
    let mut strikes: Vec<(usize, usize, Option<Color>)> = Vec::new();
    let mut baseline_offsets: Vec<(Range<usize>, f32)> = Vec::new();
    let mut span_boxes: Vec<(Range<usize>, rune::SpanBox)> = Vec::new();
    let mut inline_widgets: Vec<(usize, f32, f32, f32, El)> = Vec::new();
    let mut links: Vec<(Range<usize>, String)> = Vec::new();

    for run in &leaf.runs {
        if let Some((_, slot)) = pending_math
            .iter_mut()
            .find(|(mr, _)| mr.start <= run.range.start && run.range.end <= mr.end)
        {
            if let Some((w, h, bl, el)) = slot.take() {
                inline_widgets.push((content.len(), w + 2.0, h, bl, row().px(1.0).child(el)));
            }
            continue;
        }
        let run_text = rope.slice(run.range.clone());
        let start = content.len();
        let html_proj = (!annotations.replacements.is_empty())
            .then(|| {
                crate::view::RunProjection::build(
                    &run.range,
                    &run_text,
                    start,
                    &annotations.replacements,
                )
            })
            .flatten();
        let custom_hits = if html_proj.is_none()
            && run_supports_custom_inline(run.style)
            && let Some(c) = compiled
            && !c.inline_rules().is_empty()
        {
            c.scan_inline(&run_text, run.range.start.get(), protected)
        } else {
            Vec::new()
        };
        let mut pushed_custom = false;
        if let Some(proj) = &html_proj {
            content.push_str(&proj.rendered_text);
        } else if !custom_hits.is_empty()
            && let Some(c) = compiled
        {
            pushed_custom = true;
            let mut cursor = 0_usize;
            for hit in &custom_hits {
                if hit.full_range.start > cursor {
                    let s0 = content.len();
                    content.push_str(&run_text[cursor..hit.full_range.start]);
                    let s1 = content.len();
                    if s1 > s0 {
                        let (sp, sk, bl) = crate::view::styled_run_span(
                            run.style,
                            Some(run.class),
                            s0..s1,
                            host_size,
                            host_lh,
                            is_heading,
                            false,
                            theme,
                            sheet,
                            true,
                        );
                        spans.push(sp);
                        if let Some(c_sk) = sk {
                            strikes.push((s0, s1, Some(c_sk)));
                        }
                        if let Some(off) = bl {
                            baseline_offsets.push((s0..s1, off));
                        }
                    }
                }
                let s0 = content.len();
                if let Some(rule) = c.inline_rule(hit.rule_index) {
                    let resolved = ResolvedCustomInlineStyle::resolve(rule, theme);
                    if let Some(prefix) = resolved.icon_prefix.as_deref() {
                        content.push_str(prefix);
                    }
                    content.push_str(&hit.inner_text);
                    let s1 = content.len();
                    if s1 > s0 {
                        let (sp, sk, bl) = crate::view::styled_run_span(
                            run.style,
                            Some(run.class),
                            s0..s1,
                            host_size,
                            host_lh,
                            is_heading,
                            false,
                            theme,
                            sheet,
                            true,
                        );
                        spans.push(sp);
                        spans.push(build_custom_inline_span(
                            s0..s1,
                            &resolved,
                            host_size,
                            host_lh,
                        ));
                        if let Some(c_sk) = sk {
                            strikes.push((s0, s1, Some(c_sk)));
                        }
                        if let Some(off) = bl {
                            baseline_offsets.push((s0..s1, off));
                        }
                    }
                } else {
                    content.push_str(&hit.inner_text);
                }
                cursor = hit.full_range.end;
            }
            if cursor < run_text.len() {
                let s0 = content.len();
                content.push_str(&run_text[cursor..]);
                let s1 = content.len();
                if s1 > s0 {
                    let (sp, sk, bl) = crate::view::styled_run_span(
                        run.style,
                        Some(run.class),
                        s0..s1,
                        host_size,
                        host_lh,
                        is_heading,
                        false,
                        theme,
                        sheet,
                        true,
                    );
                    spans.push(sp);
                    if let Some(c_sk) = sk {
                        strikes.push((s0, s1, Some(c_sk)));
                    }
                    if let Some(off) = bl {
                        baseline_offsets.push((s0..s1, off));
                    }
                }
            }
        } else {
            content.push_str(&run_text);
        }

        let end = content.len();
        if end > start {
            if !pushed_custom {
                let (mut sp, sk, bl) = crate::view::styled_run_span(
                    run.style,
                    Some(run.class),
                    start..end,
                    host_size,
                    host_lh,
                    is_heading,
                    false,
                    theme,
                    sheet,
                    true,
                );
                if is_completed_task {
                    sp = sp.color(theme.muted);
                }
                spans.push(sp);
                if let Some(c_sk) = sk {
                    strikes.push((start, end, Some(c_sk)));
                } else if is_completed_task {
                    strikes.push((start, end, Some(theme.muted)));
                }
                if let Some(off) = bl {
                    baseline_offsets.push((start..end, off));
                }
            }
            if let Some(link) = &run.link {
                links.push((start..end, link.destination.clone()));
            }
            if !annotations.styles.is_empty() {
                for st in &annotations.styles {
                    if st.range.end <= run.range.start || st.range.start >= run.range.end {
                        continue;
                    }
                    let mapped = if let Some(proj) = &html_proj {
                        proj.map_source_range(&st.range, &content)
                    } else {
                        let ov_s = st.range.start.max(run.range.start);
                        let ov_e = st.range.end.min(run.range.end);
                        if ov_s < ov_e {
                            let s = start + (ov_s.get() - run.range.start.get()).min(end - start);
                            let e = start + (ov_e.get() - run.range.start.get()).min(end - start);
                            (s < e && content.is_char_boundary(s) && content.is_char_boundary(e))
                                .then_some(s..e)
                        } else {
                            None
                        }
                    };
                    if let Some(r) = mapped {
                        crate::view::apply_safe_html_style(
                            st.kind,
                            r,
                            host_size,
                            host_lh,
                            base_color,
                            theme,
                            sheet,
                            &mut spans,
                            &mut baseline_offsets,
                            &mut span_boxes,
                        );
                    }
                }
            }
        }
    }

    let mut out = text(content)
        .w_full()
        .min_w(0.0)
        .font(font)
        .color(base_color)
        .spans(spans)
        .strikes(strikes)
        .wrap_anywhere();
    if !baseline_offsets.is_empty() {
        out = out.span_baseline_offsets(baseline_offsets);
    }
    if !span_boxes.is_empty() {
        out = out.span_boxes(span_boxes);
    }
    for (at, w, h, baseline, widget) in inline_widgets {
        out = out.inline(at, InlineBox::new(w, h).baseline(baseline), widget);
    }
    if !links.is_empty()
        && let Some(follow) = on_follow_link
    {
        for (range, dest) in links {
            out = out.link(rune::Link::new(range, dest));
        }
        out = out.on_link(move |s: &mut S, dest: &str, tx: &mut Tx| {
            let mods = tx.mods();
            let mod_down = if cfg!(any(target_os = "macos", target_os = "ios")) {
                mods.cmd && !mods.ctrl
            } else {
                mods.ctrl
            };
            if mod_down {
                follow(s, dest, tx);
            }
        });
    }
    out
}

fn wrap_snippet_containers(
    leaf: &pica_editor::Leaf,
    inner: El,
    base_font: TextStyle,
    theme: WorkbenchTheme,
) -> El {
    let mut out = inner;
    for (idx, container) in leaf.containers.iter().enumerate().rev() {
        match container {
            Container::ListItem {
                marker: ListMarker::Task { checked, .. },
                first: true,
            } => {
                let glyph = if *checked { "☑" } else { "☐" };
                let color = if *checked { theme.accent } else { theme.muted };
                out = row()
                    .w_full()
                    .min_w(0.0)
                    .gap(6.0)
                    .items_start()
                    .child(text(glyph).font(base_font).color(color).shrink_by(0.0))
                    .child(col().grow(1.0).min_w(0.0).child(out));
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
                    .min_w(0.0)
                    .gap(4.0)
                    .items_start()
                    .child(
                        row()
                            .w(16.0)
                            .justify_center()
                            .shrink_by(0.0)
                            .child(text(glyph).font(base_font).color(theme.muted)),
                    )
                    .child(col().grow(1.0).min_w(0.0).child(out));
            }
            Container::ListItem {
                marker: ListMarker::Ordered { number, delimiter },
                first: true,
            } => {
                out = row()
                    .w_full()
                    .min_w(0.0)
                    .gap(5.0)
                    .items_start()
                    .child(
                        row().min_w(18.0).justify_end().shrink_by(0.0).child(
                            text(format!("{number}{delimiter}"))
                                .font(base_font)
                                .color(theme.muted),
                        ),
                    )
                    .child(col().grow(1.0).min_w(0.0).child(out));
            }
            Container::ListItem { first: false, .. } => {
                out = col().w_full().min_w(0.0).pl(20.0).child(out);
            }
            Container::Quote | Container::Callout { .. } | Container::Footnote { .. } => {
                out = col()
                    .w_full()
                    .min_w(0.0)
                    .pl(12.0)
                    .border_sides([0.0, 0.0, 0.0, 2.5], theme.rule)
                    .child(out);
            }
        }
    }
    out
}
