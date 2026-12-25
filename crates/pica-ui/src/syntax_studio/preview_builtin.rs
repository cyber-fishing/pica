//! Clean 1:1 single-element sample renderers for built-in Markdown syntax
//! targets in Syntax Studio (`#627`).

use rune::{El, Span, TextStyle, col, row, text};

use super::view::StudioViewConfig;
use crate::layout_engine::DocumentStyleSheet;
use crate::style_customizer::SyntaxStyleTarget;
use crate::theme::{CalloutFamily, WorkbenchTheme, cjk_punctuation_span_styles};

pub(super) fn builtin_single_sample(
    target: SyntaxStyleTarget,
    sheet: &DocumentStyleSheet,
    cfg: &StudioViewConfig<'_>,
) -> El {
    let theme = cfg.theme;
    let ff = cfg.base_typography.font_family.as_deref();
    match target {
        SyntaxStyleTarget::H1 => {
            heading_sample(sheet, ff, 1, "产品设计文档", "settings-preview-h1")
        }
        SyntaxStyleTarget::H2 => {
            heading_sample(sheet, ff, 2, "架构与排版原则", "settings-preview-h2")
        }
        SyntaxStyleTarget::H3 => {
            heading_sample(sheet, ff, 3, "核心模块配置", "settings-preview-h3")
        }
        SyntaxStyleTarget::Paragraph => {
            let txt = "简洁清晰的文档排版能够提升阅读体验。正文支持中英文混排、标点挤压与舒适的行高设置。";
            let cjk = cjk_punctuation_span_styles(txt, &[], ff);
            let mut el_t = text(txt)
                .w_full()
                .min_w(0.0)
                .font(sheet.paragraph.font)
                .color(sheet.paragraph.color)
                .wrap_anywhere();
            if !cjk.is_empty() {
                el_t = el_t.span_styles(cjk);
            }
            col().w_full().min_w(0.0).py(4.0).child(el_t)
        }
        SyntaxStyleTarget::Strong
        | SyntaxStyleTarget::Emphasis
        | SyntaxStyleTarget::InlineCode
        | SyntaxStyleTarget::Link
        | SyntaxStyleTarget::Strikethrough
        | SyntaxStyleTarget::Highlight => inline_single_sample(target, sheet, theme, ff),
        SyntaxStyleTarget::Quote => quote_sample(sheet),
        SyntaxStyleTarget::Callout => callout_sample(sheet, theme),
        SyntaxStyleTarget::CodeBlock => code_sample(sheet, theme),
        SyntaxStyleTarget::Table => table_sample(sheet, theme),
        SyntaxStyleTarget::MathBlock => math_sample(sheet, cfg),
    }
}

fn heading_sample(
    sheet: &DocumentStyleSheet,
    font_family: Option<&str>,
    level: u8,
    title_str: &'static str,
    key: &'static str,
) -> El {
    let hb = sheet.heading(level);
    let mut h_box = col()
        .key(key)
        .w_full()
        .min_w(0.0)
        .pt(hb.margin_top.min(14.0) * 0.5)
        .pb(hb.margin_bottom.min(12.0));
    if hb.border_bottom > 0.0 || hb.border_left > 0.0 {
        h_box = h_box.border_sides(
            [0.0, 0.0, hb.border_bottom, hb.border_left],
            hb.accent_color,
        );
    }
    if hb.padding_x > 0.0 {
        h_box = h_box.px(hb.padding_x);
    }
    if let Some(bg) = hb.background {
        h_box = h_box.fill(bg).radius(hb.radius);
    }
    let cjk = cjk_punctuation_span_styles(title_str, &[], font_family);
    let mut t = text(title_str)
        .w_full()
        .min_w(0.0)
        .font(hb.font)
        .color(hb.color)
        .wrap_anywhere();
    if !cjk.is_empty() {
        t = t.span_styles(cjk);
    }
    h_box.child(t)
}

