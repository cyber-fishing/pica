//! Inline rich text projection helpers shared across Live/Reading document leaves,
//! interactive 2D tables, pointer hit-testing, and visual keyboard motion:
//!
//! - Superscript / subscript vertical baseline offsets (`^sup^`, `~sub~`, `<sup>`, `<sub>`).
//! - Lossless HTML character entity decoding (`&amp;`, `&mdash;`, `&#35;`, `&#x...;`) backed
//!   by `pica_markdown::decode_reference`.
//! - Safe inline HTML native rendering (`<br>`, `<kbd>`, `<u>`, `<mark>`, `<sup>`, `<sub>`)
//!   and collapsible `<details>` / `<summary>` blocks when `DialectFlags::safe_inline_html`
//!   is enabled.
//! - Bidirectional `RunProjection` byte-offset mapping so rendered replacements stay 1:1
//!   aligned with caret placement, selection highlights, pointer clicks, and visual motion.

use std::ops::Range;

use pica_buffer::{BufferOffset, Rope, TextSource as _};
use pica_editor::RunStyle;
use pica_markdown::{RedNode, SyntaxKind, SyntaxTree};
use rune::{Color, Span, SpanBox};

use crate::layout_engine::DocumentStyleSheet;
use crate::theme::WorkbenchTheme;

/// Matches `pica-editor`'s `RevealSet::touches_inline`: an inline owner reveals
/// when a collapsed caret sits strictly inside `(start, end)` or a non-empty
/// selection overlaps `(start, end)`.
#[must_use]
pub(crate) fn inline_range_touches_reveal(
    range: &Range<BufferOffset>,
    reveal: &[Range<BufferOffset>],
) -> bool {
    reveal.iter().any(|sel| {
        if sel.is_empty() {
            sel.start > range.start && sel.start < range.end
        } else {
            sel.start < range.end && sel.end > range.start
        }
    })
}

/// Reduced font size for superscript and subscript glyphs relative to `host_size`.
#[must_use]
pub(crate) fn script_font_size(host_size: f32) -> f32 {
    (host_size * 0.76).max(9.5)
}

/// Upward baseline offset in logical points for superscripts (`^sup^` / `<sup>`),
/// clamped cleanly inside line-height slack so adjacent lines never overlap.
#[must_use]
pub(crate) fn sup_baseline_offset(host_size: f32, host_lh: f32) -> f32 {
    let slack = (host_lh - host_size).max(4.0);
    (host_size * 0.28).min(slack * 0.65).clamp(2.5, 6.5)
}

/// Downward baseline offset in logical points for subscripts (`~sub~` / `<sub>`),
/// clamped cleanly inside line-height slack so adjacent lines never overlap.
#[must_use]
pub(crate) fn sub_baseline_offset(host_size: f32, host_lh: f32) -> f32 {
    let slack = (host_lh - host_size).max(4.0);
    -((host_size * 0.18).min(slack * 0.45).clamp(1.8, 4.5))
}

/// Returns the vertical baseline offset (positive = raised, negative = lowered)
/// for a projected `RunStyle`, or `None` for normal baseline runs.
#[must_use]
pub(crate) fn baseline_offset_for_style(
    style: RunStyle,
    host_size: f32,
    host_lh: f32,
) -> Option<f32> {
    if style.contains(RunStyle::SYNTAX) || style.contains(RunStyle::FOOTNOTE_REF) {
        return None;
    }
    if style.contains(RunStyle::SUPERSCRIPT) {
        Some(sup_baseline_offset(host_size, host_lh))
    } else if style.contains(RunStyle::SUBSCRIPT) {
        Some(sub_baseline_offset(host_size, host_lh))
    } else {
        None
    }
}

