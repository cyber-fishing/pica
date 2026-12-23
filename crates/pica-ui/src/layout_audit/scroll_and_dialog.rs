//! S1–S5 Universal Scroll-Viewport & Dialog Layout Integrity Oracle.
//!
//! Component-agnostic laws enforced on EVERY scroll viewport and EVERY mounted
//! `role == "dialog"` / `"alertdialog"` across the entire application:
//! - **S1 (`scroll_viewport_unclipped` / `scroll_viewport_bleed`)**: every scroll
//!   viewport must clip its content, and no visible descendant paint rect
//!   (`desc.visible`) may escape its enclosing scroll viewport bounds.
//! - **S2 (`scroll_vertical_center_unsafe` / `scroll_top_cut_at_origin`)**:
//!   vertical scroll columns must never center content along the scroll axis
//!   (`FlexDirection::Column` + `FlexJustify::Center`), and at scroll origin (`0`)
//!   no visual content may start above the viewport's top edge (permanently
//!   unreachable content).
//! - **S3 (`overflowing_scroll_missing_scrollbar`)**: every non-textbox vertical
//!   scroll viewport (`>= 72×72pt`, excluding horizontal-only strips) must mount
//!   a Rune Kit scrollbar (`"scroll-bar"` or `role == "scrollbar"`) in its scroll
//!   area unconditionally — regardless of whether current test text/font metrics
//!   happen to overflow vertically on Linux vs Windows/macOS.
//! - **S4 (`dialog_out_of_viewport` / `dialog_descendant_bleed` /
//!   `dialog_pane_overlap` / `dialog_pane_descendant_bleed`)**: every mounted
//!   dialog must stay inside the viewport, contain all visible descendants, and
//!   keep structural sibling panes (and their visible descendants) pairwise
//!   disjoint.
//! - **S5 (`scroll_pane_sibling_bleed`)**: visible descendants of any scroll
//!   viewport (in dialogs, split panes, sidebars, or pages) must never bleed over
//!   a disjoint sibling pane.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashMap;

use rune::{ElementInfo, FlexDirection, FlexJustify};

use super::{AuditRect, LayoutAuditReport, is_descendant_of, key_of, parent_path, rect_fmt};

const SCROLL_TOL: f32 = 2.0;
const OVERFLOW_SCROLLBAR_THRESHOLD: f32 = 12.0;

/// Runs S1–S5 universal scroll-viewport and dialog integrity checks on one settled frame.
pub(super) fn audit_scroll_and_dialog_integrity(
    all: &[ElementInfo],
    live: &[&ElementInfo],
    by_path: &HashMap<&str, &ElementInfo>,
    vp_rect: AuditRect,
    report: &mut LayoutAuditReport,
) {
    audit_scroll_viewports(all, live, by_path, report);
    audit_dialogs(live, by_path, vp_rect, report);
}

fn is_scrollbar_part(el: &ElementInfo) -> bool {
    let k = key_of(el);
    el.role == "scrollbar"
        || matches!(
            k,
            "scroll-bar"
                | "scroll-bar-x"
                | "thumb"
                | "thumb-slot"
                | "press-strip"
                | "press-hover"
                | "arrow-start"
                | "arrow-end"
        )
        || k.ends_with("-scrollbar")
        || el.path.contains("/scroll-bar/")
        || el.path.contains("/scroll-bar-x/")
}

fn is_caret_overlay(el: &ElementInfo) -> bool {
    let k = key_of(el);
    k == crate::view::EDITOR_CARET
        || k == crate::view::EDITOR_CARET_TOP_CAP
        || k == crate::view::EDITOR_CARET_MODALITY
        || k == "editor-caret-slot"
        || el.path.contains("/editor-caret-slot/")
}

fn is_floating_overlay_node(el: &ElementInfo) -> bool {
    let k = key_of(el);
    matches!(el.role, "dialog" | "alertdialog" | "menu" | "tooltip")
        || k.contains("-popover")
        || k.contains("-menu")
        || k.contains("-tooltip")
        || k.starts_with("toast-")
}

fn has_floating_overlay_between(
    desc: &ElementInfo,
    ancestor: &ElementInfo,
    by_path: &HashMap<&str, &ElementInfo>,
) -> bool {
    if is_floating_overlay_node(desc) {
        return true;
    }
    let mut cur = parent_path(&desc.path);
    while let Some(ap) = cur {
        if ap == ancestor.path {
            break;
        }
        if let Some(node) = by_path.get(ap).copied()
            && is_floating_overlay_node(node)
        {
            return true;
        }
        cur = parent_path(ap);
    }
    false
}

