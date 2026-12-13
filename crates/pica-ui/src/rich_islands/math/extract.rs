//! CST math formula extraction, cache keys, and Outline heading inline piece helpers.

use std::collections::HashSet;
use std::ops::Range;
use std::sync::Arc;

use pica_buffer::{BufferOffset, Rope, TextSource};
use pica_editor::{
    LeafKind, ProjectionPolicy, Run, RunStyle, TableView, ViewportProjection, present_block,
};
use pica_markdown::cst::{
    InlinePiece, child_of_kind, code_span_text, inline_pieces, text_without_prefixes,
};
use pica_markdown::{RedElement, RedNode, SyntaxKind, SyntaxTree, decode_reference};
use rune::Color;

use crate::theme::WorkbenchTheme;

use super::raster::color_to_srgb_bytes;
use super::*;

/// Returns the `(font_size, ink_color)` used for an Outline heading row at `level`,
/// keeping Outline math rendering and background CST warmup on identical cache keys.
#[must_use]
pub(crate) fn outline_heading_style(level: u8, theme: WorkbenchTheme) -> (f32, Color) {
    match level {
        1 => (12.5, theme.ink),
        2 => (12.0, theme.ink.alpha(0.86)),
        3 => (11.5, theme.ink.alpha(0.76)),
        _ => (11.5, theme.muted),
    }
}

/// Ordered inline piece of a heading extracted strictly from `pica-markdown`'s CST.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum HeadingPiece {
    /// Decoded plain text fragment.
    Text(String),
    /// Trimmed LaTeX body of an inline math (`$...$` / `$$...$$`) span.
    InlineMath(String),
}

/// Extracts ordered plain-text and inline-math pieces from the top-level heading
/// starting at `heading_start`, strictly reusing `pica-markdown`'s resolved inline CST
/// (matching `pica_markdown::outline` without regex or a second Markdown parser).
#[must_use]
pub(crate) fn heading_inline_pieces(
    rope: &Rope,
    tree: &SyntaxTree,
    heading_start: BufferOffset,
) -> Option<Vec<HeadingPiece>> {
    let heading = tree.top_level_block_at(heading_start)?;
    if heading.kind() != SyntaxKind::Heading {
        return None;
    }
    let content = child_of_kind(&heading, SyntaxKind::InlineContent)?;
    let resolved = tree.inline(rope, &content);
    let mut pieces = Vec::new();
    collect_heading_elements(rope, &resolved.children().collect::<Vec<_>>(), &mut pieces);
    trim_heading_pieces(&mut pieces);
    Some(pieces)
}

pub(super) fn push_heading_text(pieces: &mut Vec<HeadingPiece>, text: &str) {
    if text.is_empty() {
        return;
    }
    if let Some(HeadingPiece::Text(prev)) = pieces.last_mut() {
        prev.push_str(text);
    } else {
        pieces.push(HeadingPiece::Text(text.to_owned()));
    }
}

pub(super) fn collect_heading_elements(
    source: &(impl TextSource + ?Sized),
    children: &[RedElement],
    out: &mut Vec<HeadingPiece>,
) {
    for piece in inline_pieces(source, children) {
        match piece {
            InlinePiece::Text(text) => push_heading_text(out, &text),
            InlinePiece::Node(node) => collect_heading_node(source, node, out),
        }
    }
}

pub(super) fn collect_heading_node(
    source: &(impl TextSource + ?Sized),
    node: &RedNode,
    out: &mut Vec<HeadingPiece>,
) {
    match node.kind() {
        SyntaxKind::CodeSpan => push_heading_text(out, &code_span_text(source, node, false)),
        SyntaxKind::InlineMath => {
            if let Some(body) = child_of_kind(node, SyntaxKind::MathBody) {
                let raw = text_without_prefixes(source, &body);
                let trimmed = raw.trim();
                if !trimmed.is_empty() {
                    out.push(HeadingPiece::InlineMath(trimmed.to_owned()));
                }
            }
        }
        SyntaxKind::Link | SyntaxKind::Image => {
            if let Some(text_node) = child_of_kind(node, SyntaxKind::LinkText) {
                let children: Vec<RedElement> = text_node.children().collect();
                if let Some(inner) = children.get(1..children.len().saturating_sub(1)) {
                    collect_heading_elements(source, inner, out);
                }
            }
        }
        SyntaxKind::Autolink => {
            let raw = text_without_prefixes(source, node);
            let inner = raw
                .strip_prefix('<')
                .map_or(raw.as_str(), |rest| rest.strip_suffix('>').unwrap_or(rest));
            push_heading_text(out, inner);
        }
        SyntaxKind::Escape => {
            let raw = text_without_prefixes(source, node);
            push_heading_text(out, raw.get(1..).unwrap_or_default());
        }
        SyntaxKind::CharacterReference => {
            let raw = text_without_prefixes(source, node);
            let decoded = decode_reference(&raw);
            push_heading_text(out, decoded.as_deref().unwrap_or(&raw));
        }
        SyntaxKind::HardBreak | SyntaxKind::SoftBreak => push_heading_text(out, " "),
        SyntaxKind::InlineHtml
        | SyntaxKind::FootnoteRef
        | SyntaxKind::ContainerPrefix
        | SyntaxKind::OpenDelim
        | SyntaxKind::CloseDelim => {}
        _ => {
            let children: Vec<RedElement> = node.children().collect();
            collect_heading_elements(source, &children, out);
        }
    }
}

