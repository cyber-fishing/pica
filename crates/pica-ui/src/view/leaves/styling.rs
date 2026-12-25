//! Caret inline slot builder, leaf font lookup, and canonical `RunStyle -> Span` styling.

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;

use pica_editor::{LeafKind, RunStyle, TokenClass};
use rune::{Color, El, InlineAlign, InlineBox, Span, TextStyle, el, row, text};

use crate::document::{LeafSnapshot, TextRun};
use crate::input_modality::CaretModality;
use crate::layout_engine::DocumentStyleSheet;
use crate::theme::WorkbenchTheme;
use crate::view::inline_html::{baseline_offset_for_style, script_font_size};
use crate::view::{EDITOR_CARET, EDITOR_CARET_MODALITY, EDITOR_IME_CORNER_KEY};

/// Caret mount, blink, and input-method modality state for the active editor pane.
#[derive(Clone)]
pub(crate) enum CaretDisplay {
    Hidden,
    Visible {
        blink_on: bool,
        live_fill: rune::Live<Color>,
        onscreen: Rc<Cell<bool>>,
        upstream_right_dx: Option<f32>,
        modality: CaretModality,
        show_caret_badges: bool,
    },
}

impl CaretDisplay {
    pub(crate) fn from_window(
        is_focused_pane: bool,
        window: &crate::state::WindowState,
        theme: WorkbenchTheme,
    ) -> Self {
        if is_focused_pane && window.editor_focused {
            let modality = window.caret_modality();
            let blink_on = window.caret_blink_visible || modality.composing || rune::is_headless();
            let fill = if blink_on {
                modality.caret_color(theme)
            } else {
                Color::TRANSPARENT
            };
            if window.caret_fill.get() != fill {
                window.caret_fill.set(fill);
            }
            let upstream_right_dx = window
                .caret_affinity
                .filter(|a| a.affinity == crate::state::CaretAffinity::Upstream)
                .map(|a| a.upstream_right_dx);
            let show_caret_badges = window.ime_indicator_visible(window.sub.last_clock_secs)
                && window
                    .settings_panel
                    .applied_settings()
                    .editor
                    .ime_indicator_position
                    == pica_settings::ImeIndicatorPosition::Caret;
            Self::Visible {
                blink_on,
                live_fill: window.caret_fill.clone(),
                onscreen: Rc::clone(&window.caret_onscreen),
                upstream_right_dx,
                modality,
                show_caret_badges,
            }
        } else {
            Self::Hidden
        }
    }
}

/// Renders a calm, non-focus-stealing editor-corner IME & Caps Lock badge (#582)
/// when `ImeIndicatorPosition::Corner` is selected and the editor is focused.
pub(crate) fn editor_ime_corner_badge(
    is_focused_pane: bool,
    window: &crate::state::WindowState,
    theme: WorkbenchTheme,
) -> Option<El> {
    if !is_focused_pane
        || window
            .settings_panel
            .applied_settings()
            .editor
            .ime_indicator_position
            != pica_settings::ImeIndicatorPosition::Corner
        || !window.ime_indicator_visible(window.sub.last_clock_secs)
    {
        return None;
    }
    let modality = window.caret_modality();
    let label = modality.status_label();
    let is_accent = modality.is_cjk() || modality.composing;
    let (bg, fg) = if is_accent {
        let ink = if theme.dark {
            theme.sunken
        } else {
            Color::WHITE
        };
        (theme.accent, ink)
    } else if modality.is_caps_lock() {
        (theme.strong, theme.paper)
    } else {
        (theme.sunken, theme.ink.alpha(0.86))
    };
    Some(
        row()
            .key(EDITOR_IME_CORNER_KEY)
            .role("status")
            .label(label)
            .inert()
            .motion(rune::Spring::NONE)
            .px(7.0)
            .py(3.0)
            .radius(5.0)
            .fill(bg)
            .outline(1.0, 0.0, theme.rule.alpha(0.5))
            .pin(None, None, Some(18.0), Some(14.0))
            .child(
                text(label)
                    .font(theme.mono_xs)
                    .color(fg)
                    .single_line()
                    .a11y_hidden(),
            ),
    )
}

