//! Shared background diff engine (`similar`, 100% `Send`) and virtualized
//! `El::virtual_rows` diff viewer primitives for `pica-ui`.
//!
//! Explicitly avoids `rune_kit::diff::FileDiff::between` (`#505` constraint:
//! `Rc` is non-`Send`, Myers-only, and drops collapse/annotation state).
//! Provides:
//! - Background latest-wins line diffing (`BackgroundDiffWorker` + `compute_line_diff`)
//! - Virtualized `El::virtual_rows` diff list shell (`virtual_diff_list` + `render_virtual_diff_row`)
//! - Shared word/CJK editorial inline & split diff renderers (`editorial_inline_diff_el`,
//!   `editorial_split_diff_el`) for Local History and live inline Agent review
//! - Shared diff hunk headers & `+N / −M` stat indicators (`hunk_header_bar`, `diff_stat_badges`).

use std::borrow::Cow;

use rune::{
    Color, El, GrowthSpec, Latest, ScrollSpec, Span, TextHighlight, TextStyle, Waker, col, el, row,
    text,
};
use rune_kit::{Kit, ScrollBar as _};
use similar::{ChangeTag, TextDiff};

use crate::agent_inline_review::DiffOp;
use crate::theme::WorkbenchTheme;

/// Visual styling preset for word/CJK-level editorial diffs.
#[derive(Clone, Copy, Debug)]
pub(crate) struct EditorialDiffStyle {
    pub inline_font: TextStyle,
    pub split_font: TextStyle,
    pub equal_color: Color,
    pub del_color: Color,
    pub del_strike_color: Color,
    pub del_bg: Color,
    pub ins_color: Color,
    pub ins_bg: Color,
    /// `true` paints per-span rounded pill backgrounds (`Span::bg`); `false` paints
    /// continuous line-box highlights (`TextHighlight`).
    pub pill_spans: bool,
    pub empty_placeholder: &'static str,
    pub pad_x: f32,
    pub pad_y: f32,
}

impl EditorialDiffStyle {
    /// Editorial diff palette for the Local History Timeline modal.
    #[must_use]
    pub(crate) fn history(theme: WorkbenchTheme) -> Self {
        let font = TextStyle::new(13.0, 400.0).lh(21.0);
        Self {
            inline_font: font,
            split_font: font,
            equal_color: theme.ink,
            del_color: theme.error,
            del_strike_color: theme.error,
            del_bg: theme.error.alpha(if theme.dark { 0.16 } else { 0.11 }),
            ins_color: theme.saved,
            ins_bg: theme.saved.alpha(if theme.dark { 0.16 } else { 0.11 }),
            pill_spans: false,
            empty_placeholder: "∅",
            pad_x: 12.0,
            pad_y: 12.0,
        }
    }

    /// Quieter editorial diff palette for inline Agent changes inside the live editor.
    #[must_use]
    pub(crate) fn inline_review(theme: WorkbenchTheme) -> Self {
        Self {
            inline_font: TextStyle::new(13.0, 420.0).lh(22.0),
            split_font: TextStyle::new(12.5, 420.0).lh(21.0),
            equal_color: theme.muted,
            del_color: theme.error.alpha(0.88),
            del_strike_color: theme.error.alpha(0.65),
            del_bg: theme.error.alpha(if theme.dark { 0.14 } else { 0.10 }),
            ins_color: theme.ink,
            ins_bg: theme.saved.alpha(if theme.dark { 0.16 } else { 0.12 }),
            pill_spans: true,
            empty_placeholder: "—",
            pad_x: 10.0,
            pad_y: 8.0,
        }
    }
}

#[derive(Default)]
struct DiffTextBuf {
    body: String,
    spans: Vec<Span>,
    strikes: Vec<(usize, usize, Option<Color>)>,
    highlights: Vec<(std::ops::Range<usize>, Color)>,
}

