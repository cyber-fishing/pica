//! Footnote (`[^id]`) & Glossary (`*[Term]: Definition`) hover/click popovers,
//! inline chips, and collapsible document-bottom glossary cards.
//!
//! Powered strictly by `pica_markdown::GlossaryIndex` (one lossless CST parser,
//! zero regex) and Rune's `El::anchored_fit` + `frosted_surface`.

use std::path::Path;

use pica_buffer::{BufferOffset, Rope, TextSource as _};
use pica_markdown::{DialectFlags, GlossaryBlock, GlossaryEntry, GlossarySource, SyntaxTree};
use rune::{
    Color, Cursor, El, InlineAlign, InlineBox, Span, Spring, SpringPair, TextStyle, Transition, Tx,
    col, row, text,
};

use crate::i18n::{text as i18n_text, tr};
use crate::rich_islands::math::{MathStore, inline_math_box_sized};
use crate::theme::{WorkbenchTheme, frosted_surface};

/// Maximum bytes read from an optional workspace-root `.pica-glossary.md` file.
const MAX_WORKSPACE_GLOSSARY_BYTES: u64 = 256 * 1024;
/// Conventional workspace-level glossary filename.
pub(crate) const WORKSPACE_GLOSSARY_FILE: &str = ".pica-glossary.md";

/// What kind of definition is shown inside the anchored popover.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DefinitionPopoverKind {
    /// A Markdown footnote reference (`[^id]`).
    Footnote {
        id: String,
        number: Option<u32>,
        body: String,
        def_offset: Option<BufferOffset>,
    },
    /// A PHP Markdown Extra / MkDocs glossary term (`*[Term]: Definition`).
    GlossaryTerm {
        term: String,
        definition: String,
        source: GlossarySource,
        def_offset: Option<BufferOffset>,
    },
}

/// Active anchored definition popover state for one workbench window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DefinitionPopover {
    /// Rune key of the inline pill or micro-trigger that anchored this popover.
    pub anchor_key: String,
    /// Footnote or glossary term payload.
    pub kind: DefinitionPopoverKind,
}

/// Loads optional workspace-root `.pica-glossary.md` entries safely (bounded to 256 KiB).
#[must_use]
pub(crate) fn load_workspace_glossary(root: &Path) -> Vec<GlossaryEntry> {
    let path = root.join(WORKSPACE_GLOSSARY_FILE);
    let Ok(meta) = std::fs::metadata(&path) else {
        return Vec::new();
    };
    if !meta.is_file() || meta.len() > MAX_WORKSPACE_GLOSSARY_BYTES {
        return Vec::new();
    }
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    pica_markdown::parse_workspace_glossary(&raw)
}

/// Builds a compact, quiet superscript footnote pill (`[^id]`) suitable for both
/// prose leaves and 2D table cells.
///
/// Returns `(width, height, baseline_from_top, element)` ready for `InlineBox`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn footnote_chip_widget<S: 'static>(
    anchor_key: String,
    id: String,
    number: Option<u32>,
    body: String,
    def_offset: Option<BufferOffset>,
    host_font_size: f32,
    theme: WorkbenchTheme,
    on_open: impl Fn(&mut S, DefinitionPopover, &mut Tx) + 'static,
) -> (f32, f32, f32, El) {
    let chip_text = number.map_or_else(|| id.clone(), |n| n.to_string());
    let char_count = chip_text.chars().count().max(1) as f32;
    let chip_w = (char_count * 6.5 + 10.0).clamp(18.0, 56.0);
    let chip_h = (host_font_size * 0.92).clamp(15.0, 18.0);
    // Align slightly elevated as a clean typographic superscript without expanding line height.
    let baseline = (chip_h * 0.88).min(chip_h);
    let key_for_open = anchor_key.clone();
    let payload = DefinitionPopover {
        anchor_key: key_for_open,
        kind: DefinitionPopoverKind::Footnote {
            id: id.clone(),
            number,
            body,
            def_offset,
        },
    };
    let pill = row()
        .key(anchor_key)
        .role("button")
        .label(format!("Footnote [^{id}]"))
        .w(chip_w)
        .h(chip_h)
        .center()
        .radius(4.0)
        .cursor(Cursor::Pointer)
        .fill(theme.accent.alpha(if theme.dark { 0.16 } else { 0.11 }))
        .hover(theme.accent.alpha(if theme.dark { 0.26 } else { 0.19 }))
        .border(
            1.0,
            theme.accent.alpha(if theme.dark { 0.34 } else { 0.26 }),
        )
        .on_press_tx(move |state: &mut S, tx| on_open(state, payload.clone(), tx))
        .child(
            text(chip_text)
                .font(TextStyle::new(10.0, 620.0).lh(12.0).mono())
                .color(theme.accent)
                .a11y_hidden(),
        );
    (chip_w + 3.0, chip_h, baseline, row().px(1.5).child(pill))
}

