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
use std::ops::Range;
use std::rc::Rc;

use rune::{
    Color, El, GrowthSpec, Latest, ScrollSpec, Span, TextHighlight, TextStyle, Tx, Waker, col, el,
    row, text,
};
use rune_kit::{Kit, ScrollBar as _, SegmentedControl};
use similar::{ChangeTag, TextDiff};

use crate::agent_inline_review::{DiffOp, diff_editorial_tokens};
use crate::i18n::tr;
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
        let font = TextStyle {
            weight: 400.0,
            ..theme.ui.lh(21.0)
        };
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
            inline_font: TextStyle {
                weight: 420.0,
                ..theme.ui.lh(22.0)
            },
            split_font: TextStyle {
                weight: 420.0,
                ..theme.ui_strong.lh(21.0)
            },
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

/// Callback invoked by `El::virtual_rows` when visible diff rows change.
/// Return `true` to request a re-render (e.g. when viewport-read coverage advances).
pub(crate) type VisibleRowsHandler<S> = Rc<dyn Fn(&mut S, Range<usize>) -> bool>;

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
    virtual_diff_list_tracked(
        scroll_key, rows_key, row_count, est_row_h, version, pad, kit, key_for, render_row, None,
    )
}

/// Virtualized `El::virtual_rows` scroll container with optional viewport visibility tracking.
#[allow(clippy::too_many_arguments)]
pub(crate) fn virtual_diff_list_tracked<S: 'static>(
    scroll_key: &'static str,
    rows_key: &'static str,
    row_count: usize,
    est_row_h: f32,
    version: u64,
    pad: f32,
    kit: &Kit,
    key_for: impl Fn(&S, usize) -> Cow<'_, str> + 'static,
    render_row: impl Fn(&S, usize) -> El + 'static,
    on_visible_rows: Option<VisibleRowsHandler<S>>,
) -> El {
    let mut inner = col()
        .key(rows_key)
        .w_full()
        .min_w(0.0)
        .padding(pad)
        .growth(GrowthSpec::default())
        .virtual_rows_version(version)
        .virtual_rows(row_count, est_row_h, key_for, render_row);
    if let Some(handler) = on_visible_rows {
        inner = inner.on_visible_rows(move |s: &mut S, range: Range<usize>| handler(s, range));
    }
    col()
        .key(scroll_key)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .scroll_edge_fade(12.0)
        .child(inner)
        .scroll_bar_styled(rune_kit::ScrollBarStyle::scroll_view(kit))
        .grow(1.0)
        .min_h(0.0)
}

// ---------------------------------------------------------------------------
// Background `similar` line-diff engine (pure `Send`, zero `FileDiff::between`)
// ---------------------------------------------------------------------------

/// Layout mode for virtualized line diffs (Unified vs Split).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum DiffLayoutMode {
    #[default]
    Unified,
    Split,
}

/// Classification of one unified virtualized line-diff row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LineDiffKind {
    Context,
    Delete,
    Insert,
}

/// One flat virtualizable row produced by [`compute_line_diff`].
#[derive(Clone, Debug, PartialEq, Eq)]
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
        /// Byte ranges of word/CJK-level intra-line edits within `text`.
        changes: Vec<Range<usize>>,
    },
}

/// One half of a side-by-side [`SplitDiffRow`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SplitDiffCell {
    pub kind: LineDiffKind,
    pub line_no: Option<usize>,
    pub text: String,
    pub changes: Vec<Range<usize>>,
}

/// One flat virtualizable row for Split (side-by-side) diff rendering.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SplitDiffRow {
    HunkHeader {
        old_start: usize,
        old_len: usize,
        new_start: usize,
        new_len: usize,
    },
    Pair {
        left: Option<SplitDiffCell>,
        right: Option<SplitDiffCell>,
    },
}

/// Pure `Send + Sync` result of a line-level `similar` diff ready for `El::virtual_rows`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ComputedLineDiff {
    pub additions: usize,
    pub deletions: usize,
    pub rows: Vec<VirtualDiffRow>,
    pub split_rows: Vec<SplitDiffRow>,
    /// Number of distinct contiguous change blocks inside this file diff.
    pub change_block_count: usize,
    /// Per-unified-row mapping to its 0-based change block index (`None` for headers/context).
    pub row_change_blocks: Vec<Option<usize>>,
    /// Per-split-row mapping to its 0-based change block index (`None` for headers/context).
    pub split_row_change_blocks: Vec<Option<usize>>,
}

