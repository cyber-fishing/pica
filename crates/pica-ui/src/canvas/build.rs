//! Laying a presented block out: shaping its text and placing its leaves.

use gpui::{
    Hsla, SharedString, StrikethroughStyle, TextRun, UnderlineStyle, WindowTextSystem, font, px,
};
use pica_buffer::{BufferOffset, Rope, TextSource};
use pica_editor::{BlockPresentation, Leaf, LeafKind};

use crate::canvas::decor::{DecorationInput, decorations};
use crate::canvas::layout::{BlockLayout, LeafLayout, Row};
use crate::canvas::style::{
    ColorRole, LeafStyle, Mode, ResolvedStyle, SizeRole, leaf_style, resolve_run,
};
use crate::canvas::textmap::{BlockOffset, LeafText, ShapedIndex};
use crate::theme::Theme;

/// The narrowest text area a leaf is shaped for.
const MIN_TEXT_WIDTH: f32 = 48.0;

/// Everything shaping needs besides the block.
pub struct BuildContext<'a> {
    /// The theme.
    pub theme: &'a Theme,
    /// The text system to shape with.
    pub text_system: &'a WindowTextSystem,
    /// The width of the text column.
    pub width: f32,
    /// How the block is presented.
    pub mode: Mode,
}

/// Lays out `block`, which starts at `origin` in `text`. `at_document_end`
/// marks the last block of the document, whose final line break is shown as an
/// empty last line.
#[must_use]
pub fn layout_block(
    cx: &BuildContext<'_>,
    text: &Rope,
    origin: BufferOffset,
    block: &BlockPresentation,
    at_document_end: bool,
) -> BlockLayout {
    let live = cx.mode == Mode::Live;
    let gap = if live { cx.theme.leaf_spacing } else { 0.0 };
    let mut y = 0.0;
    let mut leaves = Vec::with_capacity(block.leaves.len());
    for (at, leaf) in block.leaves.iter().enumerate() {
        let next = block.leaves.get(at + 1);
        let last_of_document = at_document_end && next.is_none();
        let laid = layout_leaf(cx, text, origin, leaf, next, y, last_of_document);
        y += laid.height;
        if let Some(next) = next
            && !is_blank(leaf)
            && !is_blank(next)
        {
            y += gap;
        }
        leaves.push(laid);
    }
    let all_blank = block.leaves.iter().all(is_blank);
    let spacing = if live && !all_blank {
        cx.theme.block_spacing
    } else {
        0.0
    };
    let len = BufferOffset::range_len(&block.range);
    BlockLayout {
        height: y + spacing,
        leaves,
        range: BlockOffset::ZERO..BlockOffset::relative(origin, origin + len),
    }
}

fn is_blank(leaf: &Leaf) -> bool {
    matches!(leaf.kind, LeafKind::Blank)
}

fn layout_leaf(
    cx: &BuildContext<'_>,
    text: &Rope,
    origin: BufferOffset,
    leaf: &Leaf,
    next: Option<&Leaf>,
    top: f32,
    last_of_document: bool,
) -> LeafLayout {
    let theme = cx.theme;
    let live = cx.mode == Mode::Live;
    let style = leaf_style(&leaf.kind, cx.mode);
    let font_size = match style.size {
        SizeRole::Body => theme.base_font_size,
        SizeRole::Heading(level) => theme.heading_size(level),
    };
    let line_height = font_size * theme.line_height_ratio;
    let indent = if live {
        leaf.containers.len() as f32 * theme.container_indent
    } else {
        0.0
    };
    let pad = if style.surface.is_some() {
        theme.surface_padding
    } else {
        0.0
    };
    let text_left = indent + pad;
    let available = (cx.width - text_left - pad).max(MIN_TEXT_WIDTH);

    let tail = if last_of_document {
        tail_range(text, leaf)
    } else {
        None
    };
    let shaped = LeafText::build(text, origin, leaf.content_range.start, &leaf.runs, tail);
    let metrics = RowMetrics {
        font_size,
        line_height,
        width: available,
        blank_row: (live && is_blank(leaf)).then_some(line_height * theme.blank_line_ratio),
    };
    let mut rows = Vec::new();
    let mut row_top = 0.0;
    for line in shaped.lines() {
        let Some(row) = shape_row(cx, &shaped, &style, &metrics, &line, row_top) else {
            continue;
        };
        row_top += row.height;
        rows.push(row);
    }
    let height = row_top + 2.0 * pad;
    let text_top = top + pad;
    let markers_folded = live
        && leaf
            .runs
            .first()
            .is_none_or(|run| run.range.start >= leaf.content_range.start);
    let continues = |level: usize| {
        next.is_some_and(|next| {
            next.containers.get(level).is_some()
                && next.containers.get(level) == leaf.containers.get(level)
        })
    };
    let decorations = if live {
        decorations(&DecorationInput {
            theme,
            text_system: cx.text_system,
            width: cx.width,
            containers: &leaf.containers,
            markers_folded,
            continues: &continues,
            top,
            height,
            text_top,
            line_height,
            font_size,
        })
    } else {
        Vec::new()
    };
    let end = BlockOffset::relative(origin, leaf.range.end);
    LeafLayout {
        range: BlockOffset::relative(origin, leaf.range.start)..end,
        top,
        height,
        box_left: indent,
        text_left,
        text_top,
        surface: style.surface,
        rule: live && matches!(leaf.kind, LeafKind::ThematicBreak) && shaped.text.is_empty(),
        decorations,
        rows,
        map: shaped.map,
        newline_width: font_size * 0.4,
        at_document_end: last_of_document,
    }
}