/// Builds a quiet micro-trigger (`ⓘ`) placed directly after a glossary term with
/// zero buffer bytes consumed, keeping native text wrapping & pointer hit-testing exact.
pub(crate) fn glossary_trigger_widget<S: 'static>(
    anchor_key: String,
    entry: &GlossaryEntry,
    host_font_size: f32,
    theme: WorkbenchTheme,
    on_open: impl Fn(&mut S, DefinitionPopover, &mut Tx) + 'static,
) -> (f32, f32, El) {
    let size = (host_font_size * 0.82).clamp(13.0, 15.0);
    let payload = DefinitionPopover {
        anchor_key: anchor_key.clone(),
        kind: DefinitionPopoverKind::GlossaryTerm {
            term: entry.term.clone(),
            definition: entry.definition.clone(),
            source: entry.source,
            def_offset: entry.def_range.as_ref().map(|r| r.start),
        },
    };
    let trigger = row()
        .key(anchor_key)
        .role("button")
        .label(format!("Term definition: {}", entry.term))
        .w(size)
        .h(size)
        .center()
        .radius(size * 0.5)
        .cursor(Cursor::Pointer)
        .fill(theme.accent.alpha(if theme.dark { 0.14 } else { 0.10 }))
        .hover(theme.accent.alpha(if theme.dark { 0.26 } else { 0.18 }))
        .on_press_tx(move |state: &mut S, tx| on_open(state, payload.clone(), tx))
        .child(
            text("i")
                .font(TextStyle::new(9.0, 680.0).lh(10.0).mono())
                .color(theme.accent.alpha(0.90))
                .a11y_hidden(),
        );
    (size + 3.0, size, row().px(1.5).child(trigger))
}