pub(super) fn trim_heading_pieces(pieces: &mut Vec<HeadingPiece>) {
    while let Some(HeadingPiece::Text(first)) = pieces.first_mut() {
        let trimmed = first.trim_start();
        if trimmed.is_empty() {
            pieces.remove(0);
        } else {
            if trimmed.len() != first.len() {
                *first = trimmed.to_owned();
            }
            break;
        }
    }
    while let Some(HeadingPiece::Text(last)) = pieces.last_mut() {
        let trimmed = last.trim_end();
        if trimmed.is_empty() {
            pieces.pop();
        } else {
            if trimmed.len() != last.len() {
                *last = trimmed.to_owned();
            }
            break;
        }
    }
}

/// Scheduling priority tier inside [`MathStore`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum MathPriority {
    /// Document-wide background pre-warming (silent cache fill; never wakes UI).
    Warmup = 0,
    /// Predictive near-viewport prefetch (silent cache fill; never wakes UI).
    Prefetch = 1,
    /// Currently visible in `view()` (LIFO newest-first; wakes UI on completion).
    Visible = 2,
}

/// Why a LaTeX formula could not be typeset or rasterized.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum MathError {
    /// The formula source is empty or whitespace-only.
    #[error("empty formula")]
    Empty,
    /// The formula exceeds [`MAX_SOURCE_BYTES`].
    #[error("formula is {len} bytes long, the limit is {max}")]
    TooLong {
        /// Actual byte length.
        len: usize,
        /// Configured ceiling.
        max: usize,
    },
    /// RaTeX failed to parse the formula.
    #[error("{0}")]
    Parse(String),
    /// The laid-out formula is invalid or exceeds pixel budgets.
    #[error("{0}")]
    Layout(String),
    /// Direct pixel rasterization failed.
    #[error("could not rasterise the formula: {0}")]
    Raster(String),
    /// The background worker panicked or could not start.
    #[error("the typesetter failed on this formula")]
    Internal,
}

/// An inline math span discovered from `pica-editor` CST runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct InlineMathSpan {
    /// Full buffer range including opening and closing `$` / `$$` delimiters.
    pub range: Range<BufferOffset>,
    /// Buffer range of the LaTeX body between delimiters.
    pub body: Range<BufferOffset>,
    /// Index range inside the leaf's `runs` slice.
    pub runs: Range<usize>,
    /// `true` for `$$ ... $$` display-style inline formulas.
    pub display: bool,
}

/// Returns the LaTeX body range of a math block leaf from its CST runs,
/// excluding fence delimiters.
#[cfg(test)]
#[must_use]
pub(crate) fn block_math_body(runs: &[Run]) -> Option<Range<BufferOffset>> {
    let mut body: Option<Range<BufferOffset>> = None;
    for run in runs
        .iter()
        .filter(|run| run.style.contains(RunStyle::MATH) && !run.style.contains(RunStyle::SYNTAX))
    {
        body = Some(match body {
            Some(seen) => seen.start.min(run.range.start)..seen.end.max(run.range.end),
            None => run.range.clone(),
        });
    }
    body
}