fn inline_single_sample(
    target: SyntaxStyleTarget,
    sheet: &DocumentStyleSheet,
    theme: WorkbenchTheme,
    font_family: Option<&str>,
) -> El {
    let p = sheet.paragraph;
    let line_px = p.font.line_px();
    let (prefix, sample, suffix) = match target {
        SyntaxStyleTarget::Strong => (
            "这段示例文字中，",
            "重点强调的内容",
            " 会按当前粗体样式实时呈现。",
        ),
        SyntaxStyleTarget::Emphasis => (
            "这段示例文字中，",
            "需要补充说明的部分",
            " 会以斜体样式实时呈现。",
        ),
        SyntaxStyleTarget::InlineCode => (
            "在正文中可以直接引用代码片段 ",
            "cargo check --workspace",
            " 查看效果。",
        ),
        SyntaxStyleTarget::Link => ("点击查看 ", "使用指南", "，了解快捷键与自定义配置方式。"),
        SyntaxStyleTarget::Strikethrough => {
            ("方案调整后，", "已废弃的旧步骤", " 会显示删除线标记。")
        }
        _ => ("审阅文档时，可以用高亮标记突出 ", "关键结论", "。"),
    };
    let mut full = String::with_capacity(prefix.len() + sample.len() + suffix.len());
    full.push_str(prefix);
    let s0 = full.len();
    full.push_str(sample);
    let s1 = full.len();
    full.push_str(suffix);

    let mut sp = Span::new(s0, s1);
    let mut strikes = Vec::new();
    match target {
        SyntaxStyleTarget::Strong => {
            sp = sp.weight(sheet.strong.weight.unwrap_or(700.0));
            if let Some(c) = sheet.strong.color {
                sp = sp.color(c);
            }
            if (sheet.strong.font_scale - 1.0).abs() > 0.005 {
                sp = sp.size(sheet.strong.resolved_size(p.font.size));
            }
            if sheet.strong.italic {
                sp = sp.italic();
            }
            if let Some(bg) = sheet.strong.background {
                sp = sp.bg(bg, sheet.strong.safe_radius(line_px));
            }
        }
        SyntaxStyleTarget::Emphasis => {
            if sheet.emphasis.italic {
                sp = sp.italic();
            }
            if let Some(c) = sheet.emphasis.color {
                sp = sp.color(c);
            }
            if let Some(w) = sheet.emphasis.weight {
                sp = sp.weight(w);
            }
            if let Some(bg) = sheet.emphasis.background {
                sp = sp.bg(bg, sheet.emphasis.safe_radius(line_px));
            }
        }
        SyntaxStyleTarget::InlineCode => {
            sp = sp.mono().size(sheet.inline_code.resolved_size(p.font.size));
            if let Some(c) = sheet.inline_code.color {
                sp = sp.color(c);
            }
            if let Some(bg) = sheet.inline_code.background {
                sp = sp.bg(bg, sheet.inline_code.safe_radius(line_px));
            }
        }
        SyntaxStyleTarget::Link => {
            let col = sheet.link.color.unwrap_or(theme.syntax.link);
            sp = sp.color(col);
            if sheet.link.underline {
                sp = sp.underline(col.alpha(0.32));
            }
            if let Some(w) = sheet.link.weight {
                sp = sp.weight(w);
            }
            if let Some(bg) = sheet.link.background {
                sp = sp.bg(bg, sheet.link.safe_radius(line_px));
            }
        }
        SyntaxStyleTarget::Strikethrough => {
            let col = sheet.strikethrough.color.unwrap_or(theme.muted);
            sp = sp.color(col);
            strikes.push((s0, s1, Some(col)));
        }
        _ => {
            if let Some(c) = sheet.highlight.color {
                sp = sp.color(c);
            }
            if let Some(w) = sheet.highlight.weight {
                sp = sp.weight(w);
            }
            if let Some(bg) = sheet.highlight.background {
                sp = sp.bg(bg, sheet.highlight.safe_radius(line_px));
            }
        }
    }
    let spans = vec![sp];
    let cjk = cjk_punctuation_span_styles(&full, &spans, font_family);
    let mut t = text(full)
        .w_full()
        .min_w(0.0)
        .font(p.font)
        .color(p.color)
        .wrap_anywhere()
        .spans(spans);
    if !strikes.is_empty() {
        t = t.strikes(strikes);
    }
    if !cjk.is_empty() {
        t = t.span_styles(cjk);
    }
    col().w_full().min_w(0.0).py(6.0).child(t)
}

fn quote_sample(sheet: &DocumentStyleSheet) -> El {
    let q = sheet.quote;
    let mut card = col()
        .w_full()
        .min_w(0.0)
        .pl(q.padding_x)
        .pr(q.padding_x.min(16.0))
        .py(q.padding_y)
        .radius(q.radius);
    if let Some(bg) = q.background {
        card = card.fill(bg);
    }
    if q.border_left > 0.0 {
        card = card.border_sides([0.0, 0.0, 0.0, q.border_left], q.accent_color);
    }
    card.child(
        text("好的工具应当安静地退居幕后，让注意力始终集中在写作本身。")
            .w_full()
            .min_w(0.0)
            .font(q.font)
            .color(q.color)
            .wrap_anywhere(),
    )
}

fn callout_sample(sheet: &DocumentStyleSheet, theme: WorkbenchTheme) -> El {
    let cb = sheet.callout;
    let (accent, default_bg) = theme.callout_colors(CalloutFamily::Info);
    let mut card = col()
        .w_full()
        .min_w(0.0)
        .px(cb.padding_x)
        .py(cb.padding_y)
        .radius(if cb.border_left > 0.0 { 0.0 } else { cb.radius })
        .fill(cb.background.unwrap_or(default_bg))
        .gap(4.0);
    if cb.border_left > 0.0 {
        card = card.border_sides([0.0, 0.0, 0.0, cb.border_left], accent.alpha(0.50));
    }
    card.child(
        text("提示")
            .font(TextStyle::new(theme.label_sm.size, 620.0).lh(theme.label_sm.line_height))
            .color(accent)
            .truncate()
            .min_w(0.0),
    )
    .child(
        text("调整标题或容器样式时，此处会实时展示当前主题下的实际渲染效果。")
            .w_full()
            .min_w(0.0)
            .font(cb.font)
            .color(cb.color)
            .wrap_anywhere(),
    )
}