/// Builds a collapsible document-bottom Glossary card replacing raw `*[Term]: Definition`
/// lines in Live Preview and Reading modes.
#[allow(clippy::too_many_arguments)]
pub(crate) fn glossary_block_card<S: 'static>(
    block: &GlossaryBlock,
    expanded: bool,
    is_read_only: bool,
    theme: WorkbenchTheme,
    on_toggle_expand: impl Fn(&mut S, usize, &mut Tx) + 'static,
    on_edit_source: impl Fn(&mut S, BufferOffset, &mut Tx) + 'static,
) -> El {
    let idx = block.block_index;
    let count = block.entries.len();
    let title = i18n_text(
        "definitions.glossary_summary",
        &[("count".to_owned(), count.to_string())],
        &format!("Glossary · {count} terms"),
    );
    let toggle_label = if expanded {
        tr("definitions.collapse")
    } else {
        tr("definitions.expand")
    };

    let mut header_actions = row().items_center().gap(6.0).shrink_by(0.0).child(
        row()
            .key(format!("glossary-toggle-{idx}"))
            .role("button")
            .label(toggle_label.clone())
            .focusable(true)
            .h(22.0)
            .px(8.0)
            .center()
            .radius(4.0)
            .cursor(Cursor::Pointer)
            .fill(theme.hover)
            .hover(theme.active_tab)
            .on_press_tx(move |s: &mut S, tx| on_toggle_expand(s, idx, tx))
            .child(
                text(toggle_label)
                    .font(TextStyle::new(11.0, 500.0).lh(14.0))
                    .color(theme.muted)
                    .a11y_hidden(),
            ),
    );
    if !is_read_only {
        let edit_offset = block.range.start;
        let edit_label = tr("definitions.edit_source");
        header_actions = header_actions.child(
            row()
                .key(format!("glossary-edit-{idx}"))
                .role("button")
                .label(edit_label.clone())
                .focusable(true)
                .h(22.0)
                .px(8.0)
                .center()
                .radius(4.0)
                .cursor(Cursor::Pointer)
                .fill(Color::TRANSPARENT)
                .hover(theme.hover)
                .on_press_tx(move |s: &mut S, tx| on_edit_source(s, edit_offset, tx))
                .child(
                    text(edit_label)
                        .font(TextStyle::new(11.0, 480.0).lh(14.0))
                        .color(theme.muted)
                        .a11y_hidden(),
                ),
        );
    }

    let header = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .justify_between()
        .gap(10.0)
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .items_center()
                .gap(8.0)
                .child(
                    row()
                        .h(18.0)
                        .px(6.0)
                        .shrink_by(0.0)
                        .center()
                        .radius(4.0)
                        .fill(theme.accent.alpha(if theme.dark { 0.14 } else { 0.10 }))
                        .child(
                            text("GLOSSARY")
                                .font(TextStyle::new(9.5, 620.0).lh(12.0).mono())
                                .color(theme.accent)
                                .a11y_hidden(),
                        ),
                )
                .child(
                    text(title)
                        .grow(1.0)
                        .min_w(0.0)
                        .font(TextStyle::new(12.0, 520.0).lh(16.0))
                        .color(theme.ink)
                        .truncate(),
                ),
        )
        .child(header_actions);

    let mut card = col()
        .key(format!("glossary-card-{idx}"))
        .role("region")
        .label("Document glossary")
        .w_full()
        .min_w(0.0)
        .px(14.0)
        .py(10.0)
        .gap(8.0)
        .radius(8.0)
        .fill(theme.sunken.alpha(if theme.dark { 0.48 } else { 0.58 }))
        .border(1.0, theme.rule.alpha(0.75))
        .child(header);

    if expanded {
        let mut list = col()
            .w_full()
            .min_w(0.0)
            .pt(6.0)
            .gap(6.0)
            .border_sides([1.0, 0.0, 0.0, 0.0], theme.rule.alpha(0.55));
        for (i, entry) in block.entries.iter().enumerate() {
            list = list.child(
                row()
                    .key(format!("glossary-entry-{idx}-{i}"))
                    .w_full()
                    .min_w(0.0)
                    .items_start()
                    .gap(10.0)
                    .child(
                        text(entry.term.clone())
                            .w(116.0)
                            .shrink_by(0.0)
                            .font(TextStyle::new(12.0, 600.0).lh(17.0))
                            .color(theme.accent)
                            .wrap_anywhere(),
                    )
                    .child(
                        col().grow(1.0).min_w(0.0).child(
                            text(entry.definition.clone())
                                .w_full()
                                .min_w(0.0)
                                .font(TextStyle::new(12.0, 420.0).lh(17.0))
                                .color(theme.ink.alpha(0.90))
                                .wrap_anywhere(),
                        ),
                    ),
            );
        }
        card = card.child(list);
    }

    card
}

