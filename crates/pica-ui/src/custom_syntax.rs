//! Bridge between `pica-settings` / workspace `.pica-syntax.toml` rules,
//! `pica-markdown::custom_syntax`, and Rune Live Preview rendering.

use std::ops::Range;
use std::path::Path;
use std::rc::Rc;

use pica_buffer::{BufferOffset, Rope, TextSource as _};
use pica_editor::{
    Container, LeafKind, ListMarker, ProjectionPolicy, RunStyle, ViewportProjection,
};
use pica_markdown::{
    CompiledSyntaxRules, CustomBlockMatch, CustomSyntaxRuleSet, DialectFlags, InlineRuleMatch,
    SyntaxTree, WORKSPACE_SYNTAX_FILE,
};
use rune::{Color, Cursor, El, InlineBox, Span, TextStyle, Tx, col, el, row, text};

use crate::layout_engine::{DocumentStyleSheet, ResolvedCustomBlockBox, ResolvedCustomInlineStyle};
use crate::rich_islands::math::{
    MathStore, block_math_body_text, block_math_element_styled_numbered,
    inline_math_box_sized_mode, inline_math_spans,
};
use crate::theme::WorkbenchTheme;
use crate::ui_kit::button_base;

/// Loads workspace-local custom syntax rules from `<root>/.pica-syntax.toml`.
///
/// Missing or unreadable files gracefully return an empty rule set so workspaces
/// without custom syntax incur zero error noise.
#[must_use]
pub(crate) fn load_workspace_custom_syntax(root: &Path) -> CustomSyntaxRuleSet {
    let path = root.join(WORKSPACE_SYNTAX_FILE);
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return CustomSyntaxRuleSet::default();
    };
    CustomSyntaxRuleSet::from_toml(&raw).unwrap_or_default()
}

/// Merges global settings rules with workspace `.pica-syntax.toml` overrides
/// (workspace overrides global by rule ID) and filters out any unsafe/conflicting
/// rules via [`CustomSyntaxRuleSet::active_safe_subset`].
#[must_use]
pub(crate) fn effective_custom_syntax(
    global: &CustomSyntaxRuleSet,
    workspace: &CustomSyntaxRuleSet,
) -> CustomSyntaxRuleSet {
    if global.is_empty() && workspace.is_empty() {
        return CustomSyntaxRuleSet::default();
    }
    CustomSyntaxRuleSet::merge(global, workspace).active_safe_subset()
}

/// Returns `true` when `kind` participates in Live/Reading custom inline syntax
/// projection (shared by `view/blocks.rs` and `pointer.rs`).
#[must_use]
pub(crate) const fn leaf_supports_custom_inline(kind: &LeafKind) -> bool {
    matches!(
        kind,
        LeafKind::Paragraph | LeafKind::Heading { .. } | LeafKind::CalloutTitle { .. }
    )
}

/// Returns `true` when a [`crate::document::TextRun`] with `style` may be
/// scanned for custom inline rules (skipping code, math, links, images, HTML,
/// revealed syntax delimiters, and footnote refs).
#[must_use]
pub(crate) fn run_supports_custom_inline(style: RunStyle) -> bool {
    let skip = RunStyle::CODE
        | RunStyle::MATH
        | RunStyle::LINK
        | RunStyle::IMAGE
        | RunStyle::HTML
        | RunStyle::SYNTAX
        | RunStyle::FOOTNOTE_REF;
    !style.intersects(skip)
}

/// One contiguous source↔rendered segment produced when projecting a run through
/// custom inline syntax rules.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CustomInlineSegment {
    /// 1:1 UTF-8 byte segment (`src.len() == ren.len()`): either plain text
    /// outside a custom inline match or the visible `inner_text` inside one.
    Mapped {
        /// Exact UTF-8 source byte range in the document buffer.
        src: Range<BufferOffset>,
        /// Exact UTF-8 rendered byte range in the leaf's displayed string.
        ren: Range<usize>,
    },
    /// Synthetic `icon_prefix` injected before a custom inline match's inner
    /// text; consumes zero source bytes.
    IconPrefix {
        /// Full source byte range of the custom inline match (including delimiters).
        full_src: Range<BufferOffset>,
        /// Source start offset of the inner payload (after opening delimiter).
        content_start: BufferOffset,
        /// Rendered byte range occupied by the icon prefix.
        ren: Range<usize>,
    },
}