fn inline_change_ranges(before: &str, after: &str) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
    let ops = diff_editorial_tokens(before, after);
    let (mut del_ranges, mut ins_ranges) = (Vec::new(), Vec::new());
    let (mut del_off, mut ins_off) = (0_usize, 0_usize);
    for op in ops {
        match op {
            DiffOp::Equal(s) => {
                del_off += s.len();
                ins_off += s.len();
            }
            DiffOp::Delete(s) => {
                let end = del_off + s.len();
                if end > del_off {
                    del_ranges.push(del_off..end);
                }
                del_off = end;
            }
            DiffOp::Insert(s) => {
                let end = ins_off + s.len();
                if end > ins_off {
                    ins_ranges.push(ins_off..end);
                }
                ins_off = end;
            }
        }
    }
    (del_ranges, ins_ranges)
}

#[allow(clippy::too_many_arguments)]
fn flush_change_block(
    dels: &mut Vec<(Option<usize>, String)>,
    inss: &mut Vec<(Option<usize>, String)>,
    rows: &mut Vec<VirtualDiffRow>,
    split_rows: &mut Vec<SplitDiffRow>,
    row_change_blocks: &mut Vec<Option<usize>>,
    split_row_change_blocks: &mut Vec<Option<usize>>,
    change_block_count: &mut usize,
) {
    if dels.is_empty() && inss.is_empty() {
        return;
    }
    let block_idx = *change_block_count;
    *change_block_count += 1;
    let paired = dels.len().min(inss.len());
    let mut del_changes: Vec<Vec<Range<usize>>> = vec![Vec::new(); dels.len()];
    let mut ins_changes: Vec<Vec<Range<usize>>> = vec![Vec::new(); inss.len()];
    for i in 0..paired {
        let (dc, ic) = inline_change_ranges(&dels[i].1, &inss[i].1);
        del_changes[i] = dc;
        ins_changes[i] = ic;
    }
    for (i, (old_no, line)) in dels.iter().enumerate() {
        rows.push(VirtualDiffRow::Line {
            kind: LineDiffKind::Delete,
            old_no: *old_no,
            new_no: None,
            text: line.clone(),
            changes: del_changes[i].clone(),
        });
        row_change_blocks.push(Some(block_idx));
    }
    for (i, (new_no, line)) in inss.iter().enumerate() {
        rows.push(VirtualDiffRow::Line {
            kind: LineDiffKind::Insert,
            old_no: None,
            new_no: *new_no,
            text: line.clone(),
            changes: ins_changes[i].clone(),
        });
        row_change_blocks.push(Some(block_idx));
    }
    let max_len = dels.len().max(inss.len());
    for i in 0..max_len {
        let left = dels.get(i).map(|(no, line)| SplitDiffCell {
            kind: LineDiffKind::Delete,
            line_no: *no,
            text: line.clone(),
            changes: del_changes[i].clone(),
        });
        let right = inss.get(i).map(|(no, line)| SplitDiffCell {
            kind: LineDiffKind::Insert,
            line_no: *no,
            text: line.clone(),
            changes: ins_changes[i].clone(),
        });
        split_rows.push(SplitDiffRow::Pair { left, right });
        split_row_change_blocks.push(Some(block_idx));
    }
    dels.clear();
    inss.clear();
}

