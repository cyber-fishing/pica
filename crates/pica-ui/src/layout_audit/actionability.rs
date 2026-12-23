//! `R7` Pointer Hit-Target Actionability & Modal Inertness Auditor.
//!
//! Uses Rune's live pointer hit-testing engine (`Runtime::element_at_with` with
//! `Pick::new().interactive(true)`) to verify Playwright-style actionability:
//! 1. **Modal unocclusion & background inertness**: when a blocking modal is
//!    active, interactive controls inside the topmost modal must resolve to a
//!    target inside that modal (never occluded by a stray sibling/overlay), and
//!    background controls outside the modal dialog must NEVER be reachable
//!    behind `.modal(true)` scrims.
//! 2. **Resting chrome actionability**: when no modal/popover/menu/toast covers
//!    primary chrome (`workspace-titlebar`, `document-status`), visible
//!    interactive buttons must resolve cleanly to themselves (or their own
//!    subtree), catching invisible full-screen containers stealing pointer hits.

use rune::{Cursor, ElementInfo, Pick, Runtime};

use super::{AuditRect, LayoutAuditReport};

const MODAL_CARD_KEYS: &[&str] = &[
    "rich-editor-dialog",
    "command-palette-panel",
    "quick-open-card",
    "glossary-browser-card",
    "move-to-workspace-modal",
    "plugin-approval-card",
    "local-history-panel",
    "export-panel",
];

const MODAL_BACKDROP_KEYS: &[&str] = &[
    "rich-editor-backdrop",
    "command-palette",
    "quick-open",
    "glossary-browser-overlay",
    "move-to-workspace-backdrop",
    "plugin-approval-backdrop",
    "local-history-overlay",
];

fn key_of(el: &ElementInfo) -> &str {
    el.key.as_deref().unwrap_or("")
}

fn is_descendant_or_self(path: &str, ancestor_path: &str) -> bool {
    path == ancestor_path
        || path
            .strip_prefix(ancestor_path)
            .is_some_and(|rest| rest.starts_with('/'))
}

fn visible_center(el: &ElementInfo, vp: (f32, f32), min_side: f32) -> Option<(f32, f32)> {
    if el.exiting || el.opacity <= 0.05 {
        return None;
    }
    let v = AuditRect::from_raw(el.visible);
    if !v.is_finite_non_negative() || v.w < min_side || v.h < min_side {
        return None;
    }
    let cx = v.x + v.w * 0.5;
    let cy = v.y + v.h * 0.5;
    (cx >= 1.0 && cy >= 1.0 && cx <= vp.0 - 1.0 && cy <= vp.1 - 1.0).then_some((cx, cy))
}

fn is_interactive_control(el: &ElementInfo) -> bool {
    matches!(
        el.role,
        "button" | "textbox" | "searchbox" | "tab" | "menuitem" | "checkbox" | "switch" | "radio"
    )
}

fn is_floating_covering_overlay(el: &ElementInfo) -> bool {
    let k = key_of(el);
    matches!(
        el.role,
        "dialog" | "alertdialog" | "menu" | "listbox" | "tooltip"
    ) || k.ends_with("-popover")
        || k.ends_with("-menu")
        || k.ends_with("-backdrop")
        || k.ends_with("-overlay")
        || k.ends_with("-scrim")
        || k.starts_with("toast-")
        || k.starts_with("live-task-")
        || k == "top-center-toast-anchor"
        || k == crate::status_chrome::NOTICE_POPOVER_KEY
        || k == crate::export_panel::EXPORT_PANEL_KEY
}

fn is_active_popover_card(el: &ElementInfo) -> bool {
    let k = key_of(el);
    let base = k.strip_suffix("-content").unwrap_or(k);
    crate::ui_layers::ActivePopoverLayer::ALL
        .iter()
        .any(|layer| layer.matches_root_element(base, el.role))
}

fn find_topmost_modal_card<'a>(live: &[&'a ElementInfo]) -> Option<&'a ElementInfo> {
    live.iter().rev().copied().find(|el| {
        let k = key_of(el);
        let r = AuditRect::from_raw(el.visible);
        if r.w < 40.0 || r.h < 40.0 {
            return false;
        }
        if is_active_popover_card(el) {
            return false;
        }
        MODAL_CARD_KEYS.contains(&k)
            || (matches!(el.role, "dialog" | "alertdialog")
                && !MODAL_BACKDROP_KEYS.contains(&k)
                && !k.ends_with("-backdrop")
                && !k.ends_with("-overlay")
                && !k.ends_with("-scrim"))
    })
}

fn find_topmost_popover_card<'a>(live: &[&'a ElementInfo]) -> Option<&'a ElementInfo> {
    live.iter().rev().copied().find(|el| {
        let r = AuditRect::from_raw(el.visible);
        r.w >= 32.0 && r.h >= 24.0 && is_active_popover_card(el)
    })
}