/// Keycap-styled [`SpanBox`] for `<kbd>` safe inline HTML.
#[must_use]
pub(crate) fn kbd_span_box(theme: WorkbenchTheme) -> SpanBox {
    let bg = if theme.dark {
        theme.raised
    } else {
        theme.sunken
    };
    let border = theme.rule.alpha(if theme.dark { 0.85 } else { 0.90 });
    SpanBox::new()
        .bg(bg)
        .border(border, 1.0)
        .pad(4.5)
        .radius(4.0)
}

/// Safe inline HTML tag pairs natively styled in Live (unrevealed) and Reading modes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SafeInlineHtmlKind {
    /// `<kbd>...</kbd>` keycap pill.
    Kbd,
    /// `<u>...</u>` underlined text.
    Underline,
    /// `<mark>...</mark>` highlighted text.
    Mark,
    /// `<sup>...</sup>` raised superscript text.
    Sup,
    /// `<sub>...</sub>` lowered subscript text.
    Sub,
}

/// One source-range text replacement (decoded character entity, `<br>` -> `"\n"`,
/// or hidden safe inline HTML tag delimiter).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TextReplacement {
    /// Exact UTF-8 buffer range in the source `Rope`.
    pub range: Range<BufferOffset>,
    /// Rendered replacement string (may be empty for hidden tags).
    pub display: String,
}

/// Semantic inline styling span produced by a paired safe HTML element.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SafeHtmlStyleSpan {
    /// Source buffer byte range of the inner content between open and close tags.
    pub range: Range<BufferOffset>,
    /// Visual style to apply to the inner content.
    pub kind: SafeInlineHtmlKind,
}

/// Collected inline entity decodes and safe inline HTML transforms for one leaf or table cell.
#[derive(Clone, Debug, Default)]
pub(crate) struct InlineRichAnnotations {
    /// Sorted, non-overlapping source-range replacements.
    pub replacements: Vec<TextReplacement>,
    /// Visual styles for inner content of unrevealed safe HTML tag pairs.
    pub styles: Vec<SafeHtmlStyleSpan>,
}

impl InlineRichAnnotations {
    /// Returns `true` when there are no entity decodes or safe inline HTML transforms.
    #[must_use]
    pub(crate) fn is_empty(&self) -> bool {
        self.replacements.is_empty() && self.styles.is_empty()
    }
}

/// Returns `true` when `raw` is an HTML line-break tag (`<br>`, `<br/>`, `<br />`,
/// case-insensitive).
#[must_use]
pub(crate) fn is_br_tag(raw: &str) -> bool {
    let Some(inner) = raw.strip_prefix('<').and_then(|s| s.strip_suffix('>')) else {
        return false;
    };
    let trimmed = inner.trim();
    let without_slash = trimmed.strip_suffix('/').unwrap_or(trimmed).trim_end();
    without_slash.eq_ignore_ascii_case("br")
}

/// Parses a clean opening or closing safe inline HTML tag (`<kbd>`, `</kbd>`, `<u>`, `</u>`,
/// `<mark>`, `</mark>`, `<sup>`, `</sup>`, `<sub>`, `</sub>`).
fn parse_safe_tag(raw: &str) -> Option<(bool, SafeInlineHtmlKind)> {
    let inner = raw.strip_prefix('<')?.strip_suffix('>')?.trim();
    let (is_close, name) = if let Some(rest) = inner.strip_prefix('/') {
        (true, rest.trim())
    } else {
        if inner.ends_with('/') {
            return None;
        }
        (false, inner)
    };
    let kind = if name.eq_ignore_ascii_case("kbd") {
        SafeInlineHtmlKind::Kbd
    } else if name.eq_ignore_ascii_case("u") {
        SafeInlineHtmlKind::Underline
    } else if name.eq_ignore_ascii_case("mark") {
        SafeInlineHtmlKind::Mark
    } else if name.eq_ignore_ascii_case("sup") {
        SafeInlineHtmlKind::Sup
    } else if name.eq_ignore_ascii_case("sub") {
        SafeInlineHtmlKind::Sub
    } else {
        return None;
    };
    Some((is_close, kind))
}