/// Computes grouped unified & split diff rows (with word/CJK-level intra-line
/// change spans) using `similar::TextDiff::from_lines`.
#[must_use]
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
    let mut split_rows = Vec::new();
    let mut row_change_blocks = Vec::new();
    let mut split_row_change_blocks = Vec::new();
    let mut change_block_count = 0_usize;
    let mut additions = 0_usize;
    let mut deletions = 0_usize;

    for group in diff.grouped_ops(context_lines) {
        let (Some(first), Some(last)) = (group.first(), group.last()) else {
            continue;
        };
        let old_r = first.old_range().start..last.old_range().end;
        let new_r = first.new_range().start..last.new_range().end;
        let (old_start, old_len, new_start, new_len) =
            (old_r.start + 1, old_r.len(), new_r.start + 1, new_r.len());
        rows.push(VirtualDiffRow::HunkHeader {
            old_start,
            old_len,
            new_start,
            new_len,
        });
        row_change_blocks.push(None);
        split_rows.push(SplitDiffRow::HunkHeader {
            old_start,
            old_len,
            new_start,
            new_len,
        });
        split_row_change_blocks.push(None);

        let mut pending_dels: Vec<(Option<usize>, String)> = Vec::new();
        let mut pending_inss: Vec<(Option<usize>, String)> = Vec::new();
        for op in group {
            for change in diff.iter_changes(&op) {
                let line = change.value().trim_end_matches(['\r', '\n']).to_owned();
                match change.tag() {
                    ChangeTag::Equal => {
                        flush_change_block(
                            &mut pending_dels,
                            &mut pending_inss,
                            &mut rows,
                            &mut split_rows,
                            &mut row_change_blocks,
                            &mut split_row_change_blocks,
                            &mut change_block_count,
                        );
                        let old_no = change.old_index().map(|i| i + 1);
                        let new_no = change.new_index().map(|i| i + 1);
                        rows.push(VirtualDiffRow::Line {
                            kind: LineDiffKind::Context,
                            old_no,
                            new_no,
                            text: line.clone(),
                            changes: Vec::new(),
                        });
                        row_change_blocks.push(None);
                        split_rows.push(SplitDiffRow::Pair {
                            left: Some(SplitDiffCell {
                                kind: LineDiffKind::Context,
                                line_no: old_no,
                                text: line.clone(),
                                changes: Vec::new(),
                            }),
                            right: Some(SplitDiffCell {
                                kind: LineDiffKind::Context,
                                line_no: new_no,
                                text: line,
                                changes: Vec::new(),
                            }),
                        });
                        split_row_change_blocks.push(None);
                    }
                    ChangeTag::Delete => {
                        deletions += 1;
                        pending_dels.push((change.old_index().map(|i| i + 1), line));
                    }
                    ChangeTag::Insert => {
                        additions += 1;
                        pending_inss.push((change.new_index().map(|i| i + 1), line));
                    }
                }
            }
        }
        flush_change_block(
            &mut pending_dels,
            &mut pending_inss,
            &mut rows,
            &mut split_rows,
            &mut row_change_blocks,
            &mut split_row_change_blocks,
            &mut change_block_count,
        );
    }
    ComputedLineDiff {
        additions,
        deletions,
        rows,
        split_rows,
        change_block_count,
        row_change_blocks,
        split_row_change_blocks,
    }
}

/// Latest-wins off-thread diff worker backed by Rune's `Latest` executor.
#[derive(Default)]
pub(crate) struct BackgroundDiffWorker {
    generation: u64,
    worker: Latest<(u64, String, ComputedLineDiff)>,
}

impl BackgroundDiffWorker {
    /// Installs the UI runtime waker so completed diffs trigger `poll()`.
    pub(crate) fn set_waker(&mut self, waker: Waker) {
        self.worker.set_waker(waker);
    }

    /// Submits a diff job off the UI thread, superseding any older in-flight job.
    pub(crate) fn request(
        &mut self,
        path: String,
        before: String,
        after: String,
        context_lines: usize,
    ) -> u64 {
        self.generation = self.generation.saturating_add(1);
        let gen_id = self.generation;
        self.worker.request(
            (gen_id, path, before, after, context_lines),
            |(g, p, a, b, ctx): (u64, String, String, String, usize)| {
                (g, p, compute_line_diff(&a, &b, ctx))
            },
        );
        gen_id
    }

    /// Polls for the latest completed diff matching the active generation.
    pub(crate) fn take_latest(&mut self) -> Option<(String, ComputedLineDiff)> {
        let (gen_id, path, diff) = self.worker.take()?;
        (gen_id == self.generation).then_some((path, diff))
    }
}

/// One diffed file backed by [`ComputedLineDiff`] (100% `Send + Sync`, zero `Rc`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct VirtualDiffFile {
    path: String,
    pub diff: ComputedLineDiff,
    pub collapsed: bool,
}

