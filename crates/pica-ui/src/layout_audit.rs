//! Automated layout & rendering geometry auditor for the Rune typesetting engine.
//!
//! Operates directly on real laid-out `rune::Runtime<WorkbenchState>` frames
//! (`rt.elements()`, Parley text boxes, Taffy flex/grid boxes, `PaintKeep` strict
//! self-checks, and `live_only` stale-view checks) to automatically detect:
//!
//! 1. Non-finite (`NaN`/`Inf`) or negative-sized layout rects.
//! 2. Chrome region collisions (`workspace-titlebar`, `activity-bar`,
//!    `navigation-column`, `document-stage-card`, `outline-inspector`, `status-bar`).
//! 3. Titlebar tab overlap and close-button placement invariants.
//! 4. Document block vertical overlap or horizontal overflow (both standard and
//!    `El::virtual_rows` virtualized paths, plus split-pane docks).
//! 5. Intra-block leaf collisions and container/border/card clearance violations.
//! 6. 2D GFM table row stacking, column non-overlap, and cell math containment.
//! 7. Inline and display RaTeX math box sizing, containment, and sibling non-overlap.
//! 8. Right Outline inspector row stacking and horizontal containment.
//! 9. Settings Appearance swatch & Syntax Block Style Studio non-overlap.
//! 10. Single-Source-of-Truth chrome uniqueness, zero `PaintKeep` mismatches,
//!     and zero `live_only` stale-view warnings.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashMap;
use std::fs;
use std::time::{Duration, Instant};

use pica_settings::{AccentPalette, BlockStyleOverride, InlineStyleOverride, SyntaxStylesSettings};
use rune::{ElementInfo, Env, Key, KeyEvent, Mods, Runtime};
use tempfile::TempDir;

use crate::state::{MAIN_WINDOW_KEY, WorkbenchState};
use crate::status_chrome::{STATUS_BAR_KEY, STATUS_PROBLEMS_KEY, STATUS_REVIEW_KEY};
use crate::workbench_chrome::ACTIVITY_SETTINGS_KEY;

/// Tolerance in logical points for sub-pixel rounding between Taffy/Parley boxes.
const GEO_TOL: f32 = 0.75;

/// Axis-aligned bounding box in logical window points.
#[derive(Clone, Copy, Debug)]
pub(crate) struct AuditRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl AuditRect {
    #[must_use]
    pub(crate) fn from_raw(r: [f32; 4]) -> Self {
        Self {
            x: r[0],
            y: r[1],
            w: r[2],
            h: r[3],
        }
    }

    #[must_use]
    pub(crate) fn right(self) -> f32 {
        self.x + self.w
    }

    #[must_use]
    pub(crate) fn bottom(self) -> f32 {
        self.y + self.h
    }

    #[must_use]
    pub(crate) fn is_finite_non_negative(self) -> bool {
        self.x.is_finite()
            && self.y.is_finite()
            && self.w.is_finite()
            && self.h.is_finite()
            && self.w >= -0.01
            && self.h >= -0.01
    }

    /// Returns true when `self` and `other` strictly overlap by more than `tol`
    /// along BOTH the horizontal and vertical axes.
    #[must_use]
    pub(crate) fn overlaps(self, other: Self, tol: f32) -> bool {
        let ox = self.right().min(other.right()) - self.x.max(other.x);
        let oy = self.bottom().min(other.bottom()) - self.y.max(other.y);
        ox > tol && oy > tol
    }

    #[must_use]
    pub(crate) fn overlap_dims(self, other: Self) -> (f32, f32) {
        let ox = (self.right().min(other.right()) - self.x.max(other.x)).max(0.0);
        let oy = (self.bottom().min(other.bottom()) - self.y.max(other.y)).max(0.0);
        (ox, oy)
    }

    #[must_use]
    pub(crate) fn contains_horizontally(self, inner: Self, tol: f32) -> bool {
        inner.x >= self.x - tol && inner.right() <= self.right() + tol
    }

    #[must_use]
    pub(crate) fn contains(self, inner: Self, tol: f32) -> bool {
        inner.x >= self.x - tol
            && inner.y >= self.y - tol
            && inner.right() <= self.right() + tol
            && inner.bottom() <= self.bottom() + tol
    }
}

/// One concrete layout or rendering invariant violation discovered by [`audit_runtime`].
#[derive(Clone, Debug)]
pub(crate) struct LayoutViolation {
    pub check: &'static str,
    pub detail: String,
}

/// Full geometric & rendering audit summary for a single rendered Rune frame.
#[derive(Clone, Debug, Default)]
pub(crate) struct LayoutAuditReport {
    pub violations: Vec<LayoutViolation>,
    pub total_elements: usize,
    pub checked_chrome_regions: usize,
    pub checked_tabs: usize,
    pub checked_blocks: usize,
    pub checked_leaves: usize,
    pub checked_tables: usize,
    pub checked_table_rows: usize,
    pub checked_table_cells: usize,
    pub checked_math_imgs: usize,
    pub checked_outline_rows: usize,
    pub checked_settings_controls: usize,
    pub checked_contained_nodes: usize,
}

impl LayoutAuditReport {
    fn push(&mut self, check: &'static str, detail: impl Into<String>) {
        self.violations.push(LayoutViolation {
            check,
            detail: detail.into(),
        });
    }

    /// Panics with a human-readable dump of every violation if any check failed.
    #[track_caller]
    pub(crate) fn assert_clean(&self, scenario: &str) {
        if !self.violations.is_empty() {
            let mut msg = format!(
                "Layout/Rendering audit FAILED for '{scenario}' ({} violation(s); \
                 total={}, blocks={}, leaves={}, tables={}, cells={}, math={}, outline={}, tabs={}):\n",
                self.violations.len(),
                self.total_elements,
                self.checked_blocks,
                self.checked_leaves,
                self.checked_tables,
                self.checked_table_cells,
                self.checked_math_imgs,
                self.checked_outline_rows,
                self.checked_tabs,
            );
            for (idx, v) in self.violations.iter().take(25).enumerate() {
                msg.push_str(&format!("  {}. [{}] {}\n", idx + 1, v.check, v.detail));
            }
            if self.violations.len() > 25 {
                msg.push_str(&format!(
                    "  ... and {} more violation(s)\n",
                    self.violations.len() - 25
                ));
            }
            panic!("{msg}");
        }
    }
}

/// Runs the complete automated layout & rendering audit against a settled `Runtime` frame.
#[must_use]
pub(crate) fn audit_runtime(rt: &Runtime<WorkbenchState>) -> LayoutAuditReport {
    let elements = rt.elements();
    let (vw, vh) = rt.window_viewport();
    let mut report = audit_elements(&elements, (vw, vh));

    let pk = rt.paint_keep_mismatches();
    if pk > 0 {
        report.push(
            "paint_keep",
            format!("Rune PaintKeep self-check reported {pk} mismatch(es)"),
        );
    }
    let live_warns = rt.live_only_warnings();
    if !live_warns.is_empty() {
        report.push(
            "live_only",
            format!(
                "Rune live_only check reported {} stale-view warning(s): {:?}",
                live_warns.len(),
                live_warns
            ),
        );
    }
    report
}

/// Pure geometric & structural audit over a snapshot of laid-out Rune `ElementInfo`s.
#[must_use]
pub(crate) fn audit_elements(elements: &[ElementInfo], viewport: (f32, f32)) -> LayoutAuditReport {
    let mut report = LayoutAuditReport {
        total_elements: elements.len(),
        ..LayoutAuditReport::default()
    };

    let live: Vec<&ElementInfo> = elements
        .iter()
        .filter(|el| !el.exiting && el.opacity > 0.01)
        .collect();
    let by_path: HashMap<&str, &ElementInfo> =
        live.iter().map(|el| (el.path.as_str(), *el)).collect();
    let vp_rect = AuditRect {
        x: 0.0,
        y: 0.0,
        w: viewport.0,
        h: viewport.1,
    };

    audit_finite_and_non_degenerate(&live, &mut report);
    audit_chrome_partition(&live, vp_rect, &mut report);
    audit_single_source_of_truth(&live, &mut report);
    audit_tab_strip(&live, &mut report);
    audit_split_panes(&live, &mut report);
    audit_document_blocks_and_leaves(&live, &by_path, &mut report);
    audit_tables(&live, &mut report);
    audit_math_boxes(&live, &by_path, &mut report);
    audit_outline_rows(&live, &mut report);
    audit_settings_studio(&live, &mut report);
    audit_card_and_text_containment(&live, &by_path, &mut report);
    audit_universal_text_box_containment(&live, &by_path, vp_rect, &mut report);

    report
}

fn key_of(el: &ElementInfo) -> &str {
    el.key.as_deref().unwrap_or("")
}

fn is_descendant_of(child_path: &str, ancestor_path: &str) -> bool {
    child_path
        .strip_prefix(ancestor_path)
        .is_some_and(|rest| rest.starts_with('/'))
}

fn parent_path(path: &str) -> Option<&str> {
    path.rsplit_once('/').map(|(p, _)| p)
}

fn rect_fmt(r: AuditRect) -> String {
    format!(
        "[{:.1}, {:.1}, {:.1}x{:.1} -> ({:.1}, {:.1})]",
        r.x,
        r.y,
        r.w,
        r.h,
        r.right(),
        r.bottom()
    )
}

/// 1. Every live element must have finite, non-negative dimensions.
fn audit_finite_and_non_degenerate(live: &[&ElementInfo], report: &mut LayoutAuditReport) {
    for el in live {
        let r = AuditRect::from_raw(el.rect);
        if !r.is_finite_non_negative() {
            report.push(
                "finite_rect",
                format!(
                    "non-finite or negative rect {:?} on path '{}' (key='{}', role='{}')",
                    el.rect,
                    el.path,
                    key_of(el),
                    el.role
                ),
            );
        }
    }
}

/// 2. Top-level workbench chrome regions must form a strictly disjoint partition inside the viewport.
fn audit_chrome_partition(
    live: &[&ElementInfo],
    vp_rect: AuditRect,
    report: &mut LayoutAuditReport,
) {
    const CHROME_KEYS: &[&str] = &[
        "workspace-titlebar",
        "workbench-menubar-bar",
        "activity-bar",
        "navigation-column",
        "document-stage-card",
        "outline-inspector",
        STATUS_BAR_KEY,
    ];

    let mut found: Vec<(&str, AuditRect)> = Vec::new();
    for &key in CHROME_KEYS {
        let matches: Vec<&ElementInfo> =
            live.iter().copied().filter(|e| key_of(e) == key).collect();
        if matches.len() > 1 {
            report.push(
                "duplicate_chrome_region",
                format!("chrome region '{key}' mounted {} times", matches.len()),
            );
        }
        if let Some(el) = matches.first() {
            let r = AuditRect::from_raw(el.rect);
            report.checked_chrome_regions += 1;
            if r.w < 1.0 || r.h < 1.0 {
                report.push(
                    "degenerate_chrome_region",
                    format!("chrome region '{key}' has degenerate rect {}", rect_fmt(r)),
                );
            }
            if !vp_rect.contains(r, GEO_TOL) {
                report.push(
                    "chrome_out_of_viewport",
                    format!(
                        "chrome region '{key}' {} overflows viewport {}",
                        rect_fmt(r),
                        rect_fmt(vp_rect)
                    ),
                );
            }
            found.push((key, r));
        }
    }

    for i in 0..found.len() {
        for j in (i + 1)..found.len() {
            let (ka, ra) = found[i];
            let (kb, rb) = found[j];
            if ra.overlaps(rb, GEO_TOL) {
                let (ox, oy) = ra.overlap_dims(rb);
                report.push(
                    "chrome_overlap",
                    format!(
                        "chrome regions '{ka}' {} and '{kb}' {} overlap by {:.1}x{:.1}px",
                        rect_fmt(ra),
                        rect_fmt(rb),
                        ox,
                        oy
                    ),
                );
            }
        }
    }

    // Check left-to-right monotonic order of body columns when present.
    let rect_of = |name: &str| found.iter().find(|(k, _)| *k == name).map(|(_, r)| *r);
    let body_chain = [
        "activity-bar",
        "navigation-column",
        "document-stage-card",
        "outline-inspector",
    ];
    let present_body: Vec<(&str, AuditRect)> = body_chain
        .iter()
        .filter_map(|&k| rect_of(k).map(|r| (k, r)))
        .collect();
    for pair in present_body.windows(2) {
        let (ka, ra) = pair[0];
        let (kb, rb) = pair[1];
        if ra.right() > rb.x + GEO_TOL {
            report.push(
                "chrome_column_order",
                format!(
                    "left-to-right chrome order violated: '{ka}'.right ({:.1}) > '{kb}'.left ({:.1})",
                    ra.right(),
                    rb.x
                ),
            );
        }
    }
}

/// 3. Single Source of Truth chrome uniqueness invariants.
fn audit_single_source_of_truth(live: &[&ElementInfo], report: &mut LayoutAuditReport) {
    for unique_key in [STATUS_PROBLEMS_KEY, STATUS_REVIEW_KEY, "outline-inspector"] {
        let count = live.iter().filter(|e| key_of(e) == unique_key).count();
        if count > 1 {
            report.push(
                "single_source_of_truth",
                format!("key '{unique_key}' appeared {count} times (must be <= 1)"),
            );
        }
    }
    // Outline list must never be mounted twice simultaneously (left sidebar + right inspector).
    let outline_lists = live
        .iter()
        .filter(|e| key_of(e) == crate::workspace_search::OUTLINE_LIST_KEY)
        .count();
    if outline_lists > 1 {
        report.push(
            "single_source_of_truth",
            format!("outline list mounted {outline_lists} times simultaneously"),
        );
    }
}

/// 4. Titlebar tab items must never overlap and each tab's close button must sit on its left.
fn audit_tab_strip(live: &[&ElementInfo], report: &mut LayoutAuditReport) {
    let Some(strip) = live.iter().copied().find(|e| key_of(e) == "document-tabs") else {
        return;
    };
    let strip_rect = AuditRect::from_raw(strip.rect);

    let mut tabs: Vec<&ElementInfo> = live
        .iter()
        .copied()
        .filter(|e| {
            is_descendant_of(&e.path, &strip.path)
                && (key_of(e).starts_with("tab-item-") || key_of(e).starts_with("surface-tab-"))
        })
        .collect();
    tabs.sort_by(|a, b| a.rect[0].total_cmp(&b.rect[0]));

    for tab in &tabs {
        let r = AuditRect::from_raw(tab.rect);
        report.checked_tabs += 1;
        if r.w < 24.0 || r.h < 18.0 {
            report.push(
                "tab_degenerate",
                format!("tab '{}' has degenerate rect {}", key_of(tab), rect_fmt(r)),
            );
        }
        // Vertically contained in the tab strip.
        if r.y < strip_rect.y - 2.0 || r.bottom() > strip_rect.bottom() + 2.0 {
            report.push(
                "tab_vertical_overflow",
                format!(
                    "tab '{}' {} overflows tab strip {}",
                    key_of(tab),
                    rect_fmt(r),
                    rect_fmt(strip_rect)
                ),
            );
        }
        // Verify Chrome-style left close button lies strictly to the left of the tab label.
        let close_btn = live
            .iter()
            .copied()
            .find(|e| is_descendant_of(&e.path, &tab.path) && e.role == "button");
        let tab_label = live
            .iter()
            .copied()
            .find(|e| is_descendant_of(&e.path, &tab.path) && e.role == "tab");
        if let (Some(close), Some(lbl)) = (close_btn, tab_label) {
            let cr = AuditRect::from_raw(close.rect);
            let lr = AuditRect::from_raw(lbl.rect);
            if cr.right() > lr.x + GEO_TOL {
                report.push(
                    "tab_close_overlap",
                    format!(
                        "tab '{}' close button {} overlaps or sits right of label {}",
                        key_of(tab),
                        rect_fmt(cr),
                        rect_fmt(lr)
                    ),
                );
            }
            if !r.contains(cr, GEO_TOL) || !r.contains(lr, GEO_TOL) {
                report.push(
                    "tab_child_overflow",
                    format!(
                        "tab '{}' children close={} label={} escape tab box {}",
                        key_of(tab),
                        rect_fmt(cr),
                        rect_fmt(lr),
                        rect_fmt(r)
                    ),
                );
            }
        }
    }

    for pair in tabs.windows(2) {
        let ra = AuditRect::from_raw(pair[0].rect);
        let rb = AuditRect::from_raw(pair[1].rect);
        if ra.right() > rb.x + GEO_TOL {
            report.push(
                "tab_overlap",
                format!(
                    "tabs '{}' {} and '{}' {} overlap by {:.1}px",
                    key_of(pair[0]),
                    rect_fmt(ra),
                    key_of(pair[1]),
                    rect_fmt(rb),
                    ra.right() - rb.x
                ),
            );
        }
    }
}

/// 5. In split-pane dock mode, all mounted document scroll viewports must be pairwise disjoint
///    and stay inside `document-stage-card`.
fn audit_split_panes(live: &[&ElementInfo], report: &mut LayoutAuditReport) {
    let scrolls: Vec<&ElementInfo> = live
        .iter()
        .copied()
        .filter(|e| key_of(e) == "document-scroll" || key_of(e).ends_with("-document-scroll"))
        .collect();
    if let Some(stage) = live
        .iter()
        .copied()
        .find(|e| key_of(e) == "document-stage-card")
    {
        let stage_r = AuditRect::from_raw(stage.rect);
        for sc in &scrolls {
            let r = AuditRect::from_raw(sc.rect);
            if !stage_r.contains(r, 1.5) {
                report.push(
                    "pane_out_of_stage",
                    format!(
                        "document scroll '{}' {} escapes stage card {}",
                        key_of(sc),
                        rect_fmt(r),
                        rect_fmt(stage_r)
                    ),
                );
            }
        }
    }
    for i in 0..scrolls.len() {
        for j in (i + 1)..scrolls.len() {
            let ra = AuditRect::from_raw(scrolls[i].rect);
            let rb = AuditRect::from_raw(scrolls[j].rect);
            if ra.overlaps(rb, GEO_TOL) {
                let (ox, oy) = ra.overlap_dims(rb);
                report.push(
                    "split_pane_overlap",
                    format!(
                        "split panes '{}' {} and '{}' {} overlap by {:.1}x{:.1}px",
                        key_of(scrolls[i]),
                        rect_fmt(ra),
                        key_of(scrolls[j]),
                        rect_fmt(rb),
                        ox,
                        oy
                    ),
                );
            }
        }
    }
}

fn parse_block_index(key: &str) -> Option<usize> {
    // Keys have shape `[pane-N-]block-DocumentId(0)-r0-12`
    let idx = key.find("block-")?;
    let suffix = &key[idx..];
    suffix.rsplit_once('-')?.1.parse::<usize>().ok()
}

/// 6. Document blocks must stack strictly top-to-bottom without overlap and fit horizontally
///    inside their `document-scroll` container; leaves inside each block must never overlap
///    and must stay inside their parent block & card/border containers.
fn audit_document_blocks_and_leaves(
    live: &[&ElementInfo],
    by_path: &HashMap<&str, &ElementInfo>,
    report: &mut LayoutAuditReport,
) {
    let scrolls: Vec<&ElementInfo> = live
        .iter()
        .copied()
        .filter(|e| key_of(e) == "document-scroll" || key_of(e).ends_with("-document-scroll"))
        .collect();

    for scroll in scrolls {
        let scroll_r = AuditRect::from_raw(scroll.rect);
        let mut blocks: Vec<(usize, &ElementInfo)> = live
            .iter()
            .copied()
            .filter(|e| is_descendant_of(&e.path, &scroll.path))
            .filter_map(|e| parse_block_index(key_of(e)).map(|idx| (idx, e)))
            .collect();
        blocks.sort_by_key(|(idx, _)| *idx);

        // Also check top-level `vrow-*` containers if virtualized.
        let mut vrows: Vec<(usize, &ElementInfo)> = live
            .iter()
            .copied()
            .filter(|e| is_descendant_of(&e.path, &scroll.path))
            .filter_map(|e| {
                let k = key_of(e);
                let pos = k.find("vrow-")?;
                let idx = k[pos..].rsplit_once('-')?.1.parse::<usize>().ok()?;
                Some((idx, e))
            })
            .collect();
        vrows.sort_by_key(|(idx, _)| *idx);
        for pair in vrows.windows(2) {
            let (ia, ea) = pair[0];
            let (ib, eb) = pair[1];
            let ra = AuditRect::from_raw(ea.rect);
            let rb = AuditRect::from_raw(eb.rect);
            if ra.bottom() > rb.y + GEO_TOL {
                report.push(
                    "virtual_row_overlap",
                    format!(
                        "virtual rows #{ia} '{}' {} and #{ib} '{}' {} overlap by {:.1}px",
                        key_of(ea),
                        rect_fmt(ra),
                        key_of(eb),
                        rect_fmt(rb),
                        ra.bottom() - rb.y
                    ),
                );
            }
        }

        // Check block-to-block non-overlap & horizontal containment.
        for (idx, blk) in &blocks {
            let br = AuditRect::from_raw(blk.rect);
            report.checked_blocks += 1;
            if !scroll_r.contains_horizontally(br, 1.5) {
                report.push(
                    "block_horizontal_overflow",
                    format!(
                        "block #{idx} '{}' {} overflows document-scroll {} horizontally",
                        key_of(blk),
                        rect_fmt(br),
                        rect_fmt(scroll_r)
                    ),
                );
            }
            // Also check parent card/quote/callout wrapper (when immediate parent is inside scroll).
            if let Some(pp) = parent_path(&blk.path)
                && let Some(parent_el) = by_path.get(pp)
                && is_descendant_of(parent_el.path.as_str(), &scroll.path)
            {
                let pr = AuditRect::from_raw(parent_el.rect);
                if pr.w > 0.0 && pr.h > 0.0 && !pr.contains(br, 1.0) {
                    report.push(
                        "block_escapes_card",
                        format!(
                            "block #{idx} '{}' {} escapes its wrapper container {}",
                            key_of(blk),
                            rect_fmt(br),
                            rect_fmt(pr)
                        ),
                    );
                }
            }

            // Audit all leaves inside this block.
            let mut leaves: Vec<&ElementInfo> = live
                .iter()
                .copied()
                .filter(|e| {
                    let k = key_of(e);
                    is_descendant_of(&e.path, &blk.path)
                        && !k.starts_with("code-scroll-x-")
                        && !k.starts_with("source-scroll-x-")
                        && (k.starts_with("leaf-") || k.contains("-leaf-"))
                })
                .collect();
            leaves.sort_by(|a, b| {
                a.rect[1]
                    .total_cmp(&b.rect[1])
                    .then_with(|| a.rect[0].total_cmp(&b.rect[0]))
            });

            for leaf in &leaves {
                let lr = AuditRect::from_raw(leaf.rect);
                report.checked_leaves += 1;
                if lr.w < 0.5 || lr.h < 1.0 {
                    report.push(
                        "leaf_degenerate",
                        format!(
                            "leaf '{}' in block #{idx} has degenerate rect {}",
                            key_of(leaf),
                            rect_fmt(lr)
                        ),
                    );
                }
                let parent_is_scroll_x = parent_path(&leaf.path)
                    .and_then(|pp| by_path.get(pp))
                    .is_some_and(|p| {
                        let pk = key_of(p);
                        pk.starts_with("code-scroll-x-") || pk.starts_with("source-scroll-x-")
                    });
                if parent_is_scroll_x {
                    // Horizontally scrollable code block: the scroll-x viewport itself must
                    // stay strictly inside `block`, and the inner code leaf must stay inside
                    // vertically and never escape leftward.
                    if lr.x < br.x - 1.5 || lr.y < br.y - 1.5 || lr.bottom() > br.bottom() + 1.5 {
                        report.push(
                            "leaf_escapes_block",
                            format!(
                                "scroll-x code leaf '{}' {} escapes enclosing block '{}' {}",
                                key_of(leaf),
                                rect_fmt(lr),
                                key_of(blk),
                                rect_fmt(br)
                            ),
                        );
                    }
                    if let Some(pp) = parent_path(&leaf.path)
                        && let Some(parent_el) = by_path.get(pp)
                    {
                        let pr = AuditRect::from_raw(parent_el.rect);
                        if !br.contains(pr, 1.5) {
                            report.push(
                                "scroll_viewport_escapes_block",
                                format!(
                                    "scroll-x container '{}' {} escapes enclosing block '{}' {}",
                                    key_of(parent_el),
                                    rect_fmt(pr),
                                    key_of(blk),
                                    rect_fmt(br)
                                ),
                            );
                        }
                        if lr.x < pr.x - 1.5 || lr.y < pr.y - 1.5 || lr.bottom() > pr.bottom() + 1.5
                        {
                            report.push(
                                "leaf_escapes_parent_box",
                                format!(
                                    "scroll-x code leaf '{}' {} escapes vertical/left bounds of {}",
                                    key_of(leaf),
                                    rect_fmt(lr),
                                    rect_fmt(pr)
                                ),
                            );
                        }
                    }
                } else {
                    if !br.contains(lr, 1.5) {
                        report.push(
                            "leaf_escapes_block",
                            format!(
                                "leaf '{}' {} escapes enclosing block '{}' {}",
                                key_of(leaf),
                                rect_fmt(lr),
                                key_of(blk),
                                rect_fmt(br)
                            ),
                        );
                    }
                    if let Some(pp) = parent_path(&leaf.path)
                        && let Some(parent_el) = by_path.get(pp)
                        && is_descendant_of(parent_el.path.as_str(), &scroll.path)
                    {
                        let pr = AuditRect::from_raw(parent_el.rect);
                        if pr.w > 0.0 && pr.h > 0.0 && !pr.contains(lr, 1.5) {
                            report.push(
                                "leaf_escapes_parent_box",
                                format!(
                                    "leaf '{}' {} escapes immediate parent box {} (path='{}')",
                                    key_of(leaf),
                                    rect_fmt(lr),
                                    rect_fmt(pr),
                                    parent_el.path
                                ),
                            );
                        }
                    }
                }
            }

            for pair in leaves.windows(2) {
                let ra = AuditRect::from_raw(pair[0].rect);
                let rb = AuditRect::from_raw(pair[1].rect);
                if ra.overlaps(rb, GEO_TOL) {
                    let (ox, oy) = ra.overlap_dims(rb);
                    report.push(
                        "leaf_overlap",
                        format!(
                            "leaves '{}' {} and '{}' {} in block #{idx} overlap by {:.1}x{:.1}px",
                            key_of(pair[0]),
                            rect_fmt(ra),
                            key_of(pair[1]),
                            rect_fmt(rb),
                            ox,
                            oy
                        ),
                    );
                }
            }
        }

        // Filter out zero-height collapsed blocks (hidden frontmatter / single blank
        // separators) BEFORE pairwise checking so consecutive visible blocks are always
        // verified against each other.
        let visible_blocks: Vec<(usize, &ElementInfo)> = blocks
            .iter()
            .copied()
            .filter(|(_, b)| AuditRect::from_raw(b.rect).h >= 0.5)
            .collect();
        for pair in visible_blocks.windows(2) {
            let (ia, ba) = pair[0];
            let (ib, bb) = pair[1];
            let ra = AuditRect::from_raw(ba.rect);
            let rb = AuditRect::from_raw(bb.rect);
            if ra.bottom() > rb.y + GEO_TOL {
                report.push(
                    "block_overlap",
                    format!(
                        "blocks #{ia} '{}' {} and #{ib} '{}' {} overlap vertically by {:.1}px",
                        key_of(ba),
                        rect_fmt(ra),
                        key_of(bb),
                        rect_fmt(rb),
                        ra.bottom() - rb.y
                    ),
                );
            }
        }
    }
}