/// Explicit bidirectional source↔rendered coordinate map for one projected
/// [`crate::document::TextRun`] containing custom inline syntax rewrites.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CustomInlineRunMap {
    /// Full source byte range covered by this run.
    pub(crate) run_src: Range<BufferOffset>,
    /// Full rendered byte range emitted for this run inside the leaf string.
    pub(crate) rendered_range: Range<usize>,
    /// Ordered, non-overlapping rendered segments covering `rendered_range`.
    pub(crate) segments: Vec<CustomInlineSegment>,
}

/// Builds the exact source↔rendered segment map for `run_text` (starting at
/// `run_start` in the document and `rendered_base` in the leaf's rendered text)
/// given the non-overlapping `hits` returned by [`CompiledSyntaxRules::scan_inline`].
#[must_use]
pub(crate) fn build_custom_inline_run_map(
    run_start: BufferOffset,
    run_text: &str,
    rendered_base: usize,
    compiled: &CompiledSyntaxRules,
    hits: &[InlineRuleMatch],
) -> CustomInlineRunMap {
    let mut cursor = 0_usize;
    let mut ren_cursor = rendered_base;
    let mut segments = Vec::with_capacity(hits.len() * 3 + 1);
    let base = run_start.get();

    for hit in hits {
        if hit.full_range.start > cursor {
            let len = hit.full_range.start - cursor;
            let src =
                BufferOffset::new(base + cursor)..BufferOffset::new(base + hit.full_range.start);
            let ren = ren_cursor..(ren_cursor + len);
            ren_cursor += len;
            segments.push(CustomInlineSegment::Mapped { src, ren });
        }
        let icon_len = compiled
            .inline_rule(hit.rule_index)
            .and_then(|rule| rule.icon_prefix.as_deref())
            .filter(|prefix| !prefix.is_empty())
            .map_or(0, str::len);
        let full_src = BufferOffset::new(base + hit.full_range.start)
            ..BufferOffset::new(base + hit.full_range.end);
        let content_start = BufferOffset::new(base + hit.content_range.start);
        let content_end = BufferOffset::new(base + hit.content_range.end);
        if icon_len > 0 {
            let ren = ren_cursor..(ren_cursor + icon_len);
            ren_cursor += icon_len;
            segments.push(CustomInlineSegment::IconPrefix {
                full_src,
                content_start,
                ren,
            });
        }
        let inner_len = hit.inner_text.len();
        if inner_len > 0 {
            let ren = ren_cursor..(ren_cursor + inner_len);
            ren_cursor += inner_len;
            segments.push(CustomInlineSegment::Mapped {
                src: content_start..content_end,
                ren,
            });
        }
        cursor = hit.full_range.end;
    }

    if cursor < run_text.len() {
        let len = run_text.len() - cursor;
        let src = BufferOffset::new(base + cursor)..BufferOffset::new(base + run_text.len());
        let ren = ren_cursor..(ren_cursor + len);
        ren_cursor += len;
        segments.push(CustomInlineSegment::Mapped { src, ren });
    }

    CustomInlineRunMap {
        run_src: run_start..BufferOffset::new(base + run_text.len()),
        rendered_range: rendered_base..ren_cursor,
        segments,
    }
}