fn table_sample(sheet: &DocumentStyleSheet, theme: WorkbenchTheme) -> El {
    let tb = sheet.table;
    let th_bg = tb
        .background
        .unwrap_or_else(|| theme.sunken.alpha(if theme.dark { 0.65 } else { 0.72 }));
    let cell = |txt: &'static str, is_hdr: bool| -> El {
        col()
            .grow(1.0)
            .min_w(0.0)
            .px(tb.padding_x.clamp(8.0, 18.0))
            .py(tb.padding_y.clamp(5.0, 14.0))
            .child(
                text(txt)
                    .font(if is_hdr {
                        sheet.table_header_font
                    } else {
                        sheet.table_body_font
                    })
                    .color(tb.color)
                    .truncate()
                    .min_w(0.0),
            )
    };
    col()
        .w_full()
        .min_w(0.0)
        .radius(tb.radius.max(6.0))
        .clip_rounded(tb.radius.max(6.0))
        .border(1.0, tb.accent_color)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .fill(th_bg)
                .border_sides([0.0, 0.0, 1.0, 0.0], tb.accent_color)
                .child(cell("模块", true))
                .child(cell("作用", true))
                .child(cell("状态", true)),
        )
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .fill(theme.paper)
                .border_sides([0.0, 0.0, 1.0, 0.0], tb.accent_color.alpha(0.5))
                .child(cell("排版", false))
                .child(cell("字体与间距", false))
                .child(cell("实时预览", false)),
        )
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .fill(theme.paper)
                .child(cell("导出", false))
                .child(cell("降级与样式", false))
                .child(cell("自动同步", false)),
        )
}

fn code_sample(sheet: &DocumentStyleSheet, theme: WorkbenchTheme) -> El {
    let cb = sheet.code_block;
    let mut card = col()
        .w_full()
        .min_w(0.0)
        .radius(cb.radius)
        .clip_rounded(cb.radius)
        .fill(cb.background.unwrap_or(theme.sunken));
    if cb.accent_color.a > 0.0 {
        card = card.border(1.0, cb.accent_color);
    }
    card.child(
        row()
            .w_full()
            .px(cb.padding_x)
            .py(4.0)
            .justify_between()
            .items_center()
            .fill(theme.ink.alpha(0.02))
            .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.28))
            .child(
                text("rust")
                    .font(TextStyle::new(10.5, 520.0).lh(14.0).mono())
                    .color(theme.muted),
            ),
    )
    .child(
        row()
            .w_full()
            .min_w(0.0)
            .child(
                col()
                    .w(32.0)
                    .shrink_by(0.0)
                    .py(cb.padding_y)
                    .pr(8.0)
                    .items_end()
                    .fill(theme.ink.alpha(0.015))
                    .border_sides([0.0, 1.0, 0.0, 0.0], theme.rule.alpha(0.35))
                    .child(
                        text("1\n2\n3")
                            .font(cb.font)
                            .color(theme.muted.alpha(0.60))
                            .a11y_hidden(),
                    ),
            )
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .px(cb.padding_x)
                    .py(cb.padding_y)
                    .child(
                        text(
                            "fn greet(name: &str) -> String {\n    format!(\"Hello, {name}!\")\n}",
                        )
                        .w_full()
                        .min_w(0.0)
                        .font(cb.font)
                        .color(cb.color)
                        .wrap_anywhere(),
                    ),
            ),
    )
}

fn math_sample(sheet: &DocumentStyleSheet, cfg: &StudioViewConfig<'_>) -> El {
    let tex = r"\int_0^\infty e^{-x^2}\,dx = \frac{\sqrt{\pi}}{2}";
    let max_w = (cfg.avail_width - 120.0).clamp(240.0, 520.0);
    let math_el = if let Some(store) = cfg.math_store {
        crate::rich_islands::math::block_math_element_styled_immediate(
            store,
            tex,
            cfg.theme,
            sheet,
            cfg.scale,
            Some("(1)"),
            Some(max_w),
        )
    } else {
        let local = crate::rich_islands::MathStore::new();
        crate::rich_islands::math::block_math_element_styled_immediate(
            &local,
            tex,
            cfg.theme,
            sheet,
            cfg.scale,
            Some("(1)"),
            Some(max_w),
        )
    };
    row()
        .key("math-block-studio-scroll-x")
        .w_full()
        .min_w(0.0)
        .scroll_x()
        .child(math_el)
}