/// 7. 2D GFM table grid invariants: stacked rows, left-to-right non-overlapping cells,
///    and every text/math element inside a cell strictly contained within its cell box.
fn audit_tables(live: &[&ElementInfo], report: &mut LayoutAuditReport) {
    let tables: Vec<&ElementInfo> = live
        .iter()
        .copied()
        .filter(|e| e.role == "table" && key_of(e).starts_with("rich-table-"))
        .collect();

    for table in tables {
        let tr = AuditRect::from_raw(table.rect);
        report.checked_tables += 1;
        if tr.w < 20.0 || tr.h < 20.0 {
            report.push(
                "table_degenerate",
                format!(
                    "table '{}' has degenerate rect {}",
                    key_of(table),
                    rect_fmt(tr)
                ),
            );
        }

        let mut rows: Vec<&ElementInfo> = live
            .iter()
            .copied()
            .filter(|e| is_descendant_of(&e.path, &table.path) && e.role == "row")
            .collect();
        rows.sort_by(|a, b| a.rect[1].total_cmp(&b.rect[1]));

        for pair in rows.windows(2) {
            let ra = AuditRect::from_raw(pair[0].rect);
            let rb = AuditRect::from_raw(pair[1].rect);
            if ra.bottom() > rb.y + GEO_TOL {
                report.push(
                    "table_row_overlap",
                    format!(
                        "table '{}' rows '{}' {} and '{}' {} overlap vertically by {:.1}px",
                        key_of(table),
                        key_of(pair[0]),
                        rect_fmt(ra),
                        key_of(pair[1]),
                        rect_fmt(rb),
                        ra.bottom() - rb.y
                    ),
                );
            }
        }

        for row_el in rows {
            let rr = AuditRect::from_raw(row_el.rect);
            report.checked_table_rows += 1;
            if rr.y < tr.y - 1.5 || rr.bottom() > tr.bottom() + 1.5 {
                report.push(
                    "table_row_overflow",
                    format!(
                        "table row '{}' {} escapes table vertical bounds {}",
                        key_of(row_el),
                        rect_fmt(rr),
                        rect_fmt(tr)
                    ),
                );
            }

            let mut cells: Vec<&ElementInfo> = live
                .iter()
                .copied()
                .filter(|e| {
                    is_descendant_of(&e.path, &row_el.path)
                        && (e.role == "columnheader" || e.role == "cell")
                })
                .collect();
            cells.sort_by(|a, b| a.rect[0].total_cmp(&b.rect[0]));

            for pair in cells.windows(2) {
                let ca = AuditRect::from_raw(pair[0].rect);
                let cb = AuditRect::from_raw(pair[1].rect);
                if ca.right() > cb.x + GEO_TOL {
                    report.push(
                        "table_cell_overlap",
                        format!(
                            "table cells '{}' {} and '{}' {} overlap horizontally by {:.1}px",
                            key_of(pair[0]),
                            rect_fmt(ca),
                            key_of(pair[1]),
                            rect_fmt(cb),
                            ca.right() - cb.x
                        ),
                    );
                }
            }

            for cell in cells {
                let cr = AuditRect::from_raw(cell.rect);
                report.checked_table_cells += 1;
                if cr.w < 10.0 || cr.h < 16.0 {
                    report.push(
                        "table_cell_degenerate",
                        format!(
                            "table cell '{}' has degenerate rect {}",
                            key_of(cell),
                            rect_fmt(cr)
                        ),
                    );
                }
                if cr.y < rr.y - 1.5 || cr.bottom() > rr.bottom() + 1.5 {
                    report.push(
                        "table_cell_vertical_overflow",
                        format!(
                            "table cell '{}' {} escapes its row {}",
                            key_of(cell),
                            rect_fmt(cr),
                            rect_fmt(rr)
                        ),
                    );
                }
                // Check every text / inline math img descendant stays within the cell box.
                for child in live
                    .iter()
                    .copied()
                    .filter(|e| is_descendant_of(&e.path, &cell.path))
                {
                    if child.role == "img" || child.text.is_some() {
                        let xr = AuditRect::from_raw(child.rect);
                        if xr.w > 0.0 && xr.h > 0.0 && !cr.contains(xr, 2.0) {
                            report.push(
                                "table_cell_content_overflow",
                                format!(
                                    "table cell '{}' {} content (role='{}', label={:?}) {} escapes cell",
                                    key_of(cell),
                                    rect_fmt(cr),
                                    child.role,
                                    child.label,
                                    rect_fmt(xr)
                                ),
                            );
                        }
                    }
                }
            }
        }
    }
}

/// 8. Inline & display math `role == "img"` elements must have positive dimensions,
///    stay inside their host container, and never collide with sibling inline math boxes.
fn audit_math_boxes(
    live: &[&ElementInfo],
    by_path: &HashMap<&str, &ElementInfo>,
    report: &mut LayoutAuditReport,
) {
    let mut by_parent: HashMap<&str, Vec<&ElementInfo>> = HashMap::new();
    for el in live.iter().copied().filter(|e| e.role == "img") {
        // Focus on math rasters (either display "Math formula: ..." or inline math inside
        // document-scroll or outline-inspector).
        let is_display_math = el
            .label
            .as_deref()
            .is_some_and(|l| l.starts_with("Math formula") || l.starts_with("Typesetting math"));
        let in_doc_or_outline = el.path.contains("document-scroll")
            || el.path.contains("outline-inspector")
            || el.path.contains("document-outline-list");
        if !is_display_math && !in_doc_or_outline {
            continue;
        }
        let r = AuditRect::from_raw(el.rect);
        report.checked_math_imgs += 1;
        if r.w < 3.0 || r.h < 6.0 {
            report.push(
                "math_box_degenerate",
                format!(
                    "math img {:?} at '{}' has degenerate rect {}",
                    el.label,
                    el.path,
                    rect_fmt(r)
                ),
            );
        }
        if let Some(pp) = parent_path(&el.path) {
            if let Some(parent) = by_path.get(pp) {
                let pr = AuditRect::from_raw(parent.rect);
                // Allow slight 2.0px vertical baseline overhang for tall inline integrals/fractions.
                if pr.w > 0.0 && pr.h > 0.0 && !pr.contains(r, 2.5) {
                    report.push(
                        "math_box_escapes_host",
                        format!(
                            "math img {:?} {} escapes parent '{}' {}",
                            el.label,
                            rect_fmt(r),
                            parent.path,
                            rect_fmt(pr)
                        ),
                    );
                }
            }
            by_parent.entry(pp).or_default().push(el);
        }
    }

    for (pp, imgs) in by_parent {
        for i in 0..imgs.len() {
            for j in (i + 1)..imgs.len() {
                let ra = AuditRect::from_raw(imgs[i].rect);
                let rb = AuditRect::from_raw(imgs[j].rect);
                if ra.overlaps(rb, GEO_TOL) {
                    let (ox, oy) = ra.overlap_dims(rb);
                    report.push(
                        "math_sibling_overlap",
                        format!(
                            "sibling math imgs {:?} {} and {:?} {} under '{}' overlap by {:.1}x{:.1}px",
                            imgs[i].label,
                            rect_fmt(ra),
                            imgs[j].label,
                            rect_fmt(rb),
                            pp,
                            ox,
                            oy
                        ),
                    );
                }
            }
        }
    }
}

/// 9. Outline rows inside `outline-inspector` must stack strictly without overlap
///    and stay horizontally inside the inspector rail.
fn audit_outline_rows(live: &[&ElementInfo], report: &mut LayoutAuditReport) {
    let Some(inspector) = live
        .iter()
        .copied()
        .find(|e| key_of(e) == "outline-inspector")
    else {
        return;
    };
    let ir = AuditRect::from_raw(inspector.rect);
    let mut rows: Vec<&ElementInfo> = live
        .iter()
        .copied()
        .filter(|e| is_descendant_of(&e.path, &inspector.path) && e.role == "option")
        .collect();
    rows.sort_by(|a, b| a.rect[1].total_cmp(&b.rect[1]));

    for row_el in &rows {
        let rr = AuditRect::from_raw(row_el.rect);
        report.checked_outline_rows += 1;
        if rr.w < 20.0 || rr.h < 14.0 {
            report.push(
                "outline_row_degenerate",
                format!(
                    "outline row {:?} has degenerate rect {}",
                    row_el.label,
                    rect_fmt(rr)
                ),
            );
        }
        if !ir.contains_horizontally(rr, 1.5) {
            report.push(
                "outline_row_overflow",
                format!(
                    "outline row {:?} {} overflows outline-inspector {}",
                    row_el.label,
                    rect_fmt(rr),
                    rect_fmt(ir)
                ),
            );
        }
    }

    for pair in rows.windows(2) {
        let ra = AuditRect::from_raw(pair[0].rect);
        let rb = AuditRect::from_raw(pair[1].rect);
        if ra.bottom() > rb.y + GEO_TOL {
            report.push(
                "outline_row_overlap",
                format!(
                    "outline rows {:?} {} and {:?} {} overlap vertically by {:.1}px",
                    pair[0].label,
                    rect_fmt(ra),
                    pair[1].label,
                    rect_fmt(rb),
                    ra.bottom() - rb.y
                ),
            );
        }
    }
}

/// 10. Settings Appearance swatches and Syntax Style Studio tabs must never overlap
///     and must remain horizontally contained inside `settings-panel`.
fn audit_settings_studio(live: &[&ElementInfo], report: &mut LayoutAuditReport) {
    let Some(panel) = live
        .iter()
        .copied()
        .find(|e| key_of(e) == crate::settings::PANEL_KEY)
    else {
        return;
    };
    let pr = AuditRect::from_raw(panel.rect);

    let check_disjoint_group =
        |prefix: &str, kind: &'static str, report: &mut LayoutAuditReport| {
            let group: Vec<&ElementInfo> = live
                .iter()
                .copied()
                .filter(|e| is_descendant_of(&e.path, &panel.path) && key_of(e).starts_with(prefix))
                .collect();
            for el in &group {
                let r = AuditRect::from_raw(el.rect);
                report.checked_settings_controls += 1;
                if r.w < 16.0 || r.h < 16.0 {
                    report.push(
                        kind,
                        format!(
                            "settings control '{}' has degenerate rect {}",
                            key_of(el),
                            rect_fmt(r)
                        ),
                    );
                }
                if !pr.contains_horizontally(r, 1.5) {
                    report.push(
                        kind,
                        format!(
                            "settings control '{}' {} overflows settings-panel {}",
                            key_of(el),
                            rect_fmt(r),
                            rect_fmt(pr)
                        ),
                    );
                }
            }
            for i in 0..group.len() {
                for j in (i + 1)..group.len() {
                    let ra = AuditRect::from_raw(group[i].rect);
                    let rb = AuditRect::from_raw(group[j].rect);
                    if ra.overlaps(rb, GEO_TOL) {
                        let (ox, oy) = ra.overlap_dims(rb);
                        report.push(
                            kind,
                            format!(
                                "settings controls '{}' {} and '{}' {} overlap by {:.1}x{:.1}px",
                                key_of(group[i]),
                                rect_fmt(ra),
                                key_of(group[j]),
                                rect_fmt(rb),
                                ox,
                                oy
                            ),
                        );
                    }
                }
            }
        };

    check_disjoint_group("settings-accent-", "settings_accent_overlap", report);
    check_disjoint_group("settings-style-tab-", "settings_style_tab_overlap", report);
}

/// 11. Descendants of non-scrollable cards, settings sections, diff cards, and
///     document blocks must NEVER overflow past their container's horizontal
///     (and for self-sizing cards, vertical) bounds.
///
/// Specifically prevents CSS/Taffy flex-row unwrapped-text escapes (e.g., placing
/// `.wrap()` text inside `el()` without `col()` / `.min_w(0.0)`), where text
/// bleeds past a card's right border.
fn audit_card_and_text_containment(
    live: &[&ElementInfo],
    by_path: &HashMap<&str, &ElementInfo>,
    report: &mut LayoutAuditReport,
) {
    let is_scroll_x_or_overlay = |el: &ElementInfo| -> bool {
        let k = key_of(el);
        k.starts_with("code-scroll-x-")
            || k.starts_with("rich-table-")
            || k.starts_with("math-block-")
            || k.starts_with("math-live-preview-")
            || k.starts_with("tab-strip")
            || k == crate::view::EDITOR_CARET
            || k == "editor-caret-slot"
            || k.contains("scroll-x")
            || k.contains("-popover")
            || k.contains("-menu")
            || k.contains("-tooltip")
            || k.contains("-dialog")
            || k.contains("-modal")
            || k.starts_with("command-palette")
            || k.starts_with("quick-open")
    };

    let card_kind = |k: &str| -> Option<(&'static str, bool)> {
        if k == "settings-syntax-live-preview" {
            Some(("settings_preview_overflow", true))
        } else if k.starts_with("settings-card-") || k == "settings-syntax-styles" {
            Some(("settings_card_overflow", true))
        } else if k.starts_with("agent-hunk-card-") || k == "agent-inline-review-bar" {
            Some(("inline_review_overflow", true))
        } else if k.starts_with("glossary-card-") {
            Some(("glossary_card_overflow", true))
        } else if k.starts_with("block-") {
            Some(("block_child_overflow", false))
        } else {
            None
        }
    };

    for el in live {
        if is_scroll_x_or_overlay(el) {
            continue;
        }
        let r = AuditRect::from_raw(el.rect);
        if r.w <= 0.0 || r.h <= 0.0 {
            continue;
        }
        // Only check leaf-like visual items (text, img, buttons, cards) and direct boxes
        // so error messages stay crisp and actionable.
        let is_visual = el.text.is_some()
            || el.role == "img"
            || el.role == "button"
            || el.role == "textbox"
            || el.key.is_some();
        if !is_visual {
            continue;
        }

        // Walk ancestors up to root; stop if we cross a horizontal scroll area or overlay.
        let mut cur = parent_path(&el.path);
        while let Some(ap) = cur {
            let Some(anc) = by_path.get(ap).copied() else {
                cur = parent_path(ap);
                continue;
            };
            if anc.scroll_axes[0] || is_scroll_x_or_overlay(anc) {
                break;
            }
            let ak = key_of(anc);
            if let Some((check_name, check_vertical)) = card_kind(ak) {
                let ar = AuditRect::from_raw(anc.rect);
                if ar.w > 1.0 && ar.h > 1.0 {
                    report.checked_contained_nodes += 1;
                    let horiz_ok = ar.contains_horizontally(r, 2.0);
                    let vert_ok =
                        !check_vertical || (r.y >= ar.y - 2.0 && r.bottom() <= ar.bottom() + 2.0);
                    if !horiz_ok || !vert_ok {
                        let snippet: String =
                            el.text.as_deref().unwrap_or("").chars().take(36).collect();
                        report.push(
                            check_name,
                            format!(
                                "descendant (key='{}', role='{}', text={:?}) {} overflows container '{}' {}",
                                key_of(el),
                                el.role,
                                snippet,
                                rect_fmt(r),
                                ak,
                                rect_fmt(ar),
                            ),
                        );
                        break;
                    }
                }
            }
            cur = parent_path(ap);
        }
    }
}

/// 12. Universal box-text containment: EVERY visible non-scrollable text node
///     across the entire application (toasts, popovers, dialogs, pills, cards,
///     sidebars, banners, headers, rows, diff cards, editor blocks) MUST stay
///     strictly inside both its own laid-out box (`text_size[0] <= inner_w`)
///     and every enclosing non-scroll-x visual box (and the window viewport).
///
/// Directly catches unbreakable long paths/URLs/tokens escaping fixed-width
/// cards, toasts, popovers, dialogs, and flex rows.
fn audit_universal_text_box_containment(
    live: &[&ElementInfo],
    by_path: &HashMap<&str, &ElementInfo>,
    vp_rect: AuditRect,
    report: &mut LayoutAuditReport,
) {
    const TOL: f32 = 2.0;

    let is_scroll_x_ancestor = |el: &ElementInfo| -> bool {
        let k = key_of(el);
        el.scroll_axes[0]
            || k.starts_with("code-scroll-x-")
            || k.starts_with("math-block-")
            || k.starts_with("math-live-preview-")
            || k.starts_with("tab-strip")
            || k.contains("scroll-x")
    };

    let is_overlay_root = |el: &ElementInfo| -> bool {
        let k = key_of(el);
        matches!(el.role, "dialog" | "alertdialog" | "menu" | "tooltip")
            || k.starts_with("toast-")
            || k.starts_with("live-task-")
            || k == "status-notice-pill"
            || k == "doc-action-toast"
            || k == crate::export_panel::EXPORT_PANEL_KEY
            || k == crate::status_chrome::TASK_POPOVER_KEY
            || k == crate::status_chrome::NOTICE_POPOVER_KEY
            || k.contains("-popover")
            || k.contains("-dialog")
            || k.contains("-modal")
            || k.starts_with("glossary-card-")
            || k.starts_with("command-palette")
            || k.starts_with("quick-open")
    };

    for el in live {
        if el.visible[2] < 0.5 || el.visible[3] < 0.5 || el.text.is_none() || el.role == "textbox" {
            continue;
        }
        let r = AuditRect::from_raw(el.rect);
        if r.w < 1.0 || r.h < 1.0 {
            continue;
        }
        let k = key_of(el);
        if k == crate::view::EDITOR_CARET || k == "editor-caret-slot" {
            continue;
        }

        // Skip text living inside an intentional horizontal scroll viewport.
        let mut in_scroll_x = is_scroll_x_ancestor(el);
        if !in_scroll_x {
            let mut cur = parent_path(&el.path);
            while let Some(ap) = cur {
                if let Some(anc) = by_path.get(ap).copied()
                    && is_scroll_x_ancestor(anc)
                {
                    in_scroll_x = true;
                    break;
                }
                cur = parent_path(ap);
            }
        }
        if in_scroll_x {
            continue;
        }

        let snippet: String = el.text.as_deref().unwrap_or("").chars().take(48).collect();
        // Use the settled Taffy target box width when a keyed text label is mid-spring
        // (e.g., cursor readout transitioning from "Ln 1, Col 1" to "Ln 3, Col 6").
        let box_w = if el.moving { el.target[2] } else { r.w };
        let inner_w = (box_w - el.inset[0] - el.inset[2]).max(0.0);

        // 12a. Actual painted Parley text width must fit inside its own element box
        // (unless Rune truncates/elides it cleanly to the box width).
        if let Some([tw, _th]) = el.text_size
            && !el.truncate
            && tw > inner_w + TOL
        {
            report.push(
                "text_glyph_overflow",
                format!(
                    "text (path='{}', key='{}', wrap={}, text={:?}) painted width {:.1}px exceeds own box inner width {:.1}px {}",
                    el.path, k, el.wrap, snippet, tw, inner_w, rect_fmt(r),
                ),
            );
            continue;
        }

        // 12b. Visible text (and its painted glyphs) must stay inside the window viewport.
        let painted_right = match el.text_size {
            Some([tw, _]) if !el.truncate && !el.moving => r.right().max(r.x + el.inset[0] + tw),
            _ => r.right(),
        };
        if r.x < -TOL || painted_right > vp_rect.w + TOL {
            report.push(
                "text_viewport_overflow",
                format!(
                    "text (path='{}', key='{}', text={:?}) {} (painted_right={:.1}) overflows viewport width {:.1}",
                    el.path, k, snippet, rect_fmt(r), painted_right, vp_rect.w,
                ),
            );
            continue;
        }

        // 12c. Text must stay horizontally inside every enclosing visual box
        // (fill / border / rounded clip), stopping once we exit a floating overlay root.
        let mut cur = parent_path(&el.path);
        while let Some(ap) = cur {
            let Some(anc) = by_path.get(ap).copied() else {
                cur = parent_path(ap);
                continue;
            };
            let ar = AuditRect::from_raw(anc.rect);
            let is_visual_box = anc.fill.a > 0.01
                || anc.border_color.is_some()
                || anc.clips
                || is_overlay_root(anc);
            if is_visual_box && ar.w > 1.0 && ar.h > 1.0 {
                report.checked_contained_nodes += 1;
                if r.x < ar.x - TOL || painted_right > ar.right() + TOL {
                    report.push(
                        "box_text_containment",
                        format!(
                            "text (path='{}', key='{}', text={:?}) {} (painted_right={:.1}) overflows box '{}' {}",
                            el.path,
                            k,
                            snippet,
                            rect_fmt(r),
                            painted_right,
                            key_of(anc),
                            rect_fmt(ar),
                        ),
                    );
                    break;
                }
            }
            if is_overlay_root(anc) {
                break;
            }
            cur = parent_path(ap);
        }
    }
}

// ---------------------------------------------------------------------------
// Test harness & comprehensive rendering regression matrix
// ---------------------------------------------------------------------------

const RICH_AUDIT_MD: &str = "\
---
title: 排版引擎审计文档
draft: false
---

# 矩阵分解与谱定理 $\\lambda_i \\ge 0$

