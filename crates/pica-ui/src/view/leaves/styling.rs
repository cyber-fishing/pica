//! Caret inline slot builder, leaf font lookup, and canonical `RunStyle -> Span` styling.

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;

use pica_editor::{LeafKind, RunStyle, TokenClass};
use rune::{Color, El, InlineAlign, InlineBox, Span, TextStyle, el};

use crate::document::{LeafSnapshot, TextRun};
use crate::layout_engine::DocumentStyleSheet;
use crate::theme::WorkbenchTheme;
use crate::view::EDITOR_CARET;
use crate::view::inline_html::{baseline_offset_for_style, script_font_size};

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
    onscreen: Rc<Cell<bool>>,
) -> (InlineBox, El) {
    caret_slot_with_offset(theme, font, blink_on, live_fill, onscreen, [0.0, 0.0])
}

pub(super) fn caret_slot_with_offset(
    theme: WorkbenchTheme,
    font: TextStyle,
    blink_on: bool,
    live_fill: &rune::Live<Color>,
    onscreen: Rc<Cell<bool>>,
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

pub(in crate::view) fn run_span(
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
/// (`view/leaves`), interactive 2D GFM tables (`rich_islands/table.rs`), and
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
                span.weight(st.weight.unwrap_or(700.0)),
                host_size,
                Some(theme.ink),
                st.safe_radius(host_lh),
            );
        } else {
            span = span.weight(st.weight.unwrap_or(700.0));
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
            .size((host_size * 0.78).max(10.0))
            .weight(560.0)
            .color(theme.muted);
        if is_live {
            span = span.bg(theme.ink.alpha(if theme.dark { 0.08 } else { 0.055 }), 2.5);
        }
    } else if (style.contains(RunStyle::SUPERSCRIPT) || style.contains(RunStyle::SUBSCRIPT))
        && !is_syntax
    {
        span = span.size(script_font_size(host_size));
    }
    if style.contains(RunStyle::LINK) {
        let lk = sheet.link;
        let lk_color = lk.color.unwrap_or(theme.syntax.link);
        span = span.color(lk_color);
        if lk.underline {
            span = span.underline(lk_color.alpha(0.40));
        }
        if let Some(bg) = lk.background {
            span = span.bg(bg, lk.safe_radius(host_lh));
        }
    } else if !style.contains(RunStyle::FOOTNOTE_REF)
        && let Some(token_class) = class
    {
        let color = match token_class {
            TokenClass::Text | TokenClass::Heading | TokenClass::Table | TokenClass::Code => None,
            TokenClass::Marker
            | TokenClass::Delimiter
            | TokenClass::LinkTarget
            | TokenClass::Frontmatter
            | TokenClass::Html => Some(theme.muted),
            TokenClass::Math => Some(theme.syntax.ty),
            TokenClass::Link => Some(theme.syntax.link),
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