/// Collects entity decodes and safe inline HTML annotations inside `leaf_range`
/// beneath top-level block `block_index`.
#[must_use]
pub(crate) fn collect_inline_rich_annotations(
    syntax: &SyntaxTree,
    text: &Rope,
    block_index: usize,
    leaf_range: &Range<BufferOffset>,
    reveal: &[Range<BufferOffset>],
    is_read_only: bool,
) -> InlineRichAnnotations {
    let Some(block) = syntax.top_level_block(block_index) else {
        return InlineRichAnnotations::default();
    };
    collect_inline_rich_annotations_in_node(syntax, text, block, leaf_range, reveal, is_read_only)
}

/// Collects entity decodes and safe inline HTML annotations inside `clip` beneath `root`.
///
/// Works identically on document leaves, 2D table cells, and standalone Markdown snippets
/// while strictly skipping code blocks, math, raw HTML blocks, code spans, inline math,
/// and autolinks.
#[must_use]
pub(crate) fn collect_inline_rich_annotations_in_node(
    syntax: &SyntaxTree,
    text: &Rope,
    root: RedNode,
    clip: &Range<BufferOffset>,
    reveal: &[Range<BufferOffset>],
    is_read_only: bool,
) -> InlineRichAnnotations {
    if clip.start >= clip.end {
        return InlineRichAnnotations::default();
    }
    let safe_html = syntax.dialect().safe_inline_html;
    let mut replacements: Vec<TextReplacement> = Vec::new();
    let mut html_tags: Vec<(Range<BufferOffset>, String)> = Vec::new();

    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        let range = node.range();
        if range.end <= clip.start || range.start >= clip.end {
            continue;
        }
        match node.kind() {
            SyntaxKind::CharacterReference => {
                if range.start >= clip.start
                    && range.end <= clip.end
                    && (is_read_only || !inline_range_touches_reveal(&range, reveal))
                {
                    let raw = text.slice(range.clone());
                    if let Some(decoded) = pica_markdown::decode_reference(&raw)
                        && decoded != raw.as_ref()
                    {
                        replacements.push(TextReplacement {
                            range,
                            display: decoded,
                        });
                    }
                }
            }
            SyntaxKind::InlineHtml => {
                if safe_html && range.start >= clip.start && range.end <= clip.end {
                    let raw = text.slice(range.clone()).to_string();
                    html_tags.push((range, raw));
                }
            }
            SyntaxKind::InlineContent => {
                let resolved = syntax.inline(text, &node);
                let mut children: Vec<_> = resolved.child_nodes().collect();
                stack.extend(children.drain(..).rev());
            }
            SyntaxKind::FencedCodeBlock
            | SyntaxKind::IndentedCodeBlock
            | SyntaxKind::MathBlock
            | SyntaxKind::HtmlBlock
            | SyntaxKind::Frontmatter
            | SyntaxKind::CodeSpan
            | SyntaxKind::InlineMath
            | SyntaxKind::Autolink => {}
            _ => {
                let mut children: Vec<_> = node.child_nodes().collect();
                stack.extend(children.drain(..).rev());
            }
        }
    }

    let mut styles: Vec<SafeHtmlStyleSpan> = Vec::new();
    if !html_tags.is_empty() {
        html_tags.sort_by_key(|(r, _)| r.start);
        let mut open_stack: Vec<(SafeInlineHtmlKind, Range<BufferOffset>)> = Vec::new();
        for (range, raw) in html_tags {
            if is_br_tag(&raw) {
                if is_read_only || !inline_range_touches_reveal(&range, reveal) {
                    replacements.push(TextReplacement {
                        range,
                        display: "\n".to_owned(),
                    });
                }
                continue;
            }
            if let Some((is_close, kind)) = parse_safe_tag(&raw) {
                if !is_close {
                    open_stack.push((kind, range));
                } else if let Some(pos) = open_stack.iter().rposition(|(k, _)| *k == kind) {
                    let (_, open_range) = open_stack.remove(pos);
                    let full_range = open_range.start..range.end;
                    if is_read_only || !inline_range_touches_reveal(&full_range, reveal) {
                        if open_range.end < range.start {
                            styles.push(SafeHtmlStyleSpan {
                                range: open_range.end..range.start,
                                kind,
                            });
                        }
                        replacements.push(TextReplacement {
                            range: open_range,
                            display: String::new(),
                        });
                        replacements.push(TextReplacement {
                            range,
                            display: String::new(),
                        });
                    }
                }
            }
        }
    }

    if replacements.len() > 1 {
        replacements.sort_by_key(|r| (r.range.start, r.range.end));
        let mut deduped: Vec<TextReplacement> = Vec::with_capacity(replacements.len());
        for rep in replacements {
            if deduped
                .last()
                .is_some_and(|prev| rep.range.start < prev.range.end)
            {
                continue;
            }
            deduped.push(rep);
        }
        replacements = deduped;
    }
    styles.sort_by_key(|s| (s.range.start, s.range.end));

    InlineRichAnnotations {
        replacements,
        styles,
    }
}

