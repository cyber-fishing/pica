//! Automated UI Layout, Scroll, Dialog, Ergonomics & Hierarchy Auditor.
//!
//! Operates directly on real laid-out `rune::Runtime<WorkbenchState>` frames
//! (`rt.elements()`, Parley text boxes, Taffy flex/grid boxes, `PaintKeep` strict
//! self-checks, and `live_only` stale-view checks).
//!
//! # Audit Pillar Catalog (see `docs/ui-audit.zh-CN.md`)
//! - **G1–G12 (`checks.rs`)**: Finite geometry, chrome partition, single source of
//!   truth, tab strip, split panes, document flow, tables, math boxes, outline,
//!   settings/syntax studio, card & universal box-text containment.
//! - **S1–S5 (`scroll_and_dialog.rs`)**: Universal scroll-viewport clipping &
//!   anti-bleed (`S1`), anti-vertical-center & scroll-origin top-cut (`S2`),
//!   overflowing-scroll scrollbar presence (`S3`), dialog viewport/containment &
//!   sibling-pane disjointness (`S4`), and scroll-pane sibling bleed (`S5`).
//! - **E1–E5 (`ergonomics.rs`)**: Reading-column anti-squeeze (`E1`), floating
//!   rich-block editor quality (`E2`: line numbers, scrollbars, zero dead void,
//!   pane disjointness), active code-block ergonomics (`E3`), `#583` design-system
//!   prohibitions (`E4`), and Live rich-object toolbar & image-lock contracts (`E5`).
//! - **H1–H6 (`hierarchy.rs`)**: Single primary stage (`H1`), single-layer modal /
//!   popover exclusivity (`H2`), chrome/header/action-bar control integrity (`H3`),
//!   zero duplicate interactive keys (`H4`), bounded Escape peel (`H5`), and A11y
//!   naming + non-collapsed hit targets (`H6`).
//! - **R1–R7 (`audit_runtime`, `actionability.rs`)**: Rune `PaintKeep` strict
//!   reuse (`R1`), `live_only` stale-view checks (`R2`), panic recovery report
//!   (`R3`), duplicate keys & portal warnings (`R4`), key-stability sibling
//!   shifts (`R5`), horizontal overflow & AccessKit structural audit (`R6`),
//!   and pointer hit-target actionability & modal inertness (`R7`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

pub(crate) mod actionability;
mod checks;
mod control_hygiene;
mod ergonomics;
pub(crate) mod hierarchy;
mod issue_594_tests;
mod issue_596_tests;
mod issue_598_tests;
mod scenarios_document;
mod scenarios_workbench;
mod scroll_and_dialog;
pub(crate) mod transient;

pub(crate) use self::transient::audit_transition_frames;

use std::collections::HashMap;
use std::time::{Duration, Instant};

use rune::{ElementInfo, Runtime};

use crate::state::WorkbenchState;
use crate::test_support::{FRAME_DT, TestRuntime, TestWorkbench};

/// Tolerance in logical points for sub-pixel rounding between Taffy/Parley boxes.
pub(super) const GEO_TOL: f32 = 0.75;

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
    pub checked_scroll_viewports: usize,
    pub checked_dialogs: usize,
}

