//! H1–H6 UI Hierarchy, Layer Exclusivity, Chrome Integrity & A11y Oracle.
//!
//! Inspired by Darkline's `tear` layout & visibility invariants, Zed's headless
//! GPUI hierarchy checks, and VS Code's overlay/focus containment rules:
//! - **H1 (`single_primary_stage`)**: full-window singleton stages (`welcome-screen`,
//!   `settings-panel`, `syntax-studio-root`) never coexist with other primary stages,
//!   and split dock pane surfaces stay pairwise disjoint.
//! - **H2 (`overlay_layer_exclusivity`)**: at most 1 blocking modal and at most 1
//!   anchored floating popover render simultaneously; zero popovers render beneath
//!   an active blocking modal; every mounted overlay stays inside the viewport.
//! - **H3 (`chrome_bar_no_clipped_controls`)**: interactive controls inside every
//!   chrome/action bar (`workspace-titlebar`, `document-location-bar`,
//!   `agent-inline-review-bar`, `status-bar`, `inspector-tab-bar`, `activity-bar`)
//!   stay bounded inside their bar and viewport without sibling overlap.
//! - **H4 (`zero_duplicate_interactive_keys`)**: no two live interactive elements
//!   share the same explicit key.
//! - **H5 (`bounded_escape_peel`)**: pressing `Escape` monotonically unwinds active
//!   overlays back to `BaseSurface` in bounded steps with zero focus traps.
//! - **H6 (`interactive_a11y_and_hit_targets`)**: every visible interactive button,
//!   tab, menuitem, checkbox, switch, or radio exposes an accessible name and a
//!   non-collapsed hit target (`>= 12x12pt`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, HashMap};

use rune::{ElementInfo, Key};

use super::{AuditRect, GEO_TOL, LayoutAuditReport, is_descendant_of, key_of, rect_fmt};
use crate::status_chrome::{STATUS_BAR_KEY, TOP_CENTER_TOAST_KEY};
use crate::test_support::TestRuntime;
use crate::ui_layers::{ActiveModalLayer, ActivePopoverLayer};

const EXCLUSIVE_SINGLETON_STAGES: &[&str] =
    &["welcome-screen", "settings-panel", "syntax-studio-root"];

/// Inline panel-scoped submenus that live outside `ActivePopoverLayer`.
const PANEL_SUBMENU_KEYS: &[&str] = &[
    "github-account-menu",
    "files-context-menu",
    "files-workspace-menu",
];

const CHROME_BAR_EXACT_KEYS: &[&str] = &[
    "workspace-titlebar",
    "workbench-menubar-bar",
    "agent-inline-review-bar",
    "rich-editor-header",
    STATUS_BAR_KEY,
    "inspector-tab-bar",
    "activity-bar",
];

const INTERACTIVE_ROLES: &[&str] = &["button", "tab", "menuitem", "checkbox", "switch", "radio"];

/// Runs H1–H4, H6, and H7–H8 structural hierarchy & control hygiene invariants on one frame.
pub(super) fn audit_hierarchy(
    live: &[&ElementInfo],
    by_path: &HashMap<&str, &ElementInfo>,
    vp_rect: AuditRect,
    report: &mut LayoutAuditReport,
) {
    audit_h1_primary_stage(live, report);
    audit_h2_overlay_exclusivity(live, vp_rect, report);
    audit_h3_chrome_bar_controls(live, by_path, vp_rect, report);
    audit_h4_duplicate_interactive_keys(live, report);
    audit_h6_a11y_and_hit_targets(live, vp_rect, report);
    super::control_hygiene::audit_control_hygiene(live, (vp_rect.w, vp_rect.h), report);
}

/// Returns `(active_modal_keys, active_popover_keys)` currently mounted in `elements`.
#[must_use]
pub(crate) fn active_overlay_roots(elements: &[ElementInfo]) -> (Vec<String>, Vec<String>) {
    let live: Vec<&ElementInfo> = elements
        .iter()
        .filter(|e| !e.exiting && e.opacity > 0.01)
        .collect();
    let modals = collect_modal_roots(&live)
        .into_iter()
        .map(|(k, _)| k.to_owned())
        .collect();
    let popovers = collect_popover_roots(&live)
        .into_iter()
        .map(|(k, _)| k.to_owned())
        .collect();
    (modals, popovers)
}