/// Returns the concatenated LaTeX body text of a math block leaf from its CST
/// runs, excluding fence delimiters (`$$`, `\[`, `\]`) and container prefixes
/// (`> `, list indentation) on every line.
#[must_use]
pub(crate) fn block_math_body_text(
    source: &(impl TextSource + ?Sized),
    runs: &[Run],
) -> Option<String> {
    let mut out = String::new();
    for run in runs
        .iter()
        .filter(|run| run.style.contains(RunStyle::MATH) && !run.style.contains(RunStyle::SYNTAX))
    {
        out.push_str(source.slice(run.range.clone()).as_ref());
    }
    let trimmed = out.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// Extracts single-line inline math spans directly from `pica-editor` runs.
#[must_use]
pub(crate) fn inline_math_spans(
    source: &(impl TextSource + ?Sized),
    runs: &[Run],
) -> Vec<InlineMathSpan> {
    let is_math = |run: &Run| run.style.contains(RunStyle::MATH);
    let is_delim = |run: &Run| run.style.contains(RunStyle::SYNTAX);
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(open) = runs
        .get(at..)
        .and_then(|rest| rest.iter().position(|run| is_math(run) && is_delim(run)))
        .map(|offset| at + offset)
    {
        at = open + 1;
        let is_display = runs.get(open).is_some_and(|first| {
            matches!(source.slice(first.range.clone()).as_ref(), "$$" | "\\[")
        });
        let mut body: Option<Range<BufferOffset>> = None;
        let mut close = None;
        for (index, run) in runs.iter().enumerate().skip(open + 1) {
            if !is_math(run) {
                break;
            }
            if is_delim(run) {
                close = Some(index);
                break;
            }
            if !is_display && source.slice(run.range.clone()).contains('\n') {
                break;
            }
            body = Some(match body {
                Some(seen) => seen.start..run.range.end,
                None => run.range.clone(),
            });
        }
        let Some(close_idx) = close else {
            continue;
        };
        let (Some(body), Some(first), Some(last)) = (body, runs.get(open), runs.get(close_idx))
        else {
            continue;
        };
        found.push(InlineMathSpan {
            range: first.range.start..last.range.end,
            body,
            runs: open..close_idx + 1,
            display: is_display,
        });
        at = close_idx + 1;
    }
    found
}

/// Content-addressed key capturing every visual parameter of a typeset formula.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct MathKey {
    /// Trimmed LaTeX source.
    pub source: Arc<str>,
    /// `true` for display (`$$`) style, `false` for inline (`$`) style.
    pub display: bool,
    /// Font size in logical points, encoded as IEEE-754 bits.
    pub font_bits: u32,
    /// Straight-alpha sRGB ink color `[r, g, b, a]`.
    pub color: [u8; 4],
    /// Display scale factor, encoded as IEEE-754 bits.
    pub scale_bits: u32,
}

impl MathKey {
    /// Constructs a canonical cache key for `source`, converting linear `color` to sRGB bytes.
    #[must_use]
    pub(crate) fn new(
        source: &str,
        display: bool,
        font_size: f32,
        color: Color,
        scale: f32,
    ) -> Self {
        let font = if font_size.is_finite() {
            font_size.max(1.0)
        } else {
            16.0
        };
        let scale = if scale.is_finite() {
            scale.clamp(0.5, 4.0)
        } else {
            1.0
        };
        Self {
            source: Arc::from(source.trim()),
            display,
            font_bits: font.to_bits(),
            color: color_to_srgb_bytes(color),
            scale_bits: scale.to_bits(),
        }
    }

    /// Canonical key matching [`block_math_element`] for a `$$ ... $$` block.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn for_block(source: &str, theme: WorkbenchTheme, scale: f32) -> Self {
        Self::new(
            source,
            true,
            theme.body.size * BLOCK_MATH_SCALE,
            theme.ink,
            scale,
        )
    }

    /// Canonical key matching [`inline_math_box_sized`] and [`inline_math_element`] for inline math.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn for_inline(source: &str, theme: WorkbenchTheme, scale: f32) -> Self {
        Self::new(source, false, theme.body.size, theme.ink, scale)
    }

    pub(super) fn font_size(&self) -> f32 {
        f32::from_bits(self.font_bits)
    }

    pub(super) fn scale(&self) -> f32 {
        f32::from_bits(self.scale_bits)
    }
}

