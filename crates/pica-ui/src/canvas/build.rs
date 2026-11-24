//! Laying a presented block out: shaping its text and placing its leaves.

use std::sync::Arc;

use gpui::{
    Font, Hsla, SharedString, StrikethroughStyle, TextRun, UnderlineStyle, WindowTextSystem, font,
    px, transparent_black,
};
use pica_buffer::{BufferOffset, Rope, TextSource};
use pica_editor::{BlockPresentation, Leaf, LeafKind, RunStyle};

use crate::canvas::decor::{Decoration, DecorationInput, decorations};
use crate::canvas::geometry::Rect;
use crate::canvas::layout::{BlockLayout, LeafLayout, MathBox, MathDep, Row};
use crate::canvas::style::{
    ColorRole, LeafStyle, Mode, ResolvedStyle, SizeRole, leaf_style, resolve_run,
};
use crate::canvas::textmap::{BlockOffset, LeafText, ShapedIndex};
use crate::math::inline::{self, Formula, Placeholder};
use crate::math::leaf::{self, BlockMath};
use crate::math::{MathContext, MathImage};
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
    /// Where typeset formulas come from.
    pub math: MathContext<'a>,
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
    let mut math = Vec::new();
    let mut leaves = Vec::with_capacity(block.leaves.len());
    for (at, leaf) in block.leaves.iter().enumerate() {
        let next = block.leaves.get(at + 1);
        let last_of_document = at_document_end && next.is_none();
        let site = Site {
            origin,
            top: y,
            next,
            last_of_document,
        };
        let laid = layout_leaf(cx, text, leaf, site, &mut math);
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
        math,
    }
}

fn is_blank(leaf: &Leaf) -> bool {
    matches!(leaf.kind, LeafKind::Blank)
}

/// Where a leaf sits: the start of its block, its top in the block, the leaf
/// after it and whether it ends the document.
#[derive(Clone, Copy)]
struct Site<'a> {
    origin: BufferOffset,
    top: f32,
    next: Option<&'a Leaf>,
    last_of_document: bool,
}

/// What a leaf draws instead of, or besides, its text.
struct Formulas {
    /// The typeset block formula that replaces the leaf's source.
    rendered: Option<Arc<MathImage>>,
    /// The leaf shows no source at all (typeset, or waiting for the render).
    hides_source: bool,
    /// The typeset formula shown below the revealed source.
    preview: Option<Arc<MathImage>>,
    /// The formula is broken.
    failed: bool,
    /// Inline formulas drawn over their placeholders.
    inline: Vec<Formula>,
}

fn formulas_of(
    cx: &BuildContext<'_>,
    text: &Rope,
    origin: BufferOffset,
    leaf: &Leaf,
    font_size: f32,
    deps: &mut Vec<MathDep>,
) -> Formulas {
    let mut formulas = Formulas {
        rendered: None,
        hides_source: false,
        preview: None,
        failed: false,
        inline: Vec::new(),
    };
    if cx.mode != Mode::Live {
        return formulas;
    }
    match leaf::present(&cx.math, cx.theme, text, origin, leaf, deps) {
        Some(BlockMath::Rendered(image)) => {
            formulas.rendered = Some(image);
            formulas.hides_source = true;
        }
        Some(BlockMath::Placeholder) => formulas.hides_source = true,
        Some(BlockMath::Source { preview, failed }) => {
            formulas.preview = preview;
            formulas.failed = failed;
        }
        None if !matches!(leaf.kind, LeafKind::MathBlock) => {
            let at = (font_size, cx.theme.text);
            formulas.inline = inline::plan(&cx.math, text, origin, leaf, at, deps);
        }
        None => {}
    }
    formulas
}

/// The size of `image` painted into `available` logical pixels of width.
fn fit(image: &MathImage, available: f32) -> (f32, f32) {
    if image.width > available && image.width > 0.0 {
        (available, image.height * available / image.width)
    } else {
        (image.width, image.height)
    }
}