impl DiffTextBuf {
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

/// Renders unified inline word/CJK track-changes text from [`DiffOp`]s.
#[must_use]
pub(crate) fn editorial_inline_diff_el(ops: &[DiffOp], style: EditorialDiffStyle) -> El {
    let mut buf = DiffTextBuf::default();
    for op in ops {
        match op {
            DiffOp::Equal(s) => buf.push_equal(s, style),
            DiffOp::Delete(s) => buf.push_change(s, true, style),
            DiffOp::Insert(s) => buf.push_change(s, false, style),
        }
    }
    buf.finish(style.inline_font, style.equal_color, None)
}

/// Renders a two-column (`Before` vs `After`) editorial split diff from [`DiffOp`]s.
#[must_use]
pub(crate) fn editorial_split_diff_el(
    ops: &[DiffOp],
    left_label: String,
    right_label: String,
    style: EditorialDiffStyle,
    theme: WorkbenchTheme,
) -> El {
    let (mut left, mut right) = (DiffTextBuf::default(), DiffTextBuf::default());
    for op in ops {
        match op {
            DiffOp::Equal(s) => {
                left.push_equal(s, style);
                right.push_equal(s, style);
            }
            DiffOp::Delete(s) => left.push_change(s, true, style),
            DiffOp::Insert(s) => right.push_change(s, false, style),
        }
    }
    let left_el = left.finish(
        style.split_font,
        style.equal_color,
        Some(style.empty_placeholder),
    );
    let right_el = right.finish(
        style.split_font,
        style.equal_color,
        Some(style.empty_placeholder),
    );

    let pane = |caption: String, body: El, left_border: bool| {
        let mut c = col()
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .px(style.pad_x)
            .py(style.pad_y)
            .gap(4.0);
        if left_border {
            c = c.border_sides([0.0, 0.0, 0.0, 1.0], theme.rule.alpha(0.45));
        }
        c.child(
            text(caption)
                .font(theme.micro)
                .color(theme.muted)
                .truncate()
                .min_w(0.0),
        )
        .child(body)
    };

    row()
        .w_full()
        .min_w(0.0)
        .items_start()
        .child(pane(left_label, left_el, false))
        .child(pane(right_label, right_el, true))
}

/// Shared hunk card header bar with compact monospace title and optional right action.
#[must_use]
pub(crate) fn hunk_header_bar(title: String, trailing: Option<El>, theme: WorkbenchTheme) -> El {
    let mut header = row()
        .w_full()
        .px(12.0)
        .py(6.0)
        .items_center()
        .justify_between()
        .fill(theme.ink.alpha(0.02))
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.45))
        .child(text(title).font(theme.mono_sm).color(theme.muted));
    if let Some(action) = trailing {
        header = header.child(action);
    }
    header
}

/// Builds compact `+N` / `−M` addition/deletion mono indicators for diff headers.
#[must_use]
pub(crate) fn diff_stat_badges(adds: usize, dels: usize, theme: WorkbenchTheme) -> Vec<El> {
    let mut out = Vec::new();
    if adds > 0 {
        out.push(
            text(format!("+{adds}"))
                .font(theme.detail.mono())
                .color(theme.saved),
        );
    }
    if dels > 0 {
        out.push(
            text(format!("−{dels}"))
                .font(theme.detail.mono())
                .color(theme.error),
        );
    }
    out
}

/// Virtualized `El::virtual_rows` scroll container with styled Rune scrollbar.
#[allow(clippy::too_many_arguments)]
pub(crate) fn virtual_diff_list<S: 'static>(
    scroll_key: &'static str,
    rows_key: &'static str,
    row_count: usize,
    est_row_h: f32,
    version: u64,
    pad: f32,
    kit: &Kit,
    key_for: impl Fn(&S, usize) -> Cow<'_, str> + 'static,
    render_row: impl Fn(&S, usize) -> El + 'static,
) -> El {
    col()
        .key(scroll_key)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .scroll_edge_fade(12.0)
        .child(
            col()
                .key(rows_key)
                .w_full()
                .min_w(0.0)
                .padding(pad)
                .growth(GrowthSpec::default())
                .virtual_rows_version(version)
                .virtual_rows(row_count, est_row_h, key_for, render_row),
        )
        .scroll_bar_styled(rune_kit::ScrollBarStyle::scroll_view(kit))
        .grow(1.0)
        .min_h(0.0)
}