/// Scans `block_range` of an immutable CoW `(rope, tree)` using `pica-editor`'s
/// canonical CST block projection and returns deduplicated [`MathKey`]s matching
/// `block_math_element_styled`, `inline_math_box_sized`, tables, and Outline headings.
/// Blocks without `'$'` are skipped in O(bytes) without invoking inline CST projection.
#[must_use]
pub(crate) fn extract_math_keys_with_sheet(
    rope: &Rope,
    tree: &SyntaxTree,
    block_range: Range<usize>,
    theme: WorkbenchTheme,
    sheet: &crate::layout_engine::DocumentStyleSheet,
    scale: f32,
    max_keys: usize,
) -> Vec<MathKey> {
    let total = tree.top_level_count();
    let start = block_range.start.min(total);
    let end = block_range.end.min(total);
    if start >= end || max_keys == 0 {
        return Vec::new();
    }
    // Whole-document warmup is common even for prose. Check chunk markers
    // before allocating any projection or slicing thousands of paragraphs.
    if start == 0
        && end == total
        && rope.find_literal("$").is_none()
        && rope.find_literal("\\").is_none()
    {
        return Vec::new();
    }
    let projection = ViewportProjection::new(rope, tree, ProjectionPolicy::LiveWysiwyg, &[], None);
    let mut keys = Vec::new();
    let mut seen: HashSet<MathKey> = HashSet::new();

    let source = rope.reader();
    for (offset, (_, range)) in tree
        .top_level_spans_from(start)
        .take(end - start)
        .enumerate()
    {
        if keys.len() >= max_keys {
            break;
        }
        let idx = start + offset;
        let block_slice = source.slice(range);
        if !block_slice.contains('$')
            && !block_slice.contains("\\(")
            && !block_slice.contains("\\[")
        {
            continue;
        }
        let Some(block) = present_block(rope, tree, &projection, idx) else {
            continue;
        };
        for leaf in &block.leaves {
            if keys.len() >= max_keys {
                break;
            }
            if matches!(leaf.kind, LeafKind::MathBlock) {
                if let Some(raw_src) = block_math_body_text(rope, &leaf.runs) {
                    let src = strip_latex_tag(&raw_src);
                    if !src.trim().is_empty() {
                        let key = MathKey::new(
                            src.as_ref(),
                            true,
                            sheet.math_block.font.size,
                            sheet.math_block.color,
                            scale,
                        );
                        if seen.insert(key.clone()) {
                            keys.push(key);
                        }
                    }
                }
            } else if matches!(leaf.kind, LeafKind::Table) {
                let header_end = TableView::at(tree, leaf.content_range.start)
                    .and_then(|tv| {
                        (0..tv.display_column_count())
                            .filter_map(|c| tv.cell_range(0, c))
                            .map(|r| r.end)
                            .max()
                    })
                    .unwrap_or(leaf.content_range.start);
                for span in inline_math_spans(rope, &leaf.runs) {
                    if keys.len() >= max_keys {
                        break;
                    }
                    let src = rope.slice(span.body.clone());
                    if !src.trim().is_empty() {
                        let font_size = if span.body.end <= header_end {
                            sheet.table_header_font.size
                        } else {
                            sheet.table_body_font.size
                        };
                        let key =
                            MathKey::new(&src, span.display, font_size, sheet.table.color, scale);
                        if seen.insert(key.clone()) {
                            keys.push(key);
                        }
                    }
                }
            } else {
                let inline_size = sheet.inline_math_size(&leaf.kind);
                let leaf_color = sheet.block_for_leaf(&leaf.kind).color;
                let outline_style = match leaf.kind {
                    LeafKind::Heading { level } => Some(outline_heading_style(level, theme)),
                    _ => None,
                };
                for span in inline_math_spans(rope, &leaf.runs) {
                    if keys.len() >= max_keys {
                        break;
                    }
                    let src = rope.slice(span.body);
                    if !src.trim().is_empty() {
                        let key = MathKey::new(&src, span.display, inline_size, leaf_color, scale);
                        if seen.insert(key.clone()) {
                            keys.push(key);
                        }
                        if let Some((out_size, out_color)) = outline_style
                            && keys.len() < max_keys
                        {
                            let out_key = MathKey::new(&src, false, out_size, out_color, scale);
                            if seen.insert(out_key.clone()) {
                                keys.push(out_key);
                            }
                        }
                    }
                }
            }
        }
    }
    keys
}

/// Convenience wrapper over [`extract_math_keys_with_sheet`] using default typography & styles.
#[cfg(test)]
#[must_use]
pub(crate) fn extract_math_keys_in_range(
    rope: &Rope,
    tree: &SyntaxTree,
    block_range: Range<usize>,
    theme: WorkbenchTheme,
    scale: f32,
    max_keys: usize,
) -> Vec<MathKey> {
    let sheet = crate::layout_engine::DocumentStyleSheet::resolve(
        theme,
        &pica_settings::TypographySettings::default(),
        &pica_settings::SyntaxStylesSettings::default(),
    );
    extract_math_keys_with_sheet(rope, tree, block_range, theme, &sheet, scale, max_keys)
}