/// Applies styling for one [`SafeInlineHtmlKind`] over rendered UTF-8 range `range`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_safe_html_style(
    kind: SafeInlineHtmlKind,
    range: Range<usize>,
    host_size: f32,
    host_lh: f32,
    host_color: Color,
    theme: WorkbenchTheme,
    sheet: &DocumentStyleSheet,
    spans: &mut Vec<Span>,
    baseline_offsets: &mut Vec<(Range<usize>, f32)>,
    span_boxes: &mut Vec<(Range<usize>, SpanBox)>,
) {
    if range.start >= range.end {
        return;
    }
    match kind {
        SafeInlineHtmlKind::Kbd => {
            spans.push(
                Span::new(range.start, range.end)
                    .mono()
                    .size((host_size * 0.84).max(10.5))
                    .color(theme.ink),
            );
            span_boxes.push((range, kbd_span_box(theme)));
        }
        SafeInlineHtmlKind::Underline => {
            spans.push(Span::new(range.start, range.end).underline(host_color));
        }
        SafeInlineHtmlKind::Mark => {
            let hl = sheet.highlight;
            let mut sp = Span::new(range.start, range.end);
            if hl.background.is_some() {
                sp = hl.apply_to_span(sp, host_size, Some(theme.ink), hl.safe_radius(host_lh));
            } else {
                let fallback_bg = theme.warning.alpha(if theme.dark { 0.30 } else { 0.34 });
                sp = sp.bg(fallback_bg, hl.safe_radius(host_lh)).color(theme.ink);
            }
            spans.push(sp);
        }
        SafeInlineHtmlKind::Sup => {
            spans.push(Span::new(range.start, range.end).size(script_font_size(host_size)));
            baseline_offsets.push((range, sup_baseline_offset(host_size, host_lh)));
        }
        SafeInlineHtmlKind::Sub => {
            spans.push(Span::new(range.start, range.end).size(script_font_size(host_size)));
            baseline_offsets.push((range, sub_baseline_offset(host_size, host_lh)));
        }
    }
}

/// One piece of a run projected through [`TextReplacement`]s.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ProjectedPiece {
    /// 1:1 unchanged UTF-8 bytes from `src` to `dst`.
    Identity {
        src: Range<BufferOffset>,
        dst: Range<usize>,
    },
    /// Atomic replacement of `src` bytes with rendered `dst` bytes (may be empty).
    Replaced {
        src: Range<BufferOffset>,
        dst: Range<usize>,
    },
}

/// Bidirectional byte map between one source run and its entity/HTML-projected rendered text.
#[derive(Clone, Debug)]
pub(crate) struct RunProjection {
    /// Projected UTF-8 text appended to the leaf's display buffer.
    pub rendered_text: String,
    /// Rendered byte range `[rendered_start, rendered_end)` in the leaf's display buffer.
    pub rendered_range: Range<usize>,
    /// Ordered pieces covering the run from start to end.
    pub pieces: Vec<ProjectedPiece>,
}