fn layout_leaf(
    cx: &BuildContext<'_>,
    text: &Rope,
    leaf: &Leaf,
    site: Site<'_>,
    deps: &mut Vec<MathDep>,
) -> LeafLayout {
    let Site {
        origin,
        top,
        next,
        last_of_document,
    } = site;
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
    let formulas = formulas_of(cx, text, origin, leaf, font_size, deps);
    let surface = if formulas.rendered.is_some() {
        None
    } else {
        style.surface
    };
    let pad = if surface.is_some() {
        theme.surface_padding
    } else {
        0.0
    };
    let text_left = indent + pad;
    let available = (cx.width - text_left - pad).max(MIN_TEXT_WIDTH);

    let tail = if last_of_document && !formulas.hides_source {
        tail_range(text, leaf)
    } else {
        None
    };
    let shaped = shape_text(
        cx,
        text,
        (origin, leaf),
        &formulas,
        (&style, font_size),
        tail,
    );
    let placeholders = inline::placeholders(&shaped, origin, &formulas.inline);
    let metrics = RowMetrics {
        font_size,
        line_height,
        width: available,
        blank_row: (live && is_blank(leaf)).then_some(line_height * theme.blank_line_ratio),
    };
    let mut rows = Vec::new();
    let mut row_top = 0.0;
    let lines = if formulas.rendered.is_some() {
        Vec::new()
    } else {
        shaped.lines()
    };
    for line in lines {
        let Some(row) = shape_row(
            cx,
            &shaped,
            &style,
            &metrics,
            &line,
            (row_top, &placeholders),
        ) else {
            continue;
        };
        row_top += row.height;
        rows.push(row);
    }
    let room = cx.width - indent;
    let centred = |width: f32| indent + ((room - width) / 2.0).max(0.0);
    let mut height = row_top + 2.0 * pad;
    let mut math = Vec::new();
    if let Some(image) = &formulas.rendered {
        let (w, h) = fit(image, room.max(MIN_TEXT_WIDTH));
        height = h + 2.0 * theme.math_block_padding;
        math.push(MathBox {
            image: Arc::clone(image),
            x: centred(w),
            y: top + theme.math_block_padding,
            w,
            h,
        });
    } else if let Some(image) = &formulas.preview {
        let (w, h) = fit(image, room.max(MIN_TEXT_WIDTH));
        let gap = theme.math_block_padding;
        math.push(MathBox {
            image: Arc::clone(image),
            x: centred(w),
            y: top + pad + row_top + gap,
            w,
            h,
        });
        height += gap + h;
    }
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
    let mut decorations = if live {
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
    if formulas.failed {
        decorations.push(Decoration::Outline {
            rect: Rect {
                x: indent,
                y: top,
                w: room.max(0.0),
                h: height,
            },
            color: theme.math_error,
            width: 1.0,
            radius: theme.corner_radius,
        });
    }
    let end = BlockOffset::relative(origin, leaf.range.end);
    let mut laid = LeafLayout {
        range: BlockOffset::relative(origin, leaf.range.start)..end,
        top,
        height,
        box_left: indent,
        text_left,
        text_top,
        surface,
        rule: live && matches!(leaf.kind, LeafKind::ThematicBreak) && shaped.text.is_empty(),
        decorations,
        rows,
        map: shaped.map,
        math,
        newline_width: font_size * 0.4,
        at_document_end: last_of_document,
    };
    let inline_boxes = laid.place_inline(&placeholders);
    laid.math.extend(inline_boxes);
    laid
}

/// The shaped text of a leaf; inline formulas read as their placeholders.
fn shape_text(
    cx: &BuildContext<'_>,
    text: &Rope,
    (origin, leaf): (BufferOffset, &Leaf),
    shown: &Formulas,
    (style, font_size): (&LeafStyle, f32),
    tail: Option<std::ops::Range<BufferOffset>>,
) -> LeafText {
    let fallback = leaf.content_range.start;
    let runs = if shown.hides_source {
        &[]
    } else {
        &leaf.runs[..]
    };
    let formulas = &shown.inline;
    if formulas.is_empty() {
        return LeafText::build(text, origin, fallback, runs, tail);
    }
    let face = font_of(cx.theme, &resolve_run(RunStyle::empty(), false, style));
    let system = cx.text_system;
    let unit = system
        .advance(system.resolve_font(&face), px(font_size), '.')
        .map_or(font_size * 0.3, |advance| f32::from(advance.width));
    let source = inline::Substituted::new(text, formulas, unit);
    let runs = inline::replace_runs(runs, formulas);
    LeafText::build(&source, origin, fallback, &runs, tail)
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
    (top, placeholders): (f32, &[Placeholder]),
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
        .map(|(len, span)| {
            let mut run = text_run(theme, len, &resolve_run(span.style, span.linked, leaf));
            if placeholders.iter().any(|room| room.range == span.range) {
                // The room of an inline formula: the image is painted over it.
                run.color = transparent_black();
            }
            run
        })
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
    // A line with a tall formula on it grows to fit the image.
    let (ascent, descent) = (
        f32::from(wrapped.unwrapped_layout.ascent),
        f32::from(wrapped.unwrapped_layout.descent),
    );
    let line_height = placeholders
        .iter()
        .filter(|room| line.start <= room.range.start && room.range.start < line.end)
        .map(|room| room.line_height_for(ascent, descent))
        .fold(line_height, f32::max);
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

/// The font a resolved style is shaped with.
fn font_of(theme: &Theme, style: &ResolvedStyle) -> Font {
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
    face
}

fn text_run(theme: &Theme, len: usize, style: &ResolvedStyle) -> TextRun {
    let face = font_of(theme, style);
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