impl CustomInlineRunMap {
    /// Maps a source byte range (selection, Find match, Agent decoration,
    /// diagnostic, or glossary hit) overlapping this run into rendered byte
    /// coordinates inside `content`.
    #[must_use]
    pub(crate) fn map_source_range(
        &self,
        query: &Range<BufferOffset>,
        content: &str,
    ) -> Option<Range<usize>> {
        if query.start >= query.end {
            return None;
        }
        let ov_start = query.start.max(self.run_src.start);
        let ov_end = query.end.min(self.run_src.end);
        if ov_start >= ov_end {
            return None;
        }
        let mut min_ren: Option<usize> = None;
        let mut max_ren: Option<usize> = None;
        for seg in &self.segments {
            match seg {
                CustomInlineSegment::Mapped { src, ren } => {
                    let s_buf = ov_start.max(src.start);
                    let e_buf = ov_end.min(src.end);
                    if s_buf < e_buf {
                        let mut s = ren.start + (s_buf.get() - src.start.get()).min(ren.len());
                        let mut e = ren.start + (e_buf.get() - src.start.get()).min(ren.len());
                        while s > ren.start && !content.is_char_boundary(s) {
                            s -= 1;
                        }
                        while e > s && !content.is_char_boundary(e) {
                            e -= 1;
                        }
                        if s < e {
                            min_ren = Some(min_ren.map_or(s, |cur| cur.min(s)));
                            max_ren = Some(max_ren.map_or(e, |cur| cur.max(e)));
                        }
                    }
                }
                CustomInlineSegment::IconPrefix {
                    full_src,
                    content_start,
                    ren,
                } => {
                    if ov_start <= full_src.start && ov_end > *content_start {
                        min_ren = Some(min_ren.map_or(ren.start, |cur| cur.min(ren.start)));
                        max_ren = Some(max_ren.map_or(ren.end, |cur| cur.max(ren.end)));
                    }
                }
            }
        }
        match (min_ren, max_ren) {
            (Some(s), Some(e)) if s < e && e <= self.rendered_range.end => Some(s..e),
            _ => None,
        }
    }

    /// Maps a single source byte offset within `self.run_src` into a rendered
    /// byte offset inside `content` (used for caret and inline anchors).
    #[must_use]
    pub(crate) fn map_source_offset(&self, offset: BufferOffset, content: &str) -> Option<usize> {
        if offset < self.run_src.start || offset > self.run_src.end {
            return None;
        }
        for seg in &self.segments {
            if let CustomInlineSegment::Mapped { src, ren } = seg
                && offset >= src.start
                && offset <= src.end
            {
                let mut at = ren.start + (offset.get() - src.start.get()).min(ren.len());
                while at > ren.start && !content.is_char_boundary(at) {
                    at -= 1;
                }
                return Some(at);
            }
        }
        for seg in &self.segments {
            if let CustomInlineSegment::IconPrefix {
                full_src,
                content_start,
                ren,
            } = seg
                && offset >= full_src.start
                && offset < *content_start
            {
                return Some(if offset == full_src.start {
                    ren.start
                } else {
                    ren.end
                });
            }
        }
        for seg in &self.segments {
            if let CustomInlineSegment::Mapped { src, ren } = seg
                && src.start > offset
            {
                return Some(ren.start);
            }
        }
        Some(self.rendered_range.end)
    }

    /// Maps a rendered byte offset inside `self.rendered_range` back to a source
    /// [`BufferOffset`], or returns `None` when `rendered > self.rendered_range.end`.
    /// Synthetic `icon_prefix` bytes consume zero source offset.
    #[must_use]
    pub(crate) fn map_rendered_offset(&self, rendered: usize) -> Option<BufferOffset> {
        if rendered > self.rendered_range.end {
            return None;
        }
        for seg in &self.segments {
            match seg {
                CustomInlineSegment::Mapped { src, ren } => {
                    if rendered <= ren.end {
                        let delta = rendered
                            .saturating_sub(ren.start)
                            .min(src.end.get() - src.start.get());
                        return Some(BufferOffset::new(src.start.get() + delta));
                    }
                }
                CustomInlineSegment::IconPrefix { full_src, ren, .. } => {
                    if rendered < ren.end {
                        return Some(full_src.start);
                    }
                }
            }
        }
        Some(self.run_src.end)
    }
}