本段包含 **醒目粗体强调**、*斜体*、`inline_code()`、~~删除线~~、[参考链接](https://example.com) 以及行内公式 $E = mc^2$ 和 $\\sum_{i=1}^n x_i^2$，用于验证中文与英文混排、换行和行高余量绝对不会重叠。

## 2. 表格内的公式与粗体 $\\det(A - \\lambda I) = 0$

| 算法名称 | 复杂度表达式 | 备注说明 |
| :--- | :---: | ---: |
| **快速傅里叶变换** | $O(n \\log n)$ | 频域卷积 |
| 奇异值分解 `SVD` | $A = U \\Sigma V^T$ | 低秩逼近 |
| 高斯积分 | $\\int_{-\\infty}^{\\infty} e^{-x^2}\\,dx = \\sqrt{\\pi}$ | 正态归一化 |

### 2.1 引用块与提示卡片

> 排版引擎必须为左边框与内边距预留安全距离，即使正文包含 **长粗体片段** 和公式 $\\alpha + \\beta = \\gamma$ 也不允许撞边或重叠。
>
> 第二段引用正文同样需要清晰的垂直间距。

> [!NOTE]
> 这是一个多行 Callout 提示卡片，带有 **强调关键词**、`LayoutEngine` 和公式 $\\nabla \\cdot \\mathbf{E} = \\rho / \\varepsilon_0$。
>
> 第二行内容验证卡片内叶节点绝不重叠。

## 3. 列表、代码与块级公式

- [x] **零重叠排版约束**：行高随最大行内缩放自动扩张
- [ ] 支持块级公式、表格公式与大纲公式同步渲染
  - 嵌套子项验证缩进与行距

```rust
fn solve_block_metrics(base_size: f32, scale: f32) -> f32 {
    (base_size * scale).clamp(10.0, 56.0)
}
```

$$
\\mathcal{F}\\{f\\}(\\omega) = \\int_{-\\infty}^{\\infty} f(t)\\,e^{-i\\omega t}\\,dt
$$

---

收尾段落验证分隔线后的垂直节奏与底边距。
";

fn make_audit_workspace(
    files: &[(&str, &str)],
    active: &str,
    configure_settings: impl FnOnce(&mut pica_settings::Settings),
) -> (TempDir, WorkbenchState) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("workspace");
    fs::create_dir(&root).unwrap();
    for (rel, content) in files {
        let full = root.join(rel);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(full, content).unwrap();
    }

    let mut state = WorkbenchState::open_for_tests(&root).unwrap();
    {
        let w = state.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        let all = pica_workbench::plugins::all_plugins_enabled();
        for plugin in pica_workbench::plugins::OFFICIAL_PLUGINS {
            w.settings_panel
                .set_plugin_enabled(plugin.id, all.enabled(plugin.id));
        }
        let mut custom = w.settings_panel.draft().clone();
        configure_settings(&mut custom);
        w.settings_panel.set_accent(custom.appearance.accent);
        w.settings_panel.update_typography(|t| {
            *t = custom.typography;
        });
        w.settings_panel.update_styles(|s| {
            *s = custom.styles.clone();
        });
        assert!(w.settings_panel.save());
    }
    state.open_markdown(active).unwrap();
    {
        use crate::state::WindowHost as _;
        let _ = state.route(MAIN_WINDOW_KEY, |w| {
            w.set_projection(pica_editor::ProjectionPolicy::LiveWysiwyg);
        });
    }
    (temp, state)
}

fn boot_strict(state: WorkbenchState, size: (f32, f32), dark: bool) -> Runtime<WorkbenchState> {
    let mut rt = crate::window::app(state).headless_runtime(size, Env::new(dark, 1.0));
    rt.set_paint_keep_strict(true);
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    rt
}

/// Polls until RaTeX background workers settle and promotes all ready math rasters
/// into the live Rune element tree so the geometric auditor inspects real math boxes.
pub(crate) fn settle_math_and_layout(rt: &mut Runtime<WorkbenchState>) {
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut settled_streak = 0_u8;
    while Instant::now() < deadline {
        let commits_before = rt.stats.commits;
        rt.frame(1.0 / 60.0);
        let islands_ready = rt.state.app.islands.math.is_settled()
            && rt.state.app.islands.mermaid.is_settled()
            && rt.state.app.islands.highlight.is_settled();
        let bg_tasks_ready = rt.state.windows.values().all(|w| {
            !w.sub.workspace_stats.is_scanning()
                && w.sub.problems.is_settled()
                && w.sub.files_panel.is_note_titles_settled()
                && w.sub.empty_stage_rx.is_none()
                && w.sub.location_siblings_titles_rx.is_none()
                && w.sub.path_probe_rx.is_none()
                && w.sub.glossary_rx.is_none()
                && w.sub.custom_syntax_rx.is_none()
                && !matches!(
                    w.search_host.outline().phase(),
                    crate::workspace_search::OutlinePhase::Loading
                )
        });
        let islands_changed = rt.state.app.islands.math.poll()
            | rt.state.app.islands.mermaid.poll()
            | rt.state.app.islands.highlight.poll();
        if islands_changed || rt.stats.commits != commits_before {
            if islands_changed {
                rt.invalidate();
            }
            settled_streak = 0;
            continue;
        }
        if islands_ready && bg_tasks_ready {
            settled_streak += 1;
            if settled_streak >= 3 {
                break;
            }
        } else {
            settled_streak = 0;
            std::thread::sleep(Duration::from_millis(12));
        }
    }
    rt.settle_all();
    rt.frame(1.0 / 60.0);
}

#[test]
fn rich_document_passes_full_layout_audit_across_themes_and_viewports() {
    for (dark, size, label) in [
        (true, (1440.0, 900.0), "rich-dark-1440x900"),
        (false, (1440.0, 900.0), "rich-light-1440x900"),
        (true, (1280.0, 800.0), "rich-dark-1280x800"),
        (true, (640.0, 700.0), "rich-dark-compact-640x700"),
    ] {
        let (_tmp, state) =
            make_audit_workspace(&[("audit.md", RICH_AUDIT_MD)], "audit.md", |_| {});
        let mut rt = boot_strict(state, size, dark);
        settle_math_and_layout(&mut rt);

        let report = audit_runtime(&rt);
        report.assert_clean(label);

        assert!(
            report.checked_blocks >= 8,
            "{label}: expected >= 8 blocks, got {}",
            report.checked_blocks
        );
        assert!(
            report.checked_tables >= 1 && report.checked_table_cells >= 12,
            "{label}: expected 2D table cells audited, got tables={} cells={}",
            report.checked_tables,
            report.checked_table_cells
        );
        assert!(
            report.checked_math_imgs >= 3,
            "{label}: expected real settled display/table/outline math img boxes audited, got {}",
            report.checked_math_imgs
        );
        if size.0 >= 1000.0 {
            assert!(
                report.checked_outline_rows >= 3,
                "{label}: expected outline rail rows audited, got {}",
                report.checked_outline_rows
            );
        }
    }
}

#[test]
fn extreme_hostile_custom_syntax_styles_never_overlap_or_clip() {
    let (_tmp, state) = make_audit_workspace(&[("audit.md", RICH_AUDIT_MD)], "audit.md", |cfg| {
        cfg.appearance.accent = AccentPalette::Amber;
        cfg.typography.font_size = 22.0;
        cfg.typography.line_height = 1.2; // minimum legal line height
        cfg.typography.paragraph_spacing = 0.0; // tightest paragraph spacing

        cfg.styles = SyntaxStylesSettings {
            strong: InlineStyleOverride {
                color: Some("#FF6B4A".to_owned()),
                background: Some("amber".to_owned()),
                font_scale: Some(1.25),
                weight: Some(800),
                italic: Some(false),
                underline: Some(true),
                radius: Some(8.0),
            },
            inline_code: InlineStyleOverride {
                color: Some("cyan".to_owned()),
                background: Some("indigo".to_owned()),
                font_scale: Some(1.15),
                ..InlineStyleOverride::default()
            },
            h1: BlockStyleOverride {
                color: Some("accent".to_owned()),
                background: Some("indigo".to_owned()),
                accent_color: Some("coral".to_owned()),
                font_scale: Some(2.5),
                line_height: Some(1.15), // hostile tight lh
                weight: Some(800),
                margin_top: Some(0.0),
                margin_bottom: Some(0.0),
                padding_x: Some(0.0), // hostile zero padding despite border+bg!
                padding_y: Some(0.0),
                border_left: Some(6.0),
                border_bottom: Some(3.0),
                radius: Some(16.0),
                ..BlockStyleOverride::default()
            },
            h2: BlockStyleOverride {
                color: Some("violet".to_owned()),
                background: Some("violet".to_owned()),
                font_scale: Some(1.9),
                line_height: Some(1.15),
                padding_x: Some(0.0),
                padding_y: Some(0.0),
                border_left: Some(5.0),
                ..BlockStyleOverride::default()
            },
            quote: BlockStyleOverride {
                background: Some("amber".to_owned()),
                accent_color: Some("amber".to_owned()),
                font_scale: Some(1.2),
                line_height: Some(1.15),
                padding_x: Some(0.0), // hostile zero padding with 6px left bar
                padding_y: Some(0.0),
                border_left: Some(6.0),
                ..BlockStyleOverride::default()
            },
            table: BlockStyleOverride {
                font_scale: Some(1.35),
                padding_x: Some(18.0),
                padding_y: Some(12.0),
                border_bottom: Some(2.0),
                ..BlockStyleOverride::default()
            },
            math_block: BlockStyleOverride {
                font_scale: Some(1.8),
                padding_x: Some(20.0),
                padding_y: Some(16.0),
                ..BlockStyleOverride::default()
            },
            ..SyntaxStylesSettings::default()
        };
    });

    let mut rt = boot_strict(state, (1440.0, 900.0), true);
    settle_math_and_layout(&mut rt);

    let report = audit_runtime(&rt);
    report.assert_clean("extreme-hostile-custom-styles-dark");
    assert!(report.checked_blocks >= 8);
    assert!(report.checked_tables >= 1);
    assert!(report.checked_math_imgs >= 5);

    // Verify rendered Taffy pixels actually enforce >= 14px left-border clearance
    // on both hostile H1 (border_left=6, requested padding_x=0) and hostile Quote!
    let els = rt.elements();
    let by_path: HashMap<&str, &ElementInfo> = els.iter().map(|e| (e.path.as_str(), e)).collect();
    let h1_leaf = els
        .iter()
        .find(|e| {
            e.label
                .as_deref()
                .is_some_and(|l| l.contains("Heading { level: 1 }"))
        })
        .expect("H1 leaf must be mounted");
    let h1_box = els
        .iter()
        .find(|e| {
            key_of(e).starts_with("heading-frame-") && is_descendant_of(&h1_leaf.path, &e.path)
        })
        .expect("H1 box must enclose H1 leaf");
    let h1_badge = els
        .iter()
        .find(|e| {
            key_of(e).starts_with("heading-level-") && is_descendant_of(&e.path, &h1_box.path)
        })
        .expect("H1 level badge must be mounted inside H1 box");
    let h1_left_inset = h1_badge.rect[0] - h1_box.rect[0];
    assert!(
        h1_left_inset >= 13.5,
        "hostile H1 (border_left=6, padding_x=0) must enforce >= 14px rendered left clearance, got {h1_left_inset:.1}px"
    );
    assert!(
        h1_leaf.rect[0] >= h1_badge.rect[0] + h1_badge.rect[2] + 7.5,
        "H1 level badge must sit cleanly left of heading text without crowding"
    );

    let quote_leaf = els
        .iter()
        .find(|e| {
            e.label
                .as_deref()
                .is_some_and(|l| l.contains("排版引擎必须为左边框"))
        })
        .expect("Quote leaf must be mounted");
    let quote_block = by_path[parent_path(&quote_leaf.path).unwrap()];
    let quote_card = by_path[parent_path(&quote_block.path).unwrap()];
    let quote_left_inset = quote_leaf.rect[0] - quote_card.rect[0];
    assert!(
        quote_left_inset >= 13.5,
        "hostile Quote (border_left=6, padding_x=0) must enforce >= 14px rendered left clearance, got {quote_left_inset:.1}px"
    );
}

#[test]
fn multi_tab_titlebar_never_overlaps_and_keeps_close_button_left() {
    let files = [
        ("01-词法分析与自动机理论.md", "# 词法分析\n\n正文内容。\n"),
        (
            "02-语法分析与上下文无关文法.md",
            "# 语法分析\n\n正文内容。\n",
        ),
        ("03-中间代码生成与SSA形式.md", "# 中间代码\n\n正文内容。\n"),
        ("04-运行时环境与内存管理.md", "# 运行时环境\n\n正文内容。\n"),
        (
            "05-目标代码生成与寄存器分配.md",
            "# 目标代码\n\n正文内容。\n",
        ),
    ];
    let (_tmp, mut state) = make_audit_workspace(&files, "01-词法分析与自动机理论.md", |_| {});
    for (rel, _) in &files[1..] {
        state.open_markdown(rel).unwrap();
    }

    let mut rt = boot_strict(state, (1280.0, 800.0), true);
    rt.settle_all();
    rt.frame(1.0 / 60.0);

    let report = audit_runtime(&rt);
    report.assert_clean("multi-tab-titlebar-5-cjk-tabs");
    assert_eq!(
        report.checked_tabs, 5,
        "all 5 CJK tabs must be audited in the titlebar tab strip"
    );
}

#[test]
fn virtualized_large_document_passes_layout_audit_across_scroll_positions() {
    let mut md = String::with_capacity(96 * 1024);
    md.push_str("# 大型虚拟化文档排版测试\n\n");
    for section in 0..40 {
        md.push_str(&format!(
            "## 第 {} 章 性能与排版稳定性 $f_{{{}}}(x) = x^2 + {}$\n\n",
            section + 1,
            section + 1,
            section
        ));
        md.push_str(&format!(
            "这是第 {} 节正文，包含 **粗体重点词汇**、`virtual_rows` 虚拟滚动以及行内公式 $\\alpha_{{{}}} = \\frac{{1}}{{{}}}$，用来验证虚拟化窗口切换时块与块之间绝对没有重叠。\n\n",
            section + 1,
            section,
            section + 2
        ));
        if section % 8 == 0 {
            md.push_str("| 指标 | 目标 | 说明 |\n| --- | :---: | --- |\n| 帧预算 | $< 8\\text{ms}$ | **稳定** |\n| 内存 | $O(V)$ | 虚拟化 |\n\n");
        } else if section % 5 == 0 {
            md.push_str("> 章节引述：块级高度与外边距必须与非虚拟化路径完全一致。\n\n");
        }
    }

    let (_tmp, state) = make_audit_workspace(&[("large.md", &md)], "large.md", |_| {});
    let mut rt = boot_strict(state, (1440.0, 900.0), true);
    settle_math_and_layout(&mut rt);

    // Top of virtualized document
    let top_report = audit_runtime(&rt);
    top_report.assert_clean("virtualized-large-doc-top");
    assert!(top_report.checked_blocks > 0);
    assert!(
        top_report.checked_blocks < 90,
        "virtualization must keep mounted blocks bounded, got {}",
        top_report.checked_blocks
    );

    // Scroll into the middle of the document
    let (sx, sy) = rt.find("document-scroll").expect("document-scroll present");
    for _ in 0..18 {
        rt.wheel(sx, sy, -320.0);
        rt.frame(1.0 / 60.0);
    }
    settle_math_and_layout(&mut rt);
    let mid_report = audit_runtime(&rt);
    mid_report.assert_clean("virtualized-large-doc-middle");
    assert!(mid_report.checked_blocks > 0);

    // Scroll deep toward the bottom
    for _ in 0..35 {
        rt.wheel(sx, sy, -480.0);
        rt.frame(1.0 / 60.0);
    }
    settle_math_and_layout(&mut rt);
    let bot_report = audit_runtime(&rt);
    bot_report.assert_clean("virtualized-large-doc-bottom");
    assert!(bot_report.checked_blocks > 0);
}

#[test]
fn split_pane_and_settings_style_studio_pass_layout_audit() {
    let (_tmp, state) = make_audit_workspace(
        &[
            ("audit.md", RICH_AUDIT_MD),
            (
                "second.md",
                "# Second Pane\n\n**Bold** and $a^2 + b^2 = c^2$.\n",
            ),
        ],
        "audit.md",
        |_| {},
    );
    let mut rt = boot_strict(state, (1440.0, 900.0), true);
    settle_math_and_layout(&mut rt);

    // 1. Split pane via Mod+\
    let mods = if cfg!(target_os = "macos") {
        Mods {
            cmd: true,
            ..Mods::default()
        }
    } else {
        Mods {
            ctrl: true,
            ..Mods::default()
        }
    };
    rt.key(KeyEvent {
        key: Key::Command('\\'),
        mods,
    });
    rt.frame(1.0 / 60.0);
    settle_math_and_layout(&mut rt);
    assert!(
        rt.state.windows[MAIN_WINDOW_KEY].sub.dock.pane_count() >= 2,
        "Mod+\\ should open a side-by-side split pane"
    );
    audit_runtime(&rt).assert_clean("split-pane-side-by-side");

    // 2. Open Settings -> Appearance (Accent Palette picker)
    rt.click(ACTIVITY_SETTINGS_KEY);
    rt.frame(1.0 / 60.0);
    rt.click("settings-nav-appearance");
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    let app_report = audit_runtime(&rt);
    app_report.assert_clean("settings-appearance-accent-picker");
    assert!(
        app_report.checked_settings_controls >= 6,
        "expected >= 6 accent swatches audited, got {}",
        app_report.checked_settings_controls
    );

    // 3. Switch to Settings -> Typography (Syntax Block Style Studio)
    rt.click("settings-nav-typography");
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    let typo_report = audit_runtime(&rt);
    typo_report.assert_clean("settings-typography-style-studio");
    assert!(
        typo_report.checked_settings_controls >= 12,
        "expected >= 12 syntax style tabs audited, got {}",
        typo_report.checked_settings_controls
    );
}

#[test]
fn auditor_detects_injected_block_overlap_table_collision_overflow_and_zero_math() {
    let (_tmp, state) = make_audit_workspace(&[("audit.md", RICH_AUDIT_MD)], "audit.md", |_| {});
    let mut rt = boot_strict(state, (1440.0, 900.0), true);
    settle_math_and_layout(&mut rt);

    let baseline = rt.elements();
    let vp = rt.window_viewport();
    audit_elements(&baseline, vp).assert_clean("fault-injection-baseline");

    // Fault 1: Inject vertical overlap between two adjacent document blocks.
    {
        let mut mutated = baseline.clone();
        let mut block_indices: Vec<usize> = mutated
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                e.key.as_deref().and_then(parse_block_index).is_some() && e.rect[3] > 10.0
            })
            .map(|(i, _)| i)
            .collect();
        block_indices.sort_by_key(|&i| parse_block_index(mutated[i].key.as_deref().unwrap()));
        assert!(block_indices.len() >= 2);
        let a = block_indices[0];
        let b = block_indices[1];
        mutated[b].rect[1] = mutated[a].rect[1] + 2.0;
        let rep = audit_elements(&mutated, vp);
        assert!(
            rep.violations.iter().any(|v| v.check == "block_overlap"),
            "auditor must catch injected block overlap; got {:?}",
            rep.violations
        );
    }

    // Fault 2: Inject horizontal overflow of a document block past `document-scroll`.
    {
        let mut mutated = baseline.clone();
        let blk = mutated
            .iter_mut()
            .find(|e| e.key.as_deref().and_then(parse_block_index).is_some() && e.rect[3] > 10.0)
            .unwrap();
        blk.rect[2] += 400.0;
        let rep = audit_elements(&mutated, vp);
        assert!(
            rep.violations
                .iter()
                .any(|v| v.check == "block_horizontal_overflow"),
            "auditor must catch injected block horizontal overflow; got {:?}",
            rep.violations
        );
    }

    // Fault 3: Inject horizontal overlap between adjacent 2D table cells.
    {
        let mut mutated = baseline.clone();
        let cells: Vec<usize> = mutated
            .iter()
            .enumerate()
            .filter(|(_, e)| e.role == "columnheader")
            .map(|(i, _)| i)
            .collect();
        assert!(cells.len() >= 2);
        let c0 = cells[0];
        let c1 = cells[1];
        mutated[c1].rect[0] = mutated[c0].rect[0] + 10.0;
        let rep = audit_elements(&mutated, vp);
        assert!(
            rep.violations
                .iter()
                .any(|v| v.check == "table_cell_overlap"),
            "auditor must catch injected table cell overlap; got {:?}",
            rep.violations
        );
    }

    // Fault 4: Inject degenerate 0x0 math raster box.
    {
        let mut mutated = baseline.clone();
        let img = mutated
            .iter_mut()
            .find(|e| e.role == "img" && e.path.contains("document-scroll"))
            .unwrap();
        img.rect[2] = 0.0;
        img.rect[3] = 0.0;
        let rep = audit_elements(&mutated, vp);
        assert!(
            rep.violations
                .iter()
                .any(|v| v.check == "math_box_degenerate"),
            "auditor must catch injected 0x0 math box; got {:?}",
            rep.violations
        );
    }

    // Fault 5: Inject chrome region collision between sidebar and stage card.
    {
        let mut mutated = baseline.clone();
        let nav = mutated
            .iter_mut()
            .find(|e| e.key.as_deref() == Some("navigation-column"))
            .unwrap();
        nav.rect[2] += 80.0;
        let rep = audit_elements(&mutated, vp);
        assert!(
            rep.violations.iter().any(|v| v.check == "chrome_overlap"),
            "auditor must catch injected chrome collision; got {:?}",
            rep.violations
        );
    }
}

#[test]
fn code_copy_button_link_shortcut_live_math_preview_and_ime_preedit_pass_audit() {
    let md = "\
# 编辑体验与 IME 测试

正文含 **粗体中文** 与公式 $\\alpha + \\beta = \\gamma$ 段落。

| 名称 | 公式 |
| --- | --- |
| 单元 | $E = mc^2$ |

```rust
fn hello_pica() -> &'static str {
    \"ok\"
}
```

$$
\\int_0^1 x^2\\,dx = \\frac{1}{3}
$$
";
    let (_tmp, state) = make_audit_workspace(&[("ergonomics.md", md)], "ergonomics.md", |_| {});
    let mut rt = boot_strict(state, (1440.0, 900.0), true);
    let mem_clip = rune::clipboard::memory();
    rt.use_clipboard(&mem_clip);
    settle_math_and_layout(&mut rt);

    // 1. One-click code block Copy button copies exact code body (without fence backticks).
    let copy_btn_key = rt
        .elements()
        .into_iter()
        .find(|e| {
            !e.exiting
                && e.key
                    .as_deref()
                    .is_some_and(|k| k.starts_with("code-copy-btn-"))
        })
        .and_then(|e| e.key)
        .expect("code block copy button must be mounted");
    rt.click(&copy_btn_key);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        mem_clip.text().as_deref().map(String::as_str),
        Some("fn hello_pica() -> &'static str {\n    \"ok\"\n}"),
        "code block copy button must copy exact code body without fences"
    );
    audit_runtime(&rt).assert_clean("after-code-copy-click");

    // 2. Live math editing preview appears beneath revealed $$ ... $$ block with zero overlap.
    let doc_id = rt.state.active_document().unwrap();
    let src = rt.state.document_text(doc_id).unwrap();
    let math_block_off = src.find("\\int_0^1").unwrap();
    rt.update(|s, _| {
        use crate::state::WindowHost as _;
        s.route(MAIN_WINDOW_KEY, |w| {
            w.select_buffer_range(
                pica_buffer::BufferOffset::new(math_block_off)
                    ..pica_buffer::BufferOffset::new(math_block_off),
                false,
            );
        });
    });
    settle_math_and_layout(&mut rt);
    assert!(
        rt.elements().iter().any(|e| !e.exiting
            && e.key
                .as_deref()
                .is_some_and(|k| k.starts_with("math-live-preview-"))),
        "revealing a math block in Live mode must mount math-live-preview-*"
    );
    audit_runtime(&rt).assert_clean("live-math-block-edit-preview");

    // 3. IME Preedit inside bold + inline-math paragraph keeps inline math rendered
    // in-place WITHOUT annoyingly popping up a math preview when editing normal prose,
    // while placing the caret inside `$math$` immediately mounts its anchored micro-popover!
    let bold_off = src.find("粗体中文").unwrap();
    rt.update(|s, _| {
        use crate::state::WindowHost as _;
        s.route(MAIN_WINDOW_KEY, |w| {
            w.select_buffer_range(
                pica_buffer::BufferOffset::new(bold_off)..pica_buffer::BufferOffset::new(bold_off),
                false,
            );
        });
    });
    rt.frame(1.0 / 60.0);
    rt.ime(rune::Ime::Enabled);
    rt.ime(rune::Ime::Preedit(
        "正在输入中文预编辑".to_owned(),
        Some((0, "正在输入中文预编辑".len())),
        Vec::new(),
    ));
    settle_math_and_layout(&mut rt);
    assert!(
        !rt.elements().iter().any(|e| !e.exiting
            && e.key
                .as_deref()
                .is_some_and(|k| k.starts_with("math-live-preview-"))),
        "editing normal prose outside `$math$` must NOT annoyingly trigger a math preview popup"
    );
    audit_runtime(&rt).assert_clean("ime-preedit-inside-bold-and-inline-math");
    rt.ime(rune::Ime::Commit("新词".to_owned()));
    rt.frame(1.0 / 60.0);

    let updated_after_commit = rt.state.document_text(doc_id).unwrap();
    if let Some(inline_dollar) = updated_after_commit.find('$') {
        let inside_inline_math = inline_dollar + 1;
        rt.update(|s, _| {
            use crate::state::WindowHost as _;
            s.route(MAIN_WINDOW_KEY, |w| {
                w.select_buffer_range(
                    pica_buffer::BufferOffset::new(inside_inline_math)
                        ..pica_buffer::BufferOffset::new(inside_inline_math),
                    false,
                );
            });
        });
        // Single frame (`1/60s`) without background worker waiting proves `<1ms` immediate preview!
        rt.frame(1.0 / 60.0);
        assert!(
            rt.elements().iter().any(|e| !e.exiting
                && e.key
                    .as_deref()
                    .is_some_and(|k| k.starts_with("math-live-preview-"))),
            "moving caret inside an inline `$math$` span must immediately mount its micro-popover"
        );
        audit_runtime(&rt).assert_clean("per-span-inline-math-micro-popover");
    }

    // 4. IME Preedit inside an active 2D table cell passes full geometry audit cleanly.
    let updated_src = rt.state.document_text(doc_id).unwrap();
    let cell_off = updated_src.find("单元").unwrap();
    rt.update(|s, _| {
        use crate::state::WindowHost as _;
        s.route(MAIN_WINDOW_KEY, |w| {
            w.select_buffer_range(
                pica_buffer::BufferOffset::new(cell_off)..pica_buffer::BufferOffset::new(cell_off),
                false,
            );
        });
    });
    rt.frame(1.0 / 60.0);
    rt.ime(rune::Ime::Preedit("表格拼音".to_owned(), None, Vec::new()));
    rt.frame(1.0 / 60.0);
    audit_runtime(&rt).assert_clean("ime-preedit-inside-2d-table-cell");
    rt.ime(rune::Ime::Disabled);
    rt.frame(1.0 / 60.0);

    // 5. Mod+Shift+K wraps selected CJK text into `[text]()` placing caret inside `()`.
    let sel_start = rt
        .state
        .document_text(doc_id)
        .unwrap()
        .find("粗体中文")
        .unwrap();
    let sel_end = sel_start + "粗体中文".len();
    rt.click(crate::view::EDITOR_KEY);
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
    rt.update(|s, _| {
        use crate::state::WindowHost as _;
        s.route(MAIN_WINDOW_KEY, |w| {
            w.select_buffer_range(
                pica_buffer::BufferOffset::new(sel_start)..pica_buffer::BufferOffset::new(sel_end),
                false,
            );
        });
    });
    rt.frame(1.0 / 60.0);
    let mods = Mods {
        cmd: cfg!(target_os = "macos"),
        ctrl: !cfg!(target_os = "macos"),
        shift: true,
        ..Mods::default()
    };
    rt.key(KeyEvent {
        key: Key::Command('k'),
        mods,
    });
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state
            .document_text(doc_id)
            .unwrap()
            .contains("[粗体中文]()"),
        "Mod+Shift+K must wrap selection into [text]()"
    );
}

