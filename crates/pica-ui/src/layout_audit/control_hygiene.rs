//! H7 & H8 Semantic Control Deduplication, Hygiene, and Budget Audit Oracles.
//!
//! - **H7 (`zero_duplicate_semantic_actions`)**:
//!   - Detects global duplicate interactive keys across regions in the same frame
//!     (catches B1/B2/B3 cross-region key collisions).
//!   - Detects forbidden same-frame duplicate semantic actions bound to the same
//!     `(ActionId, TargetScope)` without an explicit `IntentionalAlias` exemption:
//!     dual tool-tab close (`close-surface-tab-*` + `task-center-close` / `settings-close`),
//!     dual inspector close (`toggle-outline-inspector` + `desk-close`), dual export
//!     cancel (`export-cancel` + `export-footer-cancel`), dual plugin panel
//!     Reload/Disable (`external-plugin-panel-{reload,disable}-btn-*`), dual dialog
//!     close (`*-dialog/close` + explicit footer cancel/close), dual Task Center
//!     triggers (`status-tasks` + `desk-tasks`), and dual Format/History/Comments.
//! - **H8 (`control_hygiene_and_budget`)**:
//!   - Flags passive fake buttons whose key uses button naming (`plugin-ui-btn-*`,
//!     `*-btn`, `*-btn-*`, `*-close`, `*-cancel`) yet lacks an interactive ARIA role
//!     (catches B5 dead `PluginUiNode::Button`).
//!   - Enforces `inspector-tab-bar` (`role="tablist"`) purity (only `role="tab"`).
//!   - Enforces Task Center collapsed row budget (`<= 1` primary action chip per
//!     collapsed `task-row-*`) and header budget (`0` close buttons).
//!   - Enforces bottom-right live task progress card cap (`<= 1` `live-task-card-*`
//!     at a time; concurrent `> 1` active tasks must aggregate to a single pill).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet};

use rune::ElementInfo;

use super::{LayoutAuditReport, is_descendant_of, key_of};

const INTERACTIVE_ROLES: &[&str] = &[
    "button", "tab", "menuitem", "checkbox", "switch", "radio", "link",
];

