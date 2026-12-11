//! Bridge between `pica-settings` / workspace `.pica-syntax.toml` rules,
//! `pica-markdown::custom_syntax`, and Rune Live Preview rendering.

use std::ops::Range;
use std::path::Path;

use pica_buffer::BufferOffset;
use pica_editor::{LeafKind, RunStyle};
use pica_markdown::{
    BlockExportStrategy, CompiledSyntaxRules, CustomBlockKind, CustomBlockMatch, CustomBlockRule,
    CustomInlineRule, CustomSyntaxRuleSet, InlineExportStrategy, InlineRuleMatch,
    WORKSPACE_SYNTAX_FILE,
};
use pica_settings::{
    BlockExportStrategySetting, CustomBlockKindSetting, CustomBlockRuleSetting,
    CustomInlineRuleSetting, CustomSyntaxSettings, InlineExportStrategySetting,
};
use rune::{Color, Cursor, El, Span, TextStyle, Tx, col, el, row, text};

use crate::layout_engine::{DocumentStyleSheet, ResolvedCustomBlockBox, ResolvedCustomInlineStyle};
use crate::theme::WorkbenchTheme;

/// Converts persisted [`CustomSyntaxSettings`] into a [`CustomSyntaxRuleSet`].
#[must_use]
pub(crate) fn settings_to_rule_set(settings: &CustomSyntaxSettings) -> CustomSyntaxRuleSet {
    CustomSyntaxRuleSet {
        inline: settings.inline.iter().map(inline_setting_to_rule).collect(),
        block: settings.block.iter().map(block_setting_to_rule).collect(),
    }
}

/// Converts a [`CustomSyntaxRuleSet`] back into persisted [`CustomSyntaxSettings`].
#[allow(dead_code)]
#[must_use]
pub(crate) fn rule_set_to_settings(rules: &CustomSyntaxRuleSet) -> CustomSyntaxSettings {
    CustomSyntaxSettings {
        inline: rules.inline.iter().map(inline_rule_to_setting).collect(),
        block: rules.block.iter().map(block_rule_to_setting).collect(),
    }
}

fn inline_setting_to_rule(s: &CustomInlineRuleSetting) -> CustomInlineRule {
    CustomInlineRule {
        id: s.id.clone(),
        name: s.name.clone(),
        enabled: s.enabled,
        start: s.start.clone(),
        end: s.end.clone(),
        pattern: s.pattern.clone(),
        color: s.color.clone(),
        background: s.background.clone(),
        border_radius: s.border_radius,
        font_scale: s.font_scale,
        icon_prefix: s.icon_prefix.clone(),
        bold: s.bold,
        italic: s.italic,
        export: match s.export {
            InlineExportStrategySetting::PlainText => InlineExportStrategy::PlainText,
            InlineExportStrategySetting::Bold => InlineExportStrategy::Bold,
            InlineExportStrategySetting::Italic => InlineExportStrategy::Italic,
            InlineExportStrategySetting::Code => InlineExportStrategy::Code,
            InlineExportStrategySetting::Brackets => InlineExportStrategy::Brackets,
        },
    }
}

#[allow(dead_code)]
fn inline_rule_to_setting(r: &CustomInlineRule) -> CustomInlineRuleSetting {
    CustomInlineRuleSetting {
        id: r.id.clone(),
        name: r.name.clone(),
        enabled: r.enabled,
        start: r.start.clone(),
        end: r.end.clone(),
        pattern: r.pattern.clone(),
        color: r.color.clone(),
        background: r.background.clone(),
        border_radius: r.border_radius,
        font_scale: r.font_scale,
        icon_prefix: r.icon_prefix.clone(),
        bold: r.bold,
        italic: r.italic,
        export: match r.export {
            InlineExportStrategy::PlainText => InlineExportStrategySetting::PlainText,
            InlineExportStrategy::Bold => InlineExportStrategySetting::Bold,
            InlineExportStrategy::Italic => InlineExportStrategySetting::Italic,
            InlineExportStrategy::Code => InlineExportStrategySetting::Code,
            InlineExportStrategy::Brackets => InlineExportStrategySetting::Brackets,
        },
    }
}

fn block_setting_to_rule(s: &CustomBlockRuleSetting) -> CustomBlockRule {
    CustomBlockRule {
        id: s.id.clone(),
        name: s.name.clone(),
        enabled: s.enabled,
        kind: match s.kind {
            CustomBlockKindSetting::Fenced => CustomBlockKind::Fenced,
            CustomBlockKindSetting::Directive => CustomBlockKind::Directive,
        },
        fence_type: s.fence_type.clone(),
        background: s.background.clone(),
        border_color: s.border_color.clone(),
        border_radius: s.border_radius,
        accent_bar_color: s.accent_bar_color.clone(),
        top_bar: s.top_bar,
        margin_y: s.margin_y,
        padding_x: s.padding_x,
        padding_y: s.padding_y,
        collapsible: s.collapsible,
        default_collapsed: s.default_collapsed,
        max_width: s.max_width,
        columns: s.columns,
        export: match s.export {
            BlockExportStrategySetting::Blockquote => BlockExportStrategy::Blockquote,
            BlockExportStrategySetting::TitledSection => BlockExportStrategy::TitledSection,
            BlockExportStrategySetting::PlainBody => BlockExportStrategy::PlainBody,
            BlockExportStrategySetting::HtmlDetails => BlockExportStrategy::HtmlDetails,
        },
    }
}