#[test]
fn all_builtin_style_presets_pass_layout_audit_in_dark_and_light() {
    let md = "\
# 样式预设排版回归测试

正文包含 **重点加粗**、*斜体提示*、`inline_code` 与 [超链接](https://example.com)。

## 二级标题与引用块

> 引用块正文：验证预设色板、左侧色条、内边距与字号倍率不会造成重叠。

```rust
pub fn layout_check(size: f32) -> f32 {
    (size * 1.55).max(size + 6.0)
}
```

| 指标 | 公式 | 状态 |
| --- | --- | --- |
| 预算 | $t < 8.33\\text{ms}$ | 达标 |

$$
\\sum_{i=1}^{n} i = \\frac{n(n+1)}{2}
$$
";
    for preset in pica_settings::StylePresetId::ALL {
        for dark in [true, false] {
            let (_tmp, state) =
                make_audit_workspace(&[("preset.md", md)], "preset.md", move |cfg| {
                    preset.apply_to(cfg);
                });
            let mut rt = boot_strict(state, (1440.0, 900.0), dark);
            settle_math_and_layout(&mut rt);
            let label = format!(
                "preset-{}-{}",
                preset.slug(),
                if dark { "dark" } else { "light" }
            );
            audit_runtime(&rt).assert_clean(&label);
        }
    }
}

#[test]
fn style_studio_presets_custom_hex_toml_roundtrip_and_font_families_pass_audit() {
    let (_tmp, mut state) = make_audit_workspace(
        &[("studio.md", "# Style Studio\n\n**Bold** and `code`.\n")],
        "studio.md",
        |_| {},
    );
    {
        let w = state.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.settings_panel.set_open(true);
        w.settings_panel
            .set_active_section(Some(crate::settings_sections::SettingsSection::Typography));
    }
    let mut rt = boot_strict(state, (1440.0, 900.0), true);
    let mem_clip = rune::clipboard::memory();
    rt.use_clipboard(&mem_clip);
    rt.frame(1.0 / 60.0);
    audit_runtime(&rt).assert_clean("style-studio-initial");

    // Verify narrow-window Settings preview card wraps both paragraph & quote strictly inside card.
    {
        let (_tmp_narrow, mut narrow_state) = make_audit_workspace(
            &[(
                "narrow.md",
                "# 一级标题\n\n## 二级标题\n\n### 三级标题\n\n#### 四级标题\n",
            )],
            "narrow.md",
            |_| {},
        );
        {
            let w = narrow_state.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
            w.settings_panel.set_open(true);
            w.settings_panel
                .set_active_section(Some(crate::settings_sections::SettingsSection::Typography));
        }
        let mut narrow_rt = boot_strict(narrow_state, (860.0, 700.0), true);
        narrow_rt.frame(1.0 / 60.0);
        let narrow_report = audit_runtime(&narrow_rt);
        narrow_report.assert_clean("style-studio-narrow-860px");
        assert!(
            narrow_report.checked_contained_nodes > 0,
            "card containment auditor must check settings preview descendants"
        );
        assert!(
            narrow_rt
                .elements()
                .iter()
                .any(|e| !e.exiting && e.key.as_deref() == Some("settings-preview-heading-level")),
            "Settings style preview must display H2 heading level badge"
        );
    }

    // Verify H1..H4 heading badges mount in both Live Preview editor and Outline inspector.
    {
        let (_tmp_h, h_state) = make_audit_workspace(
            &[(
                "headings.md",
                "# 标题一\n\n## 标题二\n\n### 标题三\n\n#### 标题四\n\n正文。\n",
            )],
            "headings.md",
            |_| {},
        );
        let mut h_rt = boot_strict(h_state, (1280.0, 800.0), true);
        h_rt.frame(1.0 / 60.0);
        audit_runtime(&h_rt).assert_clean("heading-level-badges-editor-and-outline");
        let els = h_rt.elements();
        let editor_badges = els
            .iter()
            .filter(|e| {
                !e.exiting
                    && e.key
                        .as_deref()
                        .is_some_and(|k| k.starts_with("heading-level-"))
            })
            .count();
        let outline_badges = els
            .iter()
            .filter(|e| {
                !e.exiting
                    && e.key
                        .as_deref()
                        .is_some_and(|k| k.starts_with("outline-level-"))
            })
            .count();
        assert_eq!(
            editor_badges, 4,
            "all 4 Live Preview headings must mount level badges"
        );
        assert_eq!(
            outline_badges, 4,
            "all 4 Outline rows must mount level badges"
        );
    }

    let click_settings = |rt: &mut Runtime<WorkbenchState>, target_key: &str| {
        for _ in 0..16 {
            let els = rt.elements();
            let body = els
                .iter()
                .find(|e| !e.exiting && e.key.as_deref() == Some("settings-body"))
                .expect("settings-body must be mounted")
                .rect;
            let el = els
                .iter()
                .find(|e| !e.exiting && e.key.as_deref() == Some(target_key))
                .unwrap_or_else(|| panic!("settings control `{target_key}` must be mounted"))
                .rect;
            let visible_top = body[1] + 8.0;
            let visible_bottom = body[1] + body[3] - 8.0;
            if el[1] >= visible_top && el[1] + el[3] <= visible_bottom {
                break;
            }
            let cx = body[0] + body[2] * 0.5;
            let cy = body[1] + body[3] * 0.5;
            let delta = if el[1] + el[3] > visible_bottom {
                -220.0
            } else {
                220.0
            };
            rt.wheel(cx, cy, delta);
            rt.frame(1.0 / 60.0);
        }
        rt.click(target_key);
        rt.frame(1.0 / 60.0);
    };

    // 1. Apply Technical preset via UI button and audit.
    click_settings(&mut rt, "settings-style-preset-technical");
    {
        let applied = rt
            .state
            .windows
            .get(MAIN_WINDOW_KEY)
            .unwrap()
            .settings_panel
            .applied_settings();
        assert_eq!(
            applied.appearance.accent,
            pica_settings::AccentPalette::Indigo
        );
        assert_eq!(applied.styles.strong.color.as_deref(), Some("amber"));
    }
    audit_runtime(&rt).assert_clean("style-studio-preset-technical");

    // 2. Apply custom #RRGGBB HEX color on Strong foreground and verify invalid HEX rejection.
    rt.update(|s, _| {
        let p = &mut s.windows.get_mut(MAIN_WINDOW_KEY).unwrap().settings_panel;
        *p.style_hex_edit(crate::style_customizer::StyleColorSlot::Foreground) =
            rune::TextEdit::new("#FF6B4A");
    });
    rt.frame(1.0 / 60.0);
    click_settings(&mut rt, "settings-style-hex-fg-apply");
    assert_eq!(
        rt.state
            .windows
            .get(MAIN_WINDOW_KEY)
            .unwrap()
            .settings_panel
            .applied_settings()
            .styles
            .strong
            .color
            .as_deref(),
        Some("#FF6B4A")
    );
    audit_runtime(&rt).assert_clean("style-studio-custom-hex-applied");

    rt.update(|s, _| {
        let p = &mut s.windows.get_mut(MAIN_WINDOW_KEY).unwrap().settings_panel;
        *p.style_hex_edit(crate::style_customizer::StyleColorSlot::Foreground) =
            rune::TextEdit::new("not-a-hex");
    });
    rt.frame(1.0 / 60.0);
    click_settings(&mut rt, "settings-style-hex-fg-apply");
    assert!(
        rt.elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("settings-style-hex-error")),
        "invalid HEX must mount inline validation alert"
    );
    assert_eq!(
        rt.state
            .windows
            .get(MAIN_WINDOW_KEY)
            .unwrap()
            .settings_panel
            .applied_settings()
            .styles
            .strong
            .color
            .as_deref(),
        Some("#FF6B4A"),
        "invalid HEX must leave applied style untouched"
    );

    // 3. Copy TOML snippet to clipboard & import custom TOML through inline drawer.
    click_settings(&mut rt, "settings-style-copy-toml");
    let copied = mem_clip.text().expect("copied style TOML");
    assert!(
        copied.contains("#FF6B4A"),
        "exported TOML must include custom HEX color: {}",
        copied.as_str()
    );

    click_settings(&mut rt, "settings-style-toml-toggle");
    audit_runtime(&rt).assert_clean("style-studio-toml-drawer-open");

    rt.update(|s, _| {
        let p = &mut s.windows.get_mut(MAIN_WINDOW_KEY).unwrap().settings_panel;
        *p.style_toml_edit() = rune::TextEdit::new(
            "accent = \"coral\"\n\n[styles.h2]\ncolor = \"#4A9EFF\"\nborder_left = 3.0\n",
        );
    });
    rt.frame(1.0 / 60.0);
    click_settings(&mut rt, "settings-style-toml-apply");
    {
        let applied = rt
            .state
            .windows
            .get(MAIN_WINDOW_KEY)
            .unwrap()
            .settings_panel
            .applied_settings();
        assert_eq!(
            applied.appearance.accent,
            pica_settings::AccentPalette::Coral
        );
        assert_eq!(applied.styles.h2.color.as_deref(), Some("#4A9EFF"));
        assert_eq!(applied.styles.h2.border_left, Some(3.0));
    }
    audit_runtime(&rt).assert_clean("style-studio-toml-imported");

    // 4. Select custom body & mono font families and reset cleanly back to System Default.
    click_settings(&mut rt, "settings-font-sans-serif");
    click_settings(&mut rt, "settings-font-mono-jetbrains");
    {
        let applied = rt
            .state
            .windows
            .get(MAIN_WINDOW_KEY)
            .unwrap()
            .settings_panel
            .applied_settings();
        assert_eq!(
            applied.typography.font_family.as_deref(),
            Some("Georgia, Times New Roman, serif")
        );
        assert_eq!(
            applied.typography.mono_font_family.as_deref(),
            Some("JetBrains Mono, ui-monospace")
        );
    }
    audit_runtime(&rt).assert_clean("style-studio-custom-font-families");

    click_settings(&mut rt, "settings-font-sans-default");
    click_settings(&mut rt, "settings-font-mono-default");
    {
        let applied = rt
            .state
            .windows
            .get(MAIN_WINDOW_KEY)
            .unwrap()
            .settings_panel
            .applied_settings();
        assert_eq!(applied.typography.font_family, None);
        assert_eq!(applied.typography.mono_font_family, None);
    }
}

#[test]
fn plan_a_inline_agent_review_20_changes_three_diff_modes_and_batch_actions_pass_audit() {
    let mut doc_a = String::from("# 第一篇笔记\n\n");
    for i in 1..=12 {
        doc_a.push_str(&format!("第 {i} 段原始正文，包含技术细节与中文排版。\n\n"));
    }
    let mut doc_b = String::from("# 第二篇笔记\n\n");
    for i in 1..=8 {
        doc_b.push_str(&format!("章节 {i} 原始内容说明。\n\n"));
    }
    let (_tmp, state) = make_audit_workspace(
        &[("doc_a.md", &doc_a), ("doc_b.md", &doc_b)],
        "doc_a.md",
        |_| {},
    );
    let mut rt = boot_strict(state, (1440.0, 900.0), true);

    // Apply 20 sequential edits across 2 files in default InlineReview mode — zero stale errors!
    rt.update(|s, tx| {
        for (rel, count, old_tpl, new_tpl) in [
            ("doc_a.md", 12_usize, "原始正文", "精修后的正文"),
            ("doc_b.md", 8_usize, "原始内容", "润色后的内容"),
        ] {
            let read = s
                .workspace
                .mcp_mut()
                .execute_command(
                    "claude",
                    "doc_read",
                    serde_json::json!({ "path": rel }),
                    None,
                )
                .unwrap();
            let mut rev = read["revision"].as_u64().unwrap();
            for _ in 0..count {
                let text = s
                    .workspace
                    .mcp_mut()
                    .execute_command(
                        "claude",
                        "doc_read",
                        serde_json::json!({ "path": rel }),
                        None,
                    )
                    .unwrap()["text"]
                    .as_str()
                    .unwrap()
                    .to_owned();
                let start = text.find(old_tpl).unwrap();
                let end = start + old_tpl.len();
                let out = s
                    .workspace
                    .mcp_mut()
                    .execute_command(
                        "claude",
                        "doc_apply_edits",
                        serde_json::json!({
                            "path": rel,
                            "expected_revision": rev,
                            "edits": [{"range": {"start": start, "end": end}, "replacement": new_tpl}]
                        }),
                        Some(pica_mcp::WriteMode::InlineReview),
                    )
                    .unwrap();
                assert_eq!(out["inline_review"], true);
                assert_eq!(out["saved"], false);
                rev = out["revision"].as_u64().unwrap();
            }
        }
        crate::workbench_host::drain_live_workspace_effects(s, MAIN_WINDOW_KEY, tx);
    });
    rt.frame(1.0 / 60.0);

    assert_eq!(rt.state.app.inline_review.total_count(), 20);
    assert!(
        rt.elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("agent-inline-review-bar")),
        "Inline Review Bar must mount when pending changes exist"
    );

    // Audit all 3 editorial comparison modes: Inline Diff, Side-by-Side Split, and Clean Result!
    assert!(
        rt.elements().iter().any(|e| !e.exiting
            && e.key
                .as_deref()
                .is_some_and(|k| k.starts_with("agent-hunk-diff-"))),
        "Inline diff mode must mount editorial word/CJK diff cards"
    );
    audit_runtime(&rt).assert_clean("inline-agent-review-mode-inline-dark");

    rt.click("agent-inline-mode-split");
    rt.frame(1.0 / 60.0);
    assert!(
        rt.elements().iter().any(|e| !e.exiting
            && e.key
                .as_deref()
                .is_some_and(|k| k.starts_with("agent-hunk-split-"))),
        "Split mode must mount two-column Before/After cards"
    );
    audit_runtime(&rt).assert_clean("inline-agent-review-mode-split-dark");

    rt.click("agent-inline-mode-clean");
    rt.frame(1.0 / 60.0);
    audit_runtime(&rt).assert_clean("inline-agent-review-mode-clean-dark");

    rt.click("agent-inline-mode-inline");
    rt.frame(1.0 / 60.0);

    // Per-hunk Keep on hunk #1, per-hunk Undo on hunk #2, navigate next, then 1-click Revert All!
    let first_keep = rt
        .elements()
        .into_iter()
        .find(|e| {
            !e.exiting
                && e.key
                    .as_deref()
                    .is_some_and(|k| k.starts_with("agent-hunk-keep-"))
        })
        .and_then(|e| e.key)
        .expect("first hunk Keep button must exist");
    rt.click(&first_keep);
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.app.inline_review.total_count(), 19);

    let next_revert = rt
        .elements()
        .into_iter()
        .find(|e| {
            !e.exiting
                && e.key
                    .as_deref()
                    .is_some_and(|k| k.starts_with("agent-hunk-revert-"))
        })
        .and_then(|e| e.key)
        .expect("second hunk Undo button must exist");
    rt.click(&next_revert);
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.app.inline_review.total_count(), 18);

    rt.click("agent-inline-next");
    rt.frame(1.0 / 60.0);
    audit_runtime(&rt).assert_clean("inline-agent-review-after-nav");

    rt.click("agent-inline-revert-all");
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.app.inline_review.total_count(), 0);
    assert!(
        !rt.elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("agent-inline-review-bar")),
        "Inline Review Bar must vanish cleanly once all changes are resolved"
    );
    let doc_a_id = rt.state.active_document().unwrap();
    let final_a = rt.state.document_text(doc_a_id).unwrap();
    assert!(
        final_a.contains("第 1 段精修后的正文"),
        "hunk #1 kept before Revert All must survive"
    );
    assert!(
        final_a.contains("第 2 段原始正文") && final_a.contains("第 12 段原始正文"),
        "reverted hunks must restore exact original text"
    );
    audit_runtime(&rt).assert_clean("inline-agent-review-resolved");
}

#[test]
fn inline_review_dedups_multiblock_anchors_list_leaf_and_centers_viewport_on_jump() {
    let mut md = String::from("# 顶部说明\n\n");
    for i in 1..=14 {
        md.push_str(&format!(
            "前置填充段落 {i}：用于让目标改动远离顶部，验证跳转居中定位。\n\n"
        ));
    }
    md.push_str("## 目录速览\n\n");
    md.push_str("- 一、计算机（核心课程）\n");
    md.push_str("- 二、人工智能（专业课程）\n");
    md.push_str("- 三、心理学（神经解剖）\n");
    md.push_str("- 四、数学（基础与进阶）\n");
    md.push_str("- 五、经济学（理论与实证）\n");
    md.push_str("- 六、通用方法（写作与工具）\n");
    let item7_before = "- 七、本地工具与 Git 范围";
    let item7_after = "- 七、本地工具与 Pica 工作区";
    md.push_str(item7_before);
    md.push_str("\n\n");

    let section_before = "## 七、本地工具与 Git 范围\n\n旧版本由 Git 单独管理。";
    let section_after = "## 七、本地工具与 Pica 工作区\n\n新版本已统一迁入 Pica 工作区。";
    md.push_str(section_before);
    md.push_str("\n\n");
    for i in 1..=14 {
        md.push_str(&format!(
            "尾部填充段落 {i}：确保下方还有充足滚动空间以便居中定位。\n\n"
        ));
    }

    let temp = TempDir::new().unwrap();
    fs::write(temp.path().join("README.md"), &md).unwrap();
    let mut state = WorkbenchState::open_for_tests(temp.path()).unwrap();
    let _doc_id = state.open_markdown("README.md").unwrap();
    let mut rt = crate::window::app(state).headless_runtime((1280.0, 800.0), Env::new(true, 1.0));
    rt.frame(0.0);

    // Commit two realistic Agent edits through the real live control plane:
    // 1. Single list item #7 inside a 7-item bullet list.
    // 2. Multi-block section edit spanning Heading + BlankLines + Paragraph.
    rt.update(|s, tx| {
        for (old_str, new_str) in [(item7_before, item7_after), (section_before, section_after)] {
            let read = s
                .workspace
                .mcp_mut()
                .execute_command(
                    "antigravity",
                    "doc_read",
                    serde_json::json!({ "path": "README.md" }),
                    None,
                )
                .unwrap();
            let rev = read["revision"].as_u64().unwrap();
            let text = read["text"].as_str().unwrap();
            let start = text.find(old_str).unwrap();
            let end = start + old_str.len();
            let out = s
                .workspace
                .mcp_mut()
                .execute_command(
                    "antigravity",
                    "doc_apply_edits",
                    serde_json::json!({
                        "path": "README.md",
                        "expected_revision": rev,
                        "edits": [{"range": {"start": start, "end": end}, "replacement": new_str}]
                    }),
                    Some(pica_mcp::WriteMode::InlineReview),
                )
                .unwrap();
            assert_eq!(out["inline_review"], true);
        }
        crate::workbench_host::drain_live_workspace_effects(s, MAIN_WINDOW_KEY, tx);
    });
    rt.settle_all();
    rt.frame(1.0 / 60.0);

    // 1. Exactly 2 pending hunks -> must mount AT MOST 2 `agent-hunk-card-*` elements
    //    (multi-block section edit must NOT duplicate across Heading + BlankLines + Paragraph!).
    let cards: Vec<_> = rt
        .elements()
        .into_iter()
        .filter(|e| {
            !e.exiting
                && e.key
                    .as_deref()
                    .is_some_and(|k| k.starts_with("agent-hunk-card-"))
        })
        .collect();
    assert_eq!(
        cards.len(),
        2,
        "2 hunks (including 1 multi-block section edit) must produce exactly 2 cards, got {}: {:?}",
        cards.len(),
        cards
            .iter()
            .filter_map(|c| c.key.clone())
            .collect::<Vec<_>>()
    );

    // 2. Switch to Split mode (`左右对照`) and navigate to hunk #1 (item #7 in 7-item list).
    rt.click("agent-inline-mode-split");
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    // Navigate forward then let the smooth scroll glide settle to verify exact on-screen centering.
    rt.click("agent-inline-next");
    for _ in 0..120 {
        if !rt.frame(1.0 / 60.0) {
            break;
        }
    }

    let scroll_el = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("document-scroll"))
        .expect("document-scroll");
    let caret_el = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(crate::view::EDITOR_CARET))
        .expect("editor caret");
    let viewport_mid = scroll_el.rect[1] + scroll_el.rect[3] * 0.5;
    let caret_mid = caret_el.rect[1] + caret_el.rect[3] * 0.5;
    let delta = (caret_mid - viewport_mid).abs();
    assert!(
        delta < scroll_el.rect[3] * 0.15,
        "jumping to a change must center the changed text near viewport middle \
         (caret_mid={caret_mid:.1}, viewport_mid={viewport_mid:.1}, viewport_h={:.1}, scroll_y={:.1})",
        scroll_el.rect[3],
        rt.state.windows[MAIN_WINDOW_KEY].editor_scroll_y.get()
    );

    // Navigate back to list item #7 and verify BOTH on-screen centering AND that its
    // split card sits directly adjacent to item #7 (NOT 300px+ away at list item #1!).
    rt.click("agent-inline-prev");
    for _ in 0..120 {
        if !rt.frame(1.0 / 60.0) {
            break;
        }
    }
    let caret_item7 = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(crate::view::EDITOR_CARET))
        .expect("editor caret on item #7");
    let item7_mid = caret_item7.rect[1] + caret_item7.rect[3] * 0.5;
    assert!(
        (item7_mid - viewport_mid).abs() < scroll_el.rect[3] * 0.15,
        "jumping back to list item #7 must center it on screen (item7_mid={item7_mid:.1}, viewport_mid={viewport_mid:.1})"
    );
    let split_item7 = rt
        .elements()
        .into_iter()
        .find(|e| {
            !e.exiting
                && e.key
                    .as_deref()
                    .is_some_and(|k| k.starts_with("agent-hunk-split-"))
                && (e.rect[1] - caret_item7.rect[1]).abs() < 200.0
        })
        .expect("split diff card must sit directly adjacent to list item #7");
    assert!(
        (caret_item7.rect[1] - (split_item7.rect[1] + split_item7.rect[3])).abs() < 40.0,
        "split diff card must sit immediately above the changed list item (split bottom={:.1}, caret y={:.1})",
        split_item7.rect[1] + split_item7.rect[3],
        caret_item7.rect[1]
    );

    audit_runtime(&rt).assert_clean("inline-review-centered-split-no-dups");
}