fn has_nested_vertical_scroll_between(
    desc: &ElementInfo,
    sv: &ElementInfo,
    by_path: &HashMap<&str, &ElementInfo>,
) -> bool {
    let mut cur = parent_path(&desc.path);
    while let Some(ap) = cur {
        if ap == sv.path {
            break;
        }
        if let Some(node) = by_path.get(ap).copied()
            && node.scroll_axes[1]
        {
            return true;
        }
        cur = parent_path(ap);
    }
    false
}

fn is_horizontal_strip_scroll(sv: &ElementInfo) -> bool {
    let k = key_of(sv);
    k.starts_with("tab-strip")
        || k.starts_with("code-scroll-x-")
        || k.contains("scroll-x")
        || k.starts_with("math-block-")
        || k.starts_with("math-live-preview-")
}

/// S1, S2, S3, and S5 for every live scroll viewport across the entire app.
fn audit_scroll_viewports(
    all: &[ElementInfo],
    live: &[&ElementInfo],
    by_path: &HashMap<&str, &ElementInfo>,
    report: &mut LayoutAuditReport,
) {
    let viewports: Vec<&ElementInfo> = live
        .iter()
        .copied()
        .filter(|e| e.scroll_axes[0] || e.scroll_axes[1])
        .collect();

    for sv in viewports {
        let sr = AuditRect::from_raw(sv.rect);
        if sr.w < 4.0 || sr.h < 4.0 {
            continue;
        }
        report.checked_scroll_viewports += 1;
        let sk = key_of(sv);

        // S1a: Every scroll viewport must clip its children.
        if !sv.clips {
            report.push(
                "scroll_viewport_unclipped",
                format!(
                    "scroll viewport '{}' (path='{}', {}) has clips=false",
                    sk,
                    sv.path,
                    rect_fmt(sr)
                ),
            );
        }

        // S2a: Centering a vertical scroll column along its main scroll axis
        // guarantees unreachable top content whenever children overflow.
        if sv.scroll_axes[1]
            && sr.h >= 24.0
            && let Some(flex) = sv.layout
            && matches!(
                flex.direction,
                FlexDirection::Column | FlexDirection::ColumnReverse
            )
            && matches!(
                flex.justify,
                FlexJustify::Center | FlexJustify::SpaceAround | FlexJustify::SpaceEvenly
            )
        {
            report.push(
                "scroll_vertical_center_unsafe",
                format!(
                    "vertical scroll column '{}' (path='{}', {}) uses justify={:?}, which cuts off \
                     top content above scroll origin when overflowing; use top-aligned flow instead",
                    sk,
                    sv.path,
                    rect_fmt(sr),
                    flex.justify
                ),
            );
        }

        // Identify sibling panes for S5 bleed checks.
        let sibling_panes = collect_disjoint_sibling_panes_for_scroll(sv, live, by_path);

        let mut bleed_reported = 0_usize;
        let mut top_cut_reported = false;
        let mut sibling_bleed_reported = 0_usize;

        for &desc in live {
            if !is_descendant_of(&desc.path, &sv.path)
                || desc.virtual_extent
                || desc.raised
                || desc.moving
                || is_scrollbar_part(desc)
                || is_caret_overlay(desc)
                || has_floating_overlay_between(desc, sv, by_path)
            {
                continue;
            }

            let vis = AuditRect::from_raw(desc.visible);
            // S1b: Painted visible area of every descendant must stay inside `sv.rect`.
            if vis.w > 1.0 && vis.h > 1.0 && !sr.contains(vis, SCROLL_TOL) && bleed_reported < 3 {
                bleed_reported += 1;
                report.push(
                    "scroll_viewport_bleed",
                    format!(
                        "descendant '{}' (role='{}', visible={}) bleeds outside scroll viewport \
                         '{}' {}",
                        key_of(desc),
                        desc.role,
                        rect_fmt(vis),
                        sk,
                        rect_fmt(sr),
                    ),
                );
            }

            // S5: Visible descendant of scroll viewport must never bleed over a disjoint sibling pane.
            if vis.w > 1.0 && vis.h > 1.0 && sibling_bleed_reported < 3 {
                for &(sib, sib_rect) in &sibling_panes {
                    if vis.overlaps(sib_rect, SCROLL_TOL) {
                        let (ox, oy) = vis.overlap_dims(sib_rect);
                        sibling_bleed_reported += 1;
                        report.push(
                            "scroll_pane_sibling_bleed",
                            format!(
                                "descendant '{}' (visible={}) of scroll viewport '{}' bleeds {:.1}x{:.1}px \
                                 into disjoint sibling pane '{}' {}",
                                key_of(desc),
                                rect_fmt(vis),
                                sk,
                                ox,
                                oy,
                                key_of(sib),
                                rect_fmt(sib_rect),
                            ),
                        );
                        break;
                    }
                }
            }

            // S2b: At vertical scroll origin (`scrolled_y == 0`), direct content must never
            // start above the scroll viewport's top edge (permanently unreachable top cut).
            if sv.scroll_axes[1]
                && sr.h >= 24.0
                && !top_cut_reported
                && desc.stuck_xy[1].abs() <= 0.1
                && desc.rect[3] >= 2.0
                && vis.h > 0.5
                && !has_nested_vertical_scroll_between(desc, sv, by_path)
            {
                let offset_y = desc.scrolled[1] - sv.scrolled[1];
                if offset_y.abs() <= 0.5 && desc.rect[1] < sr.y - SCROLL_TOL {
                    top_cut_reported = true;
                    report.push(
                        "scroll_top_cut_at_origin",
                        format!(
                            "at scroll_y=0, descendant '{}' (role='{}', rect={}) starts {:.1}px \
                             above top of vertical scroll viewport '{}' {}",
                            key_of(desc),
                            desc.role,
                            rect_fmt(AuditRect::from_raw(desc.rect)),
                            sr.y - desc.rect[1],
                            sk,
                            rect_fmt(sr),
                        ),
                    );
                }
            }
        }

        // S3: Every Pica-authored non-textbox vertical scroll viewport (>= 72x72pt)
        // must mount a scrollbar unconditionally so missing scrollbars cannot hide
        // behind OS font metrics. Upstream `rune_kit::Dialog` builds its own `*-dialog/body`
        // scroll wrapper without a `ScrollBar` API, so only flag that wrapper if it overflows.
        let is_upstream_dialog_body =
            sk == "body" && parent_path(&sv.path).is_some_and(|p| p.ends_with("-dialog"));
        if sv.scroll_axes[1]
            && sr.w >= 72.0
            && sr.h >= 72.0
            && !matches!(sv.role, "textbox" | "searchbox")
            && !is_horizontal_strip_scroll(sv)
            && !has_attached_vertical_scrollbar(sv, all)
        {
            let content_span = measure_vertical_content_span(sv, all, by_path).unwrap_or(0.0);
            if !is_upstream_dialog_body || content_span > sr.h + OVERFLOW_SCROLLBAR_THRESHOLD {
                report.push(
                    "overflowing_scroll_missing_scrollbar",
                    format!(
                        "vertical scroll viewport '{}' (path='{}', h={:.1}pt, content={:.1}pt) \
                         mounts no scrollbar in its scroll area",
                        sk, sv.path, sr.h, content_span,
                    ),
                );
            }
        }
    }
}