/// The buffer range of the final line break of a leaf at the end of the
/// document, when the visible runs stop short of it.
fn tail_range(text: &Rope, leaf: &Leaf) -> Option<std::ops::Range<BufferOffset>> {
    let visible_end = leaf
        .runs
        .last()
        .map_or(leaf.content_range.start, |run| run.range.end);
    let end = leaf.range.end;
    let probe = text.slice(end.saturating_sub(2).max(visible_end)..end);
    let length = if probe.ends_with("\r\n") {
        2
    } else if probe.ends_with('\n') {
        1
    } else {
        return None;
    };
    Some(end.saturating_sub(length)..end)
}

/// The measurements shared by all rows of a leaf.
#[derive(Clone, Copy)]
struct RowMetrics {
    font_size: f32,
    line_height: f32,
    width: f32,
    /// The fixed height of a row in a blank leaf (Live mode).
    blank_row: Option<f32>,
}

fn shape_row(
    cx: &BuildContext<'_>,
    shaped: &LeafText,
    leaf: &LeafStyle,
    metrics: &RowMetrics,
    line: &std::ops::Range<ShapedIndex>,
    top: f32,
) -> Option<Row> {
    let theme = cx.theme;
    let RowMetrics {
        font_size,
        line_height,
        width,
        blank_row,
    } = *metrics;
    let runs: Vec<TextRun> = shaped
        .spans_in(line)
        .map(|(len, span)| text_run(theme, len, &resolve_run(span.style, span.linked, leaf)))
        .collect();
    let slice = shaped.text.get(line.start.get()..line.end.get())?;
    let lines = cx
        .text_system
        .shape_text(
            SharedString::from(slice.to_owned()),
            px(font_size),
            &runs,
            Some(px(width)),
            None,
        )
        .ok()?;
    let wrapped = lines.into_iter().next()?;
    let mut line_starts = vec![line.start];
    for boundary in &wrapped.wrap_boundaries {
        let glyph = wrapped
            .unwrapped_layout
            .runs
            .get(boundary.run_ix)
            .and_then(|run| run.glyphs.get(boundary.glyph_ix))?;
        line_starts.push(ShapedIndex::new(line.start.get() + glyph.index));
    }
    let height = blank_row.unwrap_or(line_height * line_starts.len() as f32);
    Some(Row {
        line: wrapped,
        range: line.clone(),
        top,
        height,
        line_height,
        line_starts,
        caret_dy: (height - line_height).min(0.0) / 2.0,
    })
}

fn text_run(theme: &Theme, len: usize, style: &ResolvedStyle) -> TextRun {
    let family = if style.mono {
        &theme.mono_font
    } else {
        &theme.body_font
    };
    let mut face = font(family.clone());
    if style.bold {
        face = face.bold();
    }
    if style.italic {
        face = face.italic();
    }
    let color: Hsla = match style.color {
        ColorRole::Text => theme.text,
        ColorRole::Muted => theme.text_muted,
        ColorRole::Link => theme.link,
    };
    TextRun {
        len,
        font: face,
        color,
        background_color: style.code_background.then_some(theme.code_background),
        underline: style.underline.then_some(UnderlineStyle {
            thickness: px(1.0),
            color: None,
            wavy: false,
        }),
        strikethrough: style.strike.then_some(StrikethroughStyle {
            thickness: px(1.0),
            color: None,
        }),
    }
}