#[test]
fn three_modes_locked_reading_and_highlight_syntax_pass_audit() {
    let md = "\
# 三模态与高亮语法回归

正文包含 ==重点高亮词==、**粗体**、*斜体*、`code`、~~删除线~~ 与 $E = mc^2$。

- [ ] 待办事项在只读模式下必须锁定不可勾选

| 列A | 列B |
| --- | --- |
| 单元1 | 单元2 |
";
    let (_tmp, state) = make_audit_workspace(&[("modes.md", md)], "modes.md", |_| {});
    let mut rt = boot_strict(state, (1280.0, 800.0), true);
    settle_math_and_layout(&mut rt);

    // 1. All three mode buttons must be mounted cleanly with zero overlap.
    for key in ["projection-raw", "projection-live", "projection-reading"] {
        assert!(
            rt.elements()
                .iter()
                .any(|e| !e.exiting && e.key.as_deref() == Some(key)),
            "mode switcher button `{key}` must be mounted"
        );
    }
    audit_runtime(&rt).assert_clean("three-modes-live");

    // 2. Highlight text must fold `==` delimiters in Live mode when caret is outside.
    let doc_id = rt.state.active_document().unwrap();
    let para_leaf = rt
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.text.as_deref().is_some_and(|t| t.contains("重点高亮词")))
        .expect("highlight paragraph leaf must be mounted");
    assert!(
        !para_leaf.text.as_deref().unwrap().contains("=="),
        "Live mode must fold `==` delimiters outside caret: {:?}",
        para_leaf.text
    );

    // 3. Mod+Shift+H wraps selected text into `==...==` in Live mode.
    let src = rt.state.document_text(doc_id).unwrap();
    let target_start = src.find("正文包含").unwrap();
    let target_end = target_start + "正文包含".len();
    rt.click(crate::view::EDITOR_KEY);
    rt.frame(1.0 / 60.0);
    rt.update(|s, _| {
        use crate::state::WindowHost as _;
        s.route(MAIN_WINDOW_KEY, |w| {
            w.select_buffer_range(
                pica_buffer::BufferOffset::new(target_start)
                    ..pica_buffer::BufferOffset::new(target_end),
                false,
            );
        });
    });
    rt.frame(1.0 / 60.0);
    let mods = Mods {
        cmd: cfg!(target_os = "macos"),
        ctrl: !cfg!(target_os = "macos"),
        shift: true,
        ..Mods::default()
    };
    rt.key(KeyEvent {
        key: Key::Command('h'),
        mods,
    });
    rt.frame(1.0 / 60.0);
    let after_hl = rt.state.document_text(doc_id).unwrap();
    assert!(
        after_hl.contains("==正文包含=="),
        "Mod+Shift+H must wrap selection into ==text==, got: {after_hl}"
    );

    // 4. Switch to Locked Read-Only (`projection-reading`):
    //    - Delimiters must stay folded even when caret sits inside `==重点高亮词==`!
    //    - Typing, Backspace, IME Commit, Mod+B, and task toggle must ALL be blocked!
    rt.click("projection-reading");
    rt.frame(1.0 / 60.0);
    let hl_inside = after_hl.find("重点高亮词").unwrap() + 3;
    rt.update(|s, _| {
        use crate::state::WindowHost as _;
        s.route(MAIN_WINDOW_KEY, |w| {
            w.select_buffer_range(
                pica_buffer::BufferOffset::new(hl_inside)
                    ..pica_buffer::BufferOffset::new(hl_inside),
                false,
            );
        });
    });
    settle_math_and_layout(&mut rt);
    audit_runtime(&rt).assert_clean("three-modes-reading-locked");

    let reading_leaf = rt
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.text.as_deref().is_some_and(|t| t.contains("重点高亮词")))
        .expect("highlight paragraph leaf must be mounted in Reading mode");
    assert!(
        !reading_leaf.text.as_deref().unwrap().contains("=="),
        "Reading mode must NEVER reveal raw `==` delimiters even when caret is inside"
    );

    let snapshot_before_lock_attempts = rt.state.document_text(doc_id).unwrap();
    rt.key(KeyEvent::from(Key::Text("SHOULD_NOT_INSERT".to_owned())));
    rt.key(KeyEvent::from(Key::Backspace));
    rt.ime(rune::Ime::Commit("中文不应插入".to_owned()));
    rt.key(KeyEvent {
        key: Key::Command('b'),
        mods: Mods {
            cmd: cfg!(target_os = "macos"),
            ctrl: !cfg!(target_os = "macos"),
            ..Mods::default()
        },
    });
    if let Some(cb_key) = rt
        .elements()
        .into_iter()
        .find(|e| {
            !e.exiting
                && e.key
                    .as_deref()
                    .is_some_and(|k| k.starts_with("task-checkbox-"))
        })
        .and_then(|e| e.key)
    {
        rt.click(&cb_key);
    }
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.document_text(doc_id).unwrap(),
        snapshot_before_lock_attempts,
        "Locked Read-Only mode must block typing, Backspace, IME commit, formatting, and task checkbox toggles"
    );

    // 5. Switch to Source mode (`projection-raw`) -> raw delimiters visible and editable again!
    rt.click("projection-raw");
    rt.frame(1.0 / 60.0);
    audit_runtime(&rt).assert_clean("three-modes-source");
    let source_leaf = rt
        .elements()
        .into_iter()
        .find(|e| {
            !e.exiting
                && e.text
                    .as_deref()
                    .is_some_and(|t| t.contains("==重点高亮词=="))
        })
        .expect("Source mode must display raw `==重点高亮词==` delimiters");
    assert!(
        source_leaf
            .text
            .as_deref()
            .unwrap()
            .contains("==重点高亮词==")
    );
}

#[test]
fn footnote_and_glossary_hover_popovers_including_table_footnotes_pass_audit() {
    let md = "\
# 脚注与术语悬停展开验证

Pica 使用 CST 驱动无损排版[^1]，并用 RaTeX 实时渲染数学公式，代码 `CST` 不应被误标注。

| 特性 | 说明 |
| --- | --- |
| ==表格高亮== | 表格内的脚注同样支持弹出预览[^t1] |

[^1]: 主文脚注支持 **粗体** 与行内公式 $E = mc^2$。

[^t1]: 表格脚注正文：彻底解决传统编辑器表格内脚注无法预览的痛点。

*[CST]: Concrete Syntax Tree（无损具体语法树，100% 保留原始字节）
";
    let ws_glossary = "*[RaTeX]: 纯 Rust 原生 LaTeX 数学排版引擎。\n";
    let (_tmp, state) = make_audit_workspace(
        &[(".pica-glossary.md", ws_glossary), ("terms.md", md)],
        "terms.md",
        |_| {},
    );
    let mut rt = boot_strict(state, (1280.0, 860.0), true);
    settle_math_and_layout(&mut rt);
    audit_runtime(&rt).assert_clean("footnote-glossary-initial-dark");

    // 1. Document-bottom `*[CST]:` block collapses into `glossary-card-*` and expands cleanly.
    let toggle_key = rt
        .elements()
        .into_iter()
        .find(|e| {
            !e.exiting
                && e.key
                    .as_deref()
                    .is_some_and(|k| k.starts_with("glossary-toggle-"))
        })
        .and_then(|e| e.key)
        .expect("collapsed glossary card toggle button must be mounted");
    rt.click(&toggle_key);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.elements().iter().any(|e| !e.exiting
            && e.text
                .as_deref()
                .is_some_and(|t| t.contains("无损具体语法树"))),
        "expanding glossary card must display parsed term definition"
    );
    audit_runtime(&rt).assert_clean("glossary-card-expanded");

    // 2. Clicking prose footnote chip (`[^1]`) opens frosted definition popover.
    let prose_fn_key = rt
        .elements()
        .into_iter()
        .find(|e| {
            !e.exiting
                && e.key
                    .as_deref()
                    .is_some_and(|k| k.starts_with("footnote-ref-b"))
        })
        .and_then(|e| e.key)
        .expect("prose footnote pill must be mounted");
    rt.click(&prose_fn_key);
    settle_math_and_layout(&mut rt);
    assert!(
        rt.elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("definition-popover")),
        "clicking prose footnote pill must open definition-popover"
    );
    assert!(
        rt.elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("definition-popover-jump")),
        "definition-popover must expose Jump to definition button"
    );
    audit_runtime(&rt).assert_clean("prose-footnote-popover-open");

    // 3. Clicking footnote chip INSIDE 2D GFM TABLE CELL (`[^t1]`) opens table footnote popover!
    let table_fn_key = rt
        .elements()
        .into_iter()
        .find(|e| {
            !e.exiting
                && e.key
                    .as_deref()
                    .is_some_and(|k| k.starts_with("footnote-ref-rich-table-"))
        })
        .and_then(|e| e.key)
        .expect("2D table cell footnote pill must be mounted");
    rt.click(&table_fn_key);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.elements().iter().any(|e| !e.exiting
            && e.text
                .as_deref()
                .is_some_and(|t| t.contains("表格脚注正文"))),
        "clicking footnote pill inside 2D table cell must show table footnote definition"
    );
    audit_runtime(&rt).assert_clean("table-footnote-popover-open");

    // 4. Clicking glossary term micro-trigger (`CST` / `RaTeX`) opens term definition popover!
    let term_triggers: Vec<String> = rt
        .elements()
        .into_iter()
        .filter(|e| {
            !e.exiting
                && e.key
                    .as_deref()
                    .is_some_and(|k| k.starts_with("glossary-term-"))
        })
        .filter_map(|e| e.key)
        .collect();
    assert_eq!(
        term_triggers.len(),
        2,
        "prose CST (doc) and RaTeX (workspace) must mount 2 glossary triggers (skipping `CST` code span), got: {term_triggers:?}"
    );
    rt.click(&term_triggers[1]);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.elements().iter().any(|e| !e.exiting
            && e.text
                .as_deref()
                .is_some_and(|t| t.contains("纯 Rust 原生 LaTeX"))),
        "clicking workspace glossary term trigger must display .pica-glossary.md definition"
    );
    audit_runtime(&rt).assert_clean("workspace-glossary-popover-open");

    // 5. Close button dismisses definition popover cleanly.
    rt.click("definition-popover-close");
    rt.frame(1.0 / 60.0);
    assert!(
        !rt.elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("definition-popover")),
        "definition-popover must close cleanly"
    );
}

#[test]
fn glossary_vault_inline_term_ref_save_mastered_and_browser_pass_audit() {
    let brief = "\
# AI 行业日报

今日追踪 [[term:KV Cache|键值缓存]] 与 [[term:Speculative Decoding]] 的最新推理优化，代码 `[[term:KV Cache]]` 不应解析。

*[Speculative Decoding]: 用小草稿模型并行验证以加速大语言模型自回归解码。
";
    let kv_vault_note = "\
---
term: KV Cache
aliases:
  - 键值缓存
summary: 在自回归推理中缓存历史注意力键值对以加速解码。
tags:
  - llm
  - inference
sources:
  - daily/2026-12-10.md
mastered: false
---

长上下文下 KV Cache 显存占用与序列长度线性增长。
";
    let (_tmp, state) = make_audit_workspace(
        &[
            (".pica-glossary/kv-cache.md", kv_vault_note),
            ("daily/brief.md", brief),
        ],
        "daily/brief.md",
        |_| {},
    );
    let ws_root = state.workspace.root().to_path_buf();
    let mut rt = boot_strict(state, (1280.0, 860.0), true);
    settle_math_and_layout(&mut rt);
    audit_runtime(&rt).assert_clean("glossary-vault-initial-dark");

    // 1. Both explicit `[[term:...]]` references mount clickable triggers (code span skipped).
    let term_triggers: Vec<String> = rt
        .elements()
        .into_iter()
        .filter(|e| {
            !e.exiting
                && e.key
                    .as_deref()
                    .is_some_and(|k| k.starts_with("glossary-term-"))
        })
        .filter_map(|e| e.key)
        .collect();
    assert_eq!(
        term_triggers.len(),
        2,
        "expected 2 glossary term triggers, got: {term_triggers:?}"
    );

    // 2. Click vault term (`KV Cache`) -> anchored popover shows summary, personal note preview,
    //    Open full term note, and Mark mastered; passes viewport-clamped non-overlap audit!
    rt.click(&term_triggers[0]);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.elements().iter().any(|e| !e.exiting
            && e.text
                .as_deref()
                .is_some_and(|t| t.contains("显存占用与序列长度"))),
        "vault popover must show personal note body preview"
    );
    assert!(
        rt.elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("definition-popover-open-note")),
        "vault popover must expose Open full term note button"
    );
    assert!(
        rt.elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("definition-popover-toggle-mastered")),
        "vault popover must expose Mark mastered button"
    );
    audit_runtime(&rt).assert_clean("glossary-vault-popover-open");

    // 3. Toggle mastered persists `mastered: true` to `.pica-glossary/kv-cache.md`!
    rt.click("definition-popover-toggle-mastered");
    rt.frame(1.0 / 60.0);
    let updated_kv = std::fs::read_to_string(ws_root.join(".pica-glossary/kv-cache.md"))
        .expect("read kv-cache.md");
    assert!(
        updated_kv.contains("mastered: true"),
        "toggling mastered must persist to disk:\n{updated_kv}"
    );
    audit_runtime(&rt).assert_clean("glossary-vault-popover-mastered");

    // 4. Click ad-hoc document term (`Speculative Decoding`) -> offers One-click save to vault!
    rt.click(&term_triggers[1]);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("definition-popover-save-vault")),
        "ad-hoc term popover must expose Save to my vault button"
    );
    audit_runtime(&rt).assert_clean("glossary-adhoc-popover-open");

    rt.click("definition-popover-save-vault");
    rt.frame(1.0 / 60.0);
    let saved_path = ws_root.join(".pica-glossary/speculative-decoding.md");
    assert!(
        saved_path.is_file(),
        "one-click save must create .pica-glossary/speculative-decoding.md"
    );
    let saved_md = std::fs::read_to_string(&saved_path).expect("read saved term");
    assert!(
        saved_md.contains("daily/brief.md"),
        "saved vault note must record active brief in sources:\n{saved_md}"
    );
    assert!(
        rt.elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("definition-popover-open-note")),
        "after saving to vault, popover must transition to vault actions"
    );
    rt.click("definition-popover-close");
    rt.frame(1.0 / 60.0);

    // 5. Open Glossary Vault Browser via card button & verify filtering (`Unmastered`, `Mastered`, tags).
    let open_vault_key = rt
        .elements()
        .into_iter()
        .find(|e| {
            !e.exiting
                && e.key
                    .as_deref()
                    .is_some_and(|k| k.starts_with("glossary-open-vault-"))
        })
        .and_then(|e| e.key)
        .expect("glossary card must expose Vault browser trigger");
    rt.click(&open_vault_key);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("glossary-browser-overlay")),
        "Glossary Vault browser overlay must mount"
    );
    audit_runtime(&rt).assert_clean("glossary-browser-all-open");

    // Filter to Unmastered -> only Speculative Decoding (KV Cache was mastered above).
    rt.click("glossary-filter-unmastered");
    rt.frame(1.0 / 60.0);
    let unmastered_rows: Vec<_> = rt
        .elements()
        .into_iter()
        .filter(|e| {
            !e.exiting
                && e.key.as_deref().is_some_and(|k| {
                    k.starts_with("glossary-item-")
                        && !k.contains("mastered")
                        && !k.contains("open")
                })
        })
        .collect();
    assert_eq!(
        unmastered_rows.len(),
        1,
        "only 1 unmastered term should match"
    );
    audit_runtime(&rt).assert_clean("glossary-browser-unmastered");

    // Filter to Mastered -> only KV Cache.
    rt.click("glossary-filter-mastered");
    rt.frame(1.0 / 60.0);
    let mastered_rows: Vec<_> = rt
        .elements()
        .into_iter()
        .filter(|e| {
            !e.exiting
                && e.key.as_deref().is_some_and(|k| {
                    k.starts_with("glossary-item-")
                        && !k.contains("mastered")
                        && !k.contains("open")
                })
        })
        .collect();
    assert_eq!(mastered_rows.len(), 1, "only 1 mastered term should match");

    // Close browser cleanly.
    rt.click("glossary-browser-close");
    rt.frame(1.0 / 60.0);
    assert!(
        !rt.elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("glossary-browser-overlay")),
        "Glossary Vault browser must close cleanly"
    );
}

#[test]
fn continuous_scroll_progress_and_oversized_block_safety_valve_pass_audit() {
    // 1. Oversized single-block (>64 KiB) activates bounded raw safety valve without stalling.
    let huge_single_block =
        "这是一段意外粘贴的超长无空行文本，含 **加粗** 与 `code` 与 [link](https://example.com)。"
            .repeat(1200);
    assert!(huge_single_block.len() > crate::document::OVERSIZED_BLOCK_BYTES);
    let (_tmp1, state_huge) =
        make_audit_workspace(&[("huge.md", &huge_single_block)], "huge.md", |_| {});
    let rt_huge = boot_strict(state_huge, (1280.0, 820.0), true);
    assert!(
        rt_huge
            .elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("oversized-notice-0")),
        "single block > 64 KiB must mount oversized-notice-0 safety notice"
    );
    audit_runtime(&rt_huge).assert_clean("oversized-single-block-safety-valve");
    // Underlying Rope stays 100% lossless!
    let doc_id = rt_huge.state.active_document().expect("active doc");
    let rope_len = rt_huge
        .state
        .workspace
        .document(doc_id)
        .expect("doc")
        .text()
        .len();
    assert_eq!(rope_len, huge_single_block.len());

    // 2. Virtualized long document continuous scroll advances cleanly without a
    //    redundant top reading-progress hairline (the right scrollbar is the sole
    //    scroll-position indicator).
    let mut long_doc = String::from("# 无极滚动测试\n\n");
    for i in 1..=90 {
        long_doc.push_str(&format!(
            "## 第 {i} 节\n\n第 {i} 节用于验证虚拟滚动 `virtual_row_estimates` 与无极平滑推进。\n\n"
        ));
    }
    let (_tmp2, state_long) = make_audit_workspace(&[("long.md", &long_doc)], "long.md", |_| {});
    let mut rt_long = boot_strict(state_long, (1280.0, 820.0), true);
    assert!(
        !rt_long.elements().iter().any(|e| {
            !e.exiting
                && matches!(
                    e.key.as_deref(),
                    Some("reading-progress-bar" | "reading-progress-track")
                )
        }),
        "redundant top reading-progress hairline must not mount"
    );
    let (sx, sy) = rt_long.find("document-scroll").expect("document-scroll");
    for _ in 0..8 {
        rt_long.wheel(sx, sy, -320.0);
        rt_long.frame(1.0 / 60.0);
    }
    for _ in 0..20 {
        rt_long.frame(1.0 / 60.0);
    }
    let scroll_y = rt_long
        .state
        .windows
        .get(MAIN_WINDOW_KEY)
        .map_or(0.0, |w| w.editor_scroll_y.get());
    assert!(
        scroll_y > 100.0,
        "continuous scrolling down long document must advance editor_scroll_y, got {scroll_y}"
    );
    audit_runtime(&rt_long).assert_clean("continuous-scroll-long-doc");
}

#[test]
fn line_numbers_equation_numbering_tight_paragraphs_and_soft_dark_mode_pass_audit() {
    let md = "\
# 排版与代码行号及公式标号验收

第一段正文，用来测量两段之间的实际像素间距。

第二段正文，不再出现空行与段距叠加造成的 46px 巨大断层。

```rust
fn main() {
    println!(\"hello\");
}
```

$$
E = mc^2
$$

$$
a^2 + b^2 = c^2 \\tag{2.1}
$$

$$
\\int_0^1 x^2 \\, dx = \\frac{1}{3}
$$
";
    let (_tmp, state) = make_audit_workspace(&[("craft.md", md)], "craft.md", |s| {
        s.plugins
            .set_enabled(pica_workbench::plugins::ids::MATH_PREVIEW, true);
    });
    let mut rt = boot_strict(state, (1280.0, 900.0), true);
    settle_math_and_layout(&mut rt);
    audit_runtime(&rt).assert_clean("craft-live-dark");

    // 1. Tight paragraph spacing: first and second paragraphs must be cleanly spaced (< 28px gap, not 46px).
    let elems = rt.elements();
    let p1 = elems
        .iter()
        .find(|e| !e.exiting && e.text.as_deref().is_some_and(|t| t.contains("第一段正文")))
        .expect("paragraph 1 present");
    let p2 = elems
        .iter()
        .find(|e| !e.exiting && e.text.as_deref().is_some_and(|t| t.contains("第二段正文")))
        .expect("paragraph 2 present");
    let gap = p2.rect[1] - (p1.rect[1] + p1.rect[3]);
    assert!(
        (4.0..=26.0).contains(&gap),
        "paragraph gap must be crisp and tight (4..=26px), got {gap:.1}px"
    );

    // 2. Code block mounts left line-number gutter with lines 1..3.
    let code_gutter = elems
        .iter()
        .find(|e| {
            !e.exiting
                && e.key
                    .as_deref()
                    .is_some_and(|k| k.starts_with("code-line-gutter-"))
        })
        .expect("Live code block must mount code-line-gutter-*");
    assert!(
        code_gutter.rect[2] >= 30.0 && code_gutter.rect[3] >= 40.0,
        "code line-number gutter must have non-trivial size: {:?}",
        code_gutter.rect
    );

    // 3. Standalone display math blocks auto-number `(1)`, explicit `(2.1)`, and sequential `(2)`.
    let eq_labels: Vec<String> = elems
        .iter()
        .filter(|e| {
            !e.exiting
                && e.path.contains("math-eq-num-")
                && e.text.as_deref().is_some_and(|t| !t.is_empty())
        })
        .filter_map(|e| e.text.clone())
        .collect();
    assert_eq!(
        eq_labels,
        vec!["(1)".to_owned(), "(2.1)".to_owned(), "(2)".to_owned()],
        "display math blocks must auto-number sequentially while honoring \\tag"
    );

    // 4. Switching to Source mode mounts left line-number gutters (`source-line-gutter-*`).
    rt.click("projection-raw");
    rt.frame(1.0 / 60.0);
    audit_runtime(&rt).assert_clean("craft-source-line-numbers");
    let source_gutters = rt
        .elements()
        .into_iter()
        .filter(|e| {
            !e.exiting
                && e.key
                    .as_deref()
                    .is_some_and(|k| k.starts_with("source-line-gutter-"))
        })
        .count();
    assert!(
        source_gutters >= 5,
        "Source mode must mount per-leaf line-number gutters, got {source_gutters}"
    );
}

#[test]
fn local_history_timeline_three_view_diff_and_hunk_restore_pass_audit() {
    let v1 = "# 本地历史验收\n\n第一段原始文案，保留作为历史快照基准。\n\n第二段保持不变。\n";
    let (_tmp, mut state) = make_audit_workspace(&[("draft.md", v1)], "draft.md", |_| {});

    // Baseline snapshot captured on open.
    assert_eq!(
        state
            .windows
            .get(MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .local_history
            .snapshots("draft.md")
            .len(),
        1
    );

    // Edit paragraph 1 and save -> second deduplicated snapshot captured.
    let v2 = "# 本地历史验收\n\n第一段已经修改后的最新草稿文案。\n\n第二段保持不变。\n";
    let doc_id = state.active_document().expect("active doc");
    let pane_id = state
        .windows
        .get(MAIN_WINDOW_KEY)
        .unwrap()
        .pane
        .pane(doc_id);
    assert!(
        crate::local_history::commit_restore(
            state.workspace.document_mut(doc_id).unwrap(),
            pane_id,
            0..v1.len(),
            v2,
        ),
        "edit to v2 commits cleanly"
    );
    state.save_active().expect("save v2");
    assert_eq!(
        state
            .windows
            .get(MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .local_history
            .snapshots("draft.md")
            .len(),
        2
    );

    let mut rt = boot_strict(state, (1280.0, 900.0), true);
    rt.frame(1.0 / 60.0);

    // Open Local History modal from the subtle location-bar History button.
    rt.click("history-open-btn");
    rt.frame(1.0 / 60.0);
    assert!(
        rt.elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("local-history-dialog")),
        "local-history-dialog must open on click"
    );
    audit_runtime(&rt).assert_clean("local-history-inline");

    // Verify hunk 0 is immediately presented (previous snapshot pre-selected).
    assert!(
        rt.elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("history-restore-hunk-0")),
        "previous snapshot diff hunk must be visible immediately"
    );

    // Switch to Split and Snapshot modes and audit every view cleanly.
    rt.click("history-mode-split");
    rt.frame(1.0 / 60.0);
    audit_runtime(&rt).assert_clean("local-history-split");

    rt.click("history-mode-snapshot");
    rt.frame(1.0 / 60.0);
    audit_runtime(&rt).assert_clean("local-history-snapshot");

    // Switch back to Inline and surgically restore hunk 0.
    rt.click("history-mode-inline");
    rt.frame(1.0 / 60.0);
    rt.click("history-restore-hunk-0");
    rt.frame(1.0 / 60.0);
    let restored_text = rt
        .state
        .workspace
        .document(doc_id)
        .unwrap()
        .text()
        .to_string();
    assert_eq!(
        restored_text, v1,
        "per-hunk restore must surgically restore paragraph 1 to v1"
    );

    // Close modal and confirm Mod+Z undoes the surgical restore cleanly.
    rt.click("history-close-btn");
    rt.frame(1.0 / 60.0);
    assert!(
        !rt.elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("local-history-dialog")),
        "local-history-dialog must close cleanly"
    );
    assert!(
        rt.state.undo(),
        "history restore must be 100% Mod+Z undoable"
    );
    assert_eq!(
        rt.state
            .workspace
            .document(doc_id)
            .unwrap()
            .text()
            .to_string(),
        v2
    );
}