fn measure_vertical_content_span(
    sv: &ElementInfo,
    all: &[ElementInfo],
    by_path: &HashMap<&str, &ElementInfo>,
) -> Option<f32> {
    let mut min_top = f32::INFINITY;
    let mut max_bot = f32::NEG_INFINITY;
    let mut found = false;

    for el in all {
        if el.exiting || !is_descendant_of(&el.path, &sv.path) {
            continue;
        }
        // Include `virtual_extent` (which carries total list height) even if opacity == 0;
        // otherwise require visible opacity so hidden/unmounted transitions do not count.
        if !el.virtual_extent && el.opacity <= 0.01 {
            continue;
        }
        if el.raised
            || is_scrollbar_part(el)
            || is_caret_overlay(el)
            || has_floating_overlay_between(el, sv, by_path)
            || has_nested_vertical_scroll_between(el, sv, by_path)
        {
            continue;
        }
        if el.rect[3] < 0.5 {
            continue;
        }
        let dy = el.scrolled[1] - sv.scrolled[1];
        let top = el.rect[1] + dy;
        let bot = top + el.rect[3];
        if top.is_finite() && bot.is_finite() {
            min_top = min_top.min(top);
            max_bot = max_bot.max(bot);
            found = true;
        }
    }

    found.then_some((max_bot - min_top).max(0.0))
}

