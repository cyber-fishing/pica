//! Center-left spacious live preview column for Syntax Studio.
//!
//! Renders either the interactive built-in + custom syntax showcase or the user's
//! currently open workspace note (zero second document truth). Clicking any
//! built-in or custom syntax sample selects it in the Syntax Studio inspector.

use std::rc::Rc;

use super::view::choices;
use pica_buffer::Rope;
use pica_markdown::{CompiledSyntaxRules, DialectFlags, SyntaxTree, collect_protected_ranges};
use rune::{Cursor, El, ScrollSpec, col, row, text, text_input};
use rune_kit::ScrollBar as _;

use super::STUDIO_PREVIEW_SOURCE_KEY;
use super::draft::SyntaxStudioState;
use super::model::{StudioPreviewSource, StudioSelection};
use super::preview_blocks::{
    build_callout_preview, build_code_preview, build_heading_preview, build_quote_preview,
    build_rich_paragraph_preview, build_table_preview,
};
use super::view::{StudioLens, StudioViewConfig};
use crate::custom_syntax::{render_custom_block_card_rich, render_markdown_snippet};
use crate::i18n::{tr, tr_fmt};
use crate::layout_engine::DocumentStyleSheet;
use crate::style_customizer::SyntaxStyleTarget;
use crate::theme::focus_color;
use crate::ui_kit::{Tone, action_chip_tx};

/// Renders the spacious center-left live preview column.
pub(crate) fn preview_column<S: 'static>(
    studio: &SyntaxStudioState,
    cfg: &StudioViewConfig<'_>,
    active_note_preview: Option<El>,
    lens: &StudioLens<S>,
) -> El {
    let cfg = &StudioViewConfig {
        theme: cfg.paper_theme,
        ..*cfg
    };
    let theme = cfg.theme;
    let source_bar = preview_header_bar(studio, cfg, lens);

    let body = if studio.preview_source == StudioPreviewSource::ActiveNote
        && let Some(note_el) = active_note_preview
    {
        col()
            .key("syntax-studio-active-note-stage")
            .w_full()
            .grow(1.0)
            .min_w(0.0)
            .min_h(0.0)
            .child(note_el)
    } else {
        let showcase = builtin_and_custom_showcase(studio, cfg, lens);
        col()
            .key("syntax-studio-preview-scroll")
            .w_full()
            .grow(1.0)
            .min_w(0.0)
            .min_h(0.0)
            .scroll(ScrollSpec::default())
            .px(18.0)
            .py(16.0)
            .items_center()
            .child(
                col()
                    .w_full()
                    .max_w(720.0)
                    .min_w(0.0)
                    .gap(16.0)
                    .child(showcase),
            )
            .scroll_bar(&theme.kit())
    };

    col()
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .fill(theme.paper)
        .child(source_bar)
        .child(body)
}

fn preview_header_bar<S: 'static>(
    studio: &SyntaxStudioState,
    cfg: &StudioViewConfig<'_>,
    lens: &StudioLens<S>,
) -> El {
    let theme = cfg.theme;

    let labels = [
        tr("syntax_studio.preview_showcase"),
        tr("syntax_studio.preview_active_note"),
    ];
    let selected_idx = match studio.preview_source {
        StudioPreviewSource::Showcase => 0,
        StudioPreviewSource::ActiveNote if cfg.has_active_note => 1,
        StudioPreviewSource::ActiveNote => 0,
    };
    let l = Rc::clone(lens);
    let has_note = cfg.has_active_note;
    let seg = choices(
        STUDIO_PREVIEW_SOURCE_KEY,
        tr("syntax_studio.preview_source_label"),
        &labels,
        selected_idx,
        !has_note,
        theme,
        move |host: &mut S, idx, _tx| {
            let next = if idx == 1 && has_note {
                StudioPreviewSource::ActiveNote
            } else {
                StudioPreviewSource::Showcase
            };
            l(host).preview_source = next;
        },
    );
    let paper = Rc::clone(lens);
    row()
        .w_full()
        .min_w(0.)
        .items_center()
        .justify_between()
        .flex_wrap()
        .gap(6.)
        .px(14.)
        .py(9.)
        .child(seg)
        .child(action_chip_tx(
            "studio-paper",
            tr(if theme.dark {
                "syntax_studio.light_paper"
            } else {
                "syntax_studio.dark_paper"
            }),
            Tone::Subtle,
            false,
            false,
            theme,
            move |host: &mut S, _| paper(host).preview_dark = Some(!theme.dark),
        ))
}