#[test]
fn status_word_count_and_statistics_dashboard_pass_audit() {
    let md = "# 数据统计验收\n\n这是一段用于验证底部状态栏字数统计和阅读时间估算的中文与 English 混排正文。\n\n第二段包含更多内容，让工作区统计与当前文档统计都清晰可见。\n";
    let (tmp, state) = make_audit_workspace(&[("notes.md", md)], "notes.md", |_| {});
    let ws_root = tmp.path().join("workspace");
    fs::create_dir_all(ws_root.join("assets")).unwrap();
    fs::write(ws_root.join("assets/photo.png"), vec![1_u8; 4096]).unwrap();
    fs::write(ws_root.join("assets/clip.mp4"), vec![2_u8; 8192]).unwrap();
    fs::write(ws_root.join("assets/voice.mp3"), vec![3_u8; 2048]).unwrap();
    fs::write(ws_root.join("assets/doc.pdf"), vec![4_u8; 6144]).unwrap();

    let mut rt = boot_strict(state, (1280.0, 900.0), true);
    rt.frame(1.0 / 60.0);

    // 1. Bottom status bar renders clickable live word count chip.
    let wc_el = rt
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some("status-word-count"))
        .expect("status-word-count must mount in bottom status bar");
    assert!(
        wc_el.rect[2] > 30.0 && wc_el.rect[3] >= 16.0,
        "status-word-count must have visible dimensions: {:?}",
        wc_el.rect
    );
    audit_runtime(&rt).assert_clean("status-bar-word-count-dark");

    // 2. Active text selection updates the status bar chip to selected/total.
    let start = pica_buffer::BufferOffset::new(0);
    let end = pica_buffer::BufferOffset::new("# 数据统计验收".len());
    rt.update(|s, _| {
        s.select_buffer_range(start..end, false);
    });
    rt.frame(1.0 / 60.0);
    let has_selected_ratio = rt.elements().iter().any(|e| {
        !e.exiting
            && e.path.contains("status-word-count")
            && e.text.as_deref().is_some_and(|t| t.contains('/'))
    });
    assert!(
        has_selected_ratio,
        "selecting text must update status-word-count to show selected / total"
    );

    // 3. Clicking status-word-count opens Settings -> Statistics dashboard.
    rt.click("status-word-count");
    for _ in 0..25 {
        rt.frame(1.0 / 60.0);
        if rt
            .state
            .windows
            .get(MAIN_WINDOW_KEY)
            .and_then(|w| w.sub.workspace_stats.latest())
            .is_some()
        {
            rt.frame(1.0 / 60.0);
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    let elems = rt.elements();
    for required_key in [
        "settings-card-statistics",
        "stats-kpi-lines",
        "stats-kpi-words",
        "stats-kpi-usage",
        "stats-kpi-size",
        "stats-active-doc-card",
        "stats-frequency-card",
        "stats-media-storage-card",
        "stats-media-images",
        "stats-media-videos",
    ] {
        assert!(
            elems
                .iter()
                .any(|e| !e.exiting && e.key.as_deref() == Some(required_key)),
            "Statistics dashboard missing expected element `{required_key}`"
        );
    }
    let ws = rt
        .state
        .windows
        .get(MAIN_WINDOW_KEY)
        .unwrap()
        .sub
        .workspace_stats
        .latest()
        .expect("background workspace scan must complete");
    assert_eq!(ws.markdown_files, 1);
    assert_eq!(ws.images.count, 1);
    assert_eq!(ws.videos.count, 1);
    assert_eq!(ws.audio.count, 1);
    assert_eq!(ws.pdfs.count, 1);
    assert!(ws.total_bytes > 20_000);
    audit_runtime(&rt).assert_clean("statistics-dashboard-dark");

    // 4. Verify Light mode layout audit on the Statistics dashboard too.
    rt.update(|s, _| {
        s.windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .settings_panel
            .set_theme(pica_settings::ThemeSetting::Light);
    });
    rt.frame(1.0 / 60.0);
    audit_runtime(&rt).assert_clean("statistics-dashboard-light");
}

#[test]
fn audit_backup_and_sync_in_settings_dark_and_light() {
    let (_tmp, state) = make_audit_workspace(
        &[
            ("notes.md", "# 备份与同步测试\n\n内容寻址去重快照。\n"),
            ("second.md", "# 第二篇文档\n\n多标签对比度验收。\n"),
        ],
        "notes.md",
        |_| {},
    );
    let mut rt = boot_strict(state, (1280.0, 820.0), true);
    rt.frame(1.0 / 60.0);

    // Open Settings -> Backup & Sync (enabled by default; immediately ready with default local Documents backup).
    rt.click(crate::workbench_chrome::ACTIVITY_SETTINGS_KEY);
    rt.frame(1.0 / 60.0);
    rt.click("settings-nav-backup");
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
        if rt
            .elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("sync-dashboard"))
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(
        rt.elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("sync-auto-backup-switch")),
        "Backup & Sync Settings section must expose scheduled backup switch"
    );
    assert!(
        rt.elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("sync-dashboard")),
        "default workspace must immediately show ready-to-use local Backup dashboard"
    );
    assert!(
        rt.elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("sync-backup-now-btn")),
        "Backup dashboard must immediately offer Backup Now button"
    );
    audit_runtime(&rt).assert_clean("sync-settings-dashboard-dark");

    // Toggle scheduled auto-backup ON and verify the 1-hour interval selector appears cleanly.
    rt.click("sync-auto-backup-switch");
    rt.frame(1.0 / 60.0);
    assert!(
        rt.elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("sync-auto-interval-60")),
        "enabling scheduled backup must reveal hourly interval pill"
    );
    audit_runtime(&rt).assert_clean("sync-settings-scheduled-dark");

    // Open Configure form: Local Folder first & default, zero E2EE encryption toggle.
    rt.click("sync-edit-config-btn");
    rt.frame(1.0 / 60.0);
    assert!(
        rt.elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("sync-config-form")),
        "clicking configure must show storage target form"
    );
    assert!(
        !rt.elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("sync-e2ee-switch")),
        "backup config form must stay fast & unencrypted (no E2EE toggle)"
    );
    audit_runtime(&rt).assert_clean("sync-settings-local-dark");

    // Switch through S3 & WebDAV tabs and audit Light mode too.
    rt.click("sync-tab-s3");
    rt.frame(1.0 / 60.0);
    audit_runtime(&rt).assert_clean("sync-settings-s3-dark");

    rt.click("sync-tab-webdav");
    rt.frame(1.0 / 60.0);
    audit_runtime(&rt).assert_clean("sync-settings-webdav-dark");

    rt.click("sync-tab-local");
    rt.frame(1.0 / 60.0);
    rt.click("sync-cancel-edit-btn");
    rt.frame(1.0 / 60.0);

    rt.update(|s, _| {
        s.windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .settings_panel
            .set_theme(pica_settings::ThemeSetting::Light);
    });
    rt.frame(1.0 / 60.0);
    audit_runtime(&rt).assert_clean("sync-settings-dashboard-light");
}

#[test]
fn audit_scattered_media_banner_settings_card_and_undoable_consolidation() {
    let sample_png = crate::app_icon::render_icon_png(false, false, 64).unwrap();
    let (_tmp, state) = make_audit_workspace(
        &[
            ("README.md", "# 首页\n\n![头图](images/hero.png)\n"),
            ("notes/arch.md", "# 架构\n\n![同图](../images/hero.png)\n"),
        ],
        "README.md",
        |_| {},
    );
    let ws_root = state.workspace.root().to_path_buf();
    std::fs::create_dir_all(ws_root.join("images")).unwrap();
    std::fs::write(ws_root.join("images/hero.png"), &sample_png).unwrap();
    let mut rt = boot_strict(state, (1280.0, 820.0), true);
    rt.update(|s, _| {
        s.windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .workspace_stats
            .refresh();
    });

    // 1. Wait for background CST scan to detect scattered media and show the top banner.
    let deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < deadline {
        rt.frame(1.0 / 60.0);
        if rt
            .elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("scattered-media-banner"))
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    for required in [
        "scattered-media-banner",
        "scattered-media-collect-btn",
        "scattered-media-details-btn",
        "scattered-media-dismiss-btn",
    ] {
        assert!(
            rt.elements()
                .iter()
                .any(|e| !e.exiting && e.key.as_deref() == Some(required)),
            "missing banner control `{required}`"
        );
    }
    audit_runtime(&rt).assert_clean("scattered-media-banner-dark");

    // 2. Click "Details" -> opens Settings -> Statistics, hides duplicate banner, shows vault collect card.
    rt.click("scattered-media-details-btn");
    let details_deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < details_deadline {
        rt.frame(1.0 / 60.0);
        if rt
            .elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("stats-media-collect-card"))
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        !rt.elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("scattered-media-banner")),
        "banner must hide inside Settings to preserve a single information point"
    );
    assert!(
        rt.elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("stats-media-collect-card")),
        "Settings -> Statistics Media Vault card must display scattered media consolidation controls"
    );
    audit_runtime(&rt).assert_clean("media-vault-collect-card-dark");

    // Light mode layout audit on the consolidation card too.
    rt.update(|s, _| {
        s.windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .settings_panel
            .set_theme(pica_settings::ThemeSetting::Light);
    });
    rt.frame(1.0 / 60.0);
    audit_runtime(&rt).assert_clean("media-vault-collect-card-light");

    // 3. Switch to Keep Originals (deterministic headless) & click Consolidate!
    rt.click("stats-media-keep-originals-toggle");
    rt.frame(1.0 / 60.0);
    rt.click("stats-media-collect-btn");

    let collect_deadline = Instant::now() + Duration::from_secs(10);
    let mut consolidated = false;
    while Instant::now() < collect_deadline {
        rt.frame(1.0 / 60.0);
        let open_rewritten = rt
            .state
            .windows
            .get(MAIN_WINDOW_KEY)
            .and_then(|w| w.pane.tabs().active())
            .and_then(|id| rt.state.workspace.document(id))
            .is_some_and(|d| d.text().to_string().contains(".pica-assets/images/pica-"));
        let rescan_clean = rt
            .state
            .windows
            .get(MAIN_WINDOW_KEY)
            .and_then(|w| w.sub.workspace_stats.latest())
            .and_then(|s| s.scattered_media.as_ref())
            .is_some_and(pica_workspace::MediaCollectPlan::is_empty);
        if open_rewritten && rescan_clean {
            consolidated = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        consolidated,
        "timed out waiting for off-thread media consolidation and rescan"
    );

    // Verify closed note on disk, vault ledger provenance, and open-buffer undoability!
    let arch_md = std::fs::read_to_string(ws_root.join("notes/arch.md")).unwrap();
    assert!(
        arch_md.contains("![同图](../.pica-assets/images/pica-"),
        "closed nested note must be rewritten atomically: {arch_md}"
    );
    let ledger = pica_workspace::AssetLedger::load(&ws_root.join(".pica-assets"));
    assert_eq!(ledger.entries.len(), 1);
    assert_eq!(
        ledger
            .entries
            .values()
            .next()
            .unwrap()
            .original_name
            .as_deref(),
        Some("images/hero.png")
    );

    let active_id = rt
        .state
        .windows
        .get(MAIN_WINDOW_KEY)
        .unwrap()
        .pane
        .tabs()
        .active()
        .unwrap();
    let doc = rt.state.workspace.document(active_id).unwrap();
    let rewritten_open = doc.text().to_string();
    assert!(
        rewritten_open.contains("![头图](.pica-assets/images/pica-"),
        "open buffer must be rewritten: {rewritten_open}"
    );
    assert!(
        doc.can_undo(),
        "open buffer rewrite must remain 100% Mod+Z undoable!"
    );

    // Undo reverts open buffer back to original scattered link cleanly!
    rt.update(|s, _| {
        let pane_id = s.windows.get(MAIN_WINDOW_KEY).unwrap().pane.pane(active_id);
        let doc = s.workspace.document_mut(active_id).unwrap();
        doc.undo(pane_id).unwrap();
    });
    let undone_open = rt
        .state
        .workspace
        .document(active_id)
        .unwrap()
        .text()
        .to_string();
    assert!(
        undone_open.contains("![头图](images/hero.png)"),
        "undo must restore original link in one step: {undone_open}"
    );
}

#[test]
fn audit_empty_folder_cleanup_card_and_off_thread_prune() {
    let (_tmp, state) = make_audit_workspace(
        &[("notes/keep.md", "# 保留笔记\n\n正文内容。\n")],
        "notes/keep.md",
        |_| {},
    );
    let ws_root = state.workspace.root().to_path_buf();
    std::fs::create_dir_all(ws_root.join("archive/2024")).unwrap();
    std::fs::write(ws_root.join("archive/.DS_Store"), b"finder").unwrap();
    std::fs::create_dir_all(ws_root.join("notes/empty-drafts")).unwrap();

    let mut rt = boot_strict(state, (1280.0, 820.0), true);
    rt.frame(1.0 / 60.0);

    // Open Settings -> Statistics and wait for background scan to surface empty folders card.
    rt.click(crate::workbench_chrome::ACTIVITY_SETTINGS_KEY);
    rt.frame(1.0 / 60.0);
    rt.click("settings-nav-statistics");
    let scan_deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < scan_deadline {
        rt.frame(1.0 / 60.0);
        if rt
            .elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("stats-empty-dirs-card"))
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        rt.elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("stats-empty-dirs-card")),
        "Settings -> Statistics must render Empty Folder Cleanup card"
    );
    audit_runtime(&rt).assert_clean("stats-empty-dirs-dark");

    // Light mode layout audit as well.
    rt.update(|s, _| {
        s.windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .settings_panel
            .set_theme(pica_settings::ThemeSetting::Light);
    });
    rt.frame(1.0 / 60.0);
    audit_runtime(&rt).assert_clean("stats-empty-dirs-light");

    // Trigger cleanup off-thread and confirm empty directories vanish while real notes remain!
    rt.update(|s, _| {
        s.windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .settings_panel
            .request_clean_empty_dirs();
    });
    let clean_deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < clean_deadline {
        rt.frame(1.0 / 60.0);
        let rescan_clean = !ws_root.join("archive").exists()
            && !ws_root.join("notes/empty-drafts").exists()
            && rt
                .state
                .windows
                .get(MAIN_WINDOW_KEY)
                .and_then(|w| w.sub.workspace_stats.latest())
                .and_then(|s| s.empty_dirs.as_ref())
                .is_some_and(pica_workspace::EmptyDirsPlan::is_empty);
        if rescan_clean {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        !ws_root.join("archive").exists(),
        "nested empty tree with .DS_Store must be pruned"
    );
    assert!(
        !ws_root.join("notes/empty-drafts").exists(),
        "empty subfolder under real notes dir must be pruned"
    );
    assert!(
        ws_root.join("notes/keep.md").is_file(),
        "real Markdown notes must stay untouched"
    );
}

#[test]
fn universal_box_text_containment_blocks_overflow_across_toasts_popovers_dialogs_and_panels() {
    const LONG_PATH: &str = "/Users/hongweiqin/Desktop/cogsci2027/manuscripts/extremely-long-unbreakable-project-folder/2026-12-10-final-revision-v3.html";
    const LONG_REL_DOC: &str =
        "extremely-long-unbreakable-folder-name/2026-12-10-final-revision-v3.md";
    const LONG_LINE_BEFORE: &str = "段落包含超长无空格路径 /Users/hongweiqin/Desktop/cogsci2027/manuscripts/extremely-long-unbreakable-project-folder/2026-12-10-final-revision-v3.html 以及超长链接 https://example.com/very/deep/nested/unbreakable/documentation/endpoint/without/any/spaces/index.html 必须严格限制在正文容器内。";
    let long_md = format!("# 长路径与超长链接容器审计\n\n{LONG_LINE_BEFORE}\n");

    let (_dir, state) = make_audit_workspace(&[(LONG_REL_DOC, &long_md)], LONG_REL_DOC, |_| {});
    let mut rt = boot_strict(state, (1120.0, 760.0), true);
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    audit_runtime(&rt).assert_clean("long-path-editor");

    // 1. Export toast with long unbreakable path (exact user-reported overflow bug).
    rt.update(|s, tx| {
        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.sub.toasts.push_with_action(
            crate::status_chrome::ToastSeverity::Success,
            format!("已导出修订 1 到 {LONG_PATH}"),
            Some(format!("目标路径：{LONG_PATH}")),
            crate::status_chrome::TaskActionPayload {
                label: Some("在文件管理器中显示".to_owned()),
                action: crate::status_chrome::ResultAction::RevealPath(std::path::PathBuf::from(
                    LONG_PATH,
                )),
            },
            tx.clock(),
            Some(tx),
        );
    });
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    audit_runtime(&rt).assert_clean("export-toast-long-path");

    // 2. Dismiss toast -> check non-save floating status-notice-pill with long path.
    rt.update(|s, tx| {
        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.sub.toasts.dismiss_all(tx.clock(), Some(tx));
        w.notice = Some(format!("could not read {LONG_PATH}"));
    });
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    audit_runtime(&rt).assert_clean("status-notice-pill-long-path");

    // 3. Task Center popover with completed unread task containing long path in title, message, warning.
    rt.update(|s, _| {
        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.notice = None;
        let tok = w.sub.tasks.begin(
            pica_workbench::tasks::TaskKind::Export,
            pica_workbench::tasks::Scope::Workspace,
            format!("导出 {LONG_PATH}"),
        );
        w.sub.tasks.finish(
            tok,
            pica_workbench::tasks::Completion::Failed,
            format!("已导出修订 1 到 {LONG_PATH}"),
            vec![format!("Missing image asset at {LONG_PATH}")],
            [],
        );
        w.sub.tasks.toggle_expanded(tok.id);
        w.sub.tasks.set_open(true);
    });
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    audit_runtime(&rt).assert_clean("task-center-popover-long-path");

    // 4. Notification Center popover with long summary, path, and detail.
    rt.update(|s, _| {
        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.sub.tasks.set_open(false);
        w.sub.notifications.upsert(pica_workbench::NoticeDraft {
            document: None,
            kind: pica_workbench::NoticeKind::Save,
            severity: pica_workbench::NoticeSeverity::Warning,
            path: Some(LONG_PATH.to_owned()),
            summary: format!("检测到外部变更：{LONG_PATH}"),
            detail: format!("磁盘文件已被其他进程更新：{LONG_PATH}"),
        });
        w.sub.notifications.open = true;
    });
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    audit_runtime(&rt).assert_clean("notification-center-popover-long-path");

    // 5. Export dialog with long path.
    rt.update(|s, _| {
        let doc_id = s
            .windows
            .get(MAIN_WINDOW_KEY)
            .unwrap()
            .pane
            .tabs()
            .active()
            .unwrap();
        s.windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .notifications
            .open = false;
        crate::workbench_host::open_export_for_document(s, MAIN_WINDOW_KEY, doc_id);
        s.windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .export_panel
            .set_output(std::path::Path::new(LONG_PATH));
    });
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    audit_runtime(&rt).assert_clean("export-panel-long-path");

    // 6. Files panel delete dialog with long path.
    rt.update(|s, _| {
        let doc_id = s
            .windows
            .get(MAIN_WINDOW_KEY)
            .unwrap()
            .pane
            .tabs()
            .active()
            .unwrap();
        let doc_path = s.workspace.document_path(doc_id).unwrap().clone();
        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.sub.export_panel.close();
        w.sub.files_panel.start_delete(doc_path);
    });
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    audit_runtime(&rt).assert_clean("files-panel-dialog-long-path");

    // 7. Inline Agent Review (both Inline and Split modes) with long unbreakable URL diff.
    rt.update(|s, tx| {
        if let Some(w) = s.windows.get_mut(MAIN_WINDOW_KEY) {
            w.sub.files_panel.close_dialog();
        }
        let read = s
            .workspace
            .mcp_mut()
            .execute_command(
                "antigravity",
                "doc_read",
                serde_json::json!({ "path": LONG_REL_DOC }),
                None,
            )
            .unwrap();
        let rev = read["revision"].as_u64().unwrap();
        let text = read["text"].as_str().unwrap();
        let start = text.find(LONG_LINE_BEFORE).unwrap();
        let end = start + LONG_LINE_BEFORE.len();
        let replacement = format!(
            "已更新为 {LONG_PATH} 与 https://example.com/extremely/long/unbreakable/review/diff/endpoint/without/spaces/v2.html"
        );
        let out = s
            .workspace
            .mcp_mut()
            .execute_command(
                "antigravity",
                "doc_apply_edits",
                serde_json::json!({
                    "path": LONG_REL_DOC,
                    "expected_revision": rev,
                    "edits": [{"range": {"start": start, "end": end}, "replacement": replacement}]
                }),
                Some(pica_mcp::WriteMode::InlineReview),
            )
            .unwrap();
        assert_eq!(out["inline_review"], true);
        crate::workbench_host::drain_live_workspace_effects(s, MAIN_WINDOW_KEY, tx);
        crate::workbench_host::inline_review_set_mode_and_center(
            s,
            MAIN_WINDOW_KEY,
            crate::agent_inline_review::InlineDiffViewMode::Inline,
            tx,
        );
    });
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    audit_runtime(&rt).assert_clean("inline-review-inline-long-path");

    rt.update(|s, tx| {
        crate::workbench_host::inline_review_set_mode_and_center(
            s,
            MAIN_WINDOW_KEY,
            crate::agent_inline_review::InlineDiffViewMode::Split,
            tx,
        );
    });
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    audit_runtime(&rt).assert_clean("inline-review-split-long-path");

    // 8. Top-of-document Save & Format floating micro-toast audit.
    rt.update(|s, tx| {
        crate::workbench_host::format_active_document_with_feedback(s, MAIN_WINDOW_KEY, tx);
    });
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    audit_runtime(&rt).assert_clean("doc-action-toast-format");

    // 9. Narrow viewport stress check (900x680) with Toast visible.
    let (_dir2, state2) = make_audit_workspace(&[(LONG_REL_DOC, &long_md)], LONG_REL_DOC, |_| {});
    let mut rt_narrow = boot_strict(state2, (900.0, 680.0), false);
    rt_narrow.update(|s, tx| {
        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.sub
            .toasts
            .push_info(format!("Saved backup to {LONG_PATH}"), tx.clock(), Some(tx));
    });
    rt_narrow.settle_all();
    rt_narrow.frame(1.0 / 60.0);
    audit_runtime(&rt_narrow).assert_clean("narrow-viewport-toast-long-path");
}

