//! Regression and layout-audit suite for Issue #596:
//! - Task Center Tab visual refactor (dark/light × wide/narrow, quick filters,
//!   1-primary-action collapsed row budget, aggregate pill when >1 active tasks).
//! - P0 fixes B1–B5 and Close/Cancel deduplication D1–D5 & D22.
//! - Planted-bug proof that H7 & H8 reject every regression class.
//! - Tightened `#583` Permission Approval modal (Allow once / Always allow /
//!   Deny + collapsible technical details).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;

#[cfg(feature = "script-plugins")]
use pica_workbench::plugin_host::PluginUiNode;
use pica_workbench::plugin_security::{
    ApprovalReason, ManifestPermissionRequest, PluginApprovalStore, TrustDecision,
};
use pica_workbench::tasks::{Completion, Phase, Scope, TaskActor, TaskKind};
#[cfg(feature = "script-plugins")]
use rune::col;
use rune::{Cx, Env, Runtime};

use crate::layout_audit::{audit_elements, audit_runtime};
use crate::plugin_approval_ui::{
    APPROVAL_ALLOW_ONCE_BTN_KEY, APPROVAL_APPROVE_BTN_KEY, APPROVAL_DENY_BTN_KEY,
    APPROVAL_TECH_TOGGLE_KEY, PluginApprovalModalState, decision_card_modal,
};
#[cfg(feature = "script-plugins")]
use crate::plugins::render_plugin_ui_node_with_action;
use crate::state::{MAIN_WINDOW_KEY, RightInspectorTab};
use crate::status_chrome::{
    LIVE_TASKS_AGGREGATE_PILL_KEY, ResultAction, SaveIndicatorKind, StatusAction, StatusBarProps,
    TASK_PAGE_KEY, TaskActionPayload, TaskCenterHost, TaskProgress,
};
use crate::test_support::TestWorkbench;
use crate::theme::WorkbenchTheme;