pub(super) fn active_selection_label(studio: &SyntaxStudioState) -> String {
    match &studio.selection {
        StudioSelection::Builtin(target) => target.label(),
        StudioSelection::CustomInline { id, fallback_idx } => {
            studio.resolve_inline_rule(id, *fallback_idx).map_or_else(
                || id.clone(),
                |r| {
                    if r.name.is_empty() {
                        r.id.clone()
                    } else {
                        r.name.clone()
                    }
                },
            )
        }
        StudioSelection::CustomBlock { id, fallback_idx } => {
            studio.resolve_block_rule(id, *fallback_idx).map_or_else(
                || id.clone(),
                |r| {
                    if r.name.is_empty() {
                        r.id.clone()
                    } else {
                        r.name.clone()
                    }
                },
            )
        }
    }
}

fn builtin_and_custom_showcase<S: 'static>(
    studio: &SyntaxStudioState,
    cfg: &StudioViewConfig<'_>,
    lens: &StudioLens<S>,
) -> El {
    let sheet =
        DocumentStyleSheet::resolve(cfg.theme, cfg.base_typography, studio.preview_styles());
    let custom_first = matches!(
        studio.selection,
        StudioSelection::CustomInline { .. } | StudioSelection::CustomBlock { .. }
    );
    let builtin_card = builtin_document_card(studio, cfg, &sheet, lens);
    let custom_card = custom_syntax_preview_card(studio, cfg, &sheet, lens, custom_first);

    let mut stack = col()
        .key("settings-syntax-live-preview")
        .w_full()
        .min_w(0.0)
        .gap(16.0);
    if custom_first {
        let divider_builtin = col()
            .w_full()
            .min_w(0.0)
            .pt(16.0)
            .border_sides([1.0, 0.0, 0.0, 0.0], cfg.theme.rule)
            .child(builtin_card);
        stack = stack.child(custom_card).child(divider_builtin);
    } else {
        stack = stack.child(builtin_card).child(custom_card);
    }
    stack
}

