use super::*;
use crate::test_support::{TestRuntime, TestWorkbench, cmd_shift_key};
use crate::window::{INSPECTOR_TOGGLE_KEY, TITLEBAR_SIDEBAR_KEY};

fn note(width: f32) -> TestRuntime {
    TestWorkbench::new()
        .with_file("旅行/潮汐笔记.md", "# 潮汐笔记\n\n观察潮池。")
        .open_markdown("旅行/潮汐笔记.md")
        .live()
        .boot((width, 840.), false)
}

#[test]
fn writing_defaults_and_keyboard_return_paths() {
    let mut rt = note(1380.);
    let id = rt.active_doc();
    let before = rt.doc_text(id);
    for key in [
        "navigation-column",
        "activity-bar",
        "workbench-menubar",
        "desk-tasks",
        "desk-close",
    ] {
        assert!(!rt.has_key(key), "{key}");
    }
    for key in [
        "actions-panel",
        "desk-comment",
        "desk-outline",
        "inspector-tab-bar",
        "status-tasks",
        "projection-control",
        "document-title",
    ] {
        assert!(rt.has_key(key), "{key}");
    }
    rt.click_settle("desk-all");
    assert!(rt.has_key("desk-results"));
    rt.click_settle("desk-clear");
    assert!(rt.has_key("desk-comment"));
    rt.press_key(Key::Text("no_such_action_592".into()));
    assert!(!rt.has_key("desk-comment"));
    rt.press_key(Key::Escape);
    let active_editor = rt.main_win().active_editor_key();
    assert!(rt.element(&active_editor).focused);
    rt.click_settle("desk-focus");
    assert!(!rt.has_key("actions-panel") && !rt.has_key("status-bar"));
    rt.press_key(Key::Escape);
    assert!(rt.has_key("actions-panel") && rt.has_key("status-bar"));
    if !cfg!(target_os = "macos") {
        rt.press_key(Key::Function(10));
        assert!(rt.has_key("workbench-menubar"));
        rt.press_key(Key::Escape);
        assert!(!rt.has_key("workbench-menubar"));
    }
    assert!(rt.main_win().search_host.outline().path().is_none());
    rt.click_settle("desk-outline");
    assert!(rt.settle_until(2_000, 5, |r| {
        matches!(
            r.state.windows[crate::state::MAIN_WINDOW_KEY]
                .search_host
                .outline()
                .phase(),
            crate::workspace_search::OutlinePhase::Ready
        )
    }));
    rt.click_settle("inspector-tab-actions");
    assert!(rt.main_win().search_host.outline().path().is_none());
    rt.click_settle(INSPECTOR_TOGGLE_KEY);
    assert!(!rt.has_key("actions-panel"));
    // Mod+Shift+P opens the transient Command Palette without reopening the sidebar (#542).
    rt.press(cmd_shift_key('p'));
    assert!(rt.element(commands::QUERY_KEY).focused);
    assert!(!rt.has_key("actions-panel"));
    rt.press_key(Key::Escape);
    let active_editor = rt.main_win().active_editor_key();
    assert!(rt.element(&active_editor).focused);
    // Mod+Alt+K / titlebar toggle explicitly opens the persistent Actions sidebar (#542).
    rt.click_settle(INSPECTOR_TOGGLE_KEY);
    assert!(rt.element(QUERY).focused);
    assert_eq!(rt.doc_text(id), before);
}