/// H5: Verifies that pressing `Escape` at most `max_presses` times unwinds every
/// active floating overlay back to `BaseSurface` without getting trapped.
#[track_caller]
pub(crate) fn assert_escape_peels_to_base(
    rt: &mut TestRuntime,
    max_presses: usize,
    scenario: &str,
) {
    let mut prev_total = {
        let els = rt.elements();
        let (m, p) = active_overlay_roots(&els);
        m.len() + p.len()
    };
    for step in 0..max_presses {
        if prev_total == 0 {
            return;
        }
        rt.press_key(Key::Escape);
        rt.settle();
        let els = rt.elements();
        let (m, p) = active_overlay_roots(&els);
        let cur_total = m.len() + p.len();
        if cur_total == 0 {
            return;
        }
        assert!(
            cur_total <= prev_total,
            "H5 Escape peel for '{scenario}' grew overlays at press #{} ({prev_total} -> {cur_total}): modals={m:?} popovers={p:?}",
            step + 1
        );
        prev_total = cur_total;
    }
    let els = rt.elements();
    let (m, p) = active_overlay_roots(&els);
    assert!(
        m.is_empty() && p.is_empty(),
        "H5 Escape trap in '{scenario}': {max_presses}x Escape left overlays mounted: modals={m:?} popovers={p:?}"
    );
}

fn is_dock_stage_key(k: &str) -> bool {
    k == "document-scroll"
        || k.ends_with("-document-scroll")
        || k == "folder-browser"
        || k == "agent-review-page"
        || k == "artifact-history-page"
        || k == "workspace-problems-page"
        || k == "task-center-page"
        || k == "pdf-viewer"
        || k.ends_with("-pdf-viewer")
        || k == "resource-viewer"
        || k.ends_with("-resource-viewer")
}

/// H1: Exclusive singleton stages never coexist with any other stage, and
/// split dock stages stay pairwise disjoint.
fn audit_h1_primary_stage(live: &[&ElementInfo], report: &mut LayoutAuditReport) {
    let mut singletons: Vec<(&str, &ElementInfo)> = Vec::new();
    let mut dock_stages: Vec<(&str, &ElementInfo)> = Vec::new();

    for &el in live {
        let k = key_of(el);
        if k.is_empty() {
            continue;
        }
        if EXCLUSIVE_SINGLETON_STAGES.contains(&k) {
            singletons.push((k, el));
        } else if is_dock_stage_key(k) {
            dock_stages.push((k, el));
        }
    }

    if singletons.len() > 1 {
        let names: Vec<&str> = singletons.iter().map(|(k, _)| *k).collect();
        report.push(
            "hierarchy_multiple_primary_stages",
            format!("multiple exclusive primary stages mounted simultaneously: {names:?}"),
        );
    }

    if !singletons.is_empty() && !dock_stages.is_empty() {
        // Ignore preview-only embeds nested inside settings/studio itself.
        let outside_dock: Vec<&str> = dock_stages
            .iter()
            .filter(|(_, d)| {
                !singletons
                    .iter()
                    .any(|(_, s)| is_descendant_of(&d.path, &s.path))
            })
            .map(|(k, _)| *k)
            .collect();
        if !outside_dock.is_empty() {
            let s_names: Vec<&str> = singletons.iter().map(|(k, _)| *k).collect();
            report.push(
                "hierarchy_stage_coexistence",
                format!(
                    "exclusive stage(s) {s_names:?} mounted simultaneously with dock stage(s) {outside_dock:?}"
                ),
            );
        }
    }

    for i in 0..dock_stages.len() {
        for j in (i + 1)..dock_stages.len() {
            let (ka, ea) = dock_stages[i];
            let (kb, eb) = dock_stages[j];
            if is_descendant_of(&ea.path, &eb.path) || is_descendant_of(&eb.path, &ea.path) {
                continue;
            }
            let ra = AuditRect::from_raw(ea.rect);
            let rb = AuditRect::from_raw(eb.rect);
            if ra.w > 1.0 && ra.h > 1.0 && rb.w > 1.0 && rb.h > 1.0 && ra.overlaps(rb, GEO_TOL) {
                let (ox, oy) = ra.overlap_dims(rb);
                report.push(
                    "hierarchy_dock_stage_overlap",
                    format!(
                        "dock stages '{ka}' {} and '{kb}' {} overlap by {:.1}x{:.1}px",
                        rect_fmt(ra),
                        rect_fmt(rb),
                        ox,
                        oy
                    ),
                );
            }
        }
    }
}

fn is_known_modal_root_key(k: &str) -> bool {
    ActiveModalLayer::ALL
        .iter()
        .any(|layer| layer.root_element_keys().contains(&k))
}