impl RunProjection {
    /// Projects `run_text` (`run_range`) against sorted non-overlapping `replacements`,
    /// returning `None` on the zero-allocation fast path when no replacement overlaps.
    #[must_use]
    pub(crate) fn build(
        run_range: &Range<BufferOffset>,
        run_text: &str,
        rendered_start: usize,
        replacements: &[TextReplacement],
    ) -> Option<Self> {
        if replacements.is_empty() || run_range.start >= run_range.end {
            return None;
        }
        let first = replacements.partition_point(|r| r.range.end <= run_range.start);
        if first >= replacements.len() || replacements[first].range.start >= run_range.end {
            return None;
        }
        let mut rendered_text = String::with_capacity(run_text.len());
        let mut pieces = Vec::new();
        let mut cursor = run_range.start;

        for rep in &replacements[first..] {
            if rep.range.start >= run_range.end {
                break;
            }
            let ov_start = rep.range.start.max(cursor);
            let ov_end = rep.range.end.min(run_range.end);
            if ov_start >= ov_end {
                continue;
            }
            if ov_start > cursor {
                let rel_s = cursor.get().saturating_sub(run_range.start.get());
                let rel_e = ov_start.get().saturating_sub(run_range.start.get());
                if let Some(slice) = run_text.get(rel_s..rel_e)
                    && !slice.is_empty()
                {
                    let dst_s = rendered_start + rendered_text.len();
                    rendered_text.push_str(slice);
                    let dst_e = rendered_start + rendered_text.len();
                    pieces.push(ProjectedPiece::Identity {
                        src: cursor..ov_start,
                        dst: dst_s..dst_e,
                    });
                }
            }
            let dst_s = rendered_start + rendered_text.len();
            if rep.range.start >= run_range.start {
                rendered_text.push_str(&rep.display);
            }
            let dst_e = rendered_start + rendered_text.len();
            pieces.push(ProjectedPiece::Replaced {
                src: ov_start..ov_end,
                dst: dst_s..dst_e,
            });
            cursor = ov_end;
        }

        if cursor < run_range.end {
            let rel_s = cursor.get().saturating_sub(run_range.start.get());
            if let Some(slice) = run_text.get(rel_s..)
                && !slice.is_empty()
            {
                let dst_s = rendered_start + rendered_text.len();
                rendered_text.push_str(slice);
                let dst_e = rendered_start + rendered_text.len();
                pieces.push(ProjectedPiece::Identity {
                    src: cursor..run_range.end,
                    dst: dst_s..dst_e,
                });
            }
        }

        let rendered_end = rendered_start + rendered_text.len();
        Some(Self {
            rendered_text,
            rendered_range: rendered_start..rendered_end,
            pieces,
        })
    }

    /// Maps a source [`BufferOffset`] inside this run to a rendered UTF-8 byte offset.
    #[must_use]
    pub(crate) fn map_source_offset(&self, off: BufferOffset, full_text: &str) -> Option<usize> {
        for piece in &self.pieces {
            match piece {
                ProjectedPiece::Identity { src, dst } => {
                    if off >= src.start && off <= src.end {
                        let delta = (off.get() - src.start.get()).min(dst.len());
                        let mut at = dst.start + delta;
                        while at > dst.start && !full_text.is_char_boundary(at) {
                            at -= 1;
                        }
                        return Some(at);
                    }
                }
                ProjectedPiece::Replaced { src, dst } => {
                    if off >= src.start && off <= src.end {
                        return Some(if off <= src.start { dst.start } else { dst.end });
                    }
                }
            }
        }
        None
    }