#[test]
fn split_tools_follow_the_pane_clicked_including_the_inactive_view_menu() {
    use crate::state::MAIN_WINDOW_KEY;
    let mut rt = TestWorkbench::new()
        .unwatched()
        .with_file("课上/笔记.md", "左栏")
        .with_file("课后/笔记.md", "右栏")
        .open_markdown("课上/笔记.md")
        .enable_all_plugins()
        .live()
        .boot_strict((1300., 780.), true);
    let left = rt.active_doc();
    rt.press_cmd('\\');
    rt.with_tx(|s, tx| {
        crate::workbench_host::open_workspace_path(s, MAIN_WINDOW_KEY, "课后/笔记.md", false, tx)
            .unwrap()
    });
    rt.settle_frames(5);
    let right = rt.active_doc();
    assert_ne!(left, right);
    assert_eq!(rt.main_win().sub.dock.pane_count(), 2);
    rt.settle();
    assert!(rt.has_text("课上  / ") && rt.has_text("课后  / "));
    for key in [
        "actions-panel",
        "format-doc-btn",
        "history-open-btn",
        "pane-2-projection-control",
        "pane-1-projection-control",
        "pane-2-document-title",
        "pane-1-document-title",
    ] {
        assert_eq!(
            rt.elements()
                .iter()
                .filter(|e| e.key.as_deref() == Some(key))
                .count(),
            1,
            "{key}"
        );
    }
    for key in ["workbench-menubar", "activity-bar", "pane-1-tab-overflow"] {
        assert!(!rt.has_key(key), "{key}");
    }
    rt.click_settle("pane-1-projection-control");
    rt.click_settle("pane-1-projection-reading");
    assert_eq!(rt.active_doc(), left);
    assert!(!rt.has_key("format-doc-btn"));
    rt.click_settle("pane-2-projection-control");
    rt.click_settle("pane-2-projection-live");
    assert_eq!(rt.active_doc(), right);
    rt.select_range(0.."右栏".len());
    rt.click_settle("selection-bold");
    assert_eq!(rt.doc_text(left), "左栏");
    assert_eq!(rt.doc_text(right), "**右栏**");
    rt.click_settle("selection-comment");
    let anchor = rt
        .main_win()
        .sub
        .comments_panel
        .composer_anchor
        .as_ref()
        .unwrap();
    assert_eq!(anchor.doc_id, right);
    assert_eq!(anchor.selector.exact, "右栏");
    assert!(
        rt.element(crate::comments_panel::COMMENTS_COMPOSER_INPUT_KEY)
            .focused
    );
    rt.click_settle("inspector-tab-actions");
    rt.click_settle(INSPECTOR_TOGGLE_KEY);
    assert!(!rt.has_key("actions-panel"));
    rt.press(cmd_shift_key('p'));
    assert!(rt.element(commands::QUERY_KEY).focused);
    assert!(!rt.has_key("actions-panel"));
    rt.press_key(Key::Escape);
    let active_editor = rt.main_win().active_editor_key();
    assert!(rt.element(&active_editor).focused);
    assert_eq!(rt.active_doc(), right);
}

#[test]
fn tab_titles_and_overflow_disambiguate_only_the_matching_path_suffix() {
    let mut rt = TestWorkbench::new()
        .unwatched()
        .with_file("A/课堂/笔记.md", "first")
        .with_file("B/课堂/笔记.md", "second")
        .with_file("B/课堂/复习.md", "third")
        .open_markdown("A/课堂/笔记.md")
        .open_markdown("B/课堂/笔记.md")
        .open_markdown("B/课堂/复习.md")
        .live()
        .boot_strict((1250., 780.), false);
    assert!(rt.has_text("A/课堂  / ") && rt.has_text("B/课堂  / "));
    rt.click_settle("tab-overflow-btn");
    assert!(rt.has_text("A/课堂 / 笔记.md") && rt.has_text("B/课堂 / 笔记.md"));
    assert!(!rt.has_text("课堂 / 复习.md"));
    rt.click_settle("tab-overflow-item-1");
    assert_eq!(rt.active_text(), "second");
    rt.press_cmd('w');
    rt.settle();
    assert!(!rt.has_text("A/课堂  / "));
}

#[test]
fn split_at_narrow_width_keeps_search_and_comments_reachable() {
    for (width, panes) in [(720., 2), (910., 3)] {
        let mut rt = note(width);
        for _ in 1..panes {
            rt.press_cmd('\\');
        }
        rt.settle();
        assert_eq!(rt.main_win().sub.dock.columns(), panes);
        assert!(!rt.has_key("actions-panel"));
        rt.click_settle(INSPECTOR_TOGGLE_KEY);
        assert!(rt.element(commands::QUERY_KEY).focused);
        rt.press_key(Key::Escape);
        rt.press(cmd_shift_key('m'));
        rt.settle();
        assert!(
            rt.element(crate::comments_panel::COMMENTS_COMPOSER_INPUT_KEY)
                .focused
        );
    }
}

