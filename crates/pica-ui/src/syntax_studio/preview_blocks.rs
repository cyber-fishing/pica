//! Built-in Markdown document showcase blocks (H1–H3, rich inline paragraph,
//! Callout, GFM Table, Blockquote, Fenced Code Block) rendered inside Syntax Studio's
//! center-left preview column.

use rune::{El, Span, TextStyle, col, row, text};

use crate::layout_engine::DocumentStyleSheet;
use crate::theme::{CalloutFamily, WorkbenchTheme, cjk_punctuation_span_styles};

pub(super) fn build_heading_preview(
    sheet: &DocumentStyleSheet,
    theme: WorkbenchTheme,
    font_family: Option<&str>,
    level: u8,
    title_str: &'static str,
    key: &'static str,
) -> El {
    let hb = sheet.heading(level);
    let badge_pad = ((hb.font.line_px() - 16.0) * 0.5).max(0.0);
    let (bf, bb, bi) = theme.heading_badge_colors(level, false);
    let badge_key = if key == "settings-preview-heading-level" {
        key.to_owned()
    } else {
        format!("{key}-badge")
    };
    let badge = col().pt(badge_pad).shrink_by(0.0).child(
        row()
            .key(badge_key)
            .w(24.0)
            .h(16.0)
            .center()
            .radius(4.0)
            .fill(bf)
            .border(1.0, bb)
            .child(
                text(format!("H{level}"))
                    .font(TextStyle::new(9.5, 620.0).lh(12.0).mono())
                    .color(bi)
                    .a11y_hidden(),
            ),
    );
    let mut h_box = col()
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
    let cjk_styles = cjk_punctuation_span_styles(title_str, &[], font_family);
    let mut t = text(title_str)
        .w_full()
        .min_w(0.0)
        .font(hb.font)
        .color(hb.color)
        .wrap_anywhere();
    if !cjk_styles.is_empty() {
        t = t.span_styles(cjk_styles);
    }
    h_box.child(
        row()
            .w_full()
            .min_w(0.0)
            .items_start()
            .gap(8.0)
            .child(badge)
            .child(col().grow(1.0).min_w(0.0).child(t)),
    )
}

pub(super) fn build_rich_paragraph_preview(
    sheet: &DocumentStyleSheet,
    theme: WorkbenchTheme,
    font_family: Option<&str>,
) -> El {
    let p = sheet.paragraph;
    let mut para = String::new();
    para.push_str("负责学习与决策的主体称为");
    let b0 = para.len();
    para.push_str("智能体");
    let b1 = para.len();
    para.push_str("（Agent），外部一切事物合称为");
    let hl0 = para.len();
    para.push_str("交互环境");
    let hl1 = para.len();
    para.push_str("（Environment）。通过 ");
    let e0 = para.len();
    para.push_str("策略分布");
    let e1 = para.len();
    para.push('、');
    let c0 = para.len();
    para.push_str("DocumentStyleSheet");
    let c1 = para.len();
    para.push_str(" 与 ");
    let l0 = para.len();
    para.push_str("贝尔曼定理");
    let l1 = para.len();
    para.push_str(" 替换 ");
    let s0 = para.len();
    para.push_str("粗糙近似");
    let s1 = para.len();
    para.push_str("，实现零重叠排版。");

    let mut bold_sp = Span::new(b0, b1).weight(sheet.strong.weight.unwrap_or(680.0));
    if let Some(c) = sheet.strong.color {
        bold_sp = bold_sp.color(c);
    }
    if (sheet.strong.font_scale - 1.0).abs() > 0.005 {
        bold_sp = bold_sp.size(sheet.strong.resolved_size(p.font.size));
    }
    if sheet.strong.italic {
        bold_sp = bold_sp.italic();
    }
    if let Some(bg) = sheet.strong.background {
        bold_sp = bold_sp.bg(bg, sheet.strong.safe_radius(p.font.line_px()));
    }

    let mut hl_sp = Span::new(hl0, hl1);
    if let Some(c) = sheet.highlight.color {
        hl_sp = hl_sp.color(c);
    }
    if let Some(w) = sheet.highlight.weight {
        hl_sp = hl_sp.weight(w);
    }
    if let Some(bg) = sheet.highlight.background {
        hl_sp = hl_sp.bg(bg, sheet.highlight.safe_radius(p.font.line_px()));
    }

    let mut em_sp = Span::new(e0, e1);
    if sheet.emphasis.italic {
        em_sp = em_sp.italic();
    }
    if let Some(c) = sheet.emphasis.color {
        em_sp = em_sp.color(c);
    }
    if let Some(bg) = sheet.emphasis.background {
        em_sp = em_sp.bg(bg, sheet.emphasis.safe_radius(p.font.line_px()));
    }

    let mut code_sp = Span::new(c0, c1)
        .mono()
        .size(sheet.inline_code.resolved_size(p.font.size));
    if let Some(c) = sheet.inline_code.color {
        code_sp = code_sp.color(c);
    }
    if let Some(bg) = sheet.inline_code.background {
        code_sp = code_sp.bg(bg, sheet.inline_code.safe_radius(p.font.line_px()));
    }

    let lk_col = sheet.link.color.unwrap_or(theme.accent);
    let mut link_sp = Span::new(l0, l1).color(lk_col);
    if sheet.link.underline {
        link_sp = link_sp.underline(lk_col);
    }

    let sk_col = sheet.strikethrough.color.unwrap_or(theme.muted);
    let strike_sp = Span::new(s0, s1).color(sk_col);
    let spans = vec![bold_sp, hl_sp, em_sp, code_sp, link_sp, strike_sp];
    let cjk_styles = cjk_punctuation_span_styles(&para, &spans, font_family);
    let mut para_text = text(para)
        .w_full()
        .min_w(0.0)
        .font(p.font)
        .color(p.color)
        .wrap_anywhere()
        .spans(spans)
        .strikes(vec![(s0, s1, Some(sk_col))]);
    if !cjk_styles.is_empty() {
        para_text = para_text.span_styles(cjk_styles);
    }
    col().w_full().min_w(0.0).py(2.0).child(para_text)
}