/// Builds the anchored frosted popover for a footnote or glossary term, supporting
/// inline Markdown (`**bold**`, `*italic*`, `` `code` ``, `==highlight==`) and live
/// RaTeX `$math$` right inside the card.
pub(crate) fn definition_popover_view<S: 'static>(
    popover: &DefinitionPopover,
    math: Option<(&MathStore, f32)>,
    theme: WorkbenchTheme,
    on_jump: impl Fn(&mut S, BufferOffset, &mut Tx) + 'static,
    on_close: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    let (badge, heading_title, body_md, def_offset) = match &popover.kind {
        DefinitionPopoverKind::Footnote {
            id,
            number,
            body,
            def_offset,
        } => {
            let label = number.map_or_else(
                || format!("[^ {id} ]"),
                |n| {
                    i18n_text(
                        "definitions.footnote_badge",
                        &[("id".to_owned(), format!("#{n} [^{id}]"))],
                        &format!("Footnote #{n} [^{id}]"),
                    )
                },
            );
            (label, None, body.as_str(), *def_offset)
        }
        DefinitionPopoverKind::GlossaryTerm {
            term,
            definition,
            source,
            def_offset,
        } => {
            let src_badge = match source {
                GlossarySource::Document => tr("definitions.source_document"),
                GlossarySource::Workspace => tr("definitions.source_workspace"),
            };
            (
                src_badge,
                Some(term.as_str()),
                definition.as_str(),
                *def_offset,
            )
        }
    };

    let body_el = render_rich_definition_body(body_md, math, theme);

    let mut card = col()
        .key("definition-popover-card")
        .w(360.0)
        .max_w(400.0)
        .min_w(0.0)
        .px(14.0)
        .py(11.0)
        .gap(7.0)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(
                    text(badge)
                        .font(TextStyle::new(10.5, 600.0).lh(14.0).mono())
                        .color(theme.accent)
                        .truncate()
                        .min_w(0.0)
                        .shrink(),
                )
                .child(
                    row()
                        .key("definition-popover-close")
                        .role("button")
                        .label(tr("definitions.close"))
                        .w(20.0)
                        .h(20.0)
                        .shrink_by(0.0)
                        .center()
                        .radius(4.0)
                        .cursor(Cursor::Pointer)
                        .hover(theme.hover)
                        .on_press_tx(move |s: &mut S, tx| on_close(s, tx))
                        .child(
                            text("×")
                                .font(theme.detail)
                                .color(theme.muted)
                                .a11y_hidden(),
                        ),
                ),
        );

    if let Some(term_title) = heading_title {
        card = card.child(
            text(term_title.to_owned())
                .w_full()
                .min_w(0.0)
                .font(TextStyle::new(13.5, 620.0).lh(18.0))
                .color(theme.ink)
                .wrap_anywhere(),
        );
    }

    card = card.child(col().w_full().min_w(0.0).child(body_el));

    if let Some(offset) = def_offset {
        let jump_label = tr("definitions.jump_to_definition");
        card = card.child(
            row()
                .w_full()
                .pt(4.0)
                .border_sides([1.0, 0.0, 0.0, 0.0], theme.rule.alpha(0.55))
                .justify_end()
                .child(
                    row()
                        .key("definition-popover-jump")
                        .role("button")
                        .label(jump_label.clone())
                        .h(22.0)
                        .px(8.0)
                        .center()
                        .radius(4.0)
                        .cursor(Cursor::Pointer)
                        .hover(theme.hover)
                        .on_press_tx(move |s: &mut S, tx| on_jump(s, offset, tx))
                        .child(
                            text(jump_label)
                                .font(TextStyle::new(11.0, 520.0).lh(14.0))
                                .color(theme.accent)
                                .a11y_hidden(),
                        ),
                ),
        );
    }

    let transition = Transition::scale(0.96)
        .combined(Transition::opacity())
        .springs(SpringPair::new(Spring::SNAPPY, Spring::SMOOTH));

    frosted_surface(card, theme, 8.0)
        .key("definition-popover")
        .transition(transition)
        .anchored_fit(
            &popover.anchor_key,
            rune::Side::Top,
            rune::Align::Start,
            6.0,
        )
}