fn is_popover_root(el: &ElementInfo) -> bool {
    let k = key_of(el);
    let base = k.strip_suffix("-content").unwrap_or(k);
    if PANEL_SUBMENU_KEYS.contains(&base) {
        return true;
    }
    ActivePopoverLayer::ALL
        .iter()
        .any(|layer| layer.matches_root_element(base, el.role))
}

fn modal_root_base(k: &str) -> Option<&str> {
    if is_known_modal_root_key(k) {
        return Some(k);
    }
    if let Some(base) = k.strip_suffix("-dialog")
        && is_known_modal_root_key(base)
    {
        return Some(base);
    }
    if let Some(base) = k.strip_suffix("-content")
        && is_known_modal_root_key(base)
    {
        return Some(base);
    }
    None
}

fn collect_modal_roots<'a>(live: &[&'a ElementInfo]) -> Vec<(&'a str, &'a ElementInfo)> {
    let mut found: Vec<(&'a str, &'a ElementInfo)> = live
        .iter()
        .copied()
        .filter_map(|e| modal_root_base(key_of(e)).map(|base| (base, e)))
        .collect();
    // Keep outermost roots when a dialog wraps an inner keyed element.
    let paths: Vec<&str> = found.iter().map(|(_, e)| e.path.as_str()).collect();
    found.retain(|(_, e)| {
        !paths
            .iter()
            .any(|p| *p != e.path && is_descendant_of(&e.path, p))
    });
    found
}

fn collect_popover_roots<'a>(live: &[&'a ElementInfo]) -> Vec<(&'a str, &'a ElementInfo)> {
    let mut found: Vec<(&'a str, &'a ElementInfo)> = live
        .iter()
        .copied()
        .filter(|e| is_popover_root(e))
        .map(|e| {
            let k = key_of(e);
            (k.strip_suffix("-content").unwrap_or(k), e)
        })
        .collect();
    let paths: Vec<&str> = found.iter().map(|(_, e)| e.path.as_str()).collect();
    found.retain(|(_, e)| {
        !paths
            .iter()
            .any(|p| *p != e.path && is_descendant_of(&e.path, p))
    });
    found
}

/// H2: At most 1 blocking modal, at most 1 anchored popover, zero popovers while a
/// blocking modal is active, and every overlay bounded inside the viewport.
fn audit_h2_overlay_exclusivity(
    live: &[&ElementInfo],
    vp_rect: AuditRect,
    report: &mut LayoutAuditReport,
) {
    let modals = collect_modal_roots(live);
    let popovers = collect_popover_roots(live);

    if modals.len() > 1 {
        let names: Vec<&str> = modals.iter().map(|(k, _)| *k).collect();
        report.push(
            "hierarchy_dual_modals",
            format!(
                "{} blocking modals mounted simultaneously: {names:?}",
                modals.len()
            ),
        );
    }

    if popovers.len() > 1 {
        let names: Vec<&str> = popovers.iter().map(|(k, _)| *k).collect();
        report.push(
            "hierarchy_dual_popovers",
            format!(
                "{} floating popovers mounted simultaneously: {names:?}",
                popovers.len()
            ),
        );
    }

    if !modals.is_empty() && !popovers.is_empty() {
        let m_names: Vec<&str> = modals.iter().map(|(k, _)| *k).collect();
        let p_names: Vec<&str> = popovers.iter().map(|(k, _)| *k).collect();
        report.push(
            "hierarchy_popover_under_modal",
            format!(
                "floating popover(s) {p_names:?} mounted while blocking modal(s) {m_names:?} are active"
            ),
        );
    }

    // H2b: Passive top-center confirmation toasts must NEVER mount at a higher Z-order
    // than any active modal or anchored popover (catches Z-order inversions even when
    // current viewport widths don't happen to overlap horizontally).
    if let Some(toast_idx) = live
        .iter()
        .position(|e| matches!(key_of(e), TOP_CENTER_TOAST_KEY | "top-center-toast-anchor"))
    {
        for (k, el) in modals.iter().chain(popovers.iter()) {
            if let Some(overlay_idx) = live.iter().position(|e| std::ptr::eq(*e, *el))
                && toast_idx > overlay_idx
            {
                report.push(
                    "toast_z_order_inversion",
                    format!(
                        "passive top-center toast (z-index {toast_idx}) is mounted above active overlay '{k}' (z-index {overlay_idx})"
                    ),
                );
            }
        }
    }

    for (k, el) in modals.iter().chain(popovers.iter()) {
        let r = AuditRect::from_raw(el.rect);
        if r.w < 1.0 || r.h < 1.0 {
            continue;
        }
        // Full-screen overlay backdrops match viewport; cards must also fit inside viewport.
        if !vp_rect.contains(r, 2.5) {
            report.push(
                "hierarchy_overlay_out_of_viewport",
                format!(
                    "overlay '{k}' {} overflows viewport {}",
                    rect_fmt(r),
                    rect_fmt(vp_rect)
                ),
            );
        }
    }
}