/// Renders prose text applying all compiled custom inline rules (color,
/// background pill, border radius, font scale, icon prefix, bold, italic) while
/// protecting inline code and math spans automatically.
#[must_use]
pub(crate) fn render_custom_inline_text(
    raw: &str,
    compiled: &CompiledSyntaxRules,
    base_font: TextStyle,
    base_color: Color,
    theme: WorkbenchTheme,
) -> El {
    if raw.is_empty() || compiled.inline_rules().is_empty() {
        return text(raw.to_owned())
            .w_full()
            .min_w(0.0)
            .font(base_font)
            .color(base_color)
            .wrap_anywhere();
    }
    let rope = pica_buffer::Rope::from(raw);
    let tree = pica_markdown::SyntaxTree::parse(&rope, pica_markdown::DialectFlags::pica());
    let protected = pica_markdown::collect_protected_ranges(&tree, &rope);
    let matches = compiled.scan_inline(raw, 0, &protected);
    if matches.is_empty() {
        return text(raw.to_owned())
            .w_full()
            .min_w(0.0)
            .font(base_font)
            .color(base_color)
            .wrap_anywhere();
    }

    let mut content = String::with_capacity(raw.len() + 16);
    let mut spans: Vec<Span> = Vec::new();
    let mut cursor = 0_usize;
    let host_size = base_font.size;
    let host_lh = base_font.line_px();

    for m in matches {
        if m.full_range.start > cursor {
            content.push_str(&raw[cursor..m.full_range.start]);
        }
        let span_start = content.len();
        if let Some(rule) = compiled.inline_rule(m.rule_index) {
            let resolved = ResolvedCustomInlineStyle::resolve(rule, theme);
            if let Some(prefix) = resolved.icon_prefix.as_deref() {
                content.push_str(prefix);
            }
            content.push_str(&m.inner_text);
            let span_end = content.len();
            if span_end > span_start {
                spans.push(build_custom_inline_span(
                    span_start..span_end,
                    &resolved,
                    host_size,
                    host_lh,
                ));
            }
        } else {
            content.push_str(&m.inner_text);
        }
        cursor = m.full_range.end;
    }
    if cursor < raw.len() {
        content.push_str(&raw[cursor..]);
    }

    text(content)
        .w_full()
        .min_w(0.0)
        .font(base_font)
        .color(base_color)
        .spans(spans)
        .wrap_anywhere()
}