#[test]
fn task_center_tab_filters_row_budget_and_aggregate_pill_pass_matrix_audit() {
    for (dark, size, label) in [
        (true, (1280.0, 820.0), "dark-wide"),
        (false, (1280.0, 820.0), "light-wide"),
        (true, (740.0, 760.0), "dark-narrow"),
        (false, (740.0, 760.0), "light-narrow"),
    ] {
        let mut rt = TestWorkbench::new()
            .unwatched()
            .with_file("notes/doc.md", "# Doc\n\nBody.\n")
            .open_markdown("notes/doc.md")
            .live()
            .boot_strict(size, dark);

        // 1. Single active long-running task renders one live card.
        let mut first_id = None;
        let mut second_id = None;
        let mut agent_id = None;
        let mut failed_id = None;
        rt.with_tx(|s, _| {
            let tasks = &mut s.windows.get_mut(MAIN_WINDOW_KEY).unwrap().sub.tasks;
            let t1 = tasks.begin_with_actor(
                TaskKind::Export,
                Scope::Workspace,
                TaskActor::Exporter,
                "Export PDF",
            );
            let t1 = tasks
                .enter(
                    t1,
                    Phase::Running,
                    TaskProgress::Stage {
                        label: "menu.export",
                        step: 1,
                        total: 2,
                        status: "Typst".to_owned(),
                    },
                    Some(Box::new(|| {})),
                )
                .unwrap();
            first_id = Some(t1.id);
        });
        rt.settle();
        assert!(rt.has_key(&format!("live-task-card-{}", first_id.unwrap().0)));
        assert!(!rt.has_key(LIVE_TASKS_AGGREGATE_PILL_KEY));
        audit_runtime(&rt).assert_clean(&format!("single-live-task-{label}"));

        // 2. Adding a 2nd concurrent active task collapses into ONE aggregate pill.
        rt.with_tx(|s, _| {
            let tasks = &mut s.windows.get_mut(MAIN_WINDOW_KEY).unwrap().sub.tasks;
            let t2 = tasks.begin_with_actor(
                TaskKind::Import,
                Scope::Workspace,
                TaskActor::Media,
                "Import assets",
            );
            let t2 = tasks
                .enter(
                    t2,
                    Phase::Running,
                    TaskProgress::Count {
                        label: "tasks.import_files",
                        done: 3,
                        total: 4,
                    },
                    Some(Box::new(|| {})),
                )
                .unwrap();
            second_id = Some(t2.id);

            // Finished Agent task carrying TWO result actions: collapsed row must
            // only display 1 primary action chip (task-result-{id}-0).
            let t_agent = tasks.record_completed_with_actor(
                TaskKind::Agent,
                Scope::Workspace,
                TaskActor::Agent(Some("Claude".to_owned())),
                "Edited doc.md",
                Completion::Succeeded,
                "3 changes",
                vec![],
                [
                    TaskActionPayload::open_review(),
                    TaskActionPayload::open_document("notes/doc.md"),
                ],
                true,
            );
            agent_id = Some(t_agent.id);

            let t_fail = tasks.record_completed_with_actor(
                TaskKind::Sync,
                Scope::Workspace,
                TaskActor::Backup,
                "Sync snapshot",
                Completion::Failed,
                "Remote unreachable",
                vec!["Retry later".to_owned()],
                [],
                true,
            );
            failed_id = Some(t_fail.id);
        });
        rt.settle();
        assert!(!rt.has_key_prefix("live-task-card-"));
        assert!(rt.has_key(LIVE_TASKS_AGGREGATE_PILL_KEY));
        audit_runtime(&rt).assert_clean(&format!("aggregate-pill-{label}"));

        // 3. Clicking the aggregate pill opens/focuses the standalone Task Center Tab.
        rt.click_settle(LIVE_TASKS_AGGREGATE_PILL_KEY);
        assert!(rt.has_key(TASK_PAGE_KEY));
        assert!(!rt.has_key("task-center-close"));
        assert!(!rt.has_key("desk-tasks"));
        audit_runtime(&rt).assert_clean(&format!("task-center-all-{label}"));

        // Collapsed multi-action row budget: only index 0 visible while collapsed.
        let aid = agent_id.unwrap().0;
        assert!(rt.has_key(&format!("task-result-{aid}-0")));
        assert!(!rt.has_key(&format!("task-result-{aid}-1")));
        assert!(!rt.has_key(&format!("task-copy-details-{aid}")));

        // Expanding reveals secondary result action, actor badge, and copy button.
        rt.click_settle(&format!("task-details-toggle-{aid}"));
        assert!(rt.has_key(&format!("task-actor-{aid}")));
        assert!(rt.has_key(&format!("task-result-{aid}-1")));
        assert!(rt.has_key(&format!("task-copy-details-{aid}")));
        audit_runtime(&rt).assert_clean(&format!("task-center-expanded-{label}"));

        // Quick filters narrow rows cleanly.
        let fid = failed_id.unwrap().0;
        rt.click_settle("task-filter-attention");
        assert!(rt.has_key(&format!("task-row-{fid}")));
        assert!(!rt.has_key(&format!("task-row-{aid}")));
        audit_runtime(&rt).assert_clean(&format!("task-center-attention-{label}"));

        rt.click_settle("task-filter-agent");
        assert!(rt.has_key(&format!("task-row-{aid}")));
        assert!(!rt.has_key(&format!("task-row-{fid}")));

        rt.click_settle("task-filter-all");
        assert!(rt.has_key(&format!("task-row-{aid}")));
        assert!(rt.has_key(&format!("task-row-{fid}")));
        assert!(rt.has_key(&format!("task-row-{}", first_id.unwrap().0)));
        assert!(rt.has_key(&format!("task-row-{}", second_id.unwrap().0)));
    }
}

