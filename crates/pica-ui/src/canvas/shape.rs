//! Shaping text into rows: the part of laying a leaf (or a table cell) out
//! that talks to the text system.

use std::ops::Range;

use gpui::{
    Font, Hsla, SharedString, StrikethroughStyle, TextRun, UnderlineStyle, font, px,
    transparent_black,
};
use pica_buffer::{BufferOffset, Rope, TextSource};
use pica_editor::{Leaf, Run, RunStyle, TokenClass};

use crate::canvas::build::BuildContext;
use crate::canvas::layout::Row;
use crate::canvas::style::{ColorRole, LeafStyle, ResolvedStyle, resolve_run};
use crate::canvas::textmap::{LeafText, ShapedIndex};
use crate::highlight::BufferScopeSpan;
use crate::math::inline::{self, Formula, Placeholder};
use crate::theme::Theme;

/// What a piece of text is shaped from.
pub(super) struct TextSpec<'a> {
    /// The start of the top-level block the text is in.
    pub origin: BufferOffset,
    /// Where positions map when no text is visible.
    pub fallback: BufferOffset,
    /// The runs to show.
    pub runs: &'a [Run],
    /// Inline formulas drawn over their placeholders.
    pub formulas: &'a [Formula],
    /// Fenced-code scopes in original buffer coordinates.
    pub scopes: &'a [BufferScopeSpan],
    /// The final line ending of the document to show as an empty last line.
    pub tail: Option<Range<BufferOffset>>,
    /// Leave out the syntax of inline markup (rendered table cells).
    pub strip_syntax: bool,
}

/// The shaped text of a leaf; inline formulas read as their placeholders.
pub(super) fn shape_text(
    cx: &BuildContext<'_>,
    text: &Rope,
    spec: TextSpec<'_>,
    (style, font_size): (&LeafStyle, f32),
) -> LeafText {
    let TextSpec {
        origin,
        fallback,
        runs,
        formulas,
        scopes,
        tail,
        strip_syntax,
    } = spec;
    let visible = |runs: &[Run]| -> Vec<Run> {
        runs.iter()
            .filter(|run| !(strip_syntax && run.style.contains(RunStyle::SYNTAX)))
            .cloned()
            .collect()
    };
    if formulas.is_empty() {
        return LeafText::build_with_scopes(text, origin, fallback, &visible(runs), scopes, tail);
    }
    let face = font_of(
        cx.theme,
        &resolve_run(RunStyle::empty(), TokenClass::Text, None, false, style),
    );
    let system = cx.text_system;
    let unit = system
        .advance(
            system.resolve_font(&face),
            px(font_size),
            inline::PLACEHOLDER,
        )
        .map_or(font_size * 0.3, |advance| f32::from(advance.width));
    let source = inline::Substituted::new(text, formulas, unit, cx.theme.math_inline_padding_x);
    let runs = visible(&inline::replace_runs(runs, formulas));
    LeafText::build_with_scopes(&source, origin, fallback, &runs, scopes, tail)
}

/// The buffer range of the final line break of a leaf at the end of the
/// document, when the visible runs stop short of it.
pub(super) fn tail_range(text: &Rope, leaf: &Leaf) -> Option<Range<BufferOffset>> {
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
pub(super) struct RowMetrics {
    pub font_size: f32,
    pub line_height: f32,
    pub width: f32,
    /// The fixed height of a row in a blank leaf (Live mode).
    pub blank_row: Option<f32>,
}

/// Shapes every line of `shaped` into rows stacked from the top; returns them
/// with their total height.
pub(super) fn shape_rows(
    cx: &BuildContext<'_>,
    shaped: &LeafText,
    leaf: &LeafStyle,
    metrics: &RowMetrics,
    placeholders: &[Placeholder],
) -> (Vec<Row>, f32) {
    let mut rows = Vec::new();
    let mut row_top = 0.0;
    for line in shaped.lines() {
        let Some(row) = shape_row(cx, shaped, leaf, metrics, &line, (row_top, placeholders)) else {
            continue;
        };
        row_top += row.height;
        rows.push(row);
    }
    (rows, row_top)
}

fn shape_row(
    cx: &BuildContext<'_>,
    shaped: &LeafText,
    leaf: &LeafStyle,
    metrics: &RowMetrics,
    line: &Range<ShapedIndex>,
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
            let mut run = text_run(
                theme,
                len,
                &resolve_run(span.style, span.class, span.scope, span.linked, leaf),
            );
            let start = span.range.start.max(line.start);
            let end = span.range.end.min(line.end);
            if placeholders.iter().any(|room| {
                // `spans_in` clips a style span at a long-line chunk boundary
                // but returns the original span. Containment also hides the
                // clipped pieces of an atomic placeholder, not just an exact
                // whole-span match.
                start < end && room.range.start <= start && end <= room.range.end
            }) {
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
    let mut wrapped = lines.into_iter().next()?;
    super::tracking::apply(&mut wrapped, theme.letter_spacing, width);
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
    let (family, fallbacks) = if style.mono {
        (&theme.mono_font, &theme.mono_font_fallbacks)
    } else {
        (&theme.body_font, &theme.body_font_fallbacks)
    };
    let mut face = font(family.clone());
    face.fallbacks = Some(fallbacks.clone());
    if style.bold {
        face = face.bold();
    } else if style.semibold {
        face.weight = theme.table_header_weight;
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
        ColorRole::Token(token) => theme.token_color(token),
        ColorRole::Scope(scope) => theme.scope_color(scope),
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