impl LayoutAuditReport {
    pub(super) fn push(&mut self, check: &'static str, detail: impl Into<String>) {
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
    if let Some(panic_rep) = rt.panic_report() {
        report.push(
            "panic_report",
            format!("Rune runtime captured a panic report: {panic_rep:?}"),
        );
    }
    let dup_keys = rt.duplicate_keys();
    if !dup_keys.is_empty() {
        report.push(
            "duplicate_keys",
            format!(
                "Rune reported {} duplicate sibling key(s): {:?}",
                dup_keys.len(),
                dup_keys
            ),
        );
    }
    let portal_warns = rt.portal_warnings();
    if !portal_warns.is_empty() {
        report.push(
            "portal_warnings",
            format!(
                "Rune reported {} portal warning(s): {:?}",
                portal_warns.len(),
                portal_warns
            ),
        );
    }
    if let Some(key_warns) = rt.key_warnings() {
        for warn in key_warns {
            if warn.contains("unkeyed sibling shift") || warn.contains("duplicate key") {
                report.push("key_warnings", warn.clone());
            }
        }
    }
    for ov in rt.overflow_warnings() {
        // Horizontal-scrolling code blocks, wide tables, zoomed diagrams, and
        // `rune_kit::SplitPane`'s 6px hit-target handle intentionally overhanging
        // its 1px track extend beyond parent bounds by design.
        let intentional_overflow = ov.path.contains("code-scroll")
            || ov.path.contains("code-body")
            || ov.path.contains("mermaid-")
            || ov.path.contains("table-scroll")
            || ov.path.contains("tab-strip")
            || ov.path.contains("rich-editor-source")
            || ov.path.contains("split-handle-anchor");
        if !intentional_overflow {
            report.push(
                "overflow_warning",
                format!("[{:?}] {} ({:.1}pt)", ov.kind, ov.message, ov.overflow_pt),
            );
        }
    }
    let a11y_opts = rune::A11yAuditOptions::new().min_target_size(12.0);
    for issue in rt.a11y_audit_with(&a11y_opts) {
        // Upstream `rune_kit::zoom_pan` builds its internal zoom viewport canvas
        // as a focusable `group` (`*-canvas`); keep auditing all Pica-authored controls.
        let is_upstream_zoom_canvas = issue.rule == rune::A11yAuditRule::FocusRoleMismatch
            && issue.role == "group"
            && issue
                .key
                .as_deref()
                .is_some_and(|k| k.ends_with("-canvas") && k.contains("mermaid"));
        if !is_upstream_zoom_canvas {
            report.push(
                "a11y_audit",
                format!(
                    "[{}] key={:?} role={}: {}",
                    issue.rule, issue.key, issue.role, issue.detail
                ),
            );
        }
    }
    actionability::audit_pointer_actionability(rt, &elements, (vw, vh), &mut report);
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

    checks::audit_finite_and_non_degenerate(&live, &mut report);
    checks::audit_chrome_partition(&live, vp_rect, &mut report);
    checks::audit_single_source_of_truth(&live, &mut report);
    checks::audit_tab_strip(&live, &mut report);
    checks::audit_split_panes(&live, &mut report);
    checks::audit_document_blocks_and_leaves(&live, &by_path, &mut report);
    checks::audit_tables(&live, &mut report);
    checks::audit_table_math_live_previews(&live, &mut report);
    checks::audit_math_boxes(&live, &by_path, &mut report);
    checks::audit_outline_rows(&live, &mut report);
    checks::audit_settings_studio(&live, &mut report);
    checks::audit_card_and_text_containment(&live, &by_path, &mut report);
    checks::audit_universal_text_box_containment(&live, &by_path, vp_rect, &mut report);
    scroll_and_dialog::audit_scroll_and_dialog_integrity(
        elements,
        &live,
        &by_path,
        vp_rect,
        &mut report,
    );
    ergonomics::audit_ui_ergonomics(elements, &live, &by_path, vp_rect, &mut report);
    hierarchy::audit_hierarchy(&live, &by_path, vp_rect, &mut report);

    report
}

pub(super) fn key_of(el: &ElementInfo) -> &str {
    el.key.as_deref().unwrap_or("")
}

pub(super) fn is_descendant_of(child_path: &str, ancestor_path: &str) -> bool {
    child_path
        .strip_prefix(ancestor_path)
        .is_some_and(|rest| rest.starts_with('/'))
}

pub(super) fn parent_path(path: &str) -> Option<&str> {
    path.rsplit_once('/').map(|(p, _)| p)
}

pub(super) fn rect_fmt(r: AuditRect) -> String {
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

pub(super) fn audit_wb(files: &[(&str, &str)], active: &str) -> TestWorkbench {
    TestWorkbench::new()
        .with_files(files)
        .enable_all_plugins()
        .open_markdown(active)
        .live()
}

pub(super) fn boot_audit(
    files: &[(&str, &str)],
    active: &str,
    size: (f32, f32),
    dark: bool,
) -> TestRuntime {
    audit_wb(files, active).boot_strict(size, dark)
}

/// Polls until RaTeX background workers settle and promotes all ready math rasters
/// into the live Rune element tree so the geometric auditor inspects real math boxes.
pub(crate) fn settle_math_and_layout(rt: &mut Runtime<WorkbenchState>) {
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut settled_streak = 0_u8;
    while Instant::now() < deadline {
        let commits_before = rt.stats.commits;
        rt.frame(FRAME_DT);
        let islands_ready = rt.state.app.islands.math.is_settled()
            && rt.state.app.islands.mermaid.is_settled()
            && rt.state.app.islands.highlight.is_settled();
        let bg_tasks_ready = rt.state.windows.values().all(|w| {
            !w.sub.workspace_stats.is_scanning()
                && w.sub.problems.is_settled()
                && w.sub.files_panel.is_note_titles_settled()
                && !w.sub.empty_stage_slot.is_running()
                && !w.sub.location_siblings_titles_slot.is_running()
                && !w.sub.path_probe_slot.is_running()
                && !w.sub.glossary_slot.is_running()
                && w.sub.sidecar.is_settled()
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
    rt.frame(FRAME_DT);
}