#[test]
fn single_file_mode_has_zero_duplicate_keys_b1_b2_and_status_conflict_opens_comparison_b4() {
    let mut rt = TestWorkbench::new()
        .unwatched()
        .with_file("solo.md", "# Solo\n\nLocal edit.\n")
        .open_markdown("solo.md")
        .enable_all_plugins()
        .live()
        .boot_strict((1280.0, 820.0), true);

    // Switch session to SingleFile mode and open right inspector (Actions & Comments) ->
    // verify B1 (toggle-comments-inspector) & B2 (format-doc-btn / history-open-btn) never collide.
    let doc_id = rt.active_doc();
    let abs = rt.state.workspace.root().join("solo.md");
    rt.with_tx(|s, _| {
        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.sub.session_mode = crate::workbench_host::WindowSessionMode::SingleFile {
            file_rel: "solo.md".to_owned(),
        };
        w.outline_inspector_open = true;
        w.right_inspector_tab = RightInspectorTab::Actions;
    });
    rt.settle();
    audit_runtime(&rt).assert_clean("single-file-actions-inspector-b1-b2");

    rt.with_tx(|s, _| {
        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.right_inspector_tab = RightInspectorTab::Comments;
    });
    rt.settle();
    audit_runtime(&rt).assert_clean("single-file-comments-inspector-b1");

    // B4: Conflict state in StatusBar dispatches CompareConflict (opens comparison dialog),
    // NOT SaveActiveDocument!
    std::fs::write(&abs, "# Solo\n\nExternal disk version.\n").unwrap();
    rt.with_tx(|s, _| {
        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.sub.autosave.mark_conflict(doc_id);
        w.sub.hidden_conflict_docs.insert(doc_id);
    });
    rt.settle();
    rt.click_settle("status-document-label");
    assert!(
        rt.main_win().sub.comparison.is_open() && rt.has_key("comparison-dialog-dialog"),
        "clicking Conflict status badge must open disk comparison dialog, not overwrite save"
    );
    audit_runtime(&rt).assert_clean("status-conflict-comparison-dialog-b4-d4");
}

#[cfg(feature = "script-plugins")]
#[test]
fn plugin_ui_button_b5_is_real_interactive_button_and_hot_reload_dedups_d22() {
    struct App {
        node: PluginUiNode,
        triggered: Vec<String>,
    }
    let node = PluginUiNode::Card {
        title: "Checks".to_owned(),
        subtitle: None,
        badge: None,
        tone: pica_workbench::plugin_host::UiTone::Accent,
        children: vec![PluginUiNode::Button {
            id: "run-now".to_owned(),
            label: "Run Check".to_owned(),
            action: "checks.run".to_owned(),
        }],
    };
    let mut rt = Runtime::new(
        App {
            node: node.clone(),
            triggered: Vec::new(),
        },
        |s: &App, _cx: &mut Cx<App>| {
            let theme = WorkbenchTheme::new(true);
            col()
                .w_full()
                .h_full()
                .padding(12.0)
                .child(render_plugin_ui_node_with_action(
                    &s.node,
                    theme,
                    |app: &mut App, act, _| {
                        app.triggered.push(act);
                    },
                ))
        },
        (480.0, 260.0),
        Env::new(true, 1.0),
    );
    rt.frame(0.0);
    let btn = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("plugin-ui-btn-run-now"))
        .expect("plugin button mounted");
    assert_eq!(btn.role, "button");
    rt.click("plugin-ui-btn-run-now");
    rt.frame(0.016);
    assert_eq!(rt.state.triggered, vec!["checks.run".to_owned()]);

    // D22: Error card + panel frame must mount strictly 1 Reload and 1 Disable button.
    let mut panel_rt = Runtime::new(
        App {
            node,
            triggered: Vec::new(),
        },
        |_s: &App, _cx: &mut Cx<App>| {
            let theme = WorkbenchTheme::new(true);
            col().w_full().h_full().child(
                crate::plugin_runtime::ui_bridge::render_plugin_panel_frame::<App>(
                    "demo.plugin",
                    "Demo",
                    "1.0.0",
                    true,
                    false,
                    crate::plugin_runtime::ui_bridge::render_panel_error_card::<App>(
                        "demo.plugin",
                        "Demo",
                        "syntax error",
                        true,
                        theme,
                        |_, _| {},
                        |_, _| {},
                    ),
                    theme,
                    |_, _| {},
                    |_, _| {},
                ),
            )
        },
        (360.0, 400.0),
        Env::new(true, 1.0),
    );
    panel_rt.frame(0.0);
    let els = panel_rt.elements();
    let reload_count = els
        .iter()
        .filter(|e| e.key.as_deref().is_some_and(|k| k.contains("reload-btn")))
        .count();
    let disable_count = els
        .iter()
        .filter(|e| e.key.as_deref().is_some_and(|k| k.contains("disable-btn")))
        .count();
    assert_eq!(reload_count, 1, "D22: expected 1 Reload button");
    assert_eq!(disable_count, 1, "D22: expected 1 Disable button");
    let report = audit_elements(&els, (360.0, 400.0));
    report.assert_clean("D22-panel-error-frame");
}