impl VirtualDiffFile {
    /// Builds a [`VirtualDiffFile`] from `before` and `after` texts.
    #[must_use]
    pub(crate) fn from_texts(
        path: impl Into<String>,
        before: &str,
        after: &str,
        context_lines: usize,
    ) -> Self {
        Self {
            path: path.into(),
            diff: compute_line_diff(before, after, context_lines),
            collapsed: false,
        }
    }

    /// Builds a [`VirtualDiffFile`] from an already-computed [`ComputedLineDiff`].
    #[must_use]
    pub(crate) fn from_computed(path: impl Into<String>, diff: ComputedLineDiff) -> Self {
        Self {
            path: path.into(),
            diff,
            collapsed: false,
        }
    }

    /// File path label.
    #[must_use]
    pub(crate) fn path(&self) -> &str {
        &self.path
    }

    /// Added line count.
    #[must_use]
    pub(crate) fn additions(&self) -> usize {
        self.diff.additions
    }

    /// Deleted line count.
    #[must_use]
    pub(crate) fn deletions(&self) -> usize {
        self.diff.deletions
    }

    /// Unified diff rows for this file.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn rows(&self) -> &[VirtualDiffRow] {
        &self.diff.rows
    }
}

#[derive(Clone, Copy, Debug)]
enum FlatDiffItem {
    FileHeader(usize),
    UnifiedRow(usize, usize),
    SplitRow(usize, usize),
}

/// Stateful, `Send` multi-file virtualized diff model replacing `rune_kit::diff::DiffState`.
pub(crate) struct VirtualDiffState {
    files: Vec<VirtualDiffFile>,
    mode: DiffLayoutMode,
    wrap: bool,
    show_file_headers: bool,
    version: u64,
    flat: Vec<FlatDiffItem>,
    worker: BackgroundDiffWorker,
}

impl Default for VirtualDiffState {
    fn default() -> Self {
        Self::new(Vec::new())
    }
}

impl VirtualDiffState {
    /// Creates a new virtual diff state without per-file headers.
    #[must_use]
    pub(crate) fn new(files: Vec<VirtualDiffFile>) -> Self {
        let mut s = Self {
            files,
            mode: DiffLayoutMode::Unified,
            wrap: false,
            show_file_headers: false,
            version: 1,
            flat: Vec::new(),
            worker: BackgroundDiffWorker::default(),
        };
        s.rebuild_flat();
        s
    }

    /// Enables or disables per-file header rows inside the virtualized list.
    pub(crate) fn set_show_file_headers(&mut self, show: bool) {
        if self.show_file_headers != show {
            self.show_file_headers = show;
            self.rebuild_flat();
        }
    }

    /// Installs the UI waker for off-thread background diff jobs.
    pub(crate) fn set_waker(&mut self, waker: Waker) {
        self.worker.set_waker(waker);
    }

    /// Requests an asynchronous off-thread diff computation (superseding older jobs).
    pub(crate) fn request_background(
        &mut self,
        path: String,
        before: String,
        after: String,
        context_lines: usize,
    ) {
        self.worker.request(path, before, after, context_lines);
    }

    /// Polls for any completed background diff and updates `files`.
    pub(crate) fn poll_background(&mut self) -> bool {
        let Some((path, diff)) = self.worker.take_latest() else {
            return false;
        };
        self.set_files(vec![VirtualDiffFile::from_computed(path, diff)]);
        true
    }

    /// Replaces the displayed diff files while preserving `mode`, `wrap`, and header flags.
    pub(crate) fn set_files(&mut self, files: Vec<VirtualDiffFile>) {
        self.files = files;
        self.rebuild_flat();
    }

    /// Read-only access to the active diff files.
    #[must_use]
    pub(crate) fn files(&self) -> &[VirtualDiffFile] {
        &self.files
    }

    /// Active Unified vs Split mode.
    #[must_use]
    pub(crate) fn mode(&self) -> DiffLayoutMode {
        self.mode
    }

    /// Switches Unified vs Split layout mode.
    pub(crate) fn set_mode(&mut self, mode: DiffLayoutMode) {
        if self.mode != mode {
            self.mode = mode;
            self.rebuild_flat();
        }
    }

    /// Whether long diff lines soft-wrap inside the viewport.
    #[must_use]
    pub(crate) fn wrap(&self) -> bool {
        self.wrap
    }