#[allow(clippy::too_many_lines)]
fn builtin_document_card<S: 'static>(
    studio: &SyntaxStudioState,
    cfg: &StudioViewConfig<'_>,
    sheet: &DocumentStyleSheet,
    lens: &StudioLens<S>,
) -> El {
    let theme = cfg.theme;
    let active_builtin = match studio.selection {
        StudioSelection::Builtin(t) => Some(t),
        _ => None,
    };

    let inspectable = |key: &'static str, item: SyntaxStyleTarget, content: El| -> El {
        let is_sel = active_builtin == Some(item);
        let l = Rc::clone(lens);
        let mut wrap = col()
            .key(key)
            .role("button")
            .label(item.label())
            .focusable(true)
            .w_full()
            .min_w(0.0)
            .radius(6.0)
            .cursor(Cursor::Pointer)
            .focus_ring(1.5, 1.0, focus_color(theme))
            .on_press(move |host: &mut S, _tx: &mut rune::Tx| {
                l(host).select(StudioSelection::Builtin(item));
            });
        if is_sel {
            wrap = wrap.outline(1.0, 2.0, theme.accent.alpha(0.28));
        }
        wrap.child(content.a11y_hidden())
    };

    let heading_el = |level: u8, title_str: &'static str, key: &'static str| -> El {
        build_heading_preview(
            sheet,
            theme,
            cfg.base_typography.font_family.as_deref(),
            level,
            title_str,
            key,
        )
    };

    let h1_block = inspectable(
        "style-doc-h1",
        SyntaxStyleTarget::H1,
        heading_el(1, "强化学习与马尔可夫决策过程", "settings-preview-h1"),
    );

    let para_block = inspectable(
        "style-doc-paragraph",
        SyntaxStyleTarget::Paragraph,
        build_rich_paragraph_preview(sheet, theme, cfg.base_typography.font_family.as_deref()),
    );

    let h2_block = inspectable(
        "style-doc-h2",
        SyntaxStyleTarget::H2,
        heading_el(
            2,
            "价值函数与贝尔曼期望方程",
            "settings-preview-heading-level",
        ),
    );
    let callout_block = inspectable(
        "style-doc-callout",
        SyntaxStyleTarget::Callout,
        build_callout_preview(sheet, theme),
    );

    let math_tex =
        r"v_\pi(s) = \sum_a \pi(a \mid s) \sum_{s', r} p(s', r \mid s, a)\,[r + \gamma v_\pi(s')]";
    let math_max_w = (cfg.avail_width - 120.0).clamp(240.0, 520.0);
    let math_el = if let Some(store) = cfg.math_store {
        crate::rich_islands::math::block_math_element_styled_immediate(
            store,
            math_tex,
            theme,
            sheet,
            cfg.scale,
            Some("(1)"),
            Some(math_max_w),
        )
    } else {
        let local_store = crate::rich_islands::MathStore::new();
        crate::rich_islands::math::block_math_element_styled_immediate(
            &local_store,
            math_tex,
            theme,
            sheet,
            cfg.scale,
            Some("(1)"),
            Some(math_max_w),
        )
    };
    let math_block = inspectable(
        "style-doc-math",
        SyntaxStyleTarget::MathBlock,
        row()
            .key("math-block-studio-scroll-x")
            .w_full()
            .min_w(0.0)
            .scroll_x()
            .child(math_el),
    );

    let h3_block = inspectable(
        "style-doc-h3",
        SyntaxStyleTarget::H3,
        heading_el(3, "核心模块排版参数与状态对比", "settings-preview-h3"),
    );

    let table_block = inspectable(
        "style-doc-table",
        SyntaxStyleTarget::Table,
        build_table_preview(sheet, theme),
    );
    let quote_block = inspectable(
        "style-doc-quote",
        SyntaxStyleTarget::Quote,
        build_quote_preview(sheet, theme),
    );
    let code_block = inspectable(
        "style-doc-code",
        SyntaxStyleTarget::CodeBlock,
        build_code_preview(sheet, theme),
    );

    let pad_x = (cfg.base_typography.page_margin * 0.5).clamp(16.0, 48.0);
    let block_gap = cfg.base_typography.paragraph_spacing.clamp(8.0, 22.0);

    col()
        .key("style-studio-full-document")
        .w_full()
        .min_w(0.0)
        .px(pad_x)
        .py(22.0)
        .gap(block_gap)
        .radius(10.0)
        .fill(theme.paper)
        .child(h1_block)
        .child(para_block)
        .child(h2_block)
        .child(callout_block)
        .child(math_block)
        .child(h3_block)
        .child(table_block)
        .child(quote_block)
        .child(code_block)
}