#[test]
fn permission_approval_modal_supports_allow_once_always_allow_and_tech_toggle() {
    struct App {
        modal: PluginApprovalModalState,
        store: PluginApprovalStore,
        allow_once_hits: usize,
        always_hits: usize,
        deny_hits: usize,
    }
    let req = ManifestPermissionRequest {
        permissions: vec!["doc.read".to_owned(), "net.http".to_owned()],
        allowed_domains: vec!["api.example.com".to_owned()],
        ..ManifestPermissionRequest::default()
    };
    let decision = TrustDecision::NeedsApproval {
        reason: ApprovalReason::NotYetApproved,
        missing_permissions: req.permissions.clone(),
        missing_domains: req.allowed_domains.clone(),
        missing_dirs: Vec::new(),
        missing_commands: Vec::new(),
        missing_secrets: Vec::new(),
        current_content_hash: "a".repeat(64),
        approved_content_hash: None,
    };
    let modal = PluginApprovalModalState::from_trust_decision(
        "ext.demo".to_owned(),
        "Demo Helper".to_owned(),
        "Helps summarize notes.".to_owned(),
        PathBuf::from("/tmp/demo"),
        req,
        decision,
        Some(0.0),
        None,
    )
    .unwrap();
    assert!(!modal.show_technical_details);

    let mut rt = Runtime::new(
        App {
            modal,
            store: PluginApprovalStore::in_memory(),
            allow_once_hits: 0,
            always_hits: 0,
            deny_hits: 0,
        },
        |s: &App, _cx: &mut Cx<App>| {
            decision_card_modal::<App>(
                &s.modal,
                WorkbenchTheme::new(true),
                |app, _| {
                    if app.modal.try_approve_once(&mut app.store).unwrap_or(false) {
                        app.allow_once_hits += 1;
                    }
                },
                |app, _| {
                    if app.modal.try_approve(&mut app.store).unwrap_or(false) {
                        app.always_hits += 1;
                    }
                },
                |app, _| app.deny_hits += 1,
                |app, _| app.modal.toggle_technical_details(),
            )
        },
        (800.0, 620.0),
        Env::new(true, 1.0),
    );
    rt.frame(0.0);
    assert!(rt.find(APPROVAL_DENY_BTN_KEY).is_some());
    assert!(rt.find(APPROVAL_ALLOW_ONCE_BTN_KEY).is_some());
    assert!(rt.find(APPROVAL_APPROVE_BTN_KEY).is_some());
    assert!(rt.find("plugin-approval-tech-details").is_none());

    // Toggle technical details open.
    rt.click(APPROVAL_TECH_TOGGLE_KEY);
    rt.frame(0.016);
    assert!(rt.find("plugin-approval-tech-details").is_some());

    // Before settle window elapses, Allow Once must be blocked.
    rt.click(APPROVAL_ALLOW_ONCE_BTN_KEY);
    rt.frame(0.032);
    assert_eq!(rt.state.allow_once_hits, 0);

    // Advance virtual clock past SETTLE_GUARD_MS and verify Allow Once succeeds.
    rt.state.modal.settle.tick_clock(1.0);
    rt.frame(1.0);
    rt.click(APPROVAL_ALLOW_ONCE_BTN_KEY);
    rt.frame(1.016);
    assert_eq!(rt.state.allow_once_hits, 1);
    assert!(rt.state.store.get("ext.demo").is_some());
}