    /// Toggles line wrapping.
    pub(crate) fn toggle_wrap(&mut self) {
        self.wrap = !self.wrap;
        self.version = self.version.saturating_add(1);
    }

    /// Collapses or expands `file_idx` in place without recomputing diffs.
    pub(crate) fn set_collapsed(&mut self, file_idx: usize, collapsed: bool) {
        if let Some(f) = self.files.get_mut(file_idx)
            && f.collapsed != collapsed
        {
            f.collapsed = collapsed;
            self.rebuild_flat();
        }
    }

    /// Total flattened virtual row count.
    #[must_use]
    pub(crate) fn row_count(&self) -> usize {
        self.flat.len()
    }

    /// Total contiguous change blocks across every file in this diff state.
    #[must_use]
    pub(crate) fn total_change_blocks(&self) -> usize {
        self.files
            .iter()
            .map(|file| file.diff.change_block_count)
            .sum()
    }

    /// Returns deduplicated global 0-based change-block indices intersecting `flat_range`.
    #[must_use]
    pub(crate) fn change_blocks_in_flat_range(&self, flat_range: Range<usize>) -> Vec<usize> {
        if self.flat.is_empty() || flat_range.start >= flat_range.end {
            return Vec::new();
        }
        let mut offsets = Vec::with_capacity(self.files.len());
        let mut acc = 0_usize;
        for file in &self.files {
            offsets.push(acc);
            acc = acc.saturating_add(file.diff.change_block_count);
        }
        let end = flat_range.end.min(self.flat.len());
        let mut out = Vec::new();
        for idx in flat_range.start..end {
            let block = match self.flat[idx] {
                FlatDiffItem::FileHeader(_) => None,
                FlatDiffItem::UnifiedRow(fi, ri) => self
                    .files
                    .get(fi)
                    .and_then(|f| f.diff.row_change_blocks.get(ri).copied().flatten())
                    .map(|local| offsets[fi].saturating_add(local)),
                FlatDiffItem::SplitRow(fi, ri) => self
                    .files
                    .get(fi)
                    .and_then(|f| f.diff.split_row_change_blocks.get(ri).copied().flatten())
                    .map(|local| offsets[fi].saturating_add(local)),
            };
            if let Some(b) = block
                && !out.contains(&b)
            {
                out.push(b);
            }
        }
        out.sort_unstable();
        out
    }

    /// Monotonic cache version for `El::virtual_rows_version`.
    #[must_use]
    pub(crate) fn version(&self) -> u64 {
        self.version
    }

    fn rebuild_flat(&mut self) {
        self.flat.clear();
        for (fi, file) in self.files.iter().enumerate() {
            if self.show_file_headers {
                self.flat.push(FlatDiffItem::FileHeader(fi));
            }
            if file.collapsed {
                continue;
            }
            match self.mode {
                DiffLayoutMode::Unified => {
                    for ri in 0..file.diff.rows.len() {
                        self.flat.push(FlatDiffItem::UnifiedRow(fi, ri));
                    }
                }
                DiffLayoutMode::Split => {
                    for ri in 0..file.diff.split_rows.len() {
                        self.flat.push(FlatDiffItem::SplitRow(fi, ri));
                    }
                }
            }
        }
        self.version = self.version.saturating_add(1);
    }

    fn row_key(&self, idx: usize) -> Cow<'_, str> {
        match self.flat.get(idx) {
            Some(FlatDiffItem::FileHeader(fi)) => Cow::Owned(format!("fh-{fi}")),
            Some(FlatDiffItem::UnifiedRow(fi, ri)) => Cow::Owned(format!("ur-{fi}-{ri}")),
            Some(FlatDiffItem::SplitRow(fi, ri)) => Cow::Owned(format!("sr-{fi}-{ri}")),
            None => Cow::Owned(format!("oob-{idx}")),
        }
    }
}

fn line_colors(kind: LineDiffKind, theme: WorkbenchTheme) -> (&'static str, Color, Color, Color) {
    match kind {
        LineDiffKind::Context => (" ", Color::TRANSPARENT, theme.ink, Color::TRANSPARENT),
        LineDiffKind::Delete => (
            "−",
            theme.error.alpha(if theme.dark { 0.14 } else { 0.09 }),
            theme.error,
            theme.error.alpha(if theme.dark { 0.30 } else { 0.22 }),
        ),
        LineDiffKind::Insert => (
            "+",
            theme.saved.alpha(if theme.dark { 0.14 } else { 0.09 }),
            theme.saved,
            theme.saved.alpha(if theme.dark { 0.30 } else { 0.22 }),
        ),
    }
}

