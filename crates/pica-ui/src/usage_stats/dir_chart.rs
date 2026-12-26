//! Per-directory Markdown note line-count distribution rendered as a native
//! GPU vector donut chart (`rune::canvas` + `rune::Shape`) with a ranked legend.

use std::f32::consts::{FRAC_PI_2, TAU};

use rune::{Color, El, FillRule, Path, Shape, TextStyle, canvas, col, el, oklch_mapped, row, text};

use super::text_stats::{DirectoryNoteStats, WorkspaceStats, format_compact_lines, format_grouped};
use crate::i18n::{tr, tr_fmt};
use crate::theme::{WorkbenchTheme, mix_surface};

/// Maximum individually named directory slices before folding remaining folders
/// into one aggregate "Other" slice so large vaults stay legible.
const MAX_NAMED_SLICES: usize = 6;
/// Outer diameter (logical px) of the donut canvas.
const DONUT_SIZE: f32 = 144.0;
/// Outer radius inset slightly for antialiasing headroom inside the canvas box.
const DONUT_OUTER_RADIUS: f32 = DONUT_SIZE * 0.5 - 4.0;
/// Inner cutout radius ratio leaving a generous center metric cavity.
const DONUT_INNER_RATIO: f32 = 0.66;
/// Minimum arc span (radians) drawn as an individual polygon wedge.
const MIN_WEDGE_RAD: f32 = 0.008;
/// Maximum angular half-gap between adjacent slices (~1.6° total gap).
const MAX_HALF_GAP_RAD: f32 = 0.014;

/// One rendered directory slice (or the folded tail "Other" bucket).
#[derive(Clone, Debug, PartialEq)]
pub(super) struct DirSlice {
    pub(super) label: String,
    pub(super) lines: u64,
    pub(super) notes: usize,
    pub(super) words: u64,
    pub(super) share: f32,
    pub(super) color: Color,
    pub(super) is_other: bool,
}

/// Calm low-chroma categorical palette aligned with Pica's `#583` editorial
/// surfaces: `theme.accent` leads the top folder, five muted OKLCH hues follow,
/// and neutral slate anchors the rolled-up "Other" bucket.
fn slice_color(index: usize, is_other: bool, theme: WorkbenchTheme) -> Color {
    if is_other {
        return mix_surface(theme.paper, theme.ink, if theme.dark { 0.34 } else { 0.32 });
    }
    if index == 0 {
        return theme.accent;
    }
    let palette: [(f32, f32, f32); 5] = if theme.dark {
        [
            (0.71, 0.095, 175.0),
            (0.68, 0.10, 285.0),
            (0.74, 0.10, 75.0),
            (0.68, 0.10, 25.0),
            (0.72, 0.09, 220.0),
        ]
    } else {
        [
            (0.56, 0.095, 175.0),
            (0.54, 0.105, 285.0),
            (0.60, 0.105, 72.0),
            (0.56, 0.105, 25.0),
            (0.57, 0.095, 220.0),
        ]
    };
    let (l, c, h) = palette[(index - 1) % palette.len()];
    oklch_mapped(l, c, h)
}

/// Aggregates non-empty directory line counts into at most `MAX_NAMED_SLICES`
/// named slices plus one folded "Other" slice when more folders exist.
pub(super) fn build_directory_slices(
    dirs: &[DirectoryNoteStats],
    theme: WorkbenchTheme,
) -> Vec<DirSlice> {
    let active: Vec<&DirectoryNoteStats> = dirs.iter().filter(|d| d.lines > 0).collect();
    let total_lines: u64 = active
        .iter()
        .map(|d| d.lines)
        .fold(0u64, u64::saturating_add);
    if active.is_empty() || total_lines == 0 {
        return Vec::new();
    }
    let denom = total_lines as f32;
    let mut slices = Vec::with_capacity(active.len().min(MAX_NAMED_SLICES + 1));

    let named_count = if active.len() <= MAX_NAMED_SLICES {
        active.len()
    } else {
        MAX_NAMED_SLICES
    };
    for (idx, entry) in active.iter().take(named_count).enumerate() {
        let label = if entry.name.is_empty() {
            tr("stats.dir_root")
        } else {
            entry.name.clone()
        };
        slices.push(DirSlice {
            label,
            lines: entry.lines,
            notes: entry.notes,
            words: entry.words,
            share: entry.lines as f32 / denom,
            color: slice_color(idx, false, theme),
            is_other: false,
        });
    }
    if active.len() > MAX_NAMED_SLICES {
        let rest = &active[MAX_NAMED_SLICES..];
        let lines = rest.iter().map(|d| d.lines).fold(0u64, u64::saturating_add);
        let notes = rest
            .iter()
            .map(|d| d.notes)
            .fold(0usize, usize::saturating_add);
        let words = rest.iter().map(|d| d.words).fold(0u64, u64::saturating_add);
        slices.push(DirSlice {
            label: tr_fmt!("stats.dir_other", dirs => rest.len()),
            lines,
            notes,
            words,
            share: lines as f32 / denom,
            color: slice_color(named_count, true, theme),
            is_other: true,
        });
    }
    slices
}