#[test]
fn audit_launcher_quick_note_move_modal_drill_down_breadcrumb_and_quick_open_preview() {
    let ws_a = TempDir::new().unwrap();
    fs::create_dir_all(ws_a.path().join("10-计算机系统导论/子目录")).unwrap();
    fs::write(
        ws_a.path().join("10-计算机系统导论/01-非常长标题的计算机体系结构与总线协议导论.md"),
        "# 非常长标题的计算机体系结构与总线协议导论\n\n## 寄存器与调用约定\n\n正文预览第一行：这里是一段用于测试两栏 Quick Open 预览与面包屑切换的中文正文。\n",
    )
    .unwrap();
    fs::write(
        ws_a.path().join("10-计算机系统导论/02-汇编.md"),
        "# 汇编语言基础\n\n## 寻址方式\n\n寄存器间接寻址说明。\n",
    )
    .unwrap();

    // 1. Workspace Launcher with long paths + pinned workspace + recent single files.
    let mut welcome = WorkbenchState::open_welcome_for_tests().unwrap();
    {
        let w = welcome.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.sub
            .session_persistence
            .record_recent(ws_a.path().to_path_buf(), pica_settings::RecentKind::Folder);
        w.sub
            .session_persistence
            .toggle_pinned_workspace(ws_a.path().to_path_buf());
        w.sub.session_persistence.record_recent(
            ws_a.path()
                .join("10-计算机系统导论/01-非常长标题的计算机体系结构与总线协议导论.md"),
            pica_settings::RecentKind::File,
        );
    }
    let rt_launcher = boot_strict(welcome, (1280.0, 820.0), false);
    audit_runtime(&rt_launcher).assert_clean("workspace-launcher-light");

    // 2. Empty Workspace Stage + Drill-Down Files Sidebar (dark theme).
    let ws_state = WorkbenchState::open_for_tests(ws_a.path()).unwrap();
    let mut rt_ws = boot_strict(ws_state, (1280.0, 820.0), true);
    audit_runtime(&rt_ws).assert_clean("empty-workspace-stage-drill-down-dark");

    // 3. Drill into subfolder, open note, open Breadcrumb Sibling Popover.
    rt_ws.click("files-row-10-计算机系统导论");
    rt_ws.settle_all();
    rt_ws.frame(1.0 / 60.0);
    audit_runtime(&rt_ws).assert_clean("files-drill-down-subfolder-dark");

    rt_ws.update(|s, tx| {
        let _ = crate::workbench_host::open_workspace_path(
            s,
            MAIN_WINDOW_KEY,
            "10-计算机系统导论/01-非常长标题的计算机体系结构与总线协议导论.md",
            false,
            tx,
        );
    });
    rt_ws.settle_all();
    rt_ws.frame(1.0 / 60.0);
    rt_ws.click("location-siblings-trigger");
    rt_ws.settle_all();
    rt_ws.frame(1.0 / 60.0);
    audit_runtime(&rt_ws).assert_clean("breadcrumb-sibling-popover-dark");

    // Dismiss sibling popover and open two-column Quick Open with live preview pane.
    rt_ws.update(|s, tx| {
        s.windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .location_siblings = None;
        crate::workbench_host::dispatch_command_effect(
            s,
            MAIN_WINDOW_KEY,
            crate::commands::CommandEffect::QuickOpen,
            tx,
        );
    });
    for _ in 0..8 {
        rt_ws.frame(0.05);
    }
    audit_runtime(&rt_ws).assert_clean("quick-open-two-column-preview-dark");

    // 4. Quick Note + Move-to-Workspace Modal.
    let inbox_dir = TempDir::new().unwrap();
    let qn_state = WorkbenchState::open_quick_note_for_tests(inbox_dir.path()).unwrap();
    let mut rt_qn = boot_strict(qn_state, (1280.0, 820.0), false);
    rt_qn
        .state
        .insert_text("# 随手记迁移测试标题\n\n测试正文内容。\n");
    rt_qn.update(|s, tx| {
        s.windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .session_persistence
            .record_recent(ws_a.path().to_path_buf(), pica_settings::RecentKind::Folder);
        crate::workbench_host::open_move_to_workspace_modal(s, MAIN_WINDOW_KEY, tx);
    });
    rt_qn.settle_all();
    rt_qn.frame(1.0 / 60.0);
    audit_runtime(&rt_qn).assert_clean("quick-note-move-to-workspace-modal");
}

#[test]
fn audit_instant_math_popover_bellman_fit_page_margins_image_resize_and_style_studio_sidebar() {
    let md = "\
# 强化学习与贝尔曼期望方程

负责学习与决策的主体称为**智能体**（Agent），外部一切事物合称为**环境**（Environment）。

利用回报的递推关系 $G_t = R_{t+1} + \\gamma G_{t+1}$ ，把 $v_\\pi(s)$ 展开一步，就能得到当前状态价值与所有可能后继状态价值之间的自治方程—— $v_\\pi$ 的**贝尔曼期望方程**（Bellman Expectation Equation）：

$$
\\begin{aligned}
v_\\pi(s) &\\doteq \\mathbb{E}_\\pi[G_t \\mid S_t = s] \\\\
&= \\mathbb{E}_\\pi[R_{t+1} + \\gamma G_{t+1} \\mid S_t = s] \\\\
&= \\sum_a \\pi(a \\mid s) \\sum_{s', r} p(s', r \\mid s, a) \\Big[ r + \\gamma \\mathbb{E}_\\pi[G_{t+1} \\mid S_{t+1} = s'] \\Big] \\\\
&= \\sum_a \\pi(a \\mid s) \\sum_{s', r} p(s', r \\mid s, a) [r + \\gamma v_\\pi(s')], \\quad \\forall s
\\end{aligned}
$$

![架构示意图](diagram.svg)
";

    let svg_diagram = r##"<svg xmlns="http://www.w3.org/2000/svg" width="320" height="180" viewBox="0 0 320 180">
  <rect width="320" height="180" rx="12" fill="#23324d"/>
  <rect x="24" y="34" width="116" height="112" rx="8" fill="#3a598a"/>
  <rect x="180" y="34" width="116" height="112" rx="8" fill="#4f74ad"/>
  <line x1="140" y1="74" x2="180" y2="74" stroke="#9ec5ff" stroke-width="3"/>
  <line x1="180" y1="108" x2="140" y2="108" stroke="#f0b66d" stroke-width="3"/>
</svg>"##;
    let (_tmp, state) = make_audit_workspace(
        &[("rl.md", md), ("diagram.svg", svg_diagram)],
        "rl.md",
        |_| {},
    );

    let mut rt = boot_strict(state, (1360.0, 1080.0), true);
    settle_math_and_layout(&mut rt);
    // Let `MediaIslandStore` rasterize `diagram.svg` cleanly via the window poll loop.
    for _ in 0..24 {
        std::thread::sleep(std::time::Duration::from_millis(8));
        rt.frame(1.0 / 60.0);
    }
    audit_runtime(&rt).assert_clean("rl-bellman-initial-dark");

    // 1. Caret is initially at offset 0 (outside any `$math$`):
    //    - ZERO `math-live-preview-*` popover may appear!
    //    - All 3 inline formulas (`G_t = ...`, `v_\pi(s)`, `v_\pi`) and the Bellman `$$...$$`
    //      equation must be rendered in-place as `role == "img"`.
    assert!(
        !rt.elements().iter().any(|e| {
            !e.exiting
                && e.key
                    .as_deref()
                    .is_some_and(|k| k.starts_with("math-live-preview-"))
        }),
        "math live preview popover must NEVER trigger when caret is outside a formula"
    );
    let bellman_card = rt
        .elements()
        .into_iter()
        .find(|e| {
            !e.exiting
                && e.role == "img"
                && e.label
                    .as_deref()
                    .is_some_and(|l| l.starts_with("Math formula") && l.contains("aligned"))
        })
        .expect("Bellman display equation card must be mounted");
    let bellman_px = rt
        .elements()
        .into_iter()
        .find(|e| {
            !e.exiting
                && e.key.as_deref() == Some("math-raster-px")
                && e.path.starts_with(&bellman_card.path)
        })
        .expect("Bellman display equation pixels must be mounted");
    let eq_num = rt
        .elements()
        .into_iter()
        .find(|e| {
            !e.exiting
                && e.key
                    .as_deref()
                    .is_some_and(|k| k.starts_with("math-eq-num-"))
        })
        .expect("equation number (1) must be mounted");
    assert!(
        bellman_px.rect[0] >= bellman_card.rect[0]
            && bellman_px.rect[0] + bellman_px.rect[2] <= eq_num.rect[0] + 2.0,
        "Bellman equation pixels {:?} must fit cleanly inside card {:?} to the left of equation tag {:?} without clipping",
        bellman_px.rect,
        bellman_card.rect,
        eq_num.rect
    );

    // 2. Move caret strictly inside `$v_\pi(s)$` (the SECOND inline formula in the paragraph):
    //    - Neighboring `$G_t = R_{t+1} + \gamma G_{t+1}$` MUST remain rendered in-place (`role == "img"`).
    //    - Instant (<1ms) single-token micro-popover `math-live-preview-*-s1` MUST appear immediately
    //      in a single frame without waiting on async workers!
    let target_offset = md.find("v_\\pi(s)").expect("second inline math offset") + 2;
    rt.update(|s, _tx| {
        use crate::state::WindowHost as _;
        let _ = s.route(MAIN_WINDOW_KEY, |w| {
            if let Some(id) = w.active_document()
                && let Some(pane_id) = w.window.active_pane_id(id)
                && let Some(doc_mut) = w.workspace.document_mut(id)
                && let Some(pane) = doc_mut.pane_mut(pane_id)
            {
                pane.set_selections(pica_buffer::SelectionSet::single(
                    pica_buffer::Selection::caret(pica_buffer::BufferOffset::new(target_offset)),
                ));
            }
        });
    });
    rt.frame(1.0 / 60.0);
    audit_runtime(&rt).assert_clean("rl-per-token-instant-math-micro-popover");
    let els_after_caret = rt.elements();
    assert!(
        !els_after_caret.iter().any(|e| {
            !e.exiting
                && e.key
                    .as_deref()
                    .is_some_and(|k| k.contains("math-inline-anchor-") && k.ends_with("-s0"))
        }),
        "neighboring formula $G_t = ...$ in same paragraph must remain unrevealed and rendered in-place via InlineImage"
    );
    let micro_popovers: Vec<_> = els_after_caret
        .iter()
        .filter(|e| {
            !e.exiting
                && e.key
                    .as_deref()
                    .is_some_and(|k| k.starts_with("math-live-preview-"))
        })
        .collect();
    assert_eq!(
        micro_popovers.len(),
        1,
        "exactly one compact micro-popover must anchor beneath the active $v_\\pi(s)$ token"
    );

    // 3. Verify adjustable page margins & max reading width + direct margin drag handles.
    assert!(
        els_after_caret
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("document-margin-drag-left"))
            && els_after_caret
                .iter()
                .any(|e| !e.exiting && e.key.as_deref() == Some("document-margin-drag-right")),
        "left and right page margin drag handles must mount on the document surface"
    );
    let col_before = els_after_caret
        .iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some("document-margin-drag-right"))
        .unwrap()
        .rect[0];
    rt.update(|s, _tx| {
        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.settings_panel.update_typography(|t| {
            t.page_margin = 20.0;
            t.max_line_width = 1120.0;
        });
        assert!(w.settings_panel.save());
    });
    rt.frame(1.0 / 60.0);
    audit_runtime(&rt).assert_clean("rl-widened-reading-column");
    let col_after = rt
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some("document-margin-drag-right"))
        .unwrap()
        .rect[0];
    assert!(
        col_after >= col_before + 20.0,
        "widening max_line_width and shrinking page_margin must expand the reading column ({col_before} -> {col_after})"
    );

    // 4. Verify interactive image resizing (`50%` preset click + Undo roundtrip).
    // Move caret back to offset 0 so the image leaf is rendered in Live mode.
    rt.update(|s, _tx| {
        use crate::state::WindowHost as _;
        let _ = s.route(MAIN_WINDOW_KEY, |w| {
            if let Some(id) = w.active_document()
                && let Some(pane_id) = w.window.active_pane_id(id)
                && let Some(doc_mut) = w.workspace.document_mut(id)
                && let Some(pane) = doc_mut.pane_mut(pane_id)
            {
                pane.set_selections(pica_buffer::SelectionSet::single(
                    pica_buffer::Selection::caret(pica_buffer::BufferOffset::new(0)),
                ));
            }
        });
    });
    rt.frame(1.0 / 60.0);
    let preset_50_key = rt
        .elements()
        .into_iter()
        .find_map(|e| {
            (!e.exiting)
                .then_some(e.key)
                .flatten()
                .filter(|k| k.ends_with("-preset-50"))
        })
        .expect("image 50% size preset button must mount below rendered image");
    rt.click(&preset_50_key);
    rt.frame(1.0 / 60.0);
    audit_runtime(&rt).assert_clean("rl-image-resized-50pct");
    let doc_id = rt.state.active_document().unwrap();
    let text_after_resize = rt
        .state
        .workspace
        .document(doc_id)
        .unwrap()
        .text()
        .to_string();
    assert!(
        text_after_resize.contains("![架构示意图|50%](diagram.svg)"),
        "clicking 50% preset must rewrite Markdown image width spec cleanly, got: {text_after_resize}"
    );
    rt.update(|s, _tx| {
        use crate::state::WindowHost as _;
        let _ = s.route(MAIN_WINDOW_KEY, |w| {
            if let Some(id) = w.active_document()
                && let Some(pane_id) = w.window.active_pane_id(id)
                && let Some(doc_mut) = w.workspace.document_mut(id)
            {
                let _ = doc_mut.undo(Some(pane_id));
            }
        });
    });
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state
            .workspace
            .document(doc_id)
            .unwrap()
            .text()
            .to_string()
            .contains("![架构示意图](diagram.svg)"),
        "image resize must undo cleanly in one step"
    );

    // 5. Verify Docked Workbench Style Studio Sidebar + Complete 15-Module Live Document Showcase.
    rt.click(crate::workbench_chrome::ACTIVITY_STYLE_STUDIO_KEY);
    rt.frame(1.0 / 60.0);
    audit_runtime(&rt).assert_clean("workbench-style-studio-sidebar-with-note");
    assert!(
        rt.elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("style-studio-workbench-sidebar")),
        "clicking activity-style-studio must open docked right-side Style Studio sidebar"
    );
    rt.click("style-studio-stage-sample");
    rt.frame(1.0 / 60.0);
    audit_runtime(&rt).assert_clean("workbench-style-studio-full-showcase-stage");
    assert!(
        rt.elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("style-studio-full-document")),
        "switching Style Studio stage to Sample Document must render complete 15-module showcase"
    );
    rt.click("style-doc-callout");
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state
            .windows
            .get(MAIN_WINDOW_KEY)
            .unwrap()
            .settings_panel
            .selected_syntax_target(),
        crate::style_customizer::SyntaxStyleTarget::Callout,
        "clicking Callout module in full showcase document must focus Callout in sidebar inspector"
    );
    rt.click("style-studio-preview-btn");
    rt.frame(1.0 / 60.0);
    audit_runtime(&rt).assert_clean("workbench-style-studio-after-preview-click");
}

#[test]
fn audit_compact_keyboard_launcher_dark_light_and_narrow() {
    let ws_a = TempDir::new().unwrap();
    let ws_missing = ws_a.path().join("vanished-vault");
    let solo = ws_a
        .path()
        .join("01-非常长标题的计算机体系结构与总线协议导论.md");
    fs::write(&solo, "# 导论\n").unwrap();

    let make_welcome = || {
        let mut wstate = WorkbenchState::open_welcome_for_tests().unwrap();
        let w = wstate.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.sub
            .session_persistence
            .record_recent(ws_missing.clone(), pica_settings::RecentKind::Folder);
        w.sub
            .session_persistence
            .record_recent(ws_a.path().to_path_buf(), pica_settings::RecentKind::Folder);
        w.sub
            .session_persistence
            .toggle_pinned_workspace(ws_a.path().to_path_buf());
        w.sub
            .session_persistence
            .record_recent(solo.clone(), pica_settings::RecentKind::File);
        wstate
    };

    // 1. Default compact size (560x480) in Dark mode, stepping keyboard selection down.
    let mut rt_dark = boot_strict(make_welcome(), crate::window::LAUNCHER_WINDOW_SIZE, true);
    audit_runtime(&rt_dark).assert_clean("compact-launcher-560x480-dark-sel0");
    rt_dark.key(rune::KeyEvent::from(rune::Key::Down));
    rt_dark.frame(1.0 / 60.0);
    audit_runtime(&rt_dark).assert_clean("compact-launcher-560x480-dark-sel1");
    rt_dark.key(rune::KeyEvent::from(rune::Key::Down));
    rt_dark.frame(1.0 / 60.0);
    audit_runtime(&rt_dark).assert_clean("compact-launcher-560x480-dark-sel2");

    // 2. Default compact size (560x480) in Light mode.
    let rt_light = boot_strict(make_welcome(), crate::window::LAUNCHER_WINDOW_SIZE, false);
    audit_runtime(&rt_light).assert_clean("compact-launcher-560x480-light");

    // 3. Minimum compact size (460x360) in Dark mode — zero clipping/overflow even with long CJK names.
    let mut rt_narrow = boot_strict(make_welcome(), crate::window::LAUNCHER_MIN_SIZE, true);
    audit_runtime(&rt_narrow).assert_clean("compact-launcher-460x360-narrow-dark");

    // 4. Filtered state & no-match empty state.
    rt_narrow
        .state
        .windows
        .get_mut(MAIN_WINDOW_KEY)
        .unwrap()
        .sub
        .launcher_filter = rune::TextEdit::new("zzzz-no-such-match");
    rt_narrow.invalidate();
    rt_narrow.frame(1.0 / 60.0);
    audit_runtime(&rt_narrow).assert_clean("compact-launcher-460x360-no-matches");
}

#[test]
fn audit_notification_granularity_top_center_bottom_right_and_compact_task_center() {
    let dir = TempDir::new().unwrap();
    fs::write(
        dir.path().join("article.md"),
        "# 排版与通知层级验证\n\n正文内容。\n",
    )
    .unwrap();
    let mut state = WorkbenchState::open_for_tests(dir.path()).unwrap();
    state.open_markdown("article.md").unwrap();
    let mut rt = boot_strict(state, (1280.0, 820.0), true);

    // 1. Export completion (instant/completed result) MUST mount at screen Top-Center
    //    (with inline Reveal action), NOT cluttering the bottom-right corner.
    rt.update(|s, tx| {
        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.sub.toasts.push_with_action(
            crate::status_chrome::ToastSeverity::Success,
            "已导出 article.html",
            None,
            crate::status_chrome::TaskActionPayload::reveal(std::path::PathBuf::from(
                "/tmp/article.html",
            )),
            tx.clock(),
            Some(tx),
        );
    });
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    audit_runtime(&rt).assert_clean("top-center-export-toast-dark");

    let top_toast_el = rt
        .elements()
        .into_iter()
        .find(|e| {
            !e.exiting && e.key.as_deref() == Some(crate::status_chrome::TOP_CENTER_TOAST_KEY)
        })
        .expect("export completion toast must render in top-center slot");
    assert!(
        top_toast_el.rect[1] < 100.0,
        "export completion toast must be pinned near top of window, got y={}",
        top_toast_el.rect[1]
    );
    let center_x = top_toast_el.rect[0] + top_toast_el.rect[2] * 0.5;
    assert!(
        (center_x - 640.0).abs() < 40.0,
        "export completion toast must be horizontally centered around x=640, got center_x={center_x}"
    );
    assert!(
        rt.elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("toast-inline-action")),
        "top-center export toast must include compact inline Reveal action"
    );

    // 2. Active long-running tasks appear in Bottom-Right with live progress bar + Actor pill,
    //    and disappear the instant Task Center popover opens (Single Source of Truth).
    let mut ids = None;
    rt.update(|s, tx| {
        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.sub.toasts.dismiss_all(tx.clock(), Some(tx));
        let t_media = w.sub.tasks.begin_with_actor(
            pica_workbench::tasks::TaskKind::Import,
            pica_workbench::tasks::Scope::Workspace,
            pica_workbench::tasks::TaskActor::Media,
            "媒体收纳与去重",
        );
        let t_media = w
            .sub
            .tasks
            .enter(
                t_media,
                pica_workbench::tasks::Phase::Running,
                crate::status_chrome::TaskProgress::Count {
                    label: "tasks.import_files",
                    done: 18,
                    total: 42,
                },
                Some(Box::new(|| {})),
            )
            .unwrap();
        let t_export = w.sub.tasks.begin_with_actor(
            pica_workbench::tasks::TaskKind::Export,
            pica_workbench::tasks::Scope::Workspace,
            pica_workbench::tasks::TaskActor::Exporter,
            "导出 article.pdf",
        );
        let t_export = w
            .sub
            .tasks
            .enter(
                t_export,
                pica_workbench::tasks::Phase::Running,
                crate::status_chrome::TaskProgress::Stage {
                    label: "menu.export",
                    step: 2,
                    total: 4,
                    status: "Typst 编译中".to_owned(),
                },
                Some(Box::new(|| {})),
            )
            .unwrap();
        let t_agent = w.sub.tasks.record_completed_with_actor(
            pica_workbench::tasks::TaskKind::Agent,
            pica_workbench::tasks::Scope::Workspace,
            pica_workbench::tasks::TaskActor::Agent(Some("antigravity".to_owned())),
            "修改 article.md",
            pica_workbench::tasks::Completion::Succeeded,
            "共 3 处变更",
            Vec::new(),
            [crate::status_chrome::TaskActionPayload::open_review()],
            true,
        );
        let t_fmt = w.sub.tasks.record_completed_with_actor(
            pica_workbench::tasks::TaskKind::Format,
            pica_workbench::tasks::Scope::Workspace,
            pica_workbench::tasks::TaskActor::Formatter,
            "格式化 article.md",
            pica_workbench::tasks::Completion::Succeeded,
            "",
            Vec::new(),
            Vec::new(),
            false,
        );
        let t_core = w.sub.tasks.record_completed_with_actor(
            pica_workbench::tasks::TaskKind::Check,
            pica_workbench::tasks::Scope::Workspace,
            pica_workbench::tasks::TaskActor::Core,
            "工作区健康检查",
            pica_workbench::tasks::Completion::Succeeded,
            "",
            Vec::new(),
            Vec::new(),
            false,
        );
        ids = Some((t_media.id, t_export.id, t_agent.id, t_fmt.id, t_core.id));
    });
    let (media_id, export_id, agent_id, fmt_id, core_id) = ids.unwrap();
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    audit_runtime(&rt).assert_clean("bottom-right-live-long-tasks-dark");

    let live_card = rt
        .elements()
        .into_iter()
        .find(|e| {
            !e.exiting
                && e.key.as_deref() == Some(format!("live-task-card-{}", media_id.0).as_str())
        })
        .expect("running long task must render bottom-right live progress card");
    assert!(
        live_card.rect[1] > 500.0 && live_card.rect[0] > 800.0,
        "live task card must sit in bottom-right corner, got rect={:?}",
        live_card.rect
    );

    // 3. Open Task Center -> bottom-right live progress cards hide (Single Source of Truth),
    //    all 5 compact rows display explicit actor badges and stay tight in height.
    rt.update(|s, _| {
        s.windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .tasks
            .set_open(true);
    });
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    audit_runtime(&rt).assert_clean("compact-actor-task-center-dark");

    assert!(
        !rt.elements().iter().any(|e| !e.exiting
            && e.key
                .as_deref()
                .is_some_and(|k| k.starts_with("live-task-card-"))),
        "bottom-right floating progress cards must hide while Task Center popover is open"
    );
    for id in [media_id, export_id, agent_id, fmt_id, core_id] {
        let actor_key = format!("task-actor-{}", id.0);
        assert!(
            rt.elements()
                .iter()
                .any(|e| !e.exiting && e.key.as_deref() == Some(actor_key.as_str())),
            "Task Center row {} must display explicit actor pill ({actor_key})",
            id.0
        );
    }
    let fmt_row = rt
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some(format!("task-row-{}", fmt_id.0).as_str()))
        .expect("formatter task row present");
    assert!(
        fmt_row.rect[3] <= 42.0,
        "compact completed task row must stay tight (<= 42px), got height={:.1}px",
        fmt_row.rect[3]
    );

    // 4. Bottom-right error alert stays at bottom-right even while top-center shows Save flash.
    rt.update(|s, tx| {
        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.sub.tasks.set_open(false);
        w.sub
            .toasts
            .push_error("导出失败：未检测到 Typst", tx.clock(), Some(tx));
    });
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    audit_runtime(&rt).assert_clean("bottom-right-error-plus-live-progress-dark");
    let err_toast = rt
        .elements()
        .into_iter()
        .find(|e| {
            !e.exiting
                && e.role == "alert"
                && e.key.as_deref().is_some_and(|k| k.starts_with("toast-"))
        })
        .expect("error alert toast must render in bottom-right region");
    assert!(
        err_toast.rect[1] > 400.0 && err_toast.rect[0] > 800.0,
        "error alert toast must sit in bottom-right region, got rect={:?}",
        err_toast.rect
    );
}