#[allow(dead_code)]
fn block_rule_to_setting(r: &CustomBlockRule) -> CustomBlockRuleSetting {
    CustomBlockRuleSetting {
        id: r.id.clone(),
        name: r.name.clone(),
        enabled: r.enabled,
        kind: match r.kind {
            CustomBlockKind::Fenced => CustomBlockKindSetting::Fenced,
            CustomBlockKind::Directive => CustomBlockKindSetting::Directive,
        },
        fence_type: r.fence_type.clone(),
        background: r.background.clone(),
        border_color: r.border_color.clone(),
        border_radius: r.border_radius,
        accent_bar_color: r.accent_bar_color.clone(),
        top_bar: r.top_bar,
        margin_y: r.margin_y,
        padding_x: r.padding_x,
        padding_y: r.padding_y,
        collapsible: r.collapsible,
        default_collapsed: r.default_collapsed,
        max_width: r.max_width,
        columns: r.columns,
        export: match r.export {
            BlockExportStrategy::Blockquote => BlockExportStrategySetting::Blockquote,
            BlockExportStrategy::TitledSection => BlockExportStrategySetting::TitledSection,
            BlockExportStrategy::PlainBody => BlockExportStrategySetting::PlainBody,
            BlockExportStrategy::HtmlDetails => BlockExportStrategySetting::HtmlDetails,
        },
    }
}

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
    global: &CustomSyntaxSettings,
    workspace: &CustomSyntaxRuleSet,
) -> CustomSyntaxRuleSet {
    if global.is_empty() && workspace.is_empty() {
        return CustomSyntaxRuleSet::default();
    }
    let global_rules = settings_to_rule_set(global);
    let merged = CustomSyntaxRuleSet::merge(&global_rules, workspace);
    merged.active_safe_subset()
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
    let mut span = Span::new(range.start, range.end);
    if let Some(color) = resolved.color {
        span = span.color(color);
    }
    if let Some(bg) = resolved.background {
        span = span.bg(bg, resolved.safe_radius(host_lh));
    }
    if (resolved.font_scale - 1.0).abs() > 0.005 {
        span = span.size(resolved.resolved_size(host_size));
    }
    if resolved.bold {
        span = span.weight(680.0);
    }
    if resolved.italic {
        span = span.italic();
    }
    span
}

/// Renders one custom block container (`:::card`, `:::fold`, `:::columns`, or
/// single-line directive) in Live/Reading mode with full anti-overlap geometry,
/// optional collapsible toggle, left/top accent bars, and responsive columns.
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

        let mut header_left = row().grow(1.0).min_w(0.0).items_center().gap(8.0);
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
                    .child(
                        text(badge_text)
                            .font(TextStyle::new(10.0, 620.0).lh(13.0).mono())
                            .color(accent),
                    ),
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
            .gap(8.0);
        if box_style.collapsible {
            header_left = header_left
                .role("button")
                .label(title_str)
                .cursor(Cursor::Pointer)
                .on_press_tx(move |s: &mut S, tx| {
                    on_toggle(s, block_idx, tx);
                });
        }
        header_row = header_row.child(header_left);

        if !is_read_only {
            let edit_label = crate::i18n::tr("custom_syntax.edit_block_source");
            header_row = header_row.child(
                row()
                    .key(format!("custom-syntax-card-edit-{block_idx}"))
                    .role("button")
                    .label(edit_label.clone())
                    .shrink_by(0.0)
                    .px(6.0)
                    .py(2.0)
                    .radius(4.0)
                    .hover(theme.hover)
                    .cursor(Cursor::Pointer)
                    .on_press_tx(move |s: &mut S, tx| {
                        on_edit(s, edit_offset, tx);
                    })
                    .child(
                        text(edit_label)
                            .font(TextStyle::new(10.5, 500.0).lh(14.0))
                            .color(theme.muted),
                    ),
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
                        .child(render_custom_inline_text(
                            slice,
                            compiled,
                            box_style.body_font,
                            theme.ink,
                            theme,
                        )),
                );
            }
            inner = inner.child(cols_row);
        } else {
            inner = inner.child(render_custom_inline_text(
                &matched.body,
                compiled,
                box_style.body_font,
                theme.ink,
                theme,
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
