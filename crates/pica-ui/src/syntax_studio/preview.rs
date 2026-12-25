//! Center-left live preview column for Syntax Studio.
//!
//! Renders either a clean 1:1 single-element sample for the currently selected
//! built-in style / custom rule, or the user's active open workspace note.
//! Zero mixed showcase prose, zero debug timing stats, and zero clipped sample
//! source editor.

use std::rc::Rc;

use pica_buffer::Rope;
use pica_markdown::{
    CompiledSyntaxRules, CustomBlockKind, CustomBlockRule, CustomInlineRule, DialectFlags,
    SyntaxTree,
};
use rune::{El, ScrollSpec, col, row, text};
use rune_kit::ScrollBar as _;

use super::draft::SyntaxStudioState;
use super::model::{StudioPreviewSource, StudioSelection};
use super::preview_builtin::builtin_single_sample;
use super::view::{StudioLens, StudioViewConfig, choices};
use super::{STUDIO_PREVIEW_SOURCE_KEY, STUDIO_SINGLE_PREVIEW_KEY};
use crate::custom_syntax::{render_custom_block_card_rich, render_markdown_snippet};
use crate::i18n::tr;
use crate::layout_engine::DocumentStyleSheet;
use crate::style_customizer::SyntaxStyleTarget;
use crate::theme::WorkbenchTheme;
use crate::ui_kit::{Tone, action_chip_tx, notice_banner};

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
        let single = single_element_sample(studio, cfg, lens);
        col()
            .key("syntax-studio-preview-scroll")
            .w_full()
            .grow(1.0)
            .min_w(0.0)
            .min_h(0.0)
            .scroll(ScrollSpec::default())
            .px(24.0)
            .py(28.0)
            .items_center()
            .child(col().w_full().max_w(720.0).min_w(0.0).child(single))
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

fn active_selection_token(studio: &SyntaxStudioState) -> String {
    match &studio.selection {
        StudioSelection::Builtin(target) => match target {
            SyntaxStyleTarget::Paragraph => "Aa",
            SyntaxStyleTarget::Strong => "**bold**",
            SyntaxStyleTarget::Emphasis => "*italic*",
            SyntaxStyleTarget::InlineCode => "`code`",
            SyntaxStyleTarget::Link => "[link](url)",
            SyntaxStyleTarget::Strikethrough => "~~strike~~",
            SyntaxStyleTarget::Highlight => "==mark==",
            SyntaxStyleTarget::H1 => "# H1",
            SyntaxStyleTarget::H2 => "## H2",
            SyntaxStyleTarget::H3 => "### H3",
            SyntaxStyleTarget::Quote => "> quote",
            SyntaxStyleTarget::Callout => "> [!INFO]",
            SyntaxStyleTarget::CodeBlock => "```rust",
            SyntaxStyleTarget::Table => "| A | B |",
            SyntaxStyleTarget::MathBlock => "$$ ... $$",
        }
        .to_owned(),
        StudioSelection::CustomInline { id, fallback_idx } => studio
            .resolve_inline_rule(id, *fallback_idx)
            .map(CustomInlineRule::syntax_label)
            .unwrap_or_default(),
        StudioSelection::CustomBlock { id, fallback_idx } => studio
            .resolve_block_rule(id, *fallback_idx)
            .map(|r| format!(":::{}", r.fence_type.trim()))
            .unwrap_or_default(),
    }
}

fn single_element_sample<S: 'static>(
    studio: &SyntaxStudioState,
    cfg: &StudioViewConfig<'_>,
    lens: &StudioLens<S>,
) -> El {
    let theme = cfg.theme;
    let sheet = DocumentStyleSheet::resolve(theme, cfg.base_typography, studio.preview_styles());
    let title = active_selection_label(studio);
    let token = active_selection_token(studio);

    let header = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .justify_between()
        .gap(8.0)
        .pb(10.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.55))
        .child(
            text(title)
                .font(theme.label_sm)
                .color(theme.ink)
                .truncate()
                .min_w(0.0),
        )
        .children((!token.is_empty()).then(|| {
            text(token)
                .font(theme.mono_xs)
                .color(theme.muted)
                .shrink_by(0.0)
        }));

    let body = match &studio.selection {
        StudioSelection::Builtin(target) => builtin_single_sample(*target, &sheet, cfg),
        StudioSelection::CustomInline { id, fallback_idx } => {
            custom_inline_single_sample::<S>(studio, id, *fallback_idx, &sheet, cfg)
        }
        StudioSelection::CustomBlock { id, fallback_idx } => {
            custom_block_single_sample(studio, id, *fallback_idx, &sheet, cfg, lens)
        }
    };

    col()
        .key(STUDIO_SINGLE_PREVIEW_KEY)
        .w_full()
        .min_w(0.0)
        .gap(16.0)
        .child(header)
        .child(body)
}

fn syntax_caption(snippet: String, theme: WorkbenchTheme) -> El {
    col()
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .pt(12.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], theme.rule.alpha(0.45))
        .child(
            text(tr("syntax_studio.preview_syntax_example"))
                .font(theme.micro)
                .color(theme.muted),
        )
        .child(
            text(snippet)
                .w_full()
                .min_w(0.0)
                .font(theme.mono_xs)
                .color(theme.muted)
                .wrap_anywhere(),
        )
}