fn has_attached_vertical_scrollbar(sv: &ElementInfo, all: &[ElementInfo]) -> bool {
    let sv_parent = parent_path(&sv.path);
    all.iter().any(|el| {
        if el.exiting {
            return false;
        }
        let k = key_of(el);
        let is_vbar = k == "scroll-bar" || k.ends_with("-scrollbar") || el.role == "scrollbar";
        if !is_vbar {
            return false;
        }
        (sv_parent.is_some() && parent_path(&el.path) == sv_parent)
            || is_descendant_of(&el.path, &sv.path)
    })
}

fn collect_disjoint_sibling_panes_for_scroll<'a>(
    sv: &'a ElementInfo,
    live: &[&'a ElementInfo],
    by_path: &HashMap<&str, &'a ElementInfo>,
) -> Vec<(&'a ElementInfo, AuditRect)> {
    // Unwrap `<key>-scroll-area` (and a single-child pane wrapper of identical rect)
    // so we locate the true layout pane sitting beside sibling panes.
    let mut pane = sv;
    let sr = AuditRect::from_raw(sv.rect);
    for _ in 0..2 {
        let Some(pp) = parent_path(&pane.path) else {
            break;
        };
        let Some(parent) = by_path.get(pp).copied() else {
            break;
        };
        let pk = key_of(parent);
        let pr = AuditRect::from_raw(parent.rect);
        let same_box = (pr.x - sr.x).abs() <= 2.5
            && (pr.y - sr.y).abs() <= 2.5
            && (pr.w - sr.w).abs() <= 2.5
            && (pr.h - sr.h).abs() <= 2.5;
        if pk.ends_with("-scroll-area") || pk == "scroll-area" || same_box {
            pane = parent;
        } else {
            break;
        }
    }

    let Some(host_path) = parent_path(&pane.path) else {
        return Vec::new();
    };
    let Some(host) = by_path.get(host_path).copied() else {
        return Vec::new();
    };
    if host.layout.is_none() {
        return Vec::new();
    }

    let pane_rect = AuditRect::from_raw(pane.rect);
    live.iter()
        .copied()
        .filter(|e| {
            e.path != pane.path
                && parent_path(&e.path) == Some(host_path)
                && !e.raised
                && !e.moving
                && !is_scrollbar_part(e)
                && !is_floating_overlay_node(e)
                && e.rect[2] >= 24.0
                && e.rect[3] >= 24.0
                && !pane_rect.overlaps(AuditRect::from_raw(e.rect), 2.0)
        })
        .map(|e| (e, AuditRect::from_raw(e.rect)))
        .collect()
}