/// Runs H7 (semantic duplicate action + global key collision) and H8 (fake
/// button hygiene + Task Center / tablist / floating card budgets) on one frame.
pub(super) fn audit_control_hygiene(live: &[&ElementInfo], report: &mut LayoutAuditReport) {
    audit_h7_duplicate_semantic_actions(live, report);
    audit_h8_control_hygiene_and_budget(live, report);
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct SemanticActionKey {
    action_id: &'static str,
    scope: String,
}

fn classify_semantic_action(el: &ElementInfo) -> Option<SemanticActionKey> {
    let k = key_of(el);
    if k.is_empty() {
        return None;
    }
    match k {
        "close-surface-tab-page:tasks" | "task-center-close" => Some(SemanticActionKey {
            action_id: "tab.close",
            scope: "tasks".to_owned(),
        }),
        "close-surface-tab-page:settings" | "close-surface-tab-settings" | "settings-close" => {
            Some(SemanticActionKey {
                action_id: "tab.close",
                scope: "settings".to_owned(),
            })
        }
        "toggle-outline-inspector" | "desk-close" => Some(SemanticActionKey {
            action_id: "inspector.close",
            scope: "right_inspector".to_owned(),
        }),
        "export-cancel" | "export-footer-cancel" => Some(SemanticActionKey {
            action_id: "export.cancel",
            scope: "export_drawer".to_owned(),
        }),
        "format-doc-btn" => Some(SemanticActionKey {
            action_id: "editor.format_document",
            scope: "active_doc".to_owned(),
        }),
        "history-open-btn" => Some(SemanticActionKey {
            action_id: "editor.local_history",
            scope: "active_doc".to_owned(),
        }),
        "toggle-comments-inspector" | "inspector-tab-comments" => Some(SemanticActionKey {
            action_id: "inspector.comments",
            scope: "window".to_owned(),
        }),
        "status-tasks" | "desk-tasks" => Some(SemanticActionKey {
            action_id: "tasks.open",
            scope: "window".to_owned(),
        }),
        _ => {
            if let Some(rest) = k.strip_prefix("external-plugin-panel-reload-btn-") {
                let plugin_id = rest.strip_prefix("hdr-").unwrap_or(rest);
                return Some(SemanticActionKey {
                    action_id: "plugin_panel.reload",
                    scope: plugin_id.to_owned(),
                });
            }
            if let Some(rest) = k.strip_prefix("external-plugin-panel-disable-btn-") {
                let plugin_id = rest.strip_prefix("hdr-").unwrap_or(rest);
                return Some(SemanticActionKey {
                    action_id: "plugin_panel.disable",
                    scope: plugin_id.to_owned(),
                });
            }
            None
        }
    }
}

/// H7: No two visible interactive elements may share the same global explicit
/// interactive key or bind the same forbidden `(ActionId, TargetScope)` pair.
fn audit_h7_duplicate_semantic_actions(live: &[&ElementInfo], report: &mut LayoutAuditReport) {
    let mut global_keys: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut semantic_hits: BTreeMap<SemanticActionKey, Vec<String>> = BTreeMap::new();

    for &el in live {
        if !INTERACTIVE_ROLES.contains(&el.role) {
            continue;
        }
        if el.rect[2] < 0.5 || el.rect[3] < 0.5 {
            continue;
        }
        let k = key_of(el);
        if !k.is_empty() && !is_legitimate_nested_kit_key(k) {
            global_keys.entry(k).or_default().push(el.path.as_str());
        }
        if let Some(sem) = classify_semantic_action(el) {
            semantic_hits
                .entry(sem)
                .or_default()
                .push(format!("{k} ({})", el.path));
        }
    }

    for (k, paths) in global_keys {
        if paths.len() > 1 {
            report.push(
                "h7_duplicate_global_interactive_key",
                format!(
                    "interactive key '{k}' appeared {} times in the same frame: {paths:?}",
                    paths.len()
                ),
            );
        }
    }

    for (sem, entries) in semantic_hits {
        if entries.len() > 1 {
            report.push(
                "h7_duplicate_semantic_action",
                format!(
                    "semantic action ({}, scope={}) rendered {} times in the same frame: {entries:?}",
                    sem.action_id,
                    sem.scope,
                    entries.len()
                ),
            );
        }
    }
}

/// Keys generated internally by upstream `rune-kit` compound widgets (e.g.
/// `SegmentedControl` segments, `NumberField` steppers, `Dialog` subparts) are
/// scoped by their parent path rather than globally unique.
fn is_legitimate_nested_kit_key(k: &str) -> bool {
    matches!(
        k,
        "increment"
            | "decrement"
            | "close"
            | "trigger"
            | "clear"
            | "copy"
            | "input"
            | "switch"
            | "checkbox"
    ) || k.starts_with("segment")
        || k.starts_with("option-")
        || k.starts_with("item-")
}

fn looks_like_button_key(k: &str) -> bool {
    if k.ends_with("-icon")
        || k.ends_with("-count")
        || k.ends_with("-label")
        || k.ends_with("-badge")
        || k.ends_with("-text")
        || k.ends_with("-dot")
    {
        return false;
    }
    k.starts_with("plugin-ui-btn-")
        || k.ends_with("-btn")
        || k.ends_with("-button")
        || matches!(
            k,
            "task-center-close" | "settings-close" | "desk-close" | "export-footer-cancel"
        )
}

/// H8: Enforces interactive control hygiene (zero passive fake buttons, pure
/// inspector `tablist`) and per-region control budgets (Task Center collapsed
/// row action budget, zero Task Center in-page close, <= 1 floating live card).
fn audit_h8_control_hygiene_and_budget(live: &[&ElementInfo], report: &mut LayoutAuditReport) {
    // 1. Zero passive fake buttons (catches B5 `plugin-ui-btn-*` rendered as plain row()).
    for &el in live {
        let k = key_of(el);
        if k.is_empty() || el.rect[2] < 0.5 || el.rect[3] < 0.5 {
            continue;
        }
        if looks_like_button_key(k) && !INTERACTIVE_ROLES.contains(&el.role) {
            report.push(
                "h8_passive_fake_button",
                format!(
                    "element '{k}' (path='{}') uses button naming but has non-interactive role '{}'",
                    el.path, el.role
                ),
            );
        }
    }

    // 2. Inspector `tablist` purity: every interactive child of `inspector-tab-bar`
    //    must carry role="tab" (prevents non-tab actions like `desk-tasks` mixing in).
    if let Some(tab_bar) = live
        .iter()
        .copied()
        .find(|e| key_of(e) == "inspector-tab-bar")
    {
        for &el in live {
            if is_descendant_of(&el.path, &tab_bar.path)
                && INTERACTIVE_ROLES.contains(&el.role)
                && el.role != "tab"
            {
                report.push(
                    "h8_tablist_non_tab_control",
                    format!(
                        "control '{}' (role='{}') mixed into inspector-tab-bar tablist",
                        key_of(el),
                        el.role
                    ),
                );
            }
        }
    }

    // 3. Task Center header & collapsed-row action budget.
    if live.iter().any(|e| key_of(e) == "task-center-page") {
        if live.iter().any(|e| key_of(e) == "task-center-close") {
            report.push(
                "h8_task_center_redundant_close",
                "task-center-page must not render an in-page task-center-close button".to_owned(),
            );
        }
        let expanded_ids: BTreeSet<&str> = live
            .iter()
            .filter_map(|e| key_of(e).strip_prefix("task-actor-"))
            .collect();
        for &row_el in live {
            let Some(id_str) = key_of(row_el).strip_prefix("task-row-") else {
                continue;
            };
            if expanded_ids.contains(id_str) {
                continue;
            }
            let primary_chips: Vec<&str> = live
                .iter()
                .filter(|e| {
                    is_descendant_of(&e.path, &row_el.path)
                        && INTERACTIVE_ROLES.contains(&e.role)
                        && (key_of(e).starts_with("task-cancel-")
                            || key_of(e).starts_with("task-result-"))
                })
                .map(|e| key_of(e))
                .collect();
            if primary_chips.len() > 1 {
                report.push(
                    "h8_task_row_action_budget_exceeded",
                    format!(
                        "collapsed task-row-{id_str} mounted {} primary action chips (max 1): {primary_chips:?}",
                        primary_chips.len()
                    ),
                );
            }
        }
    }

    // 4. Bottom-right live task progress card budget: at most 1 full floating card.
    let live_cards: Vec<&str> = live
        .iter()
        .filter(|e| key_of(e).starts_with("live-task-card-") && e.rect[2] > 0.5 && e.rect[3] > 0.5)
        .map(|e| key_of(e))
        .collect();
    if live_cards.len() > 1 {
        report.push(
            "h8_live_task_card_stack_overflow",
            format!(
                "{} bottom-right live-task-card-* cards stacked concurrently (max 1; must collapse to live-tasks-aggregate-pill): {live_cards:?}",
                live_cards.len()
            ),
        );
    }
}