#[test]
fn h7_and_h8_catch_planted_duplicate_actions_fake_buttons_and_card_overflow() {
    use rune::ElementInfo;
    fn el(path: &str, key: &str, role: &'static str, rect: [f32; 4]) -> ElementInfo {
        ElementInfo {
            path: path.to_owned(),
            key: Some(key.to_owned()),
            role,
            label: Some(key.to_owned()),
            rect,
            target: rect,
            opacity: 1.0,
            ..ElementInfo::default()
        }
    }

    let planted = vec![
        // H7: dual Task Center close buttons
        el(
            "root/tabs/close-surface-tab-page:tasks",
            "close-surface-tab-page:tasks",
            "button",
            [10., 10., 20., 20.],
        ),
        el(
            "root/task-center-page",
            "task-center-page",
            "tabpanel",
            [0., 40., 800., 500.],
        ),
        el(
            "root/task-center-page/task-center-close",
            "task-center-close",
            "button",
            [760., 50., 20., 20.],
        ),
        // H8: passive fake plugin button with empty role
        el(
            "root/settings/plugin-ui-btn-dead",
            "plugin-ui-btn-dead",
            "",
            [20., 120., 80., 28.],
        ),
        // H8: non-tab button mixed into inspector-tab-bar
        el(
            "root/inspector-tab-bar",
            "inspector-tab-bar",
            "tablist",
            [500., 40., 280., 36.],
        ),
        el(
            "root/inspector-tab-bar/desk-tasks",
            "desk-tasks",
            "button",
            [700., 42., 60., 30.],
        ),
        // H8: collapsed task row exceeding 1 primary action chip
        el(
            "root/task-center-page/task-row-7",
            "task-row-7",
            "group",
            [20., 200., 700., 40.],
        ),
        el(
            "root/task-center-page/task-row-7/task-result-7-0",
            "task-result-7-0",
            "button",
            [500., 206., 60., 24.],
        ),
        el(
            "root/task-center-page/task-row-7/task-result-7-1",
            "task-result-7-1",
            "button",
            [570., 206., 60., 24.],
        ),
        // H8: 2 stacked bottom-right live task cards
        el(
            "root/toast/live-task-card-1",
            "live-task-card-1",
            "status",
            [460., 400., 316., 60.],
        ),
        el(
            "root/toast/live-task-card-2",
            "live-task-card-2",
            "status",
            [460., 470., 316., 60.],
        ),
    ];

    let report = audit_elements(&planted, (800.0, 600.0));
    let checks: Vec<&str> = report.violations.iter().map(|v| v.check).collect();
    assert!(
        checks.contains(&"h7_duplicate_semantic_action"),
        "{checks:?}"
    );
    assert!(checks.contains(&"h8_passive_fake_button"), "{checks:?}");
    assert!(checks.contains(&"h8_tablist_non_tab_control"), "{checks:?}");
    assert!(
        checks.contains(&"h8_task_center_redundant_close"),
        "{checks:?}"
    );
    assert!(
        checks.contains(&"h8_task_row_action_budget_exceeded"),
        "{checks:?}"
    );
    assert!(
        checks.contains(&"h8_live_task_card_stack_overflow"),
        "{checks:?}"
    );

    // Smoke check StatusBarProps conflict dispatch directly.
    let mut fired = Vec::new();
    let mut sb_rt = Runtime::new(
        Vec::<StatusAction>::new(),
        |_s: &Vec<StatusAction>, _cx: &mut Cx<Vec<StatusAction>>| {
            let mut ov = Vec::new();
            crate::status_chrome::status_bar_view(
                &StatusBarProps {
                    document_save: Some(SaveIndicatorKind::Conflict),
                    ..StatusBarProps::default()
                },
                &TaskCenterHost::new(),
                &crate::status_chrome::NotificationCenterHost::new(),
                WorkbenchTheme::new(true),
                &mut ov,
                |log: &mut Vec<StatusAction>, act, _| log.push(act),
            )
        },
        (800.0, 40.0),
        Env::new(true, 1.0),
    );
    sb_rt.frame(0.0);
    sb_rt.click("status-document-label");
    sb_rt.frame(0.016);
    fired.extend(sb_rt.state.clone());
    assert_eq!(fired, vec![StatusAction::CompareConflict]);
    let _ = ResultAction::OpenReview;
}