    /// Maps a source [`Range<BufferOffset>`] overlapping this run to its rendered byte span.
    #[must_use]
    pub(crate) fn map_source_range(
        &self,
        range: &Range<BufferOffset>,
        full_text: &str,
    ) -> Option<Range<usize>> {
        if range.start >= range.end {
            return None;
        }
        let mut min_s: Option<usize> = None;
        let mut max_e: Option<usize> = None;
        for piece in &self.pieces {
            match piece {
                ProjectedPiece::Identity { src, dst } => {
                    let ov_s = range.start.max(src.start);
                    let ov_e = range.end.min(src.end);
                    if ov_s < ov_e {
                        let mut s = dst.start + (ov_s.get() - src.start.get()).min(dst.len());
                        let mut e = dst.start + (ov_e.get() - src.start.get()).min(dst.len());
                        while s > dst.start && !full_text.is_char_boundary(s) {
                            s -= 1;
                        }
                        while e > s && !full_text.is_char_boundary(e) {
                            e -= 1;
                        }
                        if s < e {
                            min_s = Some(min_s.map_or(s, |cur| cur.min(s)));
                            max_e = Some(max_e.map_or(e, |cur| cur.max(e)));
                        }
                    }
                }
                ProjectedPiece::Replaced { src, dst } => {
                    if range.start < src.end && range.end > src.start && dst.start < dst.end {
                        min_s = Some(min_s.map_or(dst.start, |cur| cur.min(dst.start)));
                        max_e = Some(max_e.map_or(dst.end, |cur| cur.max(dst.end)));
                    }
                }
            }
        }
        match (min_s, max_e) {
            (Some(s), Some(e)) if s < e => Some(s..e),
            _ => None,
        }
    }

    /// Maps a rendered UTF-8 byte offset back to a source [`BufferOffset`] when inside
    /// `self.rendered_range`.
    #[must_use]
    pub(crate) fn map_rendered_offset(&self, local: usize) -> Option<BufferOffset> {
        if local < self.rendered_range.start || local > self.rendered_range.end {
            return None;
        }
        for piece in &self.pieces {
            match piece {
                ProjectedPiece::Identity { src, dst } => {
                    if local >= dst.start && local <= dst.end {
                        let delta = (local - dst.start).min(src.end.get() - src.start.get());
                        return Some(BufferOffset::new(src.start.get() + delta));
                    }
                }
                ProjectedPiece::Replaced { src, dst } => {
                    if dst.start < dst.end && local >= dst.start && local <= dst.end {
                        let mid = dst.start + (dst.len() / 2);
                        return Some(if local <= mid { src.start } else { src.end });
                    }
                }
            }
        }
        self.pieces.last().map(|p| match p {
            ProjectedPiece::Identity { src, .. } | ProjectedPiece::Replaced { src, .. } => src.end,
        })
    }
}

/// Returns `true` when `raw` is a pure HTML comment block (`<!-- ... -->` with only
/// surrounding whitespace).
#[must_use]
pub(crate) fn is_html_comment_block_text(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed.starts_with("<!--") && trimmed.ends_with("-->") && trimmed.len() >= 7
}

/// Returns `true` when top-level `block_index` is a non-visual folded block in rendered
/// modes (a `LinkReferenceDefinition` or a pure HTML comment `HtmlBlock`).
#[must_use]
pub(crate) fn is_non_visual_folded_block(
    syntax: &SyntaxTree,
    text: &Rope,
    block_index: usize,
) -> bool {
    match syntax.top_level_kind(block_index) {
        Some(SyntaxKind::LinkReferenceDefinition) => true,
        Some(SyntaxKind::HtmlBlock) => syntax
            .top_level_range(block_index)
            .is_some_and(|r| is_html_comment_block_text(&text.slice(r))),
        _ => false,
    }
}