fn is_backdrop_key(k: &str) -> bool {
    MODAL_BACKDROP_KEYS.contains(&k)
        || k.ends_with("-backdrop")
        || k.ends_with("-overlay")
        || k.ends_with("-scrim")
}

/// Runs `R7` pointer hit-target actionability and modal inertness checks against
/// any settled `rune::Runtime<S>` frame.
pub(crate) fn audit_pointer_actionability<S: 'static>(
    rt: &Runtime<S>,
    elements: &[ElementInfo],
    viewport: (f32, f32),
    report: &mut LayoutAuditReport,
) {
    let live: Vec<&ElementInfo> = elements
        .iter()
        .filter(|el| !el.exiting && el.opacity > 0.05)
        .collect();
    let interactive_pick = Pick::new().interactive(true);

    if let Some(modal) = find_topmost_modal_card(&live) {
        let modal_rect = AuditRect::from_raw(modal.visible);
        // 1a. Controls inside the topmost modal must be hit-testable (not occluded
        //     by a stray layer outside the modal).
        let modal_controls: Vec<&ElementInfo> = live
            .iter()
            .copied()
            .filter(|el| {
                el.path != modal.path
                    && is_descendant_or_self(&el.path, &modal.path)
                    && is_interactive_control(el)
                    && !key_of(el).is_empty()
            })
            .collect();
        // Skip modal controls covered by an open inner menu/popover mounted above the modal.
        let inner_popovers: Vec<AuditRect> = live
            .iter()
            .copied()
            .filter(|el| {
                !is_descendant_or_self(&el.path, &modal.path)
                    && !is_descendant_or_self(&modal.path, &el.path)
                    && matches!(el.role, "menu" | "listbox" | "tooltip")
                    && el.visible[2] >= 12.0
                    && el.visible[3] >= 12.0
            })
            .map(|el| AuditRect::from_raw(el.visible))
            .collect();

        for ctrl in modal_controls.into_iter().take(24) {
            let Some((cx, cy)) = visible_center(ctrl, viewport, 10.0) else {
                continue;
            };
            if inner_popovers
                .iter()
                .any(|p| cx >= p.x && cx <= p.right() && cy >= p.y && cy <= p.bottom())
            {
                continue;
            }
            match rt.element_at_with(cx, cy, interactive_pick) {
                Some(hit) if is_descendant_or_self(hit.path(), &modal.path) => {}
                // Disabled modal buttons are not interactive, so pointer hits naturally
                // fall through to the modal's own `.modal(true)` wrapper/anchor.
                Some(hit) if !ctrl.focusable && is_descendant_or_self(&modal.path, hit.path()) => {}
                Some(hit) => {
                    report.push(
                        "pointer_occlusion",
                        format!(
                            "modal control '{}' inside '{}' at ({cx:.1}, {cy:.1}) was occluded by '{}'",
                            key_of(ctrl),
                            key_of(modal),
                            hit.key().unwrap_or(hit.path()),
                        ),
                    );
                }
                None => {
                    // Disabled controls intentionally take no pointer hits; skip them if non-focusable.
                    if ctrl.focusable {
                        report.push(
                            "pointer_occlusion",
                            format!(
                                "focusable modal control '{}' inside '{}' at ({cx:.1}, {cy:.1}) resolved to no interactive hit target",
                                key_of(ctrl),
                                key_of(modal),
                            ),
                        );
                    }
                }
            }
        }

        // 1b. When a `.modal(true)` backdrop is active, background chrome outside
        //     the modal card must NEVER receive interactive hits.
        let has_blocking_backdrop = live
            .iter()
            .any(|el| is_backdrop_key(key_of(el)) || el.role == "dialog");
        if has_blocking_backdrop && key_of(modal) != crate::export_panel::EXPORT_PANEL_KEY {
            let bg_probes = live.iter().copied().filter(|el| {
                !is_descendant_or_self(&el.path, &modal.path)
                    && !is_descendant_or_self(&modal.path, &el.path)
                    && !is_backdrop_key(key_of(el))
                    && matches!(el.role, "button" | "tab")
                    && !key_of(el).is_empty()
                    && (el.path.contains("workspace-titlebar")
                        || el.path.contains("document-status"))
            });
            for bg in bg_probes.take(12) {
                let Some((cx, cy)) = visible_center(bg, viewport, 12.0) else {
                    continue;
                };
                if cx >= modal_rect.x - 2.0
                    && cx <= modal_rect.right() + 2.0
                    && cy >= modal_rect.y - 2.0
                    && cy <= modal_rect.bottom() + 2.0
                {
                    continue;
                }
                if let Some(hit) = rt.element_at_with(cx, cy, interactive_pick) {
                    let hit_k = hit.key().unwrap_or("");
                    if !is_descendant_or_self(hit.path(), &modal.path)
                        && !is_backdrop_key(hit_k)
                        && !hit_k.starts_with("rune-caption-")
                        && !hit.path().contains("-scrim")
                        && !hit.path().contains("-backdrop")
                        && !hit.path().contains("-overlay")
                        && !hit.path().contains("-dialog")
                    {
                        report.push(
                            "modal_background_leak",
                            format!(
                                "background control '{}' at ({cx:.1}, {cy:.1}) remained pointer-interactive behind modal '{}' (hit '{}')",
                                key_of(bg),
                                key_of(modal),
                                hit.key().unwrap_or(hit.path()),
                            ),
                        );
                    }
                }
            }
        }
        return;
    }

    // 1c. Anchored popover unocclusion: interactive controls inside an active popover
    //     (including non-`dialog` popovers such as SlashMenu, LocationSiblings, TabOverflow,
    //     or CodeLang) must resolve cleanly to that popover rather than being occluded by
    //     passive toasts or stray sibling overlays.
    if let Some(popover) = find_topmost_popover_card(&live) {
        let popover_controls: Vec<&ElementInfo> = live
            .iter()
            .copied()
            .filter(|el| {
                el.path != popover.path
                    && is_descendant_or_self(&el.path, &popover.path)
                    && is_interactive_control(el)
                    && !key_of(el).is_empty()
            })
            .collect();
        for ctrl in popover_controls.into_iter().take(24) {
            let Some((cx, cy)) = visible_center(ctrl, viewport, 10.0) else {
                continue;
            };
            match rt.element_at_with(cx, cy, interactive_pick) {
                Some(hit) if is_descendant_or_self(hit.path(), &popover.path) => {}
                Some(hit)
                    if !ctrl.focusable && is_descendant_or_self(&popover.path, hit.path()) => {}
                Some(hit) => {
                    report.push(
                        "pointer_occlusion",
                        format!(
                            "popover control '{}' inside '{}' at ({cx:.1}, {cy:.1}) was occluded by '{}'",
                            key_of(ctrl),
                            key_of(popover),
                            hit.key().unwrap_or(hit.path()),
                        ),
                    );
                }
                None => {}
            }
        }
    }

    // 2. Resting state: check visible interactive buttons in primary chrome rails
    //    (and in synthetic standalone mini-runtimes, any top-level keyed button).
    let covering_overlays: Vec<AuditRect> = live
        .iter()
        .copied()
        .filter(|el| {
            is_floating_covering_overlay(el) && el.visible[2] >= 8.0 && el.visible[3] >= 8.0
        })
        .map(|el| AuditRect::from_raw(el.visible))
        .collect();

    let has_workbench_chrome = live
        .iter()
        .any(|el| matches!(key_of(el), "workspace-titlebar" | "document-status"));

    let candidates: Vec<&ElementInfo> = live
        .iter()
        .copied()
        .filter(|el| {
            el.role == "button"
                && el.focusable
                && !el.moving
                && !key_of(el).is_empty()
                && if has_workbench_chrome {
                    el.path.contains("workspace-titlebar") || el.path.contains("document-status")
                } else {
                    true
                }
        })
        .collect();

    for btn in candidates.into_iter().take(24) {
        let Some((cx, cy)) = visible_center(btn, viewport, 12.0) else {
            continue;
        };
        if covering_overlays.iter().any(|ov| {
            cx >= ov.x - 1.0
                && cx <= ov.right() + 1.0
                && cy >= ov.y - 1.0
                && cy <= ov.bottom() + 1.0
        }) {
            continue;
        }
        match rt.element_at_with(cx, cy, interactive_pick) {
            Some(hit)
                if is_descendant_or_self(hit.path(), &btn.path)
                    || is_descendant_or_self(&btn.path, hit.path()) =>
            {
                let (cursor, _, _) = rt.core().resolve_cursor_at(cx, cy);
                if !matches!(cursor, Cursor::Pointer) {
                    report.push(
                        "cursor_semantics",
                        format!(
                            "interactive button '{}' at ({cx:.1}, {cy:.1}) resolved cursor {:?} instead of Cursor::Pointer",
                            key_of(btn),
                            cursor,
                        ),
                    );
                }
            }
            Some(hit) => {
                report.push(
                    "pointer_occlusion",
                    format!(
                        "interactive button '{}' at ({cx:.1}, {cy:.1}) was occluded by '{}'",
                        key_of(btn),
                        hit.key().unwrap_or(hit.path()),
                    ),
                );
            }
            None => {
                report.push(
                    "pointer_occlusion",
                    format!(
                        "interactive button '{}' at ({cx:.1}, {cy:.1}) resolved to no interactive hit target",
                        key_of(btn),
                    ),
                );
            }
        }
    }
}