fn is_chrome_bar(el: &ElementInfo) -> bool {
    let k = key_of(el);
    CHROME_BAR_EXACT_KEYS.contains(&k)
        || k == "document-location-bar"
        || k.ends_with("-document-location-bar")
        || k.starts_with("rich-obj-bar-")
}

/// H3: Every visible interactive control inside a chrome/action bar stays inside
/// both its bar bounds and viewport bounds, and sibling controls never overlap.
fn audit_h3_chrome_bar_controls(
    live: &[&ElementInfo],
    by_path: &HashMap<&str, &ElementInfo>,
    vp_rect: AuditRect,
    report: &mut LayoutAuditReport,
) {
    let bars: Vec<&ElementInfo> = live.iter().copied().filter(|e| is_chrome_bar(e)).collect();

    for bar in bars {
        let bk = key_of(bar);
        let use_target_space = bar.moving;
        let br = AuditRect::from_raw(if use_target_space {
            bar.target
        } else {
            bar.rect
        });
        if br.w < 4.0 || br.h < 4.0 {
            continue;
        }

        let controls: Vec<&ElementInfo> = live
            .iter()
            .copied()
            .filter(|e| {
                is_descendant_of(&e.path, &bar.path)
                    && INTERACTIVE_ROLES.contains(&e.role)
                    && e.rect[2] > 0.5
                    && e.rect[3] > 0.5
            })
            .collect();

        // Check viewport + bar containment for every visible control, staying in one
        // consistent coordinate space with the enclosing bar (`target` vs `rect`).
        let clip_rect_for = |ctrl: &ElementInfo| -> AuditRect {
            let mut r = AuditRect::from_raw(if use_target_space && ctrl.moving {
                ctrl.target
            } else {
                ctrl.rect
            });
            let mut cur = super::parent_path(&ctrl.path);
            while let Some(ap) = cur {
                if ap == bar.path {
                    break;
                }
                if let Some(anc) = by_path.get(ap)
                    && anc.clips
                {
                    let ar = AuditRect::from_raw(if use_target_space && anc.moving {
                        anc.target
                    } else {
                        anc.rect
                    });
                    let x0 = r.x.max(ar.x);
                    let y0 = r.y.max(ar.y);
                    let x1 = r.right().min(ar.right());
                    let y1 = r.bottom().min(ar.bottom());
                    r = AuditRect {
                        x: x0,
                        y: y0,
                        w: (x1 - x0).max(0.0),
                        h: (y1 - y0).max(0.0),
                    };
                }
                cur = super::parent_path(ap);
            }
            r
        };

        let in_scroll_viewport = {
            let mut found = false;
            let mut cur = super::parent_path(&bar.path);
            while let Some(ap) = cur {
                if let Some(anc) = by_path.get(ap)
                    && (anc.scroll_axes[0] || anc.scroll_axes[1])
                {
                    found = true;
                    break;
                }
                cur = super::parent_path(ap);
            }
            found
        };

        for ctrl in &controls {
            let ck = key_of(ctrl);
            let cr = clip_rect_for(ctrl);
            if cr.w < 0.5 || cr.h < 0.5 {
                continue;
            }
            if in_scroll_viewport {
                // Inside a scrollable document/pane, below-the-fold controls are clipped
                // vertically by design; still enforce horizontal viewport fit & bar containment.
                if !vp_rect.contains_horizontally(cr, 1.5) {
                    report.push(
                        "hierarchy_bar_control_offscreen",
                        format!(
                            "control '{ck}' (role={}) {} inside bar '{bk}' overflows viewport width {}",
                            ctrl.role,
                            rect_fmt(cr),
                            rect_fmt(vp_rect)
                        ),
                    );
                } else if !br.contains(cr, 2.5) {
                    report.push(
                        "hierarchy_bar_control_clipped",
                        format!(
                            "control '{ck}' (role={}) {} overflows enclosing bar '{bk}' {}",
                            ctrl.role,
                            rect_fmt(cr),
                            rect_fmt(br)
                        ),
                    );
                }
            } else if !vp_rect.contains(cr, 1.5) {
                report.push(
                    "hierarchy_bar_control_offscreen",
                    format!(
                        "control '{ck}' (role={}) {} inside bar '{bk}' overflows viewport {}",
                        ctrl.role,
                        rect_fmt(cr),
                        rect_fmt(vp_rect)
                    ),
                );
            } else if !br.contains(cr, 2.5) {
                report.push(
                    "hierarchy_bar_control_clipped",
                    format!(
                        "control '{ck}' (role={}) {} overflows enclosing bar '{bk}' {}",
                        ctrl.role,
                        rect_fmt(cr),
                        rect_fmt(br)
                    ),
                );
            }
        }

        // Check pairwise non-overlap among independent interactive controls inside the bar.
        for i in 0..controls.len() {
            for j in (i + 1)..controls.len() {
                let a = controls[i];
                let b = controls[j];
                if is_descendant_of(&a.path, &b.path) || is_descendant_of(&b.path, &a.path) {
                    continue;
                }
                let ra = clip_rect_for(a);
                let rb = clip_rect_for(b);
                if ra.w < 0.5 || ra.h < 0.5 || rb.w < 0.5 || rb.h < 0.5 {
                    continue;
                }
                if ra.overlaps(rb, 1.25) {
                    let (ox, oy) = ra.overlap_dims(rb);
                    report.push(
                        "hierarchy_bar_control_overlap",
                        format!(
                            "controls '{}' (path='{}', moving={}, target={:?}) {} and '{}' (path='{}', moving={}, target={:?}) {} overlap by {:.1}x{:.1}px inside bar '{bk}'",
                            key_of(a),
                            a.path,
                            a.moving,
                            a.target,
                            rect_fmt(ra),
                            key_of(b),
                            b.path,
                            b.moving,
                            b.target,
                            rect_fmt(rb),
                            ox,
                            oy
                        ),
                    );
                }
            }
        }
    }
}