#[test]
fn task_page_has_one_entry_and_keeps_disclosure_state_across_tabs() {
    use pica_workbench::tasks::{Completion, Scope, TaskKind};
    let mut rt = note(1380.);
    let id = rt.active_doc();
    let tasks = &mut rt
        .state
        .windows
        .get_mut(crate::state::MAIN_WINDOW_KEY)
        .unwrap()
        .sub
        .tasks;
    let token = tasks.begin(TaskKind::Export, Scope::Workspace, "Export");
    tasks.finish(token, Completion::Succeeded, "done", vec![], []);
    let toggle = format!("task-details-toggle-{}", token.id.0);
    let actor = format!("task-actor-{}", token.id.0);
    assert!(!rt.has_key("desk-tasks"));
    assert!(rt.has_key("status-tasks"));
    rt.click_settle("status-tasks");
    assert!(rt.has_key("task-center-page"));
    assert!(!rt.has_key("task-center-close"));
    rt.click_settle(&toggle);
    assert!(rt.has_key(&actor));
    rt.click_settle(&format!("tab-{id:?}"));
    assert!(rt.has_key("actions-panel"));
    assert!(!rt.has_key("desk-tasks") && !rt.has_key("status-tasks"));
    rt.click_settle("surface-tab-page:tasks");
    assert!(rt.has_key(&actor));
    rt.click_settle("close-surface-tab-page:tasks");
    assert!(!rt.has_key("desk-tasks") && rt.has_key("status-tasks"));
    rt.click_settle(INSPECTOR_TOGGLE_KEY);
    assert!(rt.has_key("status-tasks"));
    rt.click_settle("status-tasks");
    assert!(rt.has_key("task-center-empty"));
}

#[test]
fn compact_workspace_chooses_one_panel_and_preserves_access_to_commands() {
    let mut rt = note(900.);
    rt.click_settle("desk-focus");
    rt.click_settle(TITLEBAR_SIDEBAR_KEY);
    assert!(rt.has_key("navigation-column") && !rt.has_key("actions-panel"));
    rt.click_settle(INSPECTOR_TOGGLE_KEY);
    assert!(rt.has_key("actions-panel") && !rt.has_key("navigation-column"));
    let mut rt = note(760.);
    rt.click_settle(INSPECTOR_TOGGLE_KEY);
    assert!(rt.element(commands::QUERY_KEY).focused);
}