/// A parsed `<details>...</details>` disclosure block (single-block or multi-block).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HtmlDetailsBlock {
    /// Opening top-level `HtmlBlock` index (`<details>`).
    pub start_block_index: usize,
    /// Closing top-level `HtmlBlock` index (`</details>`); equals `start_block_index` when single-block.
    pub end_block_index: usize,
    /// Full document byte span covered by the `<details>...</details>` construct.
    pub byte_range: Range<usize>,
    /// Opening block byte span (used for opener reveal checks in multi-block `<details>`).
    pub opener_byte_range: Range<usize>,
    /// Closing block byte span (used for closer reveal checks in multi-block `<details>`).
    pub closer_byte_range: Range<usize>,
    /// Extracted `<summary>` inner text (empty if `<summary>` was omitted).
    pub summary: String,
    /// Whether `<details open>` was present in source.
    pub default_open: bool,
    /// Inline Markdown body inside the opening (or single) `HtmlBlock` after `<summary>...</summary>`.
    pub inline_body: String,
}

impl HtmlDetailsBlock {
    /// Returns `true` when this `<details>` spans multiple top-level blocks (`start < end`).
    #[must_use]
    pub(crate) const fn is_multi_block(&self) -> bool {
        self.end_block_index > self.start_block_index
    }
}

/// Scans top-level `SyntaxKind::HtmlBlock` nodes for `<details>` / `<summary>` constructs
/// when `syntax.dialect().safe_inline_html` is enabled.
#[must_use]
pub(crate) fn scan_html_details_blocks(syntax: &SyntaxTree, text: &Rope) -> Vec<HtmlDetailsBlock> {
    if !syntax.dialect().safe_inline_html {
        return Vec::new();
    }
    let count = syntax.top_level_count();
    let mut out = Vec::new();
    let mut open_stack: Vec<(usize, Range<usize>, bool, String, String)> = Vec::new();

    for idx in 0..count {
        if syntax.top_level_kind(idx) != Some(SyntaxKind::HtmlBlock) {
            continue;
        }
        let Some(range) = syntax.top_level_range(idx) else {
            continue;
        };
        let raw = text.slice(range.clone());
        let trimmed = raw.trim();
        let lower = trimmed.to_ascii_lowercase();

        if let Some((default_open, after_open)) = parse_details_open_tag(trimmed, &lower) {
            if let Some(close_pos) = find_ascii_case_insensitive(after_open, "</details>") {
                // Single-block `<details>...</details>`!
                if open_stack.is_empty() {
                    let inner = &after_open[..close_pos];
                    let (summary, inline_body) = extract_summary_and_body(inner);
                    let byte_range = range.start.get()..range.end.get();
                    out.push(HtmlDetailsBlock {
                        start_block_index: idx,
                        end_block_index: idx,
                        byte_range: byte_range.clone(),
                        opener_byte_range: byte_range.clone(),
                        closer_byte_range: byte_range,
                        summary,
                        default_open,
                        inline_body,
                    });
                }
            } else {
                let (summary, inline_body) = extract_summary_and_body(after_open);
                open_stack.push((
                    idx,
                    range.start.get()..range.end.get(),
                    default_open,
                    summary,
                    inline_body,
                ));
            }
            continue;
        }

        if let Some(close_pos) = find_ascii_case_insensitive(trimmed, "</details>") {
            let _ = close_pos;
            if let Some((start_idx, opener_range, default_open, summary, inline_body)) =
                open_stack.pop()
                && open_stack.is_empty()
            {
                let closer_range = range.start.get()..range.end.get();
                out.push(HtmlDetailsBlock {
                    start_block_index: start_idx,
                    end_block_index: idx,
                    byte_range: opener_range.start..closer_range.end,
                    opener_byte_range: opener_range,
                    closer_byte_range: closer_range,
                    summary,
                    default_open,
                    inline_body,
                });
            }
        }
    }

    out
}