/// Builds a zero-advance keyed inline slot containing a thickened vertical caret
/// bar with a single unified **above-caret** modality/case badge
/// (`EDITOR_CARET_MODALITY`):
/// - Idle: displays both input method and case (`en`, `EN`, `CAPS`, `拼`, `拼⇧`,
///   `拼·A`, `双`, `五`, `Rime`, ...).
/// - Composing: collapses to a slim accent cap above the caret during lowercase
///   Pinyin, or shows `⇧A` / `A` when uppercase Pinyin / Caps Lock is active.
///
/// The space beneath the caret stays completely clear so it never collides with
/// macOS 14+ native below-caret input-source pills or IME candidate popups.
pub(crate) fn caret_slot(
    theme: WorkbenchTheme,
    font: TextStyle,
    blink_on: bool,
    live_fill: &rune::Live<Color>,
    onscreen: Rc<Cell<bool>>,
    modality: CaretModality,
    show_caret_badges: bool,
) -> (InlineBox, El) {
    caret_slot_with_offset(
        theme,
        font,
        blink_on,
        live_fill,
        onscreen,
        [0.0, 0.0],
        modality,
        show_caret_badges,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn caret_slot_with_offset(
    theme: WorkbenchTheme,
    font: TextStyle,
    blink_on: bool,
    live_fill: &rune::Live<Color>,
    onscreen: Rc<Cell<bool>>,
    offset_xy: [f32; 2],
    modality: CaretModality,
    show_caret_badges: bool,
) -> (InlineBox, El) {
    let slot_h = font.size.max(1.0);
    let caret_h = (font.size * 1.16).min(font.line_px()).max(slot_h);
    let caret_w = modality.caret_width();
    let top_offset = -((caret_h - slot_h) * 0.5) + offset_xy[1];
    let fill = if blink_on {
        modality.caret_color(theme)
    } else {
        Color::TRANSPARENT
    };
    let slot = InlineBox::new(0.0, slot_h).align(InlineAlign::TextCenter);
    let bar = el()
        .key(EDITOR_CARET)
        .no_scroll_anchor()
        .motion(rune::Spring::NONE)
        .size(caret_w, caret_h)
        .pin(Some(offset_xy[0]), Some(top_offset), None, None)
        .radius(caret_w * 0.35)
        .fill(fill)
        .live_fill(live_fill)
        .on_visible_any(move |visible, tx| {
            onscreen.set(visible);
            tx.live_only();
        })
        .ime_cursor()
        .a11y_hidden();

    if !show_caret_badges {
        let wrapper = el()
            .key("editor-caret-slot")
            .no_scroll_anchor()
            .motion(rune::Spring::NONE)
            .size(0.0, slot_h)
            .child(bar)
            .a11y_hidden();
        return (slot, wrapper);
    }

    let (badge_w, badge_h) = modality.above_badge_size();
    let badge_x = offset_xy[0] - (badge_w - caret_w) * 0.5;
    let badge_y = top_offset - badge_h + 1.0;
    let badge = if let Some(badge_label) = modality.tag_label() {
        let uppercase_state = modality.is_caps_lock() || modality.is_shift_or_upper_preedit();
        let (badge_fill, badge_ink, badge_font) = if uppercase_state {
            let font = if modality.is_cjk() && !modality.composing {
                TextStyle::new(8.0, 700.0).lh(10.0)
            } else {
                TextStyle::new(8.0, 700.0).lh(10.0).mono()
            };
            (theme.strong, theme.paper, font)
        } else if modality.is_cjk() {
            let fg = if theme.dark {
                theme.sunken
            } else {
                Color::WHITE
            };
            (theme.accent, fg, TextStyle::new(8.5, 700.0).lh(10.0))
        } else {
            (
                theme.sunken,
                theme.ink.alpha(0.84),
                TextStyle::new(7.5, 650.0).lh(9.5).mono(),
            )
        };
        row()
            .key(EDITOR_CARET_MODALITY)
            .label(modality.status_label())
            .no_scroll_anchor()
            .motion(rune::Spring::NONE)
            .size(badge_w, badge_h)
            .pin(Some(badge_x), Some(badge_y), None, None)
            .center()
            .radius(2.5)
            .fill(badge_fill)
            .child(
                text(badge_label)
                    .font(badge_font)
                    .color(badge_ink)
                    .single_line()
                    .a11y_hidden(),
            )
            .a11y_hidden()
    } else {
        el().key(EDITOR_CARET_MODALITY)
            .label(modality.status_label())
            .no_scroll_anchor()
            .motion(rune::Spring::NONE)
            .size(badge_w, badge_h)
            .pin(Some(badge_x), Some(badge_y), None, None)
            .radius(badge_h * 0.5)
            .fill(theme.accent)
            .a11y_hidden()
    };

    let wrapper = el()
        .key("editor-caret-slot")
        .no_scroll_anchor()
        .motion(rune::Spring::NONE)
        .size(0.0, slot_h)
        .child(bar)
        .child(badge)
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
            span = span.underline(lk_color.alpha(0.28));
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
            | TokenClass::Html
            | TokenClass::Math => Some(theme.muted),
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