fn diff_code_text(
    line: &str,
    changes: &[Range<usize>],
    hl: Color,
    wrap: bool,
    theme: WorkbenchTheme,
) -> El {
    let mut t = text(line.to_owned())
        .grow(1.0)
        .min_w(0.0)
        .font(theme.mono_sm)
        .color(theme.ink);
    t = if wrap {
        t.wrap_anywhere()
    } else {
        t.truncate()
    };
    for r in changes {
        if r.start < r.end && r.end <= line.len() {
            t = t.text_highlight(TextHighlight::new(r.clone(), hl));
        }
    }
    t
}

fn render_hunk_bar(
    old_start: usize,
    old_len: usize,
    new_start: usize,
    new_len: usize,
    theme: WorkbenchTheme,
) -> El {
    row()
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
        )
}

/// Renders one [`VirtualDiffRow`] inside a virtualized unified diff viewport.
#[must_use]
pub(crate) fn render_virtual_diff_row(
    row_data: &VirtualDiffRow,
    wrap: bool,
    theme: WorkbenchTheme,
) -> El {
    match row_data {
        VirtualDiffRow::HunkHeader {
            old_start,
            old_len,
            new_start,
            new_len,
        } => render_hunk_bar(*old_start, *old_len, *new_start, *new_len, theme),
        VirtualDiffRow::Line {
            kind,
            old_no,
            new_no,
            text: line,
            changes,
        } => {
            let (marker, fill, ink, hl) = line_colors(*kind, theme);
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
                .child(diff_code_text(line, changes, hl, wrap, theme))
        }
    }
}

/// Renders one [`SplitDiffRow`] inside a virtualized side-by-side diff viewport.
#[must_use]
pub(crate) fn render_split_diff_row(
    row_data: &SplitDiffRow,
    wrap: bool,
    theme: WorkbenchTheme,
) -> El {
    match row_data {
        SplitDiffRow::HunkHeader {
            old_start,
            old_len,
            new_start,
            new_len,
        } => render_hunk_bar(*old_start, *old_len, *new_start, *new_len, theme),
        SplitDiffRow::Pair { left, right } => {
            let cell_view = |cell: Option<&SplitDiffCell>, left_border: bool| {
                let mut r = row()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .px(8.0)
                    .py(1.5)
                    .gap(6.0)
                    .items_start();
                if left_border {
                    r = r.border_sides([0.0, 0.0, 0.0, 1.0], theme.rule.alpha(0.45));
                }
                if let Some(c) = cell {
                    let (marker, fill, ink, hl) = line_colors(c.kind, theme);
                    r.fill(fill)
                        .child(
                            text(c.line_no.map_or_else(String::new, |n| n.to_string()))
                                .w(32.0)
                                .shrink_by(0.0)
                                .font(theme.mono_xs)
                                .color(theme.muted.alpha(0.7)),
                        )
                        .child(
                            text(marker)
                                .w(10.0)
                                .shrink_by(0.0)
                                .font(theme.mono_sm)
                                .color(ink),
                        )
                        .child(diff_code_text(&c.text, &c.changes, hl, wrap, theme))
                } else {
                    r.fill(theme.sunken.alpha(0.45)).child(el().h(15.0))
                }
            };
            row()
                .w_full()
                .min_w(0.0)
                .items_start()
                .child(cell_view(left.as_ref(), false))
                .child(cell_view(right.as_ref(), true))
        }
    }
}

/// Shared `Unified | Split` mode switcher for virtual diff views.
pub(crate) fn diff_mode_toggle<S: 'static>(
    key: &'static str,
    mode: DiffLayoutMode,
    kit: &Kit,
    on_pick: impl Fn(&mut S, DiffLayoutMode, &mut Tx) + Clone + 'static,
) -> El {
    let labels = [tr("comparison.mode_unified"), tr("comparison.mode_split")];
    let selected = usize::from(mode == DiffLayoutMode::Split);
    SegmentedControl::new(&labels, Some(selected))
        .fit()
        .on_pick(move |s: &mut S, idx, tx| {
            on_pick(
                s,
                if idx == 1 {
                    DiffLayoutMode::Split
                } else {
                    DiffLayoutMode::Unified
                },
                tx,
            );
        })
        .build(kit)
        .key(key)
}