fn parse_details_open_tag<'a>(trimmed: &'a str, lower: &str) -> Option<(bool, &'a str)> {
    if !lower.starts_with("<details") {
        return None;
    }
    let after_name = lower.as_bytes().get(8).copied()?;
    if !matches!(after_name, b'>' | b' ' | b'\t' | b'\n' | b'\r') {
        return None;
    }
    let tag_end = trimmed.find('>')?;
    let attrs = lower[8..tag_end].trim();
    let default_open = attrs
        .split_whitespace()
        .any(|tok| tok == "open" || tok.starts_with("open=") || tok == "open/");
    Some((default_open, &trimmed[tag_end + 1..]))
}

fn extract_summary_and_body(inner: &str) -> (String, String) {
    let trimmed = inner.trim();
    let Some(sum_start) = find_ascii_case_insensitive(trimmed, "<summary") else {
        return (String::new(), trimmed.to_owned());
    };
    let rest_after_tag = &trimmed[sum_start..];
    let Some(open_end) = rest_after_tag.find('>') else {
        return (String::new(), trimmed.to_owned());
    };
    let after_open = &rest_after_tag[open_end + 1..];
    let Some(close_rel) = find_ascii_case_insensitive(after_open, "</summary>") else {
        return (String::new(), trimmed.to_owned());
    };
    let summary_raw = after_open[..close_rel].trim();
    let summary = decode_entities_in_plain_str(summary_raw);
    let before_sum = trimmed[..sum_start].trim();
    let after_sum = after_open[close_rel + "</summary>".len()..].trim();
    let body = match (before_sum.is_empty(), after_sum.is_empty()) {
        (true, true) => String::new(),
        (true, false) => after_sum.to_owned(),
        (false, true) => before_sum.to_owned(),
        (false, false) => format!("{before_sum}\n\n{after_sum}"),
    };
    (summary, body)
}

fn find_ascii_case_insensitive(haystack: &str, needle_lower: &str) -> Option<usize> {
    let h_bytes = haystack.as_bytes();
    let n_bytes = needle_lower.as_bytes();
    if n_bytes.is_empty() || n_bytes.len() > h_bytes.len() {
        return None;
    }
    for i in 0..=(h_bytes.len() - n_bytes.len()) {
        if h_bytes[i..i + n_bytes.len()]
            .iter()
            .zip(n_bytes.iter())
            .all(|(&a, &b)| a.to_ascii_lowercase() == b)
        {
            return Some(i);
        }
    }
    None
}

/// Decodes HTML character references inside a short plain label (such as `<summary>`).
#[must_use]
pub(crate) fn decode_entities_in_plain_str(input: &str) -> String {
    if !input.contains('&') {
        return input.to_owned();
    }
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0_usize;
    let bytes = input.as_bytes();
    while cursor < bytes.len() {
        if bytes[cursor] == b'&'
            && let Some(rel_semi) = input[cursor..].find(';')
        {
            let candidate = &input[cursor..=cursor + rel_semi];
            if candidate.len() <= 34
                && let Some(decoded) = pica_markdown::decode_reference(candidate)
            {
                out.push_str(&decoded);
                cursor += rel_semi + 1;
                continue;
            }
        }
        let ch = input[cursor..].chars().next().unwrap_or('\0');
        out.push(ch);
        cursor += ch.len_utf8();
    }
    out
}

/// Shifts `(Range<usize>, T)` entries cleanly across an inline IME preedit inserted
/// at `at` with byte length `len`.
pub(crate) fn shift_ranged_items<T: Clone>(
    items: &mut Vec<(Range<usize>, T)>,
    at: usize,
    len: usize,
) {
    if len == 0 || items.is_empty() {
        return;
    }
    let mut shifted = Vec::with_capacity(items.len() + 1);
    for (range, val) in items.drain(..) {
        if range.end <= at {
            shifted.push((range, val));
        } else if range.start >= at {
            shifted.push(((range.start + len)..(range.end + len), val));
        } else {
            shifted.push((range.start..at, val.clone()));
            shifted.push(((at + len)..(range.end + len), val));
        }
    }
    *items = shifted;
}