/// Builds one styled Rune [`Span`] for a resolved custom inline rule match.
#[must_use]
pub(crate) fn build_custom_inline_span(
    range: std::ops::Range<usize>,
    resolved: &ResolvedCustomInlineStyle,
    host_size: f32,
    host_lh: f32,
) -> Span {
    resolved.inline.apply_to_span(
        Span::new(range.start, range.end),
        host_size,
        None,
        resolved.safe_radius(host_lh),
    )
}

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
                    .radius(6.0)
                    .fill(sheet.code_block.background.unwrap_or(theme.sunken))
                    .border(1.0, theme.rule.alpha(0.6))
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
        let first_dest = links[0].1.clone();
        out = out
            .cursor(Cursor::Pointer)
            .on_press_tx(move |s: &mut S, tx| {
                let mods = tx.mods();
                let mod_down = if cfg!(any(target_os = "macos", target_os = "ios")) {
                    mods.cmd && !mods.ctrl
                } else {
                    mods.ctrl
                };
                if mod_down {
                    follow(s, &first_dest, tx);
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

/// Renders one custom block container (`:::card`, `:::fold`, `:::columns`, or
/// single-line directive) in Live/Reading mode with full standard Markdown body
/// rendering, anti-overlap geometry, optional collapsible toggle, left/top
/// accent bars, and responsive columns.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_custom_block_card<S: 'static>(
    key: String,
    matched: &CustomBlockMatch,
    compiled: &CompiledSyntaxRules,
    is_collapsed: bool,
    is_read_only: bool,
    avail_width: f32,
    theme: WorkbenchTheme,
    sheet: &DocumentStyleSheet,
    on_toggle: impl Fn(&mut S, usize, &mut Tx) + 'static,
    on_edit: impl Fn(&mut S, BufferOffset, &mut Tx) + 'static,
) -> El {
    render_custom_block_card_rich(
        key,
        matched,
        compiled,
        is_collapsed,
        is_read_only,
        avail_width,
        theme,
        sheet,
        None,
        None,
        on_toggle,
        on_edit,
    )
}

/// Like [`render_custom_block_card`], additionally accepting optional RaTeX
/// [`MathStore`] and `Cmd/Ctrl+Click` link navigation callbacks for Live/Reading
/// document bodies.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_custom_block_card_rich<S: 'static>(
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

    let mut card = col()
        .key(key)
        .w_full()
        .min_w(0.0)
        .radius(box_style.border_radius)
        .fill(box_style.background);
    if let Some(max_w) = box_style.max_width {
        card = card.max_w(max_w.min(avail_width.max(220.0)));
    }
    if let Some(border_color) = box_style.border_color {
        card = card.border(1.0, border_color);
    }
    if let Some(bar_color) = box_style.accent_bar_color {
        card = card.border_sides([0.0, 0.0, 0.0, 3.5], bar_color);
    }

    // Optional crisp top accent bar.
    if box_style.top_bar {
        let top_color = box_style
            .accent_bar_color
            .or(box_style.border_color)
            .unwrap_or(theme.accent);
        card = card.child(el().w_full().h(3.0).fill(top_color));
    }

    let mut inner = col()
        .w_full()
        .min_w(0.0)
        .px(box_style.padding_x)
        .py(box_style.padding_y)
        .gap(8.0);

    let has_header = box_style.collapsible || !matched.title.trim().is_empty();
    if has_header {
        let title_str = if matched.title.trim().is_empty() {
            matched.effective_rule.name.clone()
        } else {
            matched.title.clone()
        };
        let badge_text = matched.effective_rule.fence_type.to_ascii_uppercase();
        let accent = box_style.accent_bar_color.unwrap_or(theme.accent);

        let mut header_left = if box_style.collapsible {
            button_base(
                format!("custom-syntax-card-toggle-{block_idx}"),
                title_str.clone(),
                theme,
            )
            .on_press_tx(move |s: &mut S, tx| {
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
        header_left = header_left
            .child(
                row()
                    .shrink_by(0.0)
                    .px(6.0)
                    .py(1.5)
                    .radius(4.0)
                    .fill(accent.alpha(if theme.dark { 0.22 } else { 0.14 }))
                    .child(text(badge_text).font(theme.mono_xs).color(accent)),
            )
            .child(col().grow(1.0).min_w(0.0).child(render_custom_inline_text(
                &title_str,
                compiled,
                box_style.header_font,
                theme.ink,
                theme,
            )));

        let mut header_row = row()
            .key(format!("custom-syntax-card-header-{block_idx}"))
            .w_full()
            .min_w(0.0)
            .items_center()
            .gap(8.0)
            .child(header_left);

        if !is_read_only {
            let edit_label = crate::i18n::tr("custom_syntax.edit_block_source");
            header_row = header_row.child(
                button_base(
                    format!("custom-syntax-card-edit-{block_idx}"),
                    edit_label.clone(),
                    theme,
                )
                .shrink_by(0.0)
                .px(6.0)
                .py(2.0)
                .radius(4.0)
                .on_press_tx(move |s: &mut S, tx| {
                    on_edit(s, edit_offset, tx);
                })
                .child(text(edit_label).font(theme.micro).color(theme.muted)),
            );
        }
        inner = inner.child(header_row);
    }

    if !is_collapsed && !matched.body.trim().is_empty() {
        let use_columns =
            box_style.columns > 1 && matched.column_slices.len() > 1 && avail_width >= 460.0;
        if use_columns {
            let mut cols_row = row()
                .key(format!("custom-syntax-card-cols-{block_idx}"))
                .w_full()
                .min_w(0.0)
                .items_start()
                .gap(12.0);
            for (col_idx, slice) in matched.column_slices.iter().enumerate() {
                cols_row = cols_row.child(
                    col()
                        .key(format!("custom-syntax-card-col-{block_idx}-{col_idx}"))
                        .grow(1.0)
                        .min_w(0.0)
                        .px(8.0)
                        .py(6.0)
                        .radius(6.0)
                        .fill(theme.paper.alpha(if theme.dark { 0.45 } else { 0.65 }))
                        .border(1.0, theme.rule.alpha(0.6))
                        .child(render_markdown_snippet::<S>(
                            slice,
                            Some(compiled),
                            box_style.body_font,
                            theme.ink,
                            theme,
                            sheet,
                            math,
                            on_follow_link.clone(),
                        )),
                );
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