/// S4: Every mounted `role == "dialog"` / `"alertdialog"` stays inside the viewport,
/// contains all visible descendants, and keeps structural sibling panes disjoint.
fn audit_dialogs(
    live: &[&ElementInfo],
    by_path: &HashMap<&str, &ElementInfo>,
    vp_rect: AuditRect,
    report: &mut LayoutAuditReport,
) {
    let dialogs: Vec<&ElementInfo> = live
        .iter()
        .copied()
        .filter(|e| matches!(e.role, "dialog" | "alertdialog"))
        .collect();

    for dlg in dialogs {
        let dr = AuditRect::from_raw(dlg.rect);
        if dr.w < 4.0 || dr.h < 4.0 {
            continue;
        }
        report.checked_dialogs += 1;
        let dk = key_of(dlg);

        // S4a: Dialog fits inside viewport.
        if !vp_rect.contains(dr, 2.5) {
            report.push(
                "dialog_out_of_viewport",
                format!(
                    "dialog '{}' {} overflows viewport {}",
                    dk,
                    rect_fmt(dr),
                    rect_fmt(vp_rect),
                ),
            );
        }

        // S4b: Visible descendants must stay inside the dialog's bounds.
        let mut bleed_count = 0_usize;
        for &desc in live {
            if !is_descendant_of(&desc.path, &dlg.path)
                || desc.virtual_extent
                || desc.raised
                || desc.moving
                || is_scrollbar_part(desc)
                || is_caret_overlay(desc)
                || has_floating_overlay_between(desc, dlg, by_path)
            {
                continue;
            }
            let vis = AuditRect::from_raw(desc.visible);
            if vis.w > 1.0 && vis.h > 1.0 && !dr.contains(vis, SCROLL_TOL) && bleed_count < 3 {
                bleed_count += 1;
                report.push(
                    "dialog_descendant_bleed",
                    format!(
                        "descendant '{}' (role='{}', visible={}) bleeds outside dialog '{}' {}",
                        key_of(desc),
                        desc.role,
                        rect_fmt(vis),
                        dk,
                        rect_fmt(dr),
                    ),
                );
            }
        }

        // S4c: Structural sibling panes at depth 1 (dialog direct children: header/body/footer)
        // and depth 2 (direct children of a non-scroll flex body container) stay disjoint and
        // never bleed visible descendants into sibling panes.
        let mut pane_hosts: Vec<&ElementInfo> = vec![dlg];
        for &child in live {
            if parent_path(&child.path) == Some(dlg.path.as_str())
                && !child.scroll_axes[0]
                && !child.scroll_axes[1]
                && child.layout.is_some()
                && !child.raised
                && !is_scrollbar_part(child)
                && child.role != "textbox"
                && key_of(child) != "rich-editor-source"
                && !key_of(child).ends_with("-scroll-area")
            {
                pane_hosts.push(child);
            }
        }

        for host in pane_hosts {
            let panes: Vec<&ElementInfo> = live
                .iter()
                .copied()
                .filter(|e| {
                    parent_path(&e.path) == Some(host.path.as_str())
                        && !e.raised
                        && !e.moving
                        && key_of(e) != "surface-shield"
                        && !is_scrollbar_part(e)
                        && !is_caret_overlay(e)
                        && !is_floating_overlay_node(e)
                        && e.rect[2] >= 24.0
                        && e.rect[3] >= 24.0
                })
                .collect();

            for i in 0..panes.len() {
                for j in (i + 1)..panes.len() {
                    let a = panes[i];
                    let b = panes[j];
                    let ra = AuditRect::from_raw(a.rect);
                    let rb = AuditRect::from_raw(b.rect);
                    if ra.overlaps(rb, SCROLL_TOL) {
                        let (ox, oy) = ra.overlap_dims(rb);
                        report.push(
                            "dialog_pane_overlap",
                            format!(
                                "dialog '{}' sibling panes '{}' {} and '{}' {} overlap by {:.1}x{:.1}px",
                                dk,
                                key_of(a),
                                rect_fmt(ra),
                                key_of(b),
                                rect_fmt(rb),
                                ox,
                                oy,
                            ),
                        );
                    } else {
                        check_pane_descendant_bleed(dk, a, b, rb, live, by_path, report);
                        check_pane_descendant_bleed(dk, b, a, ra, live, by_path, report);
                    }
                }
            }
        }
    }
}

fn check_pane_descendant_bleed(
    dialog_key: &str,
    owner: &ElementInfo,
    sibling: &ElementInfo,
    sibling_rect: AuditRect,
    live: &[&ElementInfo],
    by_path: &HashMap<&str, &ElementInfo>,
    report: &mut LayoutAuditReport,
) {
    for &desc in live {
        if !is_descendant_of(&desc.path, &owner.path)
            || desc.virtual_extent
            || desc.raised
            || desc.moving
            || is_scrollbar_part(desc)
            || is_caret_overlay(desc)
            || has_floating_overlay_between(desc, owner, by_path)
        {
            continue;
        }
        let vis = AuditRect::from_raw(desc.visible);
        if vis.w > 1.0 && vis.h > 1.0 && vis.overlaps(sibling_rect, SCROLL_TOL) {
            let (ox, oy) = vis.overlap_dims(sibling_rect);
            report.push(
                "dialog_pane_descendant_bleed",
                format!(
                    "dialog '{}' descendant '{}' (visible={}) under pane '{}' bleeds {:.1}x{:.1}px \
                     into sibling pane '{}' {}",
                    dialog_key,
                    key_of(desc),
                    rect_fmt(vis),
                    key_of(owner),
                    ox,
                    oy,
                    key_of(sibling),
                    rect_fmt(sibling_rect),
                ),
            );
            return;
        }
    }
}