/// Renders short definition Markdown (`**bold**`, `*italic*`, `` `code` ``, `==highlight==`,
/// and `$inline math$`) using Pica's canonical `pica-markdown` CST + RaTeX math store.
fn render_rich_definition_body(
    markdown: &str,
    math: Option<(&MathStore, f32)>,
    theme: WorkbenchTheme,
) -> El {
    let font = TextStyle::new(12.5, 420.0).lh(18.5);
    let trimmed = markdown.trim();
    if trimmed.is_empty() {
        return text(tr("definitions.missing_body"))
            .w_full()
            .min_w(0.0)
            .font(font)
            .color(theme.muted)
            .wrap_anywhere();
    }

    let rope = Rope::from(trimmed);
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
    let mut display = String::new();
    let mut spans: Vec<Span> = Vec::new();
    let mut inline_boxes: Vec<(usize, InlineBox, El)> = Vec::new();
    let mut math_idx = 0_usize;

    for (block_i, block) in tree.root().child_nodes().enumerate() {
        if block_i > 0 && !display.is_empty() {
            display.push('\n');
        }
        if let Some(content) =
            pica_markdown::cst::child_of_kind(&block, pica_markdown::SyntaxKind::InlineContent)
        {
            let resolved = tree.inline(&rope, &content);
            collect_inline_preview(
                &rope,
                &resolved,
                font.size,
                theme,
                math,
                &mut display,
                &mut spans,
                &mut inline_boxes,
                &mut math_idx,
            );
        } else {
            let slice = rope.slice(block.range());
            let s = slice.trim();
            if !s.is_empty() {
                display.push_str(s);
            }
        }
    }

    if display.is_empty() && inline_boxes.is_empty() {
        display.push_str(trimmed);
    }

    let mut out = text(display)
        .w_full()
        .min_w(0.0)
        .font(font)
        .color(theme.ink.alpha(0.92))
        .wrap_anywhere()
        .spans(spans);
    for (at, slot, widget) in inline_boxes {
        out = out.inline(at, slot, widget);
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn collect_inline_preview(
    rope: &Rope,
    node: &pica_markdown::RedNode,
    font_size: f32,
    theme: WorkbenchTheme,
    math: Option<(&MathStore, f32)>,
    display: &mut String,
    spans: &mut Vec<Span>,
    inline_boxes: &mut Vec<(usize, InlineBox, El)>,
    math_idx: &mut usize,
) {
    use pica_markdown::{RedElement, SyntaxKind};

    for child in node.children() {
        match child {
            RedElement::Token(tok) => {
                display.push_str(&rope.slice(tok.range()));
            }
            RedElement::Node(inner) => match inner.kind() {
                SyntaxKind::OpenDelim | SyntaxKind::CloseDelim => {}
                SyntaxKind::Strong => {
                    let start = display.len();
                    collect_inline_preview(
                        rope,
                        &inner,
                        font_size,
                        theme,
                        math,
                        display,
                        spans,
                        inline_boxes,
                        math_idx,
                    );
                    if display.len() > start {
                        spans.push(
                            Span::new(start, display.len())
                                .weight(660.0)
                                .color(theme.strong),
                        );
                    }
                }
                SyntaxKind::Emphasis => {
                    let start = display.len();
                    collect_inline_preview(
                        rope,
                        &inner,
                        font_size,
                        theme,
                        math,
                        display,
                        spans,
                        inline_boxes,
                        math_idx,
                    );
                    if display.len() > start {
                        spans.push(Span::new(start, display.len()).italic());
                    }
                }
                SyntaxKind::Highlight => {
                    let start = display.len();
                    collect_inline_preview(
                        rope,
                        &inner,
                        font_size,
                        theme,
                        math,
                        display,
                        spans,
                        inline_boxes,
                        math_idx,
                    );
                    if display.len() > start {
                        let bg = if theme.dark {
                            rune::oklcha(0.78, 0.14, 82.0, 0.24)
                        } else {
                            rune::oklcha(0.86, 0.14, 86.0, 0.36)
                        };
                        spans.push(Span::new(start, display.len()).bg(bg, 3.0));
                    }
                }
                SyntaxKind::CodeSpan => {
                    let literal = pica_markdown::cst::code_span_text(rope, &inner, false);
                    let start = display.len();
                    display.push_str(&literal);
                    if display.len() > start {
                        spans.push(
                            Span::new(start, display.len())
                                .mono()
                                .size((font_size * 0.90).max(10.5))
                                .color(theme.syntax.code)
                                .bg(theme.ink.alpha(if theme.dark { 0.09 } else { 0.06 }), 3.0),
                        );
                    }
                }
                SyntaxKind::InlineMath => {
                    let body = pica_markdown::cst::child_of_kind(&inner, SyntaxKind::MathBody)
                        .map(|b| rope.slice(b.range()).to_string())
                        .unwrap_or_default();
                    let trimmed = body.trim();
                    if let Some((store, scale)) = math
                        && let Some((w, h, baseline, el)) =
                            inline_math_box_sized(store, trimmed, font_size, theme.ink, scale)
                    {
                        let at = display.len();
                        let idx = *math_idx;
                        *math_idx += 1;
                        let fitted_w = w.min(310.0);
                        let fitted_h = if w > 310.0 {
                            (h * (310.0 / w)).max(8.0)
                        } else {
                            h
                        };
                        inline_boxes.push((
                            at,
                            InlineBox::new(fitted_w + 4.0, fitted_h)
                                .baseline(baseline.min(fitted_h))
                                .align(InlineAlign::Baseline),
                            row()
                                .key(format!("definition-popover-math-{idx}"))
                                .px(2.0)
                                .items_center()
                                .child(el.w(fitted_w).h(fitted_h)),
                        ));
                    } else {
                        let start = display.len();
                        display.push_str(trimmed);
                        if display.len() > start {
                            spans.push(Span::new(start, display.len()).mono().color(theme.accent));
                        }
                    }
                }
                SyntaxKind::Link => {
                    let start = display.len();
                    if let Some(lt) =
                        pica_markdown::cst::child_of_kind(&inner, SyntaxKind::LinkText)
                    {
                        let s = pica_markdown::cst::text_without_prefixes(rope, &lt);
                        let stripped = s
                            .strip_prefix('[')
                            .and_then(|x| x.strip_suffix(']'))
                            .unwrap_or(&s);
                        display.push_str(stripped);
                    }
                    if display.len() > start {
                        spans.push(
                            Span::new(start, display.len())
                                .color(theme.accent)
                                .underline(theme.accent),
                        );
                    }
                }
                _ => {
                    collect_inline_preview(
                        rope,
                        &inner,
                        font_size,
                        theme,
                        math,
                        display,
                        spans,
                        inline_boxes,
                        math_idx,
                    );
                }
            },
        }
    }
}