pub(super) fn build_callout_preview(sheet: &DocumentStyleSheet, theme: WorkbenchTheme) -> El {
    let cb = sheet.callout;
    let p = sheet.paragraph;
    let (accent, default_bg) = theme.callout_colors(CalloutFamily::Info);
    col()
        .w_full()
        .min_w(0.0)
        .px(cb.padding_x)
        .py(cb.padding_y)
        .radius(cb.radius)
        .fill(cb.background.unwrap_or(default_bg))
        .border_sides([0.0, 0.0, 0.0, cb.border_left.max(3.0)], accent.alpha(0.85))
        .gap(4.0)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(6.0)
                .items_center()
                .child(
                    text("ⓘ")
                        .font(TextStyle::new(13.0, 650.0).lh(18.0))
                        .color(accent),
                )
                .child(
                    text("排版安全边界（Callout）")
                        .font(TextStyle::new(p.font.size, 620.0).lh(p.font.line_px()))
                        .color(accent)
                        .truncate()
                        .min_w(0.0),
                ),
        )
        .child(
            text("调整任意标题或行内字号倍率时，排版引擎会实时重算最小安全行高，确保整篇文档零重叠。")
                .w_full()
                .min_w(0.0)
                .font(cb.font)
                .color(cb.color)
                .wrap_anywhere(),
        )
}

pub(super) fn build_table_preview(sheet: &DocumentStyleSheet, theme: WorkbenchTheme) -> El {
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
                .child(cell("语法模块", true))
                .child(cell("默认策略", true))
                .child(cell("导出表现", true)),
        )
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .fill(theme.paper)
                .border_sides([0.0, 0.0, 1.0, 0.0], tb.accent_color.alpha(0.5))
                .child(cell("行内公式 $v_π$", false))
                .child(cell("原位极速悬浮", false))
                .child(cell("矢量 MathML/PDF", false)),
        )
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .fill(theme.paper)
                .child(cell("图片 ![|50%]", false))
                .child(cell("手柄无极缩放", false))
                .child(cell("同步 Pandoc 宽度", false)),
        )
}

pub(super) fn build_quote_preview(sheet: &DocumentStyleSheet, theme: WorkbenchTheme) -> El {
    let q = sheet.quote;
    let mut card = col()
        .w_full()
        .min_w(0.0)
        .pl(q.padding_x)
        .pr(q.padding_x.min(16.0))
        .py(q.padding_y)
        .radius(q.radius)
        .fill(
            q.background
                .unwrap_or_else(|| theme.sunken.alpha(if theme.dark { 0.30 } else { 0.38 })),
        );
    if q.border_left > 0.0 {
        card = card.border_sides([0.0, 0.0, 0.0, q.border_left], q.accent_color);
    }
    card.child(
        text("引用块：点击文档中的任意内置语法或自定义规则示例，即可在右侧实时检查与微调。")
            .w_full()
            .min_w(0.0)
            .font(q.font)
            .color(q.color)
            .wrap_anywhere(),
    )
}

pub(super) fn build_code_preview(sheet: &DocumentStyleSheet, theme: WorkbenchTheme) -> El {
    let cb = sheet.code_block;
    col()
        .w_full()
        .min_w(0.0)
        .radius(cb.radius)
        .clip_rounded(cb.radius)
        .fill(cb.background.unwrap_or(theme.sunken))
        .border(1.0, cb.accent_color)
        .child(
            row()
                .w_full()
                .px(cb.padding_x)
                .py(4.0)
                .justify_between()
                .items_center()
                .fill(theme.ink.alpha(0.02))
                .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.4))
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
                            text("fn safe_line_px(size: f32, ratio: f32) -> f32 {\n    (size * ratio).max(size + 5.0).round()\n}")
                                .w_full()
                                .min_w(0.0)
                                .font(cb.font)
                                .color(cb.color)
                                .wrap_anywhere(),
                        ),
                ),
        )
}