/// Builds a crisp vector donut [`Shape`] fitted inside a `size × size` square.
pub(super) fn build_donut_shape(slices: &[DirSlice], size: f32) -> Shape {
    if slices.is_empty() || size <= 0.0 {
        return Shape::new();
    }
    let cx = size * 0.5;
    let cy = size * 0.5;
    let r_out = (size * 0.5 - 4.0).max(1.0);
    let r_in = r_out * DONUT_INNER_RATIO;

    if slices.len() == 1 {
        let mut ring = Path::new();
        let segments = 72usize;
        for (i, radius) in [r_out, r_in].into_iter().enumerate() {
            let dir = if i == 0 { 1.0_f32 } else { -1.0_f32 };
            for step in 0..segments {
                let angle = -FRAC_PI_2 + dir * TAU * (step as f32 / segments as f32);
                let (s, c) = angle.sin_cos();
                let pt = [cx + c * radius, cy + s * radius];
                ring = if step == 0 {
                    ring.move_to(pt)
                } else {
                    ring.line_to(pt)
                };
            }
            ring = ring.close();
        }
        return Shape::new().fill_path_with(&ring, FillRule::EvenOdd, slices[0].color);
    }

    let mut shape = Shape::new();
    let mut angle = -FRAC_PI_2;
    for slice in slices {
        let span = (TAU * slice.share).max(0.0);
        let half_gap = (span * 0.15).min(MAX_HALF_GAP_RAD);
        let effective_span = span - 2.0 * half_gap;
        if effective_span >= MIN_WEDGE_RAD {
            let a0 = angle + half_gap;
            let a1 = angle + span - half_gap;
            let steps = ((effective_span * 24.0).ceil() as usize).clamp(3, 64);
            let mut pts = Vec::with_capacity((steps + 1) * 2);
            for i in 0..=steps {
                let t = i as f32 / steps as f32;
                let (s, c) = (a0 + effective_span * t).sin_cos();
                pts.push([cx + c * r_out, cy + s * r_out]);
            }
            for i in 0..=steps {
                let t = i as f32 / steps as f32;
                let (s, c) = (a1 - effective_span * t).sin_cos();
                pts.push([cx + c * r_in, cy + s * r_in]);
            }
            shape = shape.fill(pts, slice.color);
        }
        angle += span;
    }
    shape
}

/// Builds the Settings → Statistics per-directory note line-count distribution
/// section, or `None` when no readable Markdown lines exist.
pub(super) fn directory_distribution(ws: &WorkspaceStats, theme: WorkbenchTheme) -> Option<El> {
    let slices = build_directory_slices(&ws.directory_notes, theme);
    if slices.is_empty() {
        return None;
    }
    let active_dir_count = ws.directory_notes.iter().filter(|d| d.lines > 0).count();
    let total_lines: u64 = slices
        .iter()
        .map(|s| s.lines)
        .fold(0u64, u64::saturating_add);
    let shape = build_donut_shape(&slices, DONUT_SIZE);
    let summary_text = tr_fmt!(
        "stats.dir_summary",
        dirs => active_dir_count,
        lines => format_grouped(total_lines)
    );
    let center_hole_max_w = (DONUT_OUTER_RADIUS * DONUT_INNER_RATIO * 1.82).floor();

    let donut = canvas(shape)
        .key("stats-dir-donut")
        .size(DONUT_SIZE, DONUT_SIZE)
        .shrink_by(0.0)
        .items_center()
        .justify_center()
        .help(summary_text.clone())
        .child(
            col()
                .items_center()
                .justify_center()
                .max_w(center_hole_max_w)
                .gap(1.0)
                .child(
                    text(format_compact_lines(total_lines))
                        .font(
                            TextStyle::new(16.0, 620.0)
                                .lh(20.0)
                                .features(crate::theme::TNUM),
                        )
                        .color(theme.ink)
                        .truncate(),
                )
                .child(
                    text(tr("stats.dir_total_lines_label"))
                        .font(theme.caption)
                        .color(theme.muted)
                        .truncate(),
                ),
        );

    let mut legend = col()
        .key("stats-dir-legend")
        .grow(1.0)
        .min_w(220.0)
        .gap(7.0);
    for (idx, slice) in slices.iter().enumerate() {
        let pct = format!("{:.1}", slice.share * 100.0);
        let tip = tr_fmt!(
            "stats.dir_slice_tooltip",
            dir => slice.label.clone(),
            lines => format_grouped(slice.lines),
            pct => pct.clone(),
            notes => format_grouped(slice.notes as u64),
            words => format_grouped(slice.words)
        );
        legend = legend.child(
            row()
                .key(format!("stats-dir-row-{idx}"))
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(8.0)
                .help(tip)
                .child(
                    el().size(8.0, 8.0)
                        .radius(4.0)
                        .shrink_by(0.0)
                        .fill(slice.color),
                )
                .child(
                    text(slice.label.clone())
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate()
                        .font(theme.ui)
                        .color(theme.ink),
                )
                .child(
                    text(tr_fmt!("stats.lines_value", n => format_grouped(slice.lines)))
                        .shrink_by(0.0)
                        .font(theme.ui.features(crate::theme::TNUM))
                        .color(theme.ink),
                )
                .child(
                    row().w(54.0).shrink_by(0.0).justify_end().child(
                        text(format!("{pct}%"))
                            .font(theme.detail.features(crate::theme::TNUM))
                            .color(theme.muted),
                    ),
                ),
        );
    }

    Some(
        col()
            .key("stats-dir-distribution-card")
            .w_full()
            .min_w(0.0)
            .gap(12.0)
            .pt(4.0)
            .child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(8.0)
                    .child(
                        text(tr("stats.dir_lines_title"))
                            .font(theme.ui_strong)
                            .color(theme.ink),
                    )
                    .child(text(summary_text).font(theme.detail).color(theme.muted)),
            )
            .child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .flex_wrap()
                    .items_center()
                    .gap(20.0)
                    .child(donut)
                    .child(legend),
            ),
    )
}