type FileHeaderRenderer<S> = Rc<dyn Fn(&S, usize, bool) -> El>;

/// Renders a [`VirtualDiffState`] using `El::virtual_rows` with zero `rune_kit::diff` usage.
#[allow(clippy::too_many_arguments)]
pub(crate) fn virtual_diff_view<S: 'static>(
    scroll_key: &'static str,
    rows_key: &'static str,
    diff: &VirtualDiffState,
    theme: WorkbenchTheme,
    kit: &Kit,
    get: impl Fn(&S) -> &VirtualDiffState + Clone + 'static,
    file_header: Option<FileHeaderRenderer<S>>,
) -> El {
    virtual_diff_view_tracked(
        scroll_key,
        rows_key,
        diff,
        theme,
        kit,
        get,
        file_header,
        None,
    )
}

/// Renders a [`VirtualDiffState`] using `El::virtual_rows` with optional viewport visibility tracking.
#[allow(clippy::too_many_arguments)]
pub(crate) fn virtual_diff_view_tracked<S: 'static>(
    scroll_key: &'static str,
    rows_key: &'static str,
    diff: &VirtualDiffState,
    theme: WorkbenchTheme,
    kit: &Kit,
    get: impl Fn(&S) -> &VirtualDiffState + Clone + 'static,
    file_header: Option<FileHeaderRenderer<S>>,
    on_visible_rows: Option<VisibleRowsHandler<S>>,
) -> El {
    let get_key = get.clone();
    virtual_diff_list_tracked(
        scroll_key,
        rows_key,
        diff.row_count(),
        22.0,
        diff.version(),
        0.0,
        kit,
        move |s: &S, idx| get_key(s).row_key(idx),
        move |s: &S, idx| {
            let st = get(s);
            let Some(&item) = st.flat.get(idx) else {
                return empty_virtual_row(22.0);
            };
            match item {
                FlatDiffItem::FileHeader(fi) => {
                    let collapsed = st.files.get(fi).is_some_and(|f| f.collapsed);
                    if let Some(hdr) = &file_header {
                        hdr(s, fi, collapsed)
                    } else if let Some(file) = st.files.get(fi) {
                        hunk_header_bar(file.path().to_owned(), None, theme)
                    } else {
                        empty_virtual_row(22.0)
                    }
                }
                FlatDiffItem::UnifiedRow(fi, ri) => st
                    .files
                    .get(fi)
                    .and_then(|f| f.diff.rows.get(ri))
                    .map_or_else(
                        || empty_virtual_row(22.0),
                        |r| render_virtual_diff_row(r, st.wrap, theme),
                    ),
                FlatDiffItem::SplitRow(fi, ri) => st
                    .files
                    .get(fi)
                    .and_then(|f| f.diff.split_rows.get(ri))
                    .map_or_else(
                        || empty_virtual_row(22.0),
                        |r| render_split_diff_row(r, st.wrap, theme),
                    ),
            }
        },
        on_visible_rows,
    )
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
                changes,
                ..
            } if text == "旧内容 🙂" && !changes.is_empty()
        )));
        assert!(diff.rows.iter().any(|r| matches!(
            r,
            VirtualDiffRow::Line {
                kind: LineDiffKind::Insert,
                text,
                changes,
                ..
            } if text == "新内容 ✨" && !changes.is_empty()
        )));
    }

    #[test]
    fn background_diff_worker_computes_off_thread_and_delivers_latest() {
        let mut worker = BackgroundDiffWorker::default();
        worker.request(
            "note.md".to_owned(),
            "a\nb\n".to_owned(),
            "a\nc\n".to_owned(),
            1,
        );
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut got = None;
        while Instant::now() < deadline {
            if let Some(d) = worker.take_latest() {
                got = Some(d);
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let (path, diff) = got.expect("background diff completed");
        assert_eq!(path, "note.md");
        assert_eq!(diff.additions, 1);
        assert_eq!(diff.deletions, 1);
    }
}