/// H4: No two live interactive elements under the same parent may share the same key.
fn audit_h4_duplicate_interactive_keys(live: &[&ElementInfo], report: &mut LayoutAuditReport) {
    let mut counts: BTreeMap<(&str, &str), usize> = BTreeMap::new();
    for &el in live {
        let k = key_of(el);
        if k.is_empty() {
            continue;
        }
        if INTERACTIVE_ROLES.contains(&el.role)
            || matches!(el.role, "textbox" | "combobox" | "dialog" | "menu")
        {
            let parent = super::parent_path(&el.path).unwrap_or("");
            *counts.entry((parent, k)).or_insert(0) += 1;
        }
    }
    for ((parent, k), count) in counts {
        if count > 1 {
            report.push(
                "hierarchy_duplicate_interactive_key",
                format!("interactive key '{k}' appeared {count} times under parent '{parent}'"),
            );
        }
    }
}

fn has_accessible_name(el: &ElementInfo, live: &[&ElementInfo]) -> bool {
    if el.label.as_deref().is_some_and(|s| !s.trim().is_empty()) {
        return true;
    }
    if el.text.as_deref().is_some_and(|s| !s.trim().is_empty()) {
        return true;
    }
    live.iter().any(|desc| {
        is_descendant_of(&desc.path, &el.path)
            && (desc.text.as_deref().is_some_and(|s| !s.trim().is_empty())
                || desc.label.as_deref().is_some_and(|s| !s.trim().is_empty()))
    })
}

/// H6: Every visible interactive control must have a non-empty accessible name
/// and a non-collapsed hit target (`>= 12x12pt`).
fn audit_h6_a11y_and_hit_targets(
    live: &[&ElementInfo],
    vp_rect: AuditRect,
    report: &mut LayoutAuditReport,
) {
    for &el in live {
        if !INTERACTIVE_ROLES.contains(&el.role) {
            continue;
        }
        let r = AuditRect::from_raw(el.rect);
        // Skip intentionally zero-sized hidden placeholders or offscreen scrolled items.
        if r.w < 0.5 && r.h < 0.5 {
            continue;
        }
        if !r.overlaps(vp_rect, 0.0) {
            continue;
        }
        let k = key_of(el);
        if !has_accessible_name(el, live) {
            report.push(
                "hierarchy_unlabeled_control",
                format!(
                    "interactive {} '{}' (path='{}', {}) has no accessible label or text",
                    el.role,
                    k,
                    el.path,
                    rect_fmt(r)
                ),
            );
        }
        if !el.moving && (r.w < 12.0 || r.h < 12.0) {
            report.push(
                "hierarchy_collapsed_control",
                format!(
                    "interactive {} '{}' (path='{}') hit target {} is collapsed below 12x12pt",
                    el.role,
                    k,
                    el.path,
                    rect_fmt(r)
                ),
            );
        }
    }
}