// ---------------------------------------------------------------------------
// Background `similar` line-diff engine (pure `Send`, zero `FileDiff::between`)
// ---------------------------------------------------------------------------

/// Classification of one unified virtualized line-diff row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) enum LineDiffKind {
    Context,
    Delete,
    Insert,
}

/// One flat virtualizable row produced by [`compute_line_diff`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) enum VirtualDiffRow {
    HunkHeader {
        old_start: usize,
        old_len: usize,
        new_start: usize,
        new_len: usize,
    },
    Line {
        kind: LineDiffKind,
        old_no: Option<usize>,
        new_no: Option<usize>,
        text: String,
    },
}

/// Pure `Send + Sync` result of a line-level `similar` diff ready for `El::virtual_rows`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) struct ComputedLineDiff {
    pub additions: usize,
    pub deletions: usize,
    pub rows: Vec<VirtualDiffRow>,
}

/// Computes grouped unified diff rows using `similar::TextDiff::from_lines`.
#[must_use]
#[allow(dead_code)]
pub(crate) fn compute_line_diff(
    before: &str,
    after: &str,
    context_lines: usize,
) -> ComputedLineDiff {
    if before == after {
        return ComputedLineDiff::default();
    }
    let diff = TextDiff::from_lines(before, after);
    let mut rows = Vec::new();
    let mut additions = 0_usize;
    let mut deletions = 0_usize;

    for group in diff.grouped_ops(context_lines) {
        let (Some(first), Some(last)) = (group.first(), group.last()) else {
            continue;
        };
        let old_r = first.old_range().start..last.old_range().end;
        let new_r = first.new_range().start..last.new_range().end;
        rows.push(VirtualDiffRow::HunkHeader {
            old_start: old_r.start + 1,
            old_len: old_r.len(),
            new_start: new_r.start + 1,
            new_len: new_r.len(),
        });
        for op in group {
            for change in diff.iter_changes(&op) {
                let kind = match change.tag() {
                    ChangeTag::Equal => LineDiffKind::Context,
                    ChangeTag::Delete => {
                        deletions += 1;
                        LineDiffKind::Delete
                    }
                    ChangeTag::Insert => {
                        additions += 1;
                        LineDiffKind::Insert
                    }
                };
                rows.push(VirtualDiffRow::Line {
                    kind,
                    old_no: change.old_index().map(|i| i + 1),
                    new_no: change.new_index().map(|i| i + 1),
                    text: change.value().trim_end_matches(['\r', '\n']).to_owned(),
                });
            }
        }
    }
    ComputedLineDiff {
        additions,
        deletions,
        rows,
    }
}

/// Latest-wins off-thread diff worker backed by Rune's `Latest` executor.
#[derive(Default)]
#[allow(dead_code)]
pub(crate) struct BackgroundDiffWorker {
    generation: u64,
    worker: Latest<(u64, ComputedLineDiff)>,
}

#[allow(dead_code)]
impl BackgroundDiffWorker {
    /// Installs the UI runtime waker so completed diffs trigger `poll()`.
    pub(crate) fn set_waker(&mut self, waker: Waker) {
        self.worker.set_waker(waker);
    }

    /// Submits a diff job off the UI thread, superseding any older in-flight job.
    pub(crate) fn request(&mut self, before: String, after: String, context_lines: usize) -> u64 {
        self.generation = self.generation.saturating_add(1);
        let gen_id = self.generation;
        self.worker.request(
            (gen_id, before, after, context_lines),
            |(g, a, b, ctx): (u64, String, String, usize)| (g, compute_line_diff(&a, &b, ctx)),
        );
        gen_id
    }

    /// Polls for the latest completed diff matching the active generation.
    pub(crate) fn take_latest(&mut self) -> Option<ComputedLineDiff> {
        let (gen_id, diff) = self.worker.take()?;
        (gen_id == self.generation).then_some(diff)
    }
}