#[test]
fn audit_custom_syntax_inline_and_blocks_light_dark_and_narrow() {
    let syntax_toml = r##"
[[inline]]
id = "focus-tag"
name = "重点标记"
start = "@@"
end = "@@"
color = "#B45309"
background = "#FEF3C7"
border_radius = 4.0
font_scale = 1.25
icon_prefix = "★ "
bold = true
export = "bold"

[[block]]
id = "fold-block"
name = "折叠详情"
kind = "fenced"
fence_type = "fold"
background = "amber"
border_color = "amber"
border_radius = 8.0
accent_bar_color = "amber"
margin_y = 10.0
padding_x = 16.0
padding_y = 10.0
collapsible = true
default_collapsed = true
export = "html_details"

[[block]]
id = "card-block"
name = "信息卡片"
kind = "fenced"
fence_type = "card"
background = "indigo"
border_color = "indigo"
border_radius = 8.0
accent_bar_color = "indigo"
top_bar = true
margin_y = 10.0
padding_x = 16.0
padding_y = 12.0
max_width = 680.0
export = "titled_section"

[[block]]
id = "columns-block"
name = "双栏对照"
kind = "fenced"
fence_type = "columns"
background = "cyan"
border_color = "cyan"
border_radius = 8.0
top_bar = true
margin_y = 12.0
padding_x = 14.0
padding_y = 12.0
columns = 2
export = "plain_body"
"##;

    let note = r#"# 自定义语法排版验证

段落包含 @@重点标记@@、正常中文混排 @@另一处重点@@，以及受保护的行内代码 `@@代码内不匹配@@` 和公式 $a^2 + b^2 = c^2$。

:::fold 展开详情
折叠块内部正文，包含 @@折叠内重点@@ 与多行说明文本，用于验证展开后零重叠。
:::

:::card 核心架构卡片
自定义排版块带顶部与左侧强调条，保证在浅色、深色和窄窗宽度下零截断、零越界。
:::

:::columns 双栏布局
左侧栏内容包含 @@左栏重点@@，测试多栏宽度平分与自动换行。
---
右侧栏内容测试窄窗自动回落单栏以避免文本裁切。
:::

```markdown
:::fold 代码块内不渲染
@@代码块内不匹配@@
:::
```
"#;

    for (label, size, dark) in [
        ("custom-syntax-light-wide", (1280.0, 860.0), false),
        ("custom-syntax-dark-wide", (1280.0, 860.0), true),
        ("custom-syntax-narrow-light", (640.0, 820.0), false),
        ("custom-syntax-narrow-dark", (640.0, 820.0), true),
    ] {
        let (_tmp, state) = make_audit_workspace(
            &[(".pica-syntax.toml", syntax_toml), ("custom.md", note)],
            "custom.md",
            |_| {},
        );
        let mut rt = boot_strict(state, size, dark);
        // Move caret to heading so all custom inline/block constructs render in Live mode.
        rt.update(|s, _| {
            use crate::state::WindowHost as _;
            let _ = s.route(MAIN_WINDOW_KEY, |w| {
                w.select_buffer_range(
                    pica_buffer::BufferOffset::ZERO..pica_buffer::BufferOffset::ZERO,
                    false,
                );
            });
        });
        rt.settle_all();
        rt.frame(1.0 / 60.0);
        audit_runtime(&rt).assert_clean(label);

        let custom_block_count = rt
            .elements()
            .iter()
            .filter(|e| {
                !e.exiting
                    && e.key.as_deref().is_some_and(|k| {
                        k.starts_with("custom-syntax-card-")
                            && !k.contains("-header-")
                            && !k.contains("-edit-")
                            && !k.contains("-col")
                    })
            })
            .count();
        assert!(
            custom_block_count >= 3,
            "{label}: expected >= 3 rendered custom block cards, found {custom_block_count}"
        );

        // Toggle the collapsible fold block open and re-audit.
        rt.update(|s, _| {
            let doc_id = s
                .windows
                .get(MAIN_WINDOW_KEY)
                .and_then(|w| w.active_document_id())
                .unwrap();
            let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
            w.sub.toggled_custom_blocks.insert((doc_id, 4));
        });
        rt.settle_all();
        rt.frame(1.0 / 60.0);
        audit_runtime(&rt).assert_clean(&format!("{label}-fold-expanded"));

        // Switch to Raw Source mode and verify lossless source preservation + clean layout.
        rt.update(|s, _| {
            use crate::state::WindowHost as _;
            let _ = s.route(MAIN_WINDOW_KEY, |w| {
                w.set_projection(pica_editor::ProjectionPolicy::RawSource);
            });
        });
        rt.settle_all();
        rt.frame(1.0 / 60.0);
        audit_runtime(&rt).assert_clean(&format!("{label}-raw-source"));

        let source_text = rt
            .state
            .workspace
            .document(
                rt.state
                    .windows
                    .get(MAIN_WINDOW_KEY)
                    .and_then(|w| w.active_document_id())
                    .unwrap(),
            )
            .unwrap()
            .text()
            .to_string();
        assert!(source_text.contains("@@重点标记@@"));
        assert!(source_text.contains(":::fold 展开详情"));
    }
}

#[test]
fn audit_settings_custom_syntax_panel_and_conflict_blocking() {
    let (_tmp, state) = make_audit_workspace(&[("note.md", "# Hello\n")], "note.md", |_| {});
    let mut rt = boot_strict(state, (1280.0, 860.0), false);
    rt.update(|s, _| {
        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.settings_panel.set_open(true);
        w.settings_panel.set_active_section(Some(
            crate::settings_sections::SettingsSection::CustomSyntax,
        ));
        w.settings_panel.add_custom_inline_preset();
        w.settings_panel.add_custom_block_preset("fold");
        w.settings_panel.select_custom_rule(true, 0);
    });
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    audit_runtime(&rt).assert_clean("settings-custom-syntax-safe-light");

    assert!(
        rt.elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("settings-custom-syntax-checker-safe")),
        "safe checker badge must render"
    );
    assert!(
        rt.elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("settings-custom-syntax-live-preview")),
        "live test preview card must render"
    );

    // Introduce a conflicting `$$...$$` delimiter rule -> checker must flag and block Save!
    let mut saved_conflicting = true;
    rt.update(|s, _| {
        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.settings_panel.select_custom_rule(true, 0);
        w.settings_panel.cs_start_edit().text = "$$".to_owned();
        w.settings_panel.cs_end_edit().text = "$$".to_owned();
        w.settings_panel.apply_selected_custom_rule_edits();
        assert!(!w.settings_panel.custom_syntax_check_report().is_safe());
        saved_conflicting = w.settings_panel.save();
    });
    assert!(
        !saved_conflicting,
        "conflicting rule $$...$$ must be blocked from saving"
    );
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    audit_runtime(&rt).assert_clean("settings-custom-syntax-conflict-light");
    assert!(
        rt.elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some("settings-custom-syntax-conflict-0")),
        "conflict diagnostic must be highlighted in Settings UI"
    );
}

#[test]
fn audit_full_markdown_syntax_kitchen_sink_light_dark_narrow_and_three_projections() {
    let kitchen_sink = concat!(
        "# Markdown 全语法渲染与排版检测\n\n",
        "## 二级标题与混排正文\n\n",
        "正文包含 **中文粗体**、*斜体*、~~删除线~~、==高亮重点==、`inline_code()`、",
        "[链接](https://example.com)、行内公式 $\\alpha + \\beta$ 与 \\(\\gamma^2\\)、",
        "以及单行公式 $$ E = mc^2 $$ 与脚注[^1]。\n\n",
        "- 一级无序列表\n",
        "  - 二级嵌套无序列表\n",
        "    - 三级嵌套无序列表\n",
        "    - \n",
        "  1) 嵌套右括号有序一\n",
        "  2) 嵌套右括号有序二\n",
        "- [x] 已完成任务条目\n",
        "- [ ] 未完成任务条目\n\n",
        "> 外层引用块\n",
        "> > 二层嵌套引用块\n",
        "> > > 三层嵌套引用块\n\n",
        "> [!NOTE]- 默认折叠的 Callout\n",
        "> 折叠正文与嵌套引用\n",
        "> > 内部嵌套引用\n\n",
        "> [!TIP]+ 默认展开的 Callout\n",
        "> $$\n",
        "> \\sum_{k=1}^{n} k = \\frac{n(n+1)}{2} \\tag{1}\n",
        "> $$\n\n",
        "> ---\n\n",
        "\\[\n",
        "\\int_0^\\infty e^{-x^2}\\,dx = \\frac{\\sqrt{\\pi}}{2}\n",
        "\\]\n\n",
        "| 功能模块 | 状态 | 数学测试 |\n",
        "| :--- | :---: | ---: |\n",
        "| 无序嵌套列表 | 正常 | $O(n)$ |\n",
        "| 嵌套引用块 | 正常 | \\(a^2+b^2\\) |\n\n",
        "```rust\n",
        "fn greet() {\n",
        "    println!(\"你好 Pica 🦀\");\n",
        "}\n",
        "```\n\n",
        "[^1]: 脚注定义正文，含中文与 Emoji 🙂。\n",
    );

    for (label, dark, viewport) in [
        ("md-kitchen-sink-light-wide", false, (1280.0, 860.0)),
        ("md-kitchen-sink-dark-wide", true, (1280.0, 860.0)),
        ("md-kitchen-sink-light-narrow", false, (680.0, 820.0)),
    ] {
        let (_tmp, state) =
            make_audit_workspace(&[("kitchen.md", kitchen_sink)], "kitchen.md", |s| {
                s.appearance.theme = if dark {
                    pica_settings::ThemeSetting::Dark
                } else {
                    pica_settings::ThemeSetting::Light
                };
            });
        let mut rt = boot_strict(state, viewport, dark);
        rt.settle_all();
        rt.frame(1.0 / 60.0);
        audit_runtime(&rt).assert_clean(&format!("{label}-live"));

        // Switch to Reading mode and verify clean geometry.
        rt.update(|s, _| {
            let _ = s.set_projection(pica_editor::ProjectionPolicy::Reading);
        });
        rt.settle_all();
        rt.frame(1.0 / 60.0);
        audit_runtime(&rt).assert_clean(&format!("{label}-reading"));

        // Switch to Raw Source mode and verify clean geometry.
        rt.update(|s, _| {
            let _ = s.set_projection(pica_editor::ProjectionPolicy::RawSource);
        });
        rt.settle_all();
        rt.frame(1.0 / 60.0);
        audit_runtime(&rt).assert_clean(&format!("{label}-raw"));
    }
}

#[test]
fn issue_500_css_margin_collapse_matches_standard_and_virtual_paths_and_zero_backdrop_blur() {
    let prefix = concat!(
        "# Heading One\n\n",
        "## Heading Two\n\n",
        "> A block quote for margin collapse verification.\n\n",
        "```rust\nlet x = 42;\n```\n\n",
        "Closing paragraph.\n",
    );
    let mut long_doc = String::from(prefix);
    for i in 0..75 {
        long_doc.push_str(&format!("\nVirtual padding paragraph {i}.\n"));
    }

    let measure_reading_gaps = |src: &str, name: &str| -> (f32, f32, usize) {
        let (_tmp, state) = make_audit_workspace(&[(name, src)], name, |_| {});
        let mut rt = boot_strict(state, (1180.0, 820.0), true);
        rt.update(|s, _| {
            let _ = s.set_projection(pica_editor::ProjectionPolicy::Reading);
        });
        rt.settle_all();
        rt.frame(1.0 / 60.0);
        audit_runtime(&rt).assert_clean(name);

        let elems = rt.elements();
        let blur_count = elems.iter().filter(|e| e.backdrop_blur > 0.0).count();
        let rect_of = |key: &str| -> [f32; 4] {
            elems
                .iter()
                .find(|e| e.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("missing element {key} in {name}"))
                .rect
        };
        let h1 = rect_of("leaf-b0-0");
        let h2 = rect_of("leaf-b2-0");
        let quote = rect_of("leaf-b4-0");
        let code = rect_of("leaf-b6-0");
        let h1_to_h2 = h2[1] - (h1[1] + h1[3]);
        let quote_to_code = code[1] - (quote[1] + quote[3]);
        (h1_to_h2, quote_to_code, blur_count)
    };

    let (std_h1_h2, std_q_c, std_blurs) = measure_reading_gaps(prefix, "short.md");
    let (virt_h1_h2, virt_q_c, virt_blurs) = measure_reading_gaps(&long_doc, "long.md");

    assert_eq!(
        std_blurs, 0,
        "standard workbench scene must carry zero persistent backdrop_blur surfaces"
    );
    assert_eq!(
        virt_blurs, 0,
        "virtualized workbench scene must carry zero persistent backdrop_blur surfaces"
    );
    assert!(
        (std_h1_h2 - virt_h1_h2).abs() <= 0.5,
        "H1->H2 collapsed spacing must match across standard ({std_h1_h2}) and virtual ({virt_h1_h2}) paths"
    );
    assert!(
        (std_q_c - virt_q_c).abs() <= 0.5,
        "Quote->Code collapsed spacing must match across standard ({std_q_c}) and virtual ({virt_q_c}) paths"
    );

    let sheet = crate::layout_engine::DocumentStyleSheet::resolve(
        crate::theme::WorkbenchTheme::new(true),
        &pica_settings::TypographySettings::default(),
        &pica_settings::SyntaxStylesSettings::default(),
    );
    assert!(
        std_h1_h2 < sheet.h1.margin_bottom + sheet.h2.margin_top - 1.0,
        "H1->H2 gap ({std_h1_h2}) must be collapsed below uncollapsed sum ({})",
        sheet.h1.margin_bottom + sheet.h2.margin_top
    );
}

#[test]
fn issue_522_block_math_live_preview_overlay_no_width_collapse_and_single_border() {
    let md = concat!(
        "# UCB Action Selection\n\n",
        "$$\n",
        "A_t \\doteq \\arg\\max_a \\left[ Q_t(a) + c \\sqrt{\\frac{\\ln t}{N_t(a)}} \\right]\n",
        "$$\n\n",
        "Below the formula is body prose that must never bleed through the floating preview card.\n\n",
        "$$\n",
        "v_*(s) = \\max_a \\sum_{s', r} p(s', r \\mid s, a) \\left[ r + \\gamma v_*(s') \\right] \\tag{2.7}\n",
        "$$\n\n",
        "$$\n",
        "\\mathcal{L}(\\theta) = \\mathbb{E}_{(s,a,r,s')\\sim\\mathcal{D}} \\left[ \\left( r + \\gamma \\max_{a'} Q_{\\bar{\\theta}}(s', a') - Q_\\theta(s, a) \\right)^2 + \\lambda_1 \\|\\theta\\|_2^2 + \\lambda_2 \\sum_{k=1}^{K} \\alpha_k \\log \\pi_\\theta(a_k \\mid s_k) + \\lambda_3 \\sum_{m=1}^{M} \\beta_m \\left( V_\\phi(s_m) - \\hat{R}_m \\right)^2 \\right]\n",
        "$$\n\n",
        "$$\n",
        "\\frac{\\broken_unclosed{\n",
        "$$\n",
    );

    let place_caret = |rt: &mut Runtime<WorkbenchState>, needle: &str| {
        let doc_id = rt.state.active_document().unwrap();
        let src = rt.state.document_text(doc_id).unwrap();
        let off = src
            .find(needle)
            .unwrap_or_else(|| panic!("missing needle {needle:?} in document"));
        rt.update(|s, _| {
            use crate::state::WindowHost as _;
            s.route(MAIN_WINDOW_KEY, |w| {
                w.select_buffer_range(
                    pica_buffer::BufferOffset::new(off)..pica_buffer::BufferOffset::new(off),
                    false,
                );
            });
        });
        rt.frame(1.0 / 60.0);
    };

    for dark in [true, false] {
        let mode_name = if dark { "dark" } else { "light" };
        let (_tmp, state) = make_audit_workspace(&[("ucb.md", md)], "ucb.md", |_| {});
        let mut rt = boot_strict(state, (1240.0, 900.0), dark);
        settle_math_and_layout(&mut rt);

        // 1. Auto-numbered UCB formula `$$ ... $$` -> `(1)`.
        place_caret(&mut rt, r"\sqrt{\frac{\ln t}{N_t(a)}}");
        audit_runtime(&rt).assert_clean(&format!("issue-522-ucb-preview-{mode_name}"));
        let els = rt.elements();
        let card = els
            .iter()
            .find(|e| {
                !e.exiting
                    && e.key
                        .as_deref()
                        .is_some_and(|k| k.starts_with("math-live-preview-b"))
            })
            .expect("math-live-preview-b* overlay must mount when caret enters $$ block");
        let card_rect = AuditRect::from_raw(card.rect);
        assert!(
            card.fill.a >= 0.99 && card.border_color.is_some() && card.backdrop_blur == 0.0,
            "preview card must be a single opaque solid surface without backdrop blur: fill={:?}, border={:?}, blur={}",
            card.fill,
            card.border_color,
            card.backdrop_blur
        );

        let inner_img = els
            .iter()
            .find(|e| !e.exiting && e.role == "img" && e.path.starts_with(&card.path))
            .expect("inner role=img container must mount inside math-live-preview-b*");
        assert!(
            inner_img.border_color.is_none() && inner_img.fill.a <= 0.01,
            "floating preview inner container must not paint a duplicate nested border or fill: fill={:?}, border={:?}",
            inner_img.fill,
            inner_img.border_color
        );

        let raster = els
            .iter()
            .find(|e| {
                !e.exiting
                    && e.key.as_deref() == Some("math-raster-px")
                    && e.path.starts_with(&card.path)
            })
            .expect("math-raster-px must mount inside math-live-preview-b*");
        let raster_rect = AuditRect::from_raw(raster.rect);
        let raster_vis = AuditRect::from_raw(raster.visible);
        assert!(
            raster_rect.w >= 40.0 && raster_rect.h >= 12.0,
            "math-raster-px must have non-collapsed layout size, got {:?}",
            raster.rect
        );
        assert!(
            raster_vis.w >= 40.0 && raster_vis.h >= 12.0 && raster_vis.w >= raster_rect.w - 1.5,
            "math-raster-px must be fully visible (not clipped to 0px by scroll_x), rect={:?}, visible={:?}, card={:?}",
            raster.rect,
            raster.visible,
            card.rect
        );

        let tag = els
            .iter()
            .find(|e| {
                !e.exiting
                    && e.path.starts_with(&card.path)
                    && e.key.as_deref() == Some("math-preview-eq-num")
            })
            .expect("auto-numbered equation tag (1) must mount inside math-live-preview-b*");
        let tag_text = els
            .iter()
            .find(|e| {
                !e.exiting && e.path.starts_with(&tag.path) && e.text.as_deref() == Some("(1)")
            })
            .expect("equation number text '(1)' must render inside math-preview-eq-num");
        let tag_rect = AuditRect::from_raw(tag.rect);
        let tag_text_rect = AuditRect::from_raw(tag_text.rect);
        assert!(
            !raster_rect.overlaps(tag_rect, 0.5)
                && !raster_rect.overlaps(tag_text_rect, 0.5)
                && raster_rect.right() <= tag_rect.x + 0.5,
            "equation number {:?} must sit cleanly to the right of math-raster-px {:?} without overlap",
            tag.rect,
            raster.rect
        );
        assert!(
            !els.iter().any(|e| !e.exiting
                && e.path.starts_with(&card.path)
                && e.key.as_deref() == Some("math-preview-scroll-x")),
            "non-overflowing UCB preview must not wrap formula in unnecessary scroll_x lane"
        );
        assert!(
            card_rect.contains(raster_rect, 1.0) && card_rect.contains(tag_rect, 1.0),
            "both math-raster-px {:?} and equation number {:?} must stay contained inside preview card {:?}",
            raster.rect,
            tag.rect,
            card.rect
        );

        // 2. Explicit `\tag{2.7}` formula.
        place_caret(&mut rt, r"\gamma v_*(s')");
        audit_runtime(&rt).assert_clean(&format!("issue-522-explicit-tag-preview-{mode_name}"));
        let els = rt.elements();
        let card = els
            .iter()
            .find(|e| {
                !e.exiting
                    && e.key
                        .as_deref()
                        .is_some_and(|k| k.starts_with("math-live-preview-b"))
            })
            .expect("explicit-tag math-live-preview-b* must mount");
        let card_rect = AuditRect::from_raw(card.rect);
        let raster = els
            .iter()
            .find(|e| {
                !e.exiting
                    && e.key.as_deref() == Some("math-raster-px")
                    && e.path.starts_with(&card.path)
            })
            .expect("explicit-tag math-raster-px must mount");
        let tag_text = els
            .iter()
            .find(|e| {
                !e.exiting && e.path.starts_with(&card.path) && e.text.as_deref() == Some("(2.7)")
            })
            .expect("explicit tag '(2.7)' must mount inside preview");
        let raster_rect = AuditRect::from_raw(raster.rect);
        let tag_text_rect = AuditRect::from_raw(tag_text.rect);
        assert!(
            raster_rect.w >= 40.0
                && raster.visible[2] >= 40.0
                && !raster_rect.overlaps(tag_text_rect, 0.5)
                && card_rect.contains(raster_rect, 1.0)
                && card_rect.contains(tag_text_rect, 1.0),
            "explicit-tag preview geometry invalid: card={:?}, raster={:?}, vis={:?}, tag={:?}",
            card.rect,
            raster.rect,
            raster.visible,
            tag_text.rect
        );

        // 3. Ultra-wide formula overflowing `max_card_w` uses fixed-width `scroll_x` lane (never 0px).
        place_caret(&mut rt, r"\mathcal{L}(\theta)");
        audit_runtime(&rt).assert_clean(&format!("issue-522-wide-scroll-preview-{mode_name}"));
        let els = rt.elements();
        let card = els
            .iter()
            .find(|e| {
                !e.exiting
                    && e.key
                        .as_deref()
                        .is_some_and(|k| k.starts_with("math-live-preview-b"))
            })
            .expect("wide math-live-preview-b* must mount");
        let card_rect = AuditRect::from_raw(card.rect);
        let raster = els
            .iter()
            .find(|e| {
                !e.exiting
                    && e.key.as_deref() == Some("math-raster-px")
                    && e.path.starts_with(&card.path)
            })
            .expect("wide math-raster-px must mount");
        let tag = els
            .iter()
            .find(|e| {
                !e.exiting
                    && e.path.starts_with(&card.path)
                    && e.key.as_deref() == Some("math-preview-eq-num")
            })
            .expect("wide formula tag (2) must mount");
        let scroll_lane = els
            .iter()
            .find(|e| {
                !e.exiting
                    && e.path.starts_with(&card.path)
                    && e.key.as_deref() == Some("math-preview-scroll-x")
            })
            .expect("overflowing wide formula must mount fixed-width math-preview-scroll-x lane");
        assert!(
            scroll_lane.scroll_axes[0] && scroll_lane.rect[2] >= 200.0,
            "wide formula scroll lane must be horizontally scrollable with non-collapsed width, got rect={:?}, axes={:?}",
            scroll_lane.rect,
            scroll_lane.scroll_axes
        );
        let tag_rect = AuditRect::from_raw(tag.rect);
        assert!(
            card_rect.w <= 641.0,
            "wide preview card must stay clamped to max preview width, got {:?}",
            card.rect
        );
        assert!(
            raster.rect[2] >= 200.0 && raster.visible[2] >= 200.0 && raster.visible[3] >= 12.0,
            "wide formula must remain visibly wide inside fixed scroll lane, rect={:?}, visible={:?}",
            raster.rect,
            raster.visible
        );
        assert!(
            AuditRect::from_raw(raster.visible).right() <= tag_rect.x + 1.0
                && card_rect.contains(tag_rect, 1.0),
            "clipped wide formula {:?} must not overlap equation tag {:?} inside card {:?}",
            raster.visible,
            tag.rect,
            card.rect
        );

        // 4. Syntax error formula (`Slot::Failed`) keeps readable non-zero width and single border.
        place_caret(&mut rt, r"\broken_unclosed{");
        audit_runtime(&rt).assert_clean(&format!("issue-522-failed-preview-{mode_name}"));
        let els = rt.elements();
        let card = els
            .iter()
            .find(|e| {
                !e.exiting
                    && e.key
                        .as_deref()
                        .is_some_and(|k| k.starts_with("math-live-preview-b"))
            })
            .expect("failed math-live-preview-b* must mount");
        let err_region = els
            .iter()
            .find(|e| !e.exiting && e.role == "region" && e.path.starts_with(&card.path))
            .expect("error region must mount inside failed preview");
        assert!(
            card.rect[2] >= 180.0 && card.rect[3] >= 36.0,
            "failed math preview must maintain readable non-zero box, got {:?}",
            card.rect
        );
        assert!(
            err_region.border_color.is_none() && err_region.fill.a <= 0.01,
            "failed floating preview must not paint a duplicate nested border or fill: fill={:?}, border={:?}",
            err_region.fill,
            err_region.border_color
        );
    }
}