fn custom_inline_single_sample<S: 'static>(
    studio: &SyntaxStudioState,
    id: &str,
    fallback_idx: usize,
    sheet: &DocumentStyleSheet,
    cfg: &StudioViewConfig<'_>,
) -> El {
    let theme = cfg.theme;
    let Some(rule) = studio.resolve_inline_rule(id, fallback_idx) else {
        return notice_banner(
            "syntax-studio-missing-sample",
            tr("syntax_studio.select_item_hint"),
            Tone::Subtle,
            theme,
        );
    };
    let report = studio.merged_check_report();
    let has_error = report
        .errors()
        .any(|c| c.rule_id.eq_ignore_ascii_case(&rule.id));
    let example = match (rule.start.as_deref(), rule.end.as_deref()) {
        (Some(start), end_opt) if !start.trim().is_empty() => {
            let s = start.trim();
            let e = end_opt
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .unwrap_or(s);
            format!("{s}示例重点{e}")
        }
        _ => match rule.pattern.as_deref().map(str::trim) {
            Some(pat) if pat.contains('#') => "#示例标签".to_owned(),
            Some(pat) if !pat.is_empty() => "示例匹配".to_owned(),
            _ => "示例标记".to_owned(),
        },
    };
    let prose = format!("这是一段包含 {example} 的行内语法预览。");
    let merged = studio.merged_custom_rules().with_builtin_defaults();
    let compiled = CompiledSyntaxRules::compile(&merged.active_safe_subset());
    let math_ctx = cfg.math_store.map(|m| (m, cfg.scale));

    let mut stack = col().w_full().min_w(0.0).gap(12.0);
    if !rule.enabled {
        stack = stack.child(notice_banner(
            "syntax-studio-sample-disabled",
            tr("syntax_studio.preview_rule_disabled"),
            Tone::Warning,
            theme,
        ));
    } else if has_error {
        stack = stack.child(notice_banner(
            "syntax-studio-sample-conflict",
            tr("syntax_studio.preview_rule_conflict"),
            Tone::Danger,
            theme,
        ));
    }
    stack
        .child(
            col()
                .key("syntax-studio-custom-inline-sample")
                .w_full()
                .min_w(0.0)
                .px(14.0)
                .py(12.0)
                .radius(8.0)
                .fill(theme.sunken)
                .border(1.0, theme.rule.alpha(0.45))
                .child(render_markdown_snippet::<S>(
                    &prose,
                    Some(&compiled),
                    sheet.paragraph.font,
                    sheet.paragraph.color,
                    theme,
                    sheet,
                    math_ctx,
                    None,
                )),
        )
        .child(syntax_caption(example, theme))
}

fn custom_block_single_sample<S: 'static>(
    studio: &SyntaxStudioState,
    id: &str,
    fallback_idx: usize,
    sheet: &DocumentStyleSheet,
    cfg: &StudioViewConfig<'_>,
    lens: &StudioLens<S>,
) -> El {
    let theme = cfg.theme;
    let Some(rule) = studio.resolve_block_rule(id, fallback_idx) else {
        return notice_banner(
            "syntax-studio-missing-sample",
            tr("syntax_studio.select_item_hint"),
            Tone::Subtle,
            theme,
        );
    };
    let report = studio.merged_check_report();
    let has_error = report
        .errors()
        .any(|c| c.rule_id.eq_ignore_ascii_case(&rule.id));
    let snippet = synthesize_block_sample(rule);
    let merged = studio.merged_custom_rules().with_builtin_defaults();
    let compiled = CompiledSyntaxRules::compile(&merged.active_safe_subset());
    let rope = Rope::from(snippet.as_str());
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
    let hit = compiled
        .scan_blocks(&tree, &rope)
        .into_iter()
        .find(|m| m.effective_rule.id.eq_ignore_ascii_case(&rule.id));

    let mut stack = col().w_full().min_w(0.0).gap(12.0);
    if !rule.enabled {
        stack = stack.child(notice_banner(
            "syntax-studio-sample-disabled",
            tr("syntax_studio.preview_rule_disabled"),
            Tone::Warning,
            theme,
        ));
    } else if has_error {
        stack = stack.child(notice_banner(
            "syntax-studio-sample-conflict",
            tr("syntax_studio.preview_rule_conflict"),
            Tone::Danger,
            theme,
        ));
    }

    if let Some(matched) = hit {
        let default_collapsed = matched.effective_rule.default_collapsed.unwrap_or(false);
        let toggled = studio
            .preview_toggled_folds
            .contains(&matched.start_block_index);
        let is_collapsed = default_collapsed ^ toggled;
        let avail = (cfg.avail_width - 100.0).clamp(240.0, 680.0);
        let math_ctx = cfg.math_store.map(|m| (m, cfg.scale));
        let l_toggle = Rc::clone(lens);
        let card = render_custom_block_card_rich::<S>(
            "syntax-studio-",
            "syntax-studio-custom-block-0".to_owned(),
            &matched,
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
        stack = stack.child(card);
    }

    stack.child(syntax_caption(snippet.trim_end().to_owned(), theme))
}

fn synthesize_block_sample(rule: &CustomBlockRule) -> String {
    let fence = rule.fence_type.trim();
    let title = if rule.name.trim().is_empty() {
        fence
    } else {
        rule.name.trim()
    };
    match rule.kind {
        CustomBlockKind::Directive => format!(":::{fence} 示例指令\n"),
        CustomBlockKind::Fenced if rule.columns.unwrap_or(1) > 1 => {
            format!(
                ":::{fence} {title}\n左栏正文内容，支持 **粗体**。\n---\n右栏补充内容，支持公式 $a^2 + b^2$。\n:::\n"
            )
        }
        CustomBlockKind::Fenced => {
            format!(
                ":::{fence} {title}\n示例正文内容，支持 **粗体**、行内公式 $E = mc^2$ 与代码。\n:::\n"
            )
        }
    }
}