#[test]
fn long_breadcrumb_and_long_save_error_never_overlap_across_widths() {
    let _locale = crate::i18n::with_test_locale(crate::i18n::SIMPLIFIED_CHINESE);
    let rel = "60-科研/01-在研项目/01-面孔时空表征几何/00_big_picture/00-研究总纲与BigPicture.md";
    for (size, tag) in [
        ((1280.0, 820.0), "long-crumb-save-error-1280"),
        ((900.0, 820.0), "long-crumb-save-error-900"),
    ] {
        let mut rt = TestWorkbench::new()
            .unwatched()
            .with_file(rel, "# 00 研究总纲与 Big Picture\n\nBody.\n")
            .open_markdown(rel)
            .live()
            .boot_strict(size, true);
        let doc_id = rt.active_doc();
        rt.with_tx(|s, _| {
            s.windows
                .get_mut(MAIN_WINDOW_KEY)
                .unwrap()
                .sub
                .save_errors
                .insert(doc_id, format!("not found: {rel}"));
        });
        rt.settle();
        assert!(rt.has_key("location-save-failed"));
        assert!(rt.has_key("location-retry-save"));
        audit_runtime(&rt).assert_clean(tag);
    }
}

#[test]
fn missing_on_disk_conflict_banner_replaces_top_error_and_omits_compare_and_load() {
    let _locale = crate::i18n::with_test_locale(crate::i18n::SIMPLIFIED_CHINESE);
    let rel = "60-科研/01-在研项目/01-面孔时空表征几何/00_big_picture/00-研究总纲与BigPicture.md";
    let mut rt = TestWorkbench::new()
        .unwatched()
        .with_file(rel, "# 00 研究总纲与 Big Picture\n\nBody.\n")
        .open_markdown(rel)
        .live()
        .boot_strict((1280.0, 820.0), true);
    let doc_id = rt.active_doc();
    let abs = rt.state.workspace.root().join(rel);
    std::fs::remove_file(&abs).unwrap();

    rt.with_tx(|s, tx| {
        crate::workbench_host::reconcile_open_documents(s, MAIN_WINDOW_KEY, tx);
    });
    rt.settle();

    assert!(rt.main_win().sub.missing_on_disk_docs.contains(&doc_id));
    assert!(rt.has_key("disk-conflict-banner"));
    assert!(rt.has_key("disk-conflict-save-as"));
    assert!(rt.has_key("disk-conflict-hide"));
    assert!(!rt.has_key("disk-conflict-compare"));
    assert!(!rt.has_key("disk-conflict-load-disk"));
    assert!(!rt.has_key("location-save-failed"));
    assert!(!rt.has_key("location-retry-save"));
    let expected_msg =
        crate::i18n::tr_fmt!("shell.disk_missing", name => "00-研究总纲与BigPicture.md");
    assert!(
        rt.has_text(&expected_msg),
        "missing expected copy: {expected_msg:?}"
    );
    audit_runtime(&rt).assert_clean("missing-on-disk-conflict-banner-1280");
}