fn custom_syntax_preview_card<S: 'static>(
    studio: &SyntaxStudioState,
    cfg: &StudioViewConfig<'_>,
    sheet: &DocumentStyleSheet,
    lens: &StudioLens<S>,
    custom_first: bool,
) -> El {
    let theme = cfg.theme;
    let merged = studio.merged_custom_rules().with_builtin_defaults();
    let safe_rules = merged.active_safe_subset();
    let compiled = CompiledSyntaxRules::compile(&safe_rules);

    let sample_text = studio.sample_markdown.text.as_str();
    let t0 = std::time::Instant::now();
    let rope = Rope::from(sample_text);
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
    let protected = collect_protected_ranges(&tree, &rope);
    let inline_hits = compiled.scan_inline(sample_text, 0, &protected);
    let mut block_hits = compiled.scan_blocks(&tree, &rope);
    let elapsed_us = t0.elapsed().as_micros();

    let selected_inline_id = match &studio.selection {
        StudioSelection::CustomInline { id, .. } => Some(id.as_str()),
        _ => None,
    };
    let selected_block_id = match &studio.selection {
        StudioSelection::CustomBlock { id, .. } => Some(id.as_str()),
        _ => None,
    };

    // Extract prose ONLY from real matches scanned against `sample_text` so a
    // synthetic fallback block below can never slice `sample_text` with foreign byte offsets.
    let prose_preview = extract_sample_prose(sample_text, &block_hits);

    // Synthesize a live sample match if the currently selected enabled block rule
    // does not yet appear in `sample_markdown` (e.g. after renaming `fence_type`).
    if let Some(sel_id) = selected_block_id
        && !block_hits
            .iter()
            .any(|m| m.effective_rule.id.eq_ignore_ascii_case(sel_id))
        && let Some(rule) = safe_rules
            .block
            .iter()
            .find(|r| r.enabled && r.id.eq_ignore_ascii_case(sel_id))
    {
        let fence = rule.fence_type.trim();
        let title = if rule.name.trim().is_empty() {
            fence
        } else {
            rule.name.trim()
        };
        let synth_src = match rule.kind {
            pica_markdown::CustomBlockKind::Directive => format!(":::{fence} 示例指令\n"),
            pica_markdown::CustomBlockKind::Fenced => {
                format!(
                    ":::{fence} {title}\n示例内容，支持 **粗体** 与行内公式 $a^2 + b^2$。\n:::\n"
                )
            }
        };
        let synth_rope = Rope::from(synth_src.as_str());
        let synth_tree = SyntaxTree::parse(&synth_rope, DialectFlags::pica());
        let synth_hits = compiled.scan_blocks(&synth_tree, &synth_rope);
        if let Some(mut hit) = synth_hits
            .into_iter()
            .find(|m| m.effective_rule.id.eq_ignore_ascii_case(sel_id))
        {
            hit.start_block_index = usize::MAX;
            block_hits.push(hit);
        }
    }

    let stats_line = tr_fmt!(
        "syntax_studio.preview_custom_stats",
        inline => inline_hits.len().to_string(),
        block => block_hits.len().to_string(),
        us => elapsed_us.to_string();
        "Matched inline/block rules"
    );

    // Prose outside fenced custom blocks (so inline rules and Markdown render cleanly).
    let math_ctx = cfg.math_store.map(|m| (m, cfg.scale));
    let mut rendered = col().w_full().min_w(0.0).gap(10.0);

    if !prose_preview.trim().is_empty() {
        let mut prose_box = col()
            .key("syntax-studio-custom-inline-sample")
            .w_full()
            .min_w(0.0)
            .px(12.0)
            .py(10.0)
            .radius(8.0)
            .fill(theme.sunken)
            .border(1.0, theme.rule.alpha(0.45));
        if selected_inline_id.is_some() {
            prose_box = prose_box.outline(1.5, 2.0, theme.accent.alpha(0.75));
        }
        prose_box = prose_box.child(render_markdown_snippet::<S>(
            &prose_preview,
            Some(&compiled),
            sheet.paragraph.font,
            sheet.paragraph.color,
            theme,
            sheet,
            math_ctx,
            None,
        ));
        rendered = rendered.child(prose_box);
    }

    if block_hits.is_empty() && inline_hits.is_empty() {
        rendered = rendered.child(
            text(tr("syntax_studio.preview_custom_empty"))
                .font(theme.detail)
                .color(theme.muted)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere(),
        );
    }

    let avail = (cfg.avail_width - 100.0).clamp(240.0, 680.0);
    for (idx, matched) in block_hits.iter().enumerate() {
        let default_collapsed = matched.effective_rule.default_collapsed.unwrap_or(false);
        let toggled = studio
            .preview_toggled_folds
            .contains(&matched.start_block_index);
        let is_collapsed = default_collapsed ^ toggled;
        let rule_id = matched.effective_rule.id.clone();
        let is_sel = selected_block_id.is_some_and(|s| s.eq_ignore_ascii_case(&rule_id));

        let l_toggle = Rc::clone(lens);
        let l_select = Rc::clone(lens);
        let select_id = rule_id.clone();

        let card = render_custom_block_card_rich::<S>(
            "syntax-studio-",
            format!("syntax-studio-custom-block-{idx}"),
            matched,
            &compiled,
            is_collapsed,
            true,
            avail,
            theme,
            sheet,
            math_ctx,
            None,
            move |host, bidx, _tx| {
                let st = l_toggle(host);
                if !st.preview_toggled_folds.remove(&bidx) {
                    st.preview_toggled_folds.insert(bidx);
                }
            },
            |_host, _off, _tx| {},
        );

        let mut wrap = col()
            .key(format!("syntax-studio-custom-block-wrap-{idx}"))
            .role("region")
            .label(select_id.clone())
            .w_full()
            .min_w(0.0)
            .radius(8.0)
            .cursor(Cursor::Pointer)
            .on_press(move |host: &mut S, _tx: &mut rune::Tx| {
                l_select(host).select(StudioSelection::CustomBlock {
                    id: select_id.clone(),
                    fallback_idx: idx,
                });
            })
            .child(card);
        if is_sel {
            wrap = wrap.outline(1.5, 2.0, theme.accent.alpha(0.75));
        }
        rendered = rendered.child(wrap);
    }

    let l_edit = Rc::clone(lens);
    let sample_editor = text_input(&studio.sample_markdown, theme.mono_xs)
        .key("syntax-studio-sample-input")
        .role("textbox")
        .label(tr("syntax_studio.preview_sample_label"))
        .color(theme.ink)
        .caret(theme.accent, theme.selection)
        .w_full()
        .h(78.0)
        .px(10.0)
        .py(8.0)
        .fill(theme.canvas)
        .border(1.0, theme.rule.alpha(0.75))
        .radius(6.0)
        .scroll(ScrollSpec::default())
        .focus_ring(1.5, 1.0, focus_color(theme))
        .on_edit(move |host| &mut l_edit(host).sample_markdown);

    let mut card = col()
        .key("syntax-studio-custom-preview")
        .w_full()
        .min_w(0.0)
        .gap(10.0);
    if !custom_first {
        card = card.pt(16.0).border_sides([1.0, 0.0, 0.0, 0.0], theme.rule);
    }
    card.child(
        row()
            .w_full()
            .min_w(0.0)
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(8.0)
            .child(
                text(tr("syntax_studio.preview_custom_title"))
                    .font(theme.label_sm)
                    .color(theme.ink)
                    .truncate()
                    .min_w(0.0),
            )
            .child(
                text(stats_line)
                    .font(theme.mono_xs)
                    .color(theme.muted)
                    .truncate()
                    .min_w(0.0),
            ),
    )
    .child(rendered)
    .child(
        col()
            .w_full()
            .min_w(0.0)
            .gap(4.0)
            .pt(4.0)
            .border_sides([1.0, 0.0, 0.0, 0.0], theme.rule.alpha(0.45))
            .child(
                text(tr("syntax_studio.preview_sample_label"))
                    .font(theme.micro)
                    .color(theme.muted)
                    .w_full()
                    .min_w(0.0)
                    .wrap_anywhere(),
            )
            .child(sample_editor),
    )
}

fn extract_sample_prose(sample: &str, blocks: &[pica_markdown::CustomBlockMatch]) -> String {
    if blocks.is_empty() {
        return sample.to_owned();
    }
    let floor = |idx: usize| -> usize {
        let mut i = idx.min(sample.len());
        while i > 0 && !sample.is_char_boundary(i) {
            i -= 1;
        }
        i
    };
    let mut out = String::new();
    let mut cursor = 0_usize;
    for b in blocks {
        let start = floor(b.byte_range.start);
        let end = floor(b.byte_range.end);
        if start > cursor {
            let chunk = sample[cursor..start].trim();
            if !chunk.is_empty() {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(chunk);
            }
        }
        cursor = cursor.max(end);
    }
    if cursor < sample.len() {
        let tail = sample[cursor..].trim();
        if !tail.is_empty() {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(tail);
        }
    }
    out
}