/// Renders one [`VirtualDiffRow`] inside a virtualized diff viewport.
#[must_use]
#[allow(dead_code)]
pub(crate) fn render_virtual_diff_row(row_data: &VirtualDiffRow, theme: WorkbenchTheme) -> El {
    match row_data {
        VirtualDiffRow::HunkHeader {
            old_start,
            old_len,
            new_start,
            new_len,
        } => row()
            .w_full()
            .px(10.0)
            .py(4.0)
            .fill(theme.sunken)
            .border_sides([1.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.5))
            .child(
                text(format!(
                    "@@ -{old_start},{old_len} +{new_start},{new_len} @@"
                ))
                .font(theme.mono_xs)
                .color(theme.muted),
            ),
        VirtualDiffRow::Line {
            kind,
            old_no,
            new_no,
            text: line,
        } => {
            let (marker, fill, ink) = match kind {
                LineDiffKind::Context => (" ", Color::TRANSPARENT, theme.ink),
                LineDiffKind::Delete => (
                    "−",
                    theme.error.alpha(if theme.dark { 0.14 } else { 0.09 }),
                    theme.error,
                ),
                LineDiffKind::Insert => (
                    "+",
                    theme.saved.alpha(if theme.dark { 0.14 } else { 0.09 }),
                    theme.saved,
                ),
            };
            let gutter = |no: Option<usize>| {
                text(no.map_or_else(String::new, |n| n.to_string()))
                    .w(36.0)
                    .shrink_by(0.0)
                    .font(theme.mono_xs)
                    .color(theme.muted.alpha(0.7))
            };
            row()
                .w_full()
                .min_w(0.0)
                .px(8.0)
                .py(1.5)
                .gap(6.0)
                .items_start()
                .fill(fill)
                .child(gutter(*old_no))
                .child(gutter(*new_no))
                .child(
                    text(marker)
                        .w(12.0)
                        .shrink_by(0.0)
                        .font(theme.mono_sm)
                        .color(ink),
                )
                .child(
                    text(line.clone())
                        .grow(1.0)
                        .min_w(0.0)
                        .font(theme.mono_sm)
                        .color(theme.ink)
                        .wrap_anywhere(),
                )
        }
    }
}

/// Renders an empty fallback placeholder for `virtual_rows` out-of-bounds indices.
#[must_use]
pub(crate) fn empty_virtual_row(est_h: f32) -> El {
    el().h(est_h)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn compute_line_diff_handles_cjk_emoji_and_counts_additions_deletions() {
        let before = "第一行\n旧内容 🙂\n第三行\n";
        let after = "第一行\n新内容 ✨\n新增行\n第三行\n";
        let diff = compute_line_diff(before, after, 1);
        assert_eq!(diff.additions, 2);
        assert_eq!(diff.deletions, 1);
        assert!(matches!(
            diff.rows.first(),
            Some(VirtualDiffRow::HunkHeader { .. })
        ));
        assert!(diff.rows.iter().any(|r| matches!(
            r,
            VirtualDiffRow::Line {
                kind: LineDiffKind::Delete,
                text,
                ..
            } if text == "旧内容 🙂"
        )));
        assert!(diff.rows.iter().any(|r| matches!(
            r,
            VirtualDiffRow::Line {
                kind: LineDiffKind::Insert,
                text,
                ..
            } if text == "新内容 ✨"
        )));
    }

    #[test]
    fn background_diff_worker_computes_off_thread_and_delivers_latest() {
        let mut worker = BackgroundDiffWorker::default();
        worker.request("a\nb\n".to_owned(), "a\nc\n".to_owned(), 1);
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut got = None;
        while Instant::now() < deadline {
            if let Some(d) = worker.take_latest() {
                got = Some(d);
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let diff = got.expect("background diff completed");
        assert_eq!(diff.additions, 1);
        assert_eq!(diff.deletions, 1);
    }
}