#[test]
fn issue_542_command_palette_vs_actions_panel_and_exact_focus_restoration() {
    use crate::comments_panel::COMMENTS_COMPOSER_INPUT_KEY;
    use crate::files_panel::FILES_TREE_SCROLL_KEY;
    use crate::state::MAIN_WINDOW_KEY;
    use crate::workspace_search::SEARCH_FIELD_KEY;

    let mut rt = TestWorkbench::new()
        .unwatched()
        .with_file("notes/focus.md", "# Focus\n\nAlpha beta gamma.\n")
        .open_markdown("notes/focus.md")
        .enable_all_plugins()
        .live()
        .boot_strict((1380., 840.), false);

    // 1. Focus Mode: Mod+Shift+P and Mod+K open transient Command Palette WITHOUT leaving Focus Mode.
    rt.click_settle("desk-focus");
    assert!(rt.main_win().focus_writing);
    assert!(!rt.has_key("actions-panel"));
    rt.press(cmd_shift_key('p'));
    assert!(rt.main_win().palette.is_open());
    assert!(rt.element(commands::QUERY_KEY).focused);
    assert!(rt.main_win().focus_writing);
    assert!(!rt.has_key("actions-panel"));
    rt.press_key(Key::Escape);
    assert!(!rt.main_win().palette.is_open());
    assert!(rt.main_win().focus_writing);
    assert!(rt.element(EDITOR_KEY).focused);

    rt.press_cmd('k');
    assert!(rt.main_win().palette.is_open());
    assert!(rt.main_win().focus_writing);
    rt.press_key(Key::Escape);
    assert!(rt.main_win().focus_writing);

    // Exit Focus Mode, verify Mod+Alt+K toggles the persistent right Actions sidebar.
    rt.press_key(Key::Escape);
    assert!(!rt.main_win().focus_writing);
    assert!(rt.has_key("actions-panel"));
    let mod_alt_k = rune::KeyEvent {
        key: Key::Text("k".into()),
        mods: rune::Mods {
            cmd: cfg!(any(target_os = "macos", target_os = "ios")),
            ctrl: !cfg!(any(target_os = "macos", target_os = "ios")),
            alt: true,
            ..rune::Mods::default()
        },
    };
    rt.press(mod_alt_k.clone());
    assert!(!rt.has_key("actions-panel"));
    rt.press(mod_alt_k);
    assert!(rt.has_key("actions-panel"));
    assert!(rt.element(QUERY).focused);

    // 2. Comments composer -> Find -> Esc returns focus directly to comment composer,
    //    and typing lands in the comment draft rather than the document body.
    rt.click_settle(INSPECTOR_TOGGLE_KEY);
    rt.select_range(9..14);
    rt.press(cmd_shift_key('m'));
    rt.settle();
    assert!(rt.element(COMMENTS_COMPOSER_INPUT_KEY).focused);
    rt.press_cmd('f');
    assert!(rt.main_win().find.is_open());
    assert!(rt.element(crate::find::QUERY_KEY).focused);
    rt.press_key(Key::Escape);
    assert!(!rt.main_win().find.is_open());
    assert!(
        rt.element(COMMENTS_COMPOSER_INPUT_KEY).focused,
        "Esc from Find should restore focus to the comment draft composer"
    );

    // 3. Comments composer -> Command Palette -> Esc & backdrop click both restore focus.
    rt.press(cmd_shift_key('p'));
    assert!(rt.element(commands::QUERY_KEY).focused);
    rt.press_key(Key::Escape);
    assert!(rt.element(COMMENTS_COMPOSER_INPUT_KEY).focused);

    rt.press_cmd('k');
    assert!(rt.element(commands::QUERY_KEY).focused);
    let overlay_rect = rt.element(commands::PALETTE_KEY).rect;
    let (bx, by) = (overlay_rect[0] + 8.0, overlay_rect[1] + 8.0);
    rt.pointer_move(bx, by);
    rt.pointer_down(bx, by);
    rt.pointer_up(bx, by);
    rt.settle();
    assert!(!rt.main_win().palette.is_open());
    assert!(
        rt.element(COMMENTS_COMPOSER_INPUT_KEY).focused,
        "Backdrop click on Command Palette should restore focus to the comment draft composer"
    );

    // 4. Workspace Search -> Quick Open -> Esc returns to Workspace Search input.
    rt.press(cmd_shift_key('f'));
    rt.settle();
    assert!(rt.element(SEARCH_FIELD_KEY).focused);
    rt.press_cmd('p');
    assert!(rt.main_win().sub.quick_open.is_open());
    rt.press_key(Key::Escape);
    assert!(!rt.main_win().sub.quick_open.is_open());
    assert!(
        rt.element(SEARCH_FIELD_KEY).focused,
        "Esc from Quick Open should restore focus to workspace search"
    );

    // 5. Files sidebar -> Command Palette -> Esc returns to Files sidebar.
    rt.with_tx(|s, tx| {
        s.with_window_mut(MAIN_WINDOW_KEY, |w| {
            w.search_open = false;
            w.outline_inspector_open = false;
            w.sub.sidebar_collapsed = false;
            w.sub.sidebar_tab = crate::workbench_host::SidebarTab::Files;
        });
        tx.focus_when_shown(FILES_TREE_SCROLL_KEY, false);
    });
    rt.settle();
    assert!(rt.element(FILES_TREE_SCROLL_KEY).focused);
    rt.press(cmd_shift_key('p'));
    assert!(rt.element(commands::QUERY_KEY).focused);
    rt.press_key(Key::Escape);
    assert!(
        rt.element(FILES_TREE_SCROLL_KEY).focused,
        "Esc from Command Palette should restore focus to Files sidebar"
    );

    // 6. Export drawer closes on Esc immediately after opening and restores focus.
    rt.with_tx(|s, tx| {
        crate::workbench_host::dispatch_command_effect(
            s,
            MAIN_WINDOW_KEY,
            crate::commands::CommandEffect::ExportDocument,
            tx,
        );
    });
    rt.settle();
    assert!(rt.main_win().sub.export_panel.is_open());
    rt.press_key(Key::Escape);
    assert!(!rt.main_win().sub.export_panel.is_open());
    assert!(rt.element(FILES_TREE_SCROLL_KEY).focused);
}
