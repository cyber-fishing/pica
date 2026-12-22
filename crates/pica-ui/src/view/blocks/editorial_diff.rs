//! Clean two-section (`上下对照`) and after-only editorial diff renderers for
//! in-editor staged proposals and multi-agent CoW merge conflicts.
//!
//! Keeps original and proposed text strictly separated so Chinese prose and
//! LaTeX expressions never get mashed into an unreadable interleaved line.

use rune::{Color, El, Span, TextHighlight, TextStyle, col, row, text};

use crate::agent_inline_review::DiffOp;
use crate::diff_ui::EditorialDiffStyle;
use crate::theme::WorkbenchTheme;

#[derive(Default)]
struct CleanDiffBuf {
    body: String,
    spans: Vec<Span>,
    strikes: Vec<(usize, usize, Option<Color>)>,
    highlights: Vec<(std::ops::Range<usize>, Color)>,
}

impl CleanDiffBuf {
    fn push_equal(&mut self, s: &str, style: EditorialDiffStyle) {
        let start = self.body.len();
        self.body.push_str(s);
        let end = self.body.len();
        if style.pill_spans && end > start {
            self.spans
                .push(Span::new(start, end).color(style.equal_color));
        }
    }

    fn push_change(&mut self, s: &str, is_delete: bool, style: EditorialDiffStyle) {
        let start = self.body.len();
        self.body.push_str(s);
        let end = self.body.len();
        if end == start {
            return;
        }
        let (fg, bg) = if is_delete {
            (style.del_color, style.del_bg)
        } else {
            (style.ins_color, style.ins_bg)
        };
        let mut sp = Span::new(start, end).color(fg);
        if !is_delete {
            sp = sp.weight(520.0);
        }
        if style.pill_spans {
            sp = sp.bg(bg, 3.0);
        } else {
            self.highlights.push((start..end, bg));
        }
        self.spans.push(sp);
        if is_delete {
            self.strikes
                .push((start, end, Some(style.del_strike_color)));
        }
    }

    fn finish(self, font: TextStyle, base_color: Color, empty_fallback: Option<&str>) -> El {
        let body = match empty_fallback {
            Some(fb) if self.body.is_empty() => fb.to_owned(),
            _ => self.body,
        };
        let mut t = text(body)
            .w_full()
            .min_w(0.0)
            .font(font)
            .color(base_color)
            .wrap_anywhere()
            .spans(self.spans)
            .strikes(self.strikes);
        for (range, bg) in self.highlights {
            t = t.text_highlight(TextHighlight::new(range, bg));
        }
        t
    }
}

/// Renders ONLY the clean `After` side of [`DiffOp`]s (with additions highlighted
/// and zero deleted words interleaved), ideal for conflict variants.
#[must_use]
pub(super) fn editorial_after_only_diff_el(ops: &[DiffOp], style: EditorialDiffStyle) -> El {
    let mut buf = CleanDiffBuf::default();
    for op in ops {
        match op {
            DiffOp::Equal(s) => buf.push_equal(s, style),
            DiffOp::Insert(s) => buf.push_change(s, false, style),
            DiffOp::Delete(_) => {}
        }
    }
    buf.finish(
        style.inline_font,
        style.equal_color,
        Some(style.empty_placeholder),
    )
}

/// Renders a clean two-section top/bottom (`Before` over `After`) comparison
/// where deletions are highlighted strictly inside the top section and
/// insertions strictly inside the bottom section (never interleaved mid-sentence).
#[must_use]
pub(super) fn editorial_stacked_diff_el(
    ops: &[DiffOp],
    before_label: String,
    after_label: String,
    style: EditorialDiffStyle,
    theme: WorkbenchTheme,
) -> El {
    let (mut before, mut after) = (CleanDiffBuf::default(), CleanDiffBuf::default());
    for op in ops {
        match op {
            DiffOp::Equal(s) => {
                before.push_equal(s, style);
                after.push_equal(s, style);
            }
            DiffOp::Delete(s) => before.push_change(s, true, style),
            DiffOp::Insert(s) => after.push_change(s, false, style),
        }
    }
    let has_before = !before.body.trim().is_empty();
    let has_after = !after.body.trim().is_empty();
    let before_el = before.finish(
        style.inline_font,
        style.equal_color,
        Some(style.empty_placeholder),
    );
    let after_el = after.finish(
        style.inline_font,
        style.equal_color,
        Some(style.empty_placeholder),
    );

    let section =
        |caption: String, marker: &'static str, marker_color: Color, body: El, top_rule: bool| {
            let mut s = col()
                .w_full()
                .min_w(0.0)
                .py(if top_rule { 6.0 } else { 4.0 })
                .gap(4.0);
            if top_rule {
                s = s.border_sides([1.0, 0.0, 0.0, 0.0], theme.rule.alpha(0.35));
            }
            s.child(
                row()
                    .items_center()
                    .gap(5.0)
                    .child(
                        text(marker)
                            .font(theme.detail.mono())
                            .color(marker_color)
                            .shrink_by(0.0),
                    )
                    .child(
                        text(caption)
                            .font(theme.micro)
                            .color(theme.muted)
                            .truncate()
                            .min_w(0.0),
                    ),
            )
            .child(body)
        };

    let mut stack = col().w_full().min_w(0.0);
    if has_before {
        stack = stack.child(section(
            before_label,
            "−",
            theme.error.alpha(0.78),
            before_el,
            false,
        ));
    }
    if has_after || !has_before {
        stack = stack.child(section(
            after_label,
            "+",
            theme.saved.alpha(0.85),
            after_el,
            has_before,
        ));
    }
    stack
}
