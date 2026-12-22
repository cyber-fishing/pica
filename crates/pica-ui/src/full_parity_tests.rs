//! End-to-end headless `rune::Runtime` parity tests exercising the integrated
//! `WorkbenchState` + `view::view` + `window::app` across every major feature area
//! and Rune-native capability.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;

use pica_editor::ProjectionPolicy;
use pica_workbench::plugins::ids as plugin_ids;
use rune::{Key, KeyEvent, Mods};
use tempfile::TempDir;

use crate::state::{MAIN_WINDOW_KEY, WorkbenchRead as _, WorkbenchState};
use crate::status_chrome::{STATUS_PROBLEMS_KEY, STATUS_REVIEW_KEY};
use crate::test_support::{
    FRAME_DT, MINIMAL_PDF_BYTES, MINIMAL_PNG_BYTES, TestRuntime, TestWorkbench,
    platform_primary_mods, shift_key, wait_until,
};
use crate::window::INSPECTOR_TOGGLE_KEY;
use crate::workbench_chrome::{
    ACTIVITY_FILES_KEY, ACTIVITY_PUBLISH_KEY, ACTIVITY_SEARCH_KEY, ACTIVITY_SETTINGS_KEY,
};
use crate::workbench_host::{ActiveSurface, SidebarTab};

const WELCOME_PARITY_MD: &str = "---\ntitle: 欢迎 🙂\ndraft: true\n---\n\n# 欢迎使用 Pica\r\n\r\n- [ ] 待办事项\r\n\r\n> [!NOTE]\r\n> 这是一条提示\r\n\r\n---\r\n\r\n$$\r\nE = mc^2\r\n$$\r\n\r\n| 名称 | 状态 |\r\n| --- | --- |\r\n| Rune | 就绪 |\r\n\r\n```rust\r\nfn main() {}\r\n```\r\n\r\n```mermaid\r\ngraph LR\r\n  A[Start] --> B[End]\r\n```\r\n\r\nEnd paragraph.\r\n";

fn parity_wb() -> TestWorkbench {
    TestWorkbench::new()
        .with_files(&[
            ("welcome.md", WELCOME_PARITY_MD),
            ("second.md", "# Second Note\n\nHello Rune!\n"),
            ("notes/nested.md", "# Nested 中文\n"),
        ])
        .enable_all_plugins()
        .open_markdown("welcome.md")
}

fn boot_parity(size: (f32, f32)) -> TestRuntime {
    parity_wb().boot(size, false)
}

#[test]
fn activity_bar_switches_all_sidebars_and_surfaces_end_to_end() {
    let mut rt = boot_parity((1280.0, 800.0));

    rt.open_navigation();
    for key in [
        ACTIVITY_FILES_KEY,
        ACTIVITY_SEARCH_KEY,
        ACTIVITY_PUBLISH_KEY,
        ACTIVITY_SETTINGS_KEY,
        INSPECTOR_TOGGLE_KEY,
        STATUS_PROBLEMS_KEY,
        STATUS_REVIEW_KEY,
    ] {
        assert!(rt.has_key(key), "missing chrome button {key}");
    }

    let initial_inspector = rt.main_win().outline_inspector_open;
    rt.click_frame(INSPECTOR_TOGGLE_KEY);
    assert_eq!(rt.main_win().outline_inspector_open, !initial_inspector);
    rt.click_frame(INSPECTOR_TOGGLE_KEY);
    assert_eq!(rt.main_win().outline_inspector_open, initial_inspector);

    rt.click_frame(ACTIVITY_SEARCH_KEY);
    assert_eq!(rt.main_win().sub.sidebar_tab, SidebarTab::Search);
    assert!(rt.has_key(crate::workspace_search::SEARCH_FIELD_KEY));

    rt.click_frame(ACTIVITY_PUBLISH_KEY);
    assert_eq!(rt.main_win().sub.sidebar_tab, SidebarTab::Publish);
    assert!(rt.has_key(crate::publish_panel::PUBLISH_SIDEBAR_KEY));

    rt.click_frame(ACTIVITY_FILES_KEY);
    assert_eq!(rt.main_win().sub.sidebar_tab, SidebarTab::Files);

    rt.click_frame("location-crumb-root");
    assert_eq!(
        rt.main_win().sub.active_surface,
        ActiveSurface::FolderBrowser
    );

    rt.click_frame(STATUS_PROBLEMS_KEY);
    assert_eq!(rt.main_win().sub.active_surface, ActiveSurface::Problems);

    rt.click_frame(STATUS_REVIEW_KEY);
    assert_eq!(rt.main_win().sub.active_surface, ActiveSurface::Review);

    rt.click_frame(ACTIVITY_SETTINGS_KEY);
    assert!(rt.main_win().settings_panel.is_open());
    assert!(rt.has_key(crate::settings::PANEL_KEY));

    let doc_id = rt.active_doc();
    rt.click_settle(&format!("tab-{doc_id:?}"));
    assert!(!rt.main_win().settings_panel.is_open());
    assert_eq!(rt.main_win().sub.active_surface, ActiveSurface::Document);
    assert!(rt.has_key(crate::view::EDITOR_KEY));
}

#[test]
fn live_mode_renders_rich_islands_and_task_checkbox_toggles_single_rope() {
    let mut rt = parity_wb().live().boot((1280.0, 900.0), false);
    let doc_id = rt.active_doc();
    let end = rt.doc_text(doc_id).len();
    rt.place_caret(end);

    assert!(rt.has_key_prefix("task-checkbox-"));
    assert!(rt.has_key_prefix("rich-table-"));
    assert!(rt.has_key_prefix("mermaid-"));

    let cb_key = rt.find_key_prefix("task-checkbox-").unwrap();
    rt.click_frame(&cb_key);
    assert!(rt.doc_text(doc_id).contains("- [x] 待办事项"));
}

#[test]
fn quick_open_shortcut_opens_overlay_filters_and_switches_document() {
    let mut rt = boot_parity((1200.0, 800.0));
    rt.press(KeyEvent {
        key: Key::Command('p'),
        mods: platform_primary_mods(),
    });
    assert!(rt.main_win().sub.quick_open.is_open());
    assert!(rt.has_key(crate::quick_open::QUICK_OPEN_QUERY_KEY));

    assert!(rt.settle_until(3_000, 2, |r| {
        !r.state.windows[MAIN_WINDOW_KEY]
            .sub
            .quick_open
            .rows()
            .is_empty()
    }));
    rt.key(Key::Text("nested".to_owned()).into());
    assert!(rt.settle_until(3_000, 3, |r| {
        r.state.windows[MAIN_WINDOW_KEY]
            .sub
            .quick_open
            .rows()
            .first()
            .is_some_and(|row| row.path.as_str() == "notes/nested.md")
    }));
    rt.press_key(Key::Enter);
    rt.settle();
    assert!(!rt.main_win().sub.quick_open.is_open());
    let active = rt.active_doc();
    assert_eq!(
        rt.state.document_path(active).map(|p| p.as_str()),
        Some("notes/nested.md")
    );
}

#[test]
fn disabling_official_plugins_updates_activity_bar_and_closes_owned_surfaces() {
    let mut rt = boot_parity((1280.0, 800.0));

    rt.open_navigation();
    rt.click_frame(STATUS_PROBLEMS_KEY);
    assert_eq!(rt.main_win().sub.active_surface, ActiveSurface::Problems);

    {
        let p = &mut rt.main_win_mut().settings_panel;
        p.set_plugin_enabled(plugin_ids::MARKDOWN_CHECKS, false);
        p.set_plugin_enabled(plugin_ids::SITE_PUBLISHING, false);
        assert!(p.save());
    }
    rt.invalidate();
    rt.step();
    rt.settle();

    assert_eq!(rt.main_win().sub.active_surface, ActiveSurface::Document);
    assert!(!rt.has_key(STATUS_PROBLEMS_KEY));
    assert!(!rt.has_key(ACTIVITY_PUBLISH_KEY));

    rt.click_frame(ACTIVITY_SETTINGS_KEY);
    assert!(rt.has_key("settings-nav-backup"));
    assert!(!rt.has_key("settings-nav-all"));
    rt.click_frame("settings-nav-backup");
    assert_eq!(
        rt.main_win().settings_panel.active_section(),
        crate::settings_sections::SettingsSection::Backup
    );
    {
        let p = &mut rt.main_win_mut().settings_panel;
        p.set_plugin_enabled(plugin_ids::BACKUP_SYNC, false);
        assert!(p.save());
    }
    rt.invalidate();
    rt.step();
    assert!(!rt.has_key("settings-nav-backup"));
    assert_eq!(
        rt.main_win().settings_panel.active_section(),
        crate::settings_sections::SettingsSection::General,
        "disabling the active Backup plugin section must fall back deterministically to General"
    );
}

#[test]
fn status_bar_and_location_bar_adapt_to_compact_viewport() {
    let mut rt = boot_parity((600.0, 700.0));
    rt.step();
    assert!(rt.main_win().sub.viewport_width <= 601.0);
    assert!(rt.has_key(crate::status_chrome::STATUS_BAR_KEY));
    assert!(rt.has_key("document-status"));
}

#[test]
fn split_pane_renders_real_rune_kit_dock_and_closes_cleanly() {
    let mut rt = boot_parity((1280.0, 800.0));
    rt.press(KeyEvent {
        key: Key::Command('\\'),
        mods: platform_primary_mods(),
    });
    assert_eq!(rt.main_win().sub.dock.pane_count(), 2);
    assert!(rt.has_key("workbench-dock-main") && rt.has_key("pane-1") && rt.has_key("pane-2"));

    rt.click_frame("pane-2-close-pane");
    assert_eq!(rt.main_win().sub.dock.pane_count(), 1);
    assert!(!rt.has_key("pane-2"));
}

#[test]
fn switch_workspace_rebinds_files_and_workspace_root() {
    let (_temp1, mut state) = parity_wb().into_state();
    let temp2 = TempDir::new().unwrap();
    let root2 = temp2.path().join("other-ws");
    fs::create_dir_all(&root2).unwrap();
    fs::write(root2.join("fresh.md"), "# Fresh\n").unwrap();

    state.switch_workspace(&root2).unwrap();
    assert_eq!(state.workspace.root(), root2.canonicalize().unwrap());
    let id = state.open_markdown("fresh.md").unwrap();
    assert_eq!(
        state.document_path(id).map(|p| p.as_str()),
        Some("fresh.md")
    );
}

#[test]
fn m1_virtualized_large_doc_preserves_rich_islands_and_containers() {
    let mut md = String::from(
        "---\ntitle: Large Rich Doc\ndraft: false\n---\n\n\
         # Big Document\n\n\
         > [!NOTE]\n\
         > Default callout title synthesis works in virtualized mode.\n\n\
         - Bullet item with ~~strikethrough~~ and footnote[^1]\n  - Nested bullet\n\
         1. Ordered item\n- [ ] Task item\n\n\
         | Name | Value |\n| --- | --- |\n| Alpha | 1 |\n\n\
         [^1]: Footnote body\n\n",
    );
    for i in 0..75 {
        md.push_str(&format!("Paragraph block number {i} with content.\n\n"));
    }
    let mut rt = TestWorkbench::new()
        .with_file("huge.md", &md)
        .enable_all_plugins()
        .open_markdown("huge.md")
        .live()
        .boot((1280.0, 900.0), false);
    rt.place_caret(md.len());
    rt.settle();

    assert!(rt.has_key("document-virtual-blocks"));
    let rendered_blocks = rt.keys_with_prefix("block-").len();
    assert!(rendered_blocks > 0 && rendered_blocks < 100);
    assert!(rt.has_key("frontmatter-card"));
    let tree = rt.elements();
    assert!(tree.iter().any(|el| {
        el.role == "table"
            || el
                .key
                .as_deref()
                .is_some_and(|k| k.starts_with("rich-table-"))
    }));
    assert!(tree.iter().any(|el| el.role == "checkbox"));
}

#[test]
fn m1_live_2d_table_stays_2d_while_editing_cell_and_syncs_menu() {
    let md = "# Table Note\n\n| ColA | ColB |\n| --- | --- |\n| one | two |\n";
    let mut rt = TestWorkbench::new()
        .with_file("table.md", md)
        .open_markdown("table.md")
        .live()
        .boot((1280.0, 800.0), false);
    let id = rt.active_doc();

    let cell_key = rt.find_key_suffix("-r1-c0").expect("body cell (1, 0)");
    rt.click_frame(&cell_key);

    assert!(rt.elements().iter().any(|el| el.role == "table"));
    assert!(rt.has_key(crate::view::EDITOR_CARET));
    assert_eq!(rt.main_win().sub.table_menu.active_cell, Some((1, 0)));

    rt.press_key(Key::Text("!".to_owned()));
    let updated = rt.doc_text(id);
    assert!(updated.contains("| !one | two |") || updated.contains("| one! | two |"));
}

#[test]
fn m1_non_markdown_text_file_opens_for_editing_without_looping() {
    let mut rt = TestWorkbench::new()
        .with_file("config.json", "{\n  \"ok\": true\n}\n")
        .boot((1280.0, 800.0), false);

    rt.with_tx(|s, tx| {
        crate::workbench_host::open_workspace_path(s, MAIN_WINDOW_KEY, "config.json", false, tx)
            .unwrap();
    });
    assert!(rt.settle_until(3_000, 5, |r| {
        r.state.windows[MAIN_WINDOW_KEY].sub.active_surface == ActiveSurface::Document
    }));

    assert_eq!(rt.main_win().sub.active_surface, ActiveSurface::Document);
    assert!(rt.main_win().sub.resource_tabs.is_empty());
    let id = rt.active_doc();
    assert_eq!(
        rt.state.document_path(id).map(|p| p.as_str()),
        Some("config.json")
    );
    assert_eq!(rt.state.projection(), Some(ProjectionPolicy::RawSource));
}

#[test]
fn m1_default_markdown_view_setting_is_respected_on_open() {
    let mut rt = TestWorkbench::new()
        .with_file("note.md", "# Hello\n")
        .boot((1280.0, 800.0), false);
    let expected = match rt
        .main_win()
        .settings_panel
        .applied_settings()
        .editor
        .default_markdown_view
    {
        pica_settings::MarkdownViewMode::Live => ProjectionPolicy::LiveWysiwyg,
        pica_settings::MarkdownViewMode::Source => ProjectionPolicy::RawSource,
        pica_settings::MarkdownViewMode::Reading => ProjectionPolicy::Reading,
    };
    rt.with_tx(|s, tx| {
        crate::workbench_host::open_workspace_path(s, MAIN_WINDOW_KEY, "note.md", false, tx)
            .unwrap();
    });
    assert_eq!(rt.state.projection(), Some(expected));
}

#[test]
fn m1_live_diagnostics_update_on_edit_and_render_all_overlapping_squiggles() {
    let (_temp, mut state) = TestWorkbench::new()
        .with_file("diag.md", "Clean paragraph.\n")
        .enable_all_plugins()
        .open_markdown("diag.md")
        .into_state();
    assert!(
        state.windows[MAIN_WINDOW_KEY]
            .sub
            .problems
            .active_rows()
            .is_empty()
    );

    state.insert_text("[a](missing-1.md) and [b](missing-2.md) ");
    assert!(
        state.windows[MAIN_WINDOW_KEY]
            .sub
            .problems
            .active_rows()
            .len()
            >= 2
    );

    let rt = TestRuntime::from_state(state, (1280.0, 800.0), false);
    assert!(rt.keys_with_prefix("diag-squiggle-").len() >= 2);
}

#[test]
fn m1_links_follow_headings_and_refuse_unsafe_urls() {
    let md = "# Intro\n\nJump to [Target](#target-section).\n\n## Target Section\n\nBody.\n";
    let (_temp, mut state, ids) = TestWorkbench::new()
        .with_file("links.md", md)
        .open_markdown("links.md")
        .into_state_and_ids();
    let mut tx = rune::Tx::default();

    crate::workbench_host::follow_document_link(
        &mut state,
        MAIN_WINDOW_KEY,
        "#target-section",
        &mut tx,
    );
    let (_, pane) = state.document_and_pane(ids[0]).unwrap();
    assert_eq!(
        pane.selections().primary().head.get(),
        md.find("## Target Section").unwrap()
    );

    let before_toasts = state.windows[MAIN_WINDOW_KEY].sub.toasts.len();
    crate::workbench_host::follow_document_link(
        &mut state,
        MAIN_WINDOW_KEY,
        "javascript:alert(1)",
        &mut tx,
    );
    assert!(state.windows[MAIN_WINDOW_KEY].sub.toasts.len() > before_toasts);
}

#[test]
fn m1_page_up_page_down_and_shift_selection_work() {
    let mut md = String::new();
    for i in 0..120 {
        md.push_str(&format!("Line {i:03}\n"));
    }
    let mut rt = TestWorkbench::new()
        .with_file("long.md", &md)
        .open_markdown("long.md")
        .boot((1000.0, 600.0), false);
    let id = rt.active_doc();
    rt.click(crate::view::EDITOR_KEY);
    rt.settle_frames(2);
    rt.place_caret(0);
    let before = rt.caret_head(id);

    rt.press_key(Key::PageDown);
    let after_down = rt.caret_head(id);
    assert!(after_down > before);

    rt.press(shift_key(Key::PageDown));
    let sel = rt.primary_selection(id);
    assert!(!sel.is_empty() && sel.head.get() > after_down);

    rt.press_key(Key::PageUp);
    assert!(rt.caret_head(id) < sel.head.get());
}

// ============================================================================
// Milestone M2 Regression Tests
// ============================================================================

#[test]
fn m2_welcome_screen_renders_recents_missing_forget_and_switches_workspace() {
    let temp = TempDir::new().unwrap();
    let real_ws = temp.path().join("notes");
    fs::create_dir_all(&real_ws).unwrap();
    fs::write(real_ws.join("hello.md"), "# Hello Welcome\n").unwrap();
    let missing_ws = temp.path().join("vanished");

    let mut state = WorkbenchState::open_welcome_for_tests().unwrap();
    assert!(!state.has_workspace);
    {
        let sp = &mut state
            .windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .session_persistence;
        sp.record_recent(missing_ws, pica_settings::RecentKind::Folder);
        sp.record_recent(real_ws.clone(), pica_settings::RecentKind::Folder);
    }

    let mut rt = TestRuntime::from_state(state, (1200.0, 800.0), false);
    for key in [
        "welcome-screen",
        "welcome-open-folder",
        "welcome-open-file",
        "welcome-recent-0",
        "welcome-recent-1",
        "welcome-relocate-1",
    ] {
        assert!(rt.has_key(key), "missing `{key}`");
    }

    rt.click_frame("welcome-forget-1");
    assert_eq!(rt.main_win().sub.session_persistence.recents().len(), 1);

    rt.click_frame("welcome-recent-0");
    assert!(rt.state.has_workspace);
    assert_eq!(rt.state.workspace.root(), real_ws.canonicalize().unwrap());
    assert!(!rt.has_key("welcome-screen") && rt.has_key("activity-bar"));
}

#[test]
fn m2_session_persistence_roundtrips_tabs_cursor_mode_and_respects_tab_cap() {
    let wb = TestWorkbench::new().with_files(&[
        ("alpha.md", "# Alpha\n\nSome body text here.\n"),
        ("beta.md", "# Beta\n\nSecond note.\n"),
    ]);
    let data_dir = wb.root().parent().unwrap().join("data");
    fs::create_dir_all(&data_dir).unwrap();
    let root = wb.root().to_path_buf();
    let (temp, mut state) = wb.into_state();
    let (sp, _) = crate::persistence::SessionPersistence::load_for_workspace(
        &data_dir,
        state.workspace.root(),
        false,
    );
    state
        .windows
        .get_mut(MAIN_WINDOW_KEY)
        .unwrap()
        .sub
        .session_persistence = sp;

    let mut rt = TestRuntime::boot_app(Some(temp), state, (1200.0, 800.0), false, false);
    rt.with_tx(|s, tx| {
        crate::workbench_host::open_workspace_path(s, MAIN_WINDOW_KEY, "alpha.md", false, tx)
            .unwrap();
        crate::workbench_host::open_workspace_path(s, MAIN_WINDOW_KEY, "beta.md", false, tx)
            .unwrap();
    });
    rt.set_projection(ProjectionPolicy::LiveWysiwyg);
    rt.place_caret(8);
    rt.main_win_mut().sub.session_persistence.show_gitignored = true;

    crate::workbench_host::flush_session_now(&mut rt.state, MAIN_WINDOW_KEY);
    let expected_file =
        pica_settings::session_path(&data_dir.join("sessions"), rt.state.workspace.root());
    assert!(expected_file.exists());

    let (_sp2, loaded) = crate::persistence::SessionPersistence::load_for_workspace(
        &data_dir,
        rt.state.workspace.root(),
        false,
    );
    assert!(loaded.show_gitignored && loaded.panes.len() == 1 && loaded.panes[0].tabs.len() == 2);

    let mut rt2 = TestRuntime::from_state(
        WorkbenchState::open_for_tests(&root).unwrap(),
        (1200.0, 800.0),
        false,
    );
    rt2.with_tx(|s, tx| {
        crate::workbench_host::restore_session_state(s, MAIN_WINDOW_KEY, &loaded, tx);
    });
    let active = rt2.active_doc();
    assert_eq!(
        rt2.state.document_path(active).map(|p| p.as_str()),
        Some("beta.md")
    );
    assert_eq!(rt2.state.projection(), Some(ProjectionPolicy::LiveWysiwyg));
    assert_eq!(rt2.caret_head(active), 8);
    assert!(rt2.main_win().sub.session_persistence.show_gitignored);
}

#[test]
fn m2_external_disk_reconcile_reloads_clean_and_conflicts_dirty_with_backup() {
    let wb = TestWorkbench::new()
        .with_files(&[("clean.md", "before\n"), ("dirty.md", "disk-v1\n")])
        .open_markdown("clean.md")
        .open_markdown("dirty.md");
    let rec_dir = wb.root().parent().unwrap().join("recovery");
    let (temp, mut state, ids) = wb.into_state_and_ids();
    let [clean_id, dirty_id] = ids[..] else {
        unreachable!()
    };
    state.windows.get_mut(MAIN_WINDOW_KEY).unwrap().sub.recovery =
        crate::persistence::RecoveryController::open(rec_dir.clone());
    state.insert_text("local-edit ");

    let mut rt = TestRuntime::boot_app(Some(temp), state, (1200.0, 800.0), false, false);
    let root = rt.root();
    fs::write(root.join("clean.md"), "reloaded-from-disk\n").unwrap();
    fs::write(root.join("dirty.md"), "external-v2\n").unwrap();

    rt.with_tx(|s, tx| crate::workbench_host::reconcile_open_documents(s, MAIN_WINDOW_KEY, tx));

    assert_eq!(rt.doc_text(clean_id), "reloaded-from-disk\n");
    assert_eq!(rt.doc_text(dirty_id), "local-edit disk-v1\n");
    assert!(rt.main_win().sub.autosave.is_conflicted(dirty_id));
    for key in [
        "disk-conflict-banner",
        "disk-conflict-compare",
        "disk-conflict-load-disk",
    ] {
        assert!(rt.has_key(key));
    }

    rt.click_frame("disk-conflict-compare");
    assert!(rt.main_win().sub.comparison.is_open());
    assert!(
        rt.settle_until(3000, 3, |r| crate::test_support::has_live_key(
            r,
            "comparison-reload-disk"
        ))
    );

    rt.click_frame("comparison-reload-disk");
    assert!(!rt.main_win().sub.comparison.is_open());
    assert!(!rt.main_win().sub.autosave.is_conflicted(dirty_id));
    assert_eq!(rt.doc_text(dirty_id), "external-v2\n");
    let backup = pica_workspace::RecoveryStore::new(rec_dir).scan().unwrap();
    assert_eq!(backup.drafts.len(), 1);
    assert_eq!(backup.drafts[0].content, "local-edit disk-v1\n");
}

#[test]
fn m2_crash_recovery_banner_compare_restore_and_confirmed_discard() {
    let wb = TestWorkbench::new()
        .with_files(&[("draft1.md", "original-1\n"), ("draft2.md", "original-2\n")]);
    let root = wb.root().to_path_buf();
    let rec_dir = root.parent().unwrap().join("recovery");
    {
        let mut ws = pica_workspace::WorkspaceSession::open(&root, Default::default()).unwrap();
        let store = pica_workspace::RecoveryStore::new(rec_dir.clone());
        for (name, extra) in [("draft1.md", "RESTORED-1 "), ("draft2.md", "DISCARD-2 ")] {
            let rel = ws.resolve(name).unwrap();
            let id = ws.open_document(&rel).unwrap();
            let tx = pica_buffer::Transaction::new(vec![pica_buffer::TextEdit::insert(
                pica_buffer::BufferOffset::ZERO,
                extra,
            )]);
            ws.document_mut(id)
                .unwrap()
                .commit(None, &tx, None, pica_buffer::Timestamp::from_millis(1))
                .unwrap();
            let draft = pica_workspace::RecoveryDraft::capture(&ws, id, 1_700_000_000_000)
                .unwrap()
                .unwrap();
            store.save(&draft).unwrap();
        }
    }

    let (temp, mut state) = wb.into_state();
    state.windows.get_mut(MAIN_WINDOW_KEY).unwrap().sub.recovery =
        crate::persistence::RecoveryController::open(rec_dir);
    let mut rt = TestRuntime::boot_app(Some(temp), state, (1200.0, 800.0), false, false);
    assert!(
        rt.has_key("crash-recovery-banner")
            && rt.has_key("recovery-restore-0")
            && rt.has_key("recovery-discard-1")
    );

    let metadata = rt
        .elements()
        .into_iter()
        .find_map(|el| el.text.as_ref().filter(|s| s.contains("2023-11-")).cloned());
    assert!(
        metadata.is_some(),
        "Recovery banner shows local capture date and time"
    );
    // Sessions canonicalise /var on macOS and use verbatim paths on Windows.
    // Compare against the same workspace identity used by the media collector.
    assert!(!rt.main_win().sub.recovery.can_clean_media(&rt.root()));
    rt.click_frame("recovery-restore-0");
    let active = rt.active_doc();
    let text = rt.doc_text(active);
    assert!(text.starts_with("RESTORED-1 ") || text.starts_with("DISCARD-2 "));
    assert!(rt.state.document_is_dirty(active).unwrap());
    assert_eq!(
        fs::read_to_string(root.join("draft1.md")).unwrap(),
        "original-1\n"
    );
    let files = pica_settings::FilesSettings {
        auto_save: pica_settings::AutoSaveMode::AfterDelay,
        ..Default::default()
    };
    assert!(
        !rt.main_win()
            .sub
            .autosave
            .eligible_before_prompt(&files, active, None)
    );

    rt.click_frame("recovery-discard-0");
    assert!(rt.has_key("recovery-discard-confirm"));
    rt.click_frame("recovery-discard-confirm");
    assert!(!rt.has_key("crash-recovery-banner"));
}

#[test]
fn m2_unsaved_prompt_autosaves_when_enabled_and_prompts_when_off_or_conflicted() {
    let mut rt = TestWorkbench::new()
        .with_files(&[("auto.md", "v0\n"), ("manual.md", "m0\n")])
        .open_markdown("auto.md")
        .boot((1200.0, 800.0), false);
    let auto_id = rt.active_doc();
    let root = rt.root();
    rt.state.insert_text("auto-");
    rt.with_tx(|s, tx| {
        assert!(crate::workbench_host::request_dirty_guarded_action(
            s,
            MAIN_WINDOW_KEY,
            crate::workbench_host::PendingDirtyAction::CloseDocument(auto_id),
            tx,
        ));
    });
    assert_eq!(
        fs::read_to_string(root.join("auto.md")).unwrap(),
        "auto-v0\n"
    );

    rt.main_win_mut()
        .settings_panel
        .set_auto_save_mode(pica_settings::AutoSaveMode::Off);
    assert!(rt.main_win_mut().settings_panel.save());
    let manual_id = rt.state.open_markdown("manual.md").unwrap();
    rt.state.insert_text("unsaved-");
    rt.step();
    rt.with_tx(|s, tx| {
        assert!(!crate::workbench_host::request_dirty_guarded_action(
            s,
            MAIN_WINDOW_KEY,
            crate::workbench_host::PendingDirtyAction::CloseDocument(manual_id),
            tx,
        ));
    });
    assert!(
        rt.has_key("unsaved-prompt-dont-save")
            && rt.has_key("unsaved-prompt-save")
            && rt.has_key("unsaved-prompt-cancel")
    );

    rt.click_frame("unsaved-prompt-dont-save");
    assert_eq!(rt.state.active_document(), None);
    assert_eq!(fs::read_to_string(root.join("manual.md")).unwrap(), "m0\n");
}

#[test]
fn m2_open_recent_cross_workspace_save_as_window_title_and_file_url() {
    let temp = TempDir::new().unwrap();
    let (ws1, ws2) = (temp.path().join("ws1"), temp.path().join("ws2"));
    fs::create_dir_all(&ws1).unwrap();
    fs::create_dir_all(&ws2).unwrap();
    fs::write(ws1.join("a.md"), "# A\n").unwrap();
    fs::write(ws2.join("target.md"), "# Target\n").unwrap();

    let mut rt = TestRuntime::from_state(
        WorkbenchState::open_for_tests(&ws1).unwrap(),
        (1200.0, 800.0),
        false,
    );
    rt.with_tx(|s, tx| {
        crate::workbench_host::open_workspace_path(s, MAIN_WINDOW_KEY, "a.md", false, tx).unwrap();
        crate::workbench_host::sync_window_title(s, MAIN_WINDOW_KEY, tx);
    });
    assert!(
        rt.main_win()
            .last_window_title
            .contains("a.md — ws1 — Pica")
    );

    let copy_dest = ws1.join("a-copy.md");
    let active_id = rt.active_doc();
    rt.with_tx(|s, tx| {
        crate::workbench_host::save_document_as_path(s, MAIN_WINDOW_KEY, active_id, &copy_dest, tx)
            .unwrap();
    });
    assert_eq!(fs::read_to_string(&copy_dest).unwrap(), "# A\n");
    let copied_id = rt.active_doc();
    assert_eq!(
        rt.state.document_path(copied_id).map(|p| p.as_str()),
        Some("a-copy.md")
    );

    let target_file = ws2.join("target.md");
    rt.with_tx(|s, tx| {
        crate::workbench_host::open_recent_path(s, MAIN_WINDOW_KEY, &target_file, tx)
    });
    assert_eq!(rt.state.workspace.root(), ws2.canonicalize().unwrap());
    let target_id = rt.active_doc();
    assert_eq!(
        rt.state.document_path(target_id).map(|p| p.as_str()),
        Some("target.md")
    );

    assert_eq!(
        crate::window::parse_file_url_or_path("file:///tmp/my%20notes/%E6%97%A5%E8%AE%B0.md"),
        Some(std::path::PathBuf::from("/tmp/my notes/日记.md"))
    );
}

#[test]
fn m2_staged_open_loads_large_markdown_async_and_supports_cancellation() {
    let big = "# Big Staged Note\n\n".to_owned() + &"Lorem ipsum dolor sit amet.\n".repeat(6_000);
    assert!(big.len() as u64 >= crate::persistence::STAGED_OPEN_THRESHOLD_BYTES);
    let mut rt = TestWorkbench::new()
        .with_file("big.md", &big)
        .boot((1200.0, 800.0), false);

    rt.with_tx(|s, tx| {
        crate::workbench_host::open_workspace_path(s, MAIN_WINDOW_KEY, "big.md", false, tx)
            .unwrap();
    });
    assert!(
        rt.main_win().sub.staged_open.active_path().is_some()
            || rt.state.active_document().is_some()
    );
    assert!(rt.settle_until(5_000, 10, |r| r.state.active_document().is_some()));

    let id = rt.active_doc();
    assert_eq!(
        rt.state.document_path(id).map(|p| p.as_str()),
        Some("big.md")
    );
    assert_eq!(rt.doc_text(id).len(), big.len());
}

// ============================================================================
// Milestone M3 Regression Tests
// ============================================================================

#[test]
fn split_panes_keep_both_virtual_documents_visible_when_pane_numbers_repeat() {
    let a = "Alpha paragraphs\n\n".repeat(160);
    let b = "Beta paragraphs\n\n".repeat(220);
    let mut rt = TestWorkbench::new()
        .with_files(&[("a.md", &a), ("b.md", &b)])
        .open_markdown("a.md")
        .live()
        .boot_strict((1280., 800.), false);
    let first = rt.active_doc();
    rt.with_tx(|s, tx| {
        crate::workbench_host::dispatch_command_effect(
            s,
            MAIN_WINDOW_KEY,
            crate::commands::CommandEffect::SplitRight,
            tx,
        );
    });
    let slots = rt.main_win().sub.dock.pane_order();
    let second = rt.state.open_markdown("b.md").unwrap();
    rt.settle();
    let window = rt.main_win();
    let left = window.pane_id_for_slot(Some(slots[0]), first).unwrap();
    let right = window.pane_id_for_slot(Some(slots[1]), second).unwrap();
    assert_eq!(left, right, "PaneId is local to each document");
    assert!(rt.has_text("Alpha paragraphs"), "left pane was blank");
    assert!(rt.has_text("Beta paragraphs"), "right pane was blank");
    assert_eq!(window.snapshot_cache.borrow().len(), 2);
    rt.focus_editor();
    rt.press_key(rune::Key::Text("改".into()));
    rt.settle();
    assert!(rt.has_text("Alpha paragraphs") && rt.has_text("Beta paragraphs"));
    assert_eq!(rt.doc_text(first), a);
    assert!(rt.doc_text(second).contains('改'));
    rt.with_tx(|s, tx| {
        crate::workbench_host::activate_pane_tab(
            s,
            MAIN_WINDOW_KEY,
            slots[1],
            &crate::dock::PaneTab::Document(first),
            tx,
        )
    });
    rt.settle();
    let cache = rt.main_win().snapshot_cache.borrow();
    assert_eq!(cache.len(), 2);
    assert!(cache.values().all(|entry| entry.id == first));
}

#[test]
fn m3_split_pane_has_independent_pane_id_caret_projection_and_non_colliding_keys() {
    let mut rt = boot_parity((1280.0, 800.0));
    let doc_id = rt.active_doc();

    rt.with_tx(|s, tx| {
        crate::workbench_host::dispatch_command_effect(
            s,
            MAIN_WINDOW_KEY,
            crate::commands::CommandEffect::SplitRight,
            tx,
        );
    });

    let slots = rt.main_win().sub.dock.pane_order();
    assert_eq!(rt.main_win().sub.dock.pane_count(), 2);
    let p1_id = rt
        .main_win()
        .pane_id_for_slot(Some(slots[0]), doc_id)
        .unwrap();
    let p2_id = rt
        .main_win()
        .pane_id_for_slot(Some(slots[1]), doc_id)
        .unwrap();
    assert_ne!(p1_id, p2_id);
    assert_eq!(
        rt.state
            .workspace
            .document(doc_id)
            .unwrap()
            .pane_ids()
            .count(),
        2
    );

    let k0 = slots[0].key();
    let k1 = slots[1].key();
    rt.click_frame(&format!("{k1}-projection-control"));
    rt.click_frame(&format!("{k1}-projection-live"));
    assert_eq!(rt.main_win().sub.dock.active_pane, slots[1]);
    let doc = rt.state.workspace.document(doc_id).unwrap();
    assert_eq!(
        doc.pane(p1_id).unwrap().projection(),
        ProjectionPolicy::RawSource
    );
    assert_eq!(
        doc.pane(p2_id).unwrap().projection(),
        ProjectionPolicy::LiveWysiwyg
    );

    rt.click_frame(&format!("{k1}-projection-control"));
    rt.click_frame(&format!("{k1}-projection-raw"));
    assert_eq!(rt.main_win().sub.dock.active_pane, slots[1]);
    assert_eq!(
        rt.state
            .workspace
            .document(doc_id)
            .unwrap()
            .pane(p2_id)
            .unwrap()
            .projection(),
        ProjectionPolicy::RawSource
    );
    rt.click_frame(&format!("{k0}-projection-control"));
    rt.click_frame(&format!("{k0}-projection-live"));

    let mut key_counts = std::collections::BTreeMap::<String, usize>::new();
    for el in rt.elements() {
        if let Some(key) = el.key {
            *key_counts.entry(key).or_insert(0) += 1;
        }
    }
    for critical in [
        format!("{k0}-editor"),
        format!("{k0}-document-scroll"),
        format!("{k0}-document-title"),
        format!("{k0}-projection-control"),
        format!("{k1}-projection-control"),
        format!("{k1}-editor"),
        format!("{k1}-document-scroll"),
        format!("{k1}-document-title"),
    ] {
        assert_eq!(
            key_counts.get(critical.as_str()).copied(),
            Some(1),
            "key={critical}"
        );
    }

    rt.with_tx(|s, tx| {
        crate::workbench_host::close_pane_tab_guarded(
            s,
            MAIN_WINDOW_KEY,
            slots[1],
            &crate::dock::PaneTab::Document(doc_id),
            tx,
        );
    });
    assert!(rt.state.workspace.document(doc_id).is_some());
    assert_eq!(
        rt.state
            .workspace
            .document(doc_id)
            .unwrap()
            .pane_ids()
            .count(),
        1
    );
    assert!(
        rt.main_win().sub.dock.panes[&slots[0]].contains(&crate::dock::PaneTab::Document(doc_id))
    );
}

#[test]
fn m3_non_markdown_tabs_route_close_digits_prev_next_and_close_pane() {
    let mut rt = parity_wb()
        .with_file("photo.bin", [0x89_u8, 0x50, 0x4E, 0x47])
        .boot((1280.0, 800.0), false);

    rt.with_tx(|s, tx| {
        crate::workbench_host::open_workspace_path(s, MAIN_WINDOW_KEY, "photo.bin", false, tx)
            .unwrap();
        crate::workbench_host::dispatch_command_effect(
            s,
            MAIN_WINDOW_KEY,
            crate::commands::CommandEffect::OpenProblems,
            tx,
        );
    });
    assert_eq!(rt.main_win().sub.active_surface, ActiveSurface::Problems);

    rt.with_tx(|s, tx| crate::workbench_host::activate_pane_digit(s, MAIN_WINDOW_KEY, 1, tx));
    assert_eq!(rt.main_win().sub.active_surface, ActiveSurface::Document);
    rt.with_tx(|s, tx| crate::workbench_host::activate_pane_digit(s, MAIN_WINDOW_KEY, 9, tx));
    assert_eq!(rt.main_win().sub.active_surface, ActiveSurface::Problems);

    rt.with_tx(|s, tx| {
        crate::workbench_host::dispatch_menu_command(
            s,
            MAIN_WINDOW_KEY,
            crate::menus::MenuCommand::PrevTab,
            tx,
        );
    });
    assert!(matches!(
        rt.main_win().sub.active_surface,
        ActiveSurface::Resource(_)
    ));
    rt.with_tx(|s, tx| {
        crate::workbench_host::dispatch_menu_command(
            s,
            MAIN_WINDOW_KEY,
            crate::menus::MenuCommand::CloseTab,
            tx,
        );
    });
    assert!(rt.main_win().sub.resource_tabs.is_empty());
}

#[test]
fn m3_tab_context_menu_keep_open_close_others_right_all_and_reopen() {
    let mut rt = parity_wb()
        .with_files(&[("two.md", "# Two\n"), ("three.md", "# Three\n")])
        .boot((1280.0, 800.0), false);

    rt.with_tx(|s, tx| {
        crate::workbench_host::open_workspace_path(s, MAIN_WINDOW_KEY, "two.md", false, tx)
            .unwrap();
        crate::workbench_host::open_workspace_path(s, MAIN_WINDOW_KEY, "three.md", true, tx)
            .unwrap();
    });

    let slot = rt.main_win().sub.dock.active_pane;
    let three_tab = rt.main_win().sub.dock.active_tab().cloned().unwrap();
    assert!(rt.main_win().sub.dock.panes[&slot].is_preview(&three_tab));

    let right_click_tab = |rt: &mut TestRuntime, tab: &crate::dock::PaneTab| {
        let crate::dock::PaneTab::Document(id) = tab else {
            panic!("expected a document tab");
        };
        rt.settle();
        let (x, y) = rt.find(&format!("tab-{id:?}")).unwrap();
        rt.secondary_down(x, y);
        rt.secondary_up(x, y);
        rt.step();
    };
    right_click_tab(&mut rt, &three_tab);
    assert!(rt.has_key("tab-context-menu") && rt.has_key("tab-ctx-keep-open"));
    rt.click_frame("tab-ctx-keep-open");
    assert!(!rt.main_win().sub.dock.panes[&slot].is_preview(&three_tab));

    let first_tab = rt.main_win().sub.dock.panes[&slot].ordered_tabs()[0]
        .1
        .clone();
    right_click_tab(&mut rt, &first_tab);
    rt.click_frame("tab-ctx-close-others");
    assert_eq!(rt.main_win().sub.dock.panes[&slot].ordered_tabs().len(), 1);

    rt.with_tx(|s, tx| {
        crate::workbench_host::dispatch_command_effect(
            s,
            MAIN_WINDOW_KEY,
            crate::commands::CommandEffect::ReopenClosedTab,
            tx,
        );
    });
    assert_eq!(rt.main_win().sub.dock.panes[&slot].ordered_tabs().len(), 2);
}

#[test]
fn m3_tab_reorder_split_overflow_forward_and_rename_rebasing() {
    let mut rt = parity_wb()
        .with_file("docs/clip.bin", [0x00_u8, 0xFF, 0xFE, 0x01])
        .boot((1280.0, 800.0), false);
    let root = rt.root();

    rt.with_tx(|s, tx| {
        crate::workbench_host::open_workspace_path(s, MAIN_WINDOW_KEY, "second.md", false, tx)
            .unwrap();
        crate::workbench_host::open_workspace_path(s, MAIN_WINDOW_KEY, "docs/clip.bin", false, tx)
            .unwrap();
    });

    let slot = rt.main_win().sub.dock.active_pane;
    let tabs_before: Vec<_> = rt.main_win().sub.dock.panes[&slot]
        .ordered_tabs()
        .into_iter()
        .map(|(_, t)| t.clone())
        .collect();
    assert_eq!(tabs_before.len(), 3);
    assert!(crate::workbench_host::reorder_tab_before(
        &mut rt.state,
        MAIN_WINDOW_KEY,
        slot,
        &tabs_before[2],
        Some(&tabs_before[0]),
    ));
    let first_after = rt.main_win().sub.dock.panes[&slot].ordered_tabs()[0]
        .1
        .clone();
    assert_eq!(first_after, tabs_before[2]);

    rt.click_frame("tab-overflow-btn");
    assert!(rt.has_key("tab-overflow-menu") && rt.has_key("tab-overflow-item-0"));
    rt.click_frame("tab-overflow-item-0");
    assert!(!rt.has_key("tab-overflow-menu"));

    rt.with_tx(|s, tx| {
        crate::workbench_host::dispatch_menu_command(
            s,
            MAIN_WINDOW_KEY,
            crate::menus::MenuCommand::GoBack,
            tx,
        );
    });
    assert!(rt.main_win().sub.dock.history.has_next() && rt.has_key("location-forward"));
    rt.click_frame("location-forward");
    assert!(!rt.main_win().sub.dock.history.has_next());

    fs::rename(root.join("docs"), root.join("archive")).unwrap();
    crate::workbench_host::rebase_renamed_path(&mut rt.state, "docs", "archive");
    let expected = rt.state.workspace.resolve("archive/clip.bin").unwrap();
    assert!(
        rt.main_win()
            .sub
            .resource_tabs
            .keys()
            .any(|(_, p)| p == &expected)
    );
    assert_eq!(
        rt.main_win().sub.active_surface,
        ActiveSurface::Resource(expected)
    );
}

// ============================================================================
// Milestone M4 Regression Tests
// ============================================================================

#[test]
fn m4_user_keybinding_chord_precedence_and_native_menu_sync() {
    let mut rt = boot_parity((1280.0, 800.0));
    let chord = pica_workbench::keybindings::KeyChord::parse("ctrl-k ctrl-p").unwrap();
    rt.state
        .app
        .keybindings
        .borrow_mut()
        .rebind(pica_workbench::actions::TOGGLE_PROJECTION_ID, chord, false)
        .unwrap();

    let proj_before = rt.state.projection();
    let now = std::time::Instant::now();
    let ctrl_mods = Mods {
        ctrl: true,
        ..Mods::default()
    };
    let m1 = rt.state.app.keybindings.borrow_mut().match_key_event(
        &KeyEvent {
            key: Key::Command('k'),
            mods: ctrl_mods,
        },
        now,
    );
    assert_eq!(m1, crate::keybindings::ChordMatch::PendingPrefix);
    let m2 = rt.state.app.keybindings.borrow_mut().match_key_event(
        &KeyEvent {
            key: Key::Command('p'),
            mods: ctrl_mods,
        },
        now + std::time::Duration::from_millis(200),
    );
    assert_eq!(
        m2,
        crate::keybindings::ChordMatch::Matched(
            pica_workbench::actions::TOGGLE_PROJECTION_ID.to_owned()
        )
    );

    rt.with_tx(|s, tx| {
        crate::workbench_host::dispatch_action_id(
            s,
            MAIN_WINDOW_KEY,
            pica_workbench::actions::TOGGLE_PROJECTION_ID,
            tx,
        );
    });
    assert_ne!(rt.state.projection(), proj_before);

    let snapshot = crate::workbench_host::build_menu_snapshot(&rt.state, MAIN_WINDOW_KEY);
    let kb = rt.state.app.keybindings.borrow();
    let items = crate::menus::native_menu_items(&snapshot, &kb);
    assert!(items.len() >= 30);
}

#[test]
fn m4_full_zh_cn_localization_has_no_mcp_ui_and_translates_chrome() {
    let _guard = crate::i18n::lock_global_locale_for_test();
    let mut rt = parity_wb()
        .with_settings(|s| s.general.language = pica_settings::Language::SimplifiedChinese)
        .boot((1280.0, 800.0), false);
    rt.frame(2.0 * FRAME_DT);
    assert_eq!(rt.state.app.locale.tag(), "zh-CN");

    rt.with_tx(|s, tx| {
        crate::workbench_host::dispatch_command_effect(
            s,
            MAIN_WINDOW_KEY,
            crate::commands::CommandEffect::Settings,
            tx,
        );
    });
    rt.main_win_mut()
        .settings_panel
        .set_active_section(crate::settings_sections::SettingsSection::Plugins);
    rt.frame(3.0 * FRAME_DT);
    assert!(!rt.has_key("plugin-card-live_mcp") && !rt.has_key("settings-mcp-generate"));

    rt.with_tx(|s, tx| {
        crate::workbench_host::dispatch_action_id(
            s,
            MAIN_WINDOW_KEY,
            pica_workbench::actions::SHOW_COMMAND_PALETTE_ID,
            tx,
        );
    });
    rt.frame(4.0 * FRAME_DT);
    assert!(rt.has_key("command-palette"));
}

#[cfg(unix)]
#[test]
fn m4_live_control_plane_ipc_edits_open_buffer_highlights_and_handles_proposals() {
    let (temp, mut state) = parity_wb()
        .with_file(
            "spec.md",
            "# Spec\n\n## Intro\n\nOriginal intro.\n\n## Details\n\nKeep me.\n",
        )
        .into_state();
    let root = state.workspace.root().to_path_buf();
    let ipc_dir = tempfile::tempdir().unwrap();
    state.app.single_instance = Some(
        crate::ipc_mcp_host::SingleInstanceHost::acquire_at(ipc_dir.path().to_path_buf())
            .unwrap()
            .unwrap(),
    );

    let mut rt = TestRuntime::boot_app(Some(temp), state, (1280.0, 800.0), false, false);
    rt.with_tx(|s, tx| {
        crate::workbench_host::open_workspace_path(s, MAIN_WINDOW_KEY, "spec.md", false, tx)
            .unwrap();
    });
    let spec_id = rt.active_doc();

    let endpoint = pica_ipc::Endpoint::new(ipc_dir.path().to_path_buf());
    let run_cli = |rt: &mut TestRuntime,
                   cmd: &'static str,
                   args: serde_json::Value,
                   mode: Option<&'static str>|
     -> serde_json::Value {
        let (ep, ws) = (endpoint.clone(), root.clone());
        let handle = std::thread::spawn(move || {
            pica_ipc::IpcClient::command(
                &ep,
                Some(ws),
                cmd,
                args,
                Some("test-agent".to_owned()),
                mode.map(str::to_owned),
            )
            .unwrap()
        });
        for i in 0..200 {
            rt.frame(0.1 + f64::from(i) * 0.01);
            if handle.is_finished() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        handle.join().unwrap()
    };

    let status = run_cli(&mut rt, "ui_status", serde_json::json!({}), None);
    assert_eq!(status["live"], true);
    assert_eq!(status["active_document"], "spec.md");

    let rev1 = run_cli(
        &mut rt,
        "doc_read",
        serde_json::json!({ "path": "spec.md" }),
        None,
    )["revision"]
        .as_u64()
        .unwrap();

    let edited = run_cli(
        &mut rt,
        "doc_edit_section",
        serde_json::json!({
            "path": "spec.md",
            "expected_revision": rev1,
            "section_slug": "intro",
            "mode": "replace",
            "markdown": "Updated from CLI control plane.",
        }),
        Some("auto-apply"),
    );
    let rev2 = edited["revision"].as_u64().unwrap();
    assert_ne!(rev2, rev1);
    assert!(
        rt.doc_text(spec_id)
            .contains("Updated from CLI control plane.")
    );
    assert!(!rt.main_win().sub.agent_decorations.is_empty());

    let queued = run_cli(
        &mut rt,
        "doc_edit_section",
        serde_json::json!({
            "path": "spec.md",
            "expected_revision": rev2,
            "section_slug": "details",
            "mode": "append",
            "markdown": "Appended via review queue.",
        }),
        Some("review-required"),
    );
    let prop_id = queued["proposal_id"].as_u64().unwrap();
    assert_eq!(
        run_cli(&mut rt, "ui_proposal_list", serde_json::json!({}), None)["count"].as_u64(),
        Some(1)
    );
    assert_eq!(
        run_cli(
            &mut rt,
            "ui_proposal_accept",
            serde_json::json!({ "id": prop_id }),
            None
        )["accepted"]
            .as_u64(),
        Some(prop_id)
    );
    assert!(rt.doc_text(spec_id).contains("Appended via review queue."));

    let _ = run_cli(
        &mut rt,
        "editor_reveal",
        serde_json::json!({ "path": "spec.md", "offset": 4 }),
        None,
    );
    assert_eq!(rt.caret_head(spec_id), 4);

    let mut preset_settings = pica_settings::Settings::default();
    pica_settings::StylePresetId::WarmReading.apply_to(&mut preset_settings);
    preset_settings.styles.strong.color = Some("#E5A93C".to_owned());
    let reload = run_cli(
        &mut rt,
        "ui_reload_settings",
        serde_json::json!({ "settings_toml": preset_settings.to_toml().unwrap() }),
        None,
    );
    assert_eq!(reload["reloaded"], true);
    assert_eq!(reload["accent"], "amber");
    assert_eq!(reload["styles_customized"], true);

    let audit = run_cli(&mut rt, "ui_audit", serde_json::json!({}), None);
    assert_eq!(audit["live"], true);
    assert_eq!(audit["active_document"], "spec.md");
    assert_eq!(audit["appearance"]["accent"], "amber");
    assert_eq!(audit["stylesheet"]["styles_customized"], true);
    assert_eq!(audit["stylesheet"]["invariants_ok"], true);
    assert!(audit["document"]["blocks"].as_u64().unwrap_or(0) > 0);
    rt.step();
    crate::layout_audit::audit_runtime(&rt).assert_clean("after-cli-ui-reload-settings");

    let changes = run_cli(&mut rt, "ui_changes_list", serde_json::json!({}), None);
    assert!(changes["total_hunks"].as_u64().unwrap_or(0) >= 1);
    let kept = run_cli(&mut rt, "ui_changes_keep", serde_json::json!({}), None);
    assert!(kept["kept"].as_u64().unwrap_or(0) >= 1 && kept["remaining"].as_u64() == Some(0));
}

#[test]
fn m4_save_failure_retry_notification_files_dirty_and_pdf_zoom_cycle() {
    let mut rt = parity_wb()
        .with_file("sample.pdf", MINIMAL_PDF_BYTES)
        .boot((1280.0, 800.0), false);
    let doc_id = rt.active_doc();

    rt.with_tx(|s, _| {
        s.windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .save_errors
            .insert(doc_id, "disk full".to_owned());
    });
    rt.frame(2.0 * FRAME_DT);
    assert!(rt.has_key("location-retry-save"));

    rt.click("location-retry-save");
    rt.frame(3.0 * FRAME_DT);
    rt.wait_for_saves();
    assert!(!rt.main_win().sub.save_errors.contains_key(&doc_id));

    let pdf_rel = rt.state.workspace.resolve("sample.pdf").unwrap();
    rt.with_tx(|s, tx| {
        crate::workbench_host::dispatch_pdf_action(
            s,
            MAIN_WINDOW_KEY,
            crate::pdf_viewer::PdfAction::InsertPageLink {
                path: pdf_rel.clone(),
                page: 3,
            },
            tx,
        );
    });
    assert!(rt.doc_text(doc_id).contains("sample.pdf#page=3"));

    rt.with_tx(|s, tx| {
        let _ =
            crate::workbench_host::open_workspace_path(s, MAIN_WINDOW_KEY, "sample.pdf", false, tx);
    });
    for expected in [
        crate::pdf_viewer::PdfZoomMode::Custom(1.0),
        crate::pdf_viewer::PdfZoomMode::Custom(1.25),
        crate::pdf_viewer::PdfZoomMode::Custom(1.5),
        crate::pdf_viewer::PdfZoomMode::FitPage,
        crate::pdf_viewer::PdfZoomMode::FitWidth,
    ] {
        rt.with_tx(|s, tx| {
            crate::workbench_host::dispatch_status_action(
                s,
                MAIN_WINDOW_KEY,
                crate::status_chrome::StatusAction::CyclePdfZoom,
                tx,
            );
        });
        let slot = rt.main_win().sub.dock.active_pane;
        assert_eq!(
            rt.main_win().sub.pdf_tab(slot, &pdf_rel).unwrap().zoom(),
            expected
        );
    }
}

#[test]
fn save_uses_compact_corner_badge_without_bottom_bar_and_non_save_pill_is_dismissible() {
    let mut rt = TestWorkbench::new()
        .with_file("note.md", "# Hello\n\nBody.\n")
        .open_markdown("note.md")
        .boot((1200.0, 800.0), false);

    rt.state.insert_text("updated ");
    rt.with_tx(|s, tx| {
        crate::workbench_host::save_active_document_with_feedback(s, MAIN_WINDOW_KEY, tx)
    });
    rt.wait_for_saves();

    assert!(
        rt.has_key(crate::status_chrome::TOP_CENTER_TOAST_KEY)
            && !rt.has_key(crate::status_chrome::STATUS_NOTICE_TOAST_KEY)
    );
    assert!(
        rt.element("document-status").target[3] <= crate::status_chrome::STATUS_BAR_HEIGHT + 2.0
    );

    rt.click_frame(crate::status_chrome::TOP_CENTER_TOAST_KEY);
    assert!(!rt.has_key(crate::status_chrome::TOP_CENTER_TOAST_KEY) && rt.state.status().is_none());

    assert!(!rt.has_key("format-doc-btn"));
    rt.with_tx(|s, _| {
        s.windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .settings_panel
            .set_plugin_enabled(plugin_ids::FORMATTER, true);
    });
    assert!(rt.has_key("format-doc-btn"));
    rt.click_frame("format-doc-btn");
    assert!(rt.has_key(crate::status_chrome::TOP_CENTER_TOAST_KEY));
    rt.settle_all();
    rt.frame(crate::status_chrome::DEFAULT_TOAST_SECS + 0.3);
    rt.step();
    assert!(!rt.has_key(crate::status_chrome::TOP_CENTER_TOAST_KEY));

    rt.with_tx(|s, _| {
        s.windows.get_mut(MAIN_WINDOW_KEY).unwrap().status =
            Some("not a Markdown document: demo.bin".to_owned());
    });
    assert!(
        rt.has_key(crate::status_chrome::STATUS_NOTICE_TOAST_KEY)
            && rt.has_key(crate::status_chrome::STATUS_NOTICE_DISMISS_KEY)
    );
    rt.click_frame(crate::status_chrome::STATUS_NOTICE_DISMISS_KEY);
    assert!(!rt.has_key(crate::status_chrome::STATUS_NOTICE_TOAST_KEY));
}

#[test]
fn workspace_launcher_single_file_quick_note_move_and_drill_down_navigation_work_end_to_end() {
    let (ws_a, ws_b, solo_dir) = (
        TempDir::new().unwrap(),
        TempDir::new().unwrap(),
        TempDir::new().unwrap(),
    );
    fs::create_dir_all(ws_a.path().join("chapters")).unwrap();
    fs::write(
        ws_a.path().join("chapters/01-intro.md"),
        "# 计算机系统导论\n\n## 第一节\n\n正文内容。\n",
    )
    .unwrap();
    fs::write(
        ws_a.path().join("chapters/02-abi.md"),
        "# 汇编与调用约定\n\n## 寄存器\n\n寄存器说明。\n",
    )
    .unwrap();
    let solo_file = solo_dir.path().join("scratch-solo.md");
    fs::write(&solo_file, "# Standalone Note\n\nNo host pollution.\n").unwrap();

    // 1. Launcher separates pinned/recent Workspaces vs Recent Single Files.
    let mut welcome_state = WorkbenchState::open_welcome_for_tests().unwrap();
    {
        let sp = &mut welcome_state
            .windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .session_persistence;
        sp.record_recent(ws_a.path().to_path_buf(), pica_settings::RecentKind::Folder);
        sp.record_recent(ws_b.path().to_path_buf(), pica_settings::RecentKind::Folder);
        sp.record_recent(solo_file.clone(), pica_settings::RecentKind::File);
        sp.toggle_pinned_workspace(ws_a.path().to_path_buf());
    }
    let rt_welcome = TestRuntime::from_state(welcome_state, (1200.0, 800.0), false);
    for key in [
        "welcome-screen",
        "welcome-quick-note",
        "welcome-recent-0",
        "welcome-pin-0",
        "welcome-recent-files",
        "welcome-file-0",
    ] {
        assert!(rt_welcome.has_key(key), "missing `{key}`");
    }

    // 2. Standalone Single-File mode hides workspace chrome and promotes cleanly.
    let mut rt_single = TestRuntime::from_state(
        WorkbenchState::open_single_file_for_tests(&solo_file).unwrap(),
        (1200.0, 800.0),
        false,
    );
    rt_single.with_tx(crate::workbench_host::on_app_ready);
    assert!(rt_single.main_win().sub.session_mode.is_single_file());
    for key in [
        "activity-bar-hidden",
        "sidebar-hidden",
        "location-mode-single-file",
    ] {
        assert!(rt_single.has_key(key));
    }
    assert!(!solo_dir.path().join(".pica-assets").exists());
    assert!(!rt_single.has_key("location-move-workspace"));
    rt_single.click_frame("location-mode-single-file");
    assert!(rt_single.has_key("location-move-workspace"));
    rt_single.click_frame("location-promote-workspace");
    assert!(rt_single.main_win().sub.session_mode.is_workspace());

    // 3. Quick Note untouched cleanup deletes blank scratch file cleanly.
    let inbox_dir = TempDir::new().unwrap();
    let qn_empty = WorkbenchState::open_quick_note_for_tests(inbox_dir.path()).unwrap();
    let empty_note_rel = qn_empty
        .active_document()
        .and_then(|id| qn_empty.workspace.document_path(id))
        .expect("active Quick Note path")
        .as_str()
        .to_owned();
    assert!(inbox_dir.path().join(&empty_note_rel).is_file());
    let mut rt_qn = TestRuntime::from_state(qn_empty, (1200.0, 800.0), false);
    assert!(
        rt_qn.main_win().sub.session_mode.is_quick_note()
            && rt_qn.has_key("location-mode-quick-note")
    );
    rt_qn.with_tx(|s, tx| crate::workbench_host::show_workspace_launcher(s, MAIN_WINDOW_KEY, tx));
    assert!(!rt_qn.state.has_workspace && !inbox_dir.path().join(&empty_note_rel).exists());

    // 4. Quick Note Move-to-Workspace migrates note + Inbox media into target Workspace.
    fs::create_dir_all(inbox_dir.path().join(".pica-assets/images")).unwrap();
    fs::write(
        inbox_dir.path().join(".pica-assets/images/pic.png"),
        MINIMAL_PNG_BYTES,
    )
    .unwrap();
    let mut rt_move = TestRuntime::from_state(
        WorkbenchState::open_quick_note_for_tests(inbox_dir.path()).unwrap(),
        (1200.0, 800.0),
        false,
    );
    rt_move
        .state
        .insert_text("# 周会纪要\n\n![图](.pica-assets/images/pic.png)\n");
    rt_move.with_tx(|s, tx| {
        s.windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .session_persistence
            .record_recent(ws_b.path().to_path_buf(), pica_settings::RecentKind::Folder);
        crate::workbench_host::open_move_to_workspace_modal(s, MAIN_WINDOW_KEY, tx);
    });
    assert!(rt_move.has_key("move-to-workspace-modal"));
    let modal = rt_move
        .main_win()
        .sub
        .move_to_workspace_modal
        .as_ref()
        .unwrap();
    assert_eq!(modal.filename.text, "周会纪要.md");
    assert_eq!(modal.target_workspace.as_deref(), Some(ws_b.path()));
    rt_move.click_frame("move-ws-confirm");
    assert!(!rt_move.has_key("move-to-workspace-modal"));
    assert!(ws_b.path().join("周会纪要.md").is_file() && ws_b.path().join(".pica-assets").is_dir());
    assert!(
        fs::read_to_string(ws_b.path().join("周会纪要.md"))
            .unwrap()
            .contains(".pica-assets/")
    );

    // 5. Empty Workspace Stage -> Drill-Down Files Sidebar + Starred + Breadcrumb Siblings.
    let mut rt_ws = TestRuntime::from_state(
        WorkbenchState::open_for_tests(ws_a.path()).unwrap(),
        (1200.0, 800.0),
        false,
    );
    assert!(rt_ws.has_key("empty-stage-new-note") && rt_ws.has_key("empty-stage-recent-list"));
    assert_eq!(
        rt_ws.main_win().sub.files_panel.nav_mode(),
        crate::files_panel::FilesNavMode::DrillDown
    );

    rt_ws.open_navigation();
    rt_ws.click_frame("files-row-chapters");
    assert!(rt_ws.has_key(crate::files_panel::FILES_DRILL_UP_KEY));
    assert!(rt_ws.has_key("files-row-chapters%2F01-intro.md"));
    rt_ws.click_frame("files-star-files-row-chapters%2F01-intro.md");
    assert!(
        rt_ws
            .main_win()
            .sub
            .session_persistence
            .is_note_pinned(rt_ws.state.workspace.root(), "chapters/01-intro.md")
    );
    assert!(rt_ws.has_key("files-quick-access"));

    rt_ws.with_tx(|s, tx| {
        let _ = crate::workbench_host::open_workspace_path(
            s,
            MAIN_WINDOW_KEY,
            "chapters/01-intro.md",
            false,
            tx,
        );
    });
    rt_ws.click_frame("location-siblings-trigger");
    assert!(rt_ws.has_key("location-sibling-popover"));
    rt_ws.click_frame("location-sibling-1");
    assert!(!rt_ws.has_key("location-sibling-popover"));
    let active_id = rt_ws.active_doc();
    assert_eq!(
        rt_ws
            .state
            .workspace
            .document_path(active_id)
            .map(|p| p.as_str()),
        Some("chapters/02-abi.md")
    );

    rt_ws.click_frame(crate::files_panel::FILES_NAV_MODE_TOGGLE_KEY);
    assert_eq!(
        rt_ws.main_win().sub.files_panel.nav_mode(),
        crate::files_panel::FilesNavMode::Tree
    );
}

#[test]
fn compact_launcher_keyboard_navigation_and_window_size_lifecycle() {
    let temp = TempDir::new().unwrap();
    let (qhwiki, ws_second) = (temp.path().join("qhwiki"), temp.path().join("second-vault"));
    fs::create_dir_all(&qhwiki).unwrap();
    fs::create_dir_all(&ws_second).unwrap();
    fs::write(qhwiki.join("README.md"), "# qhwiki\n").unwrap();
    let solo = temp.path().join("scratch.md");
    fs::write(&solo, "# Scratch\n").unwrap();

    let mut state = WorkbenchState::open_welcome_for_tests().unwrap();
    assert!(
        !state.has_workspace
            && state.windows[MAIN_WINDOW_KEY].window_size_profile
                == crate::window::WindowSizeProfile::Launcher
    );
    {
        let sp = &mut state
            .windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .session_persistence;
        sp.app_state.window = Some(pica_settings::WindowFrame {
            rect: pica_settings::Rect {
                x: 100.0,
                y: 80.0,
                width: 1440.0,
                height: 900.0,
            },
            mode: pica_settings::WindowMode::Windowed,
        });
        sp.record_recent(ws_second.clone(), pica_settings::RecentKind::Folder);
        sp.record_recent(qhwiki.clone(), pica_settings::RecentKind::Folder);
        sp.record_recent(solo.clone(), pica_settings::RecentKind::File);
    }

    let mut rt = TestRuntime::from_state(state, crate::window::LAUNCHER_WINDOW_SIZE, false);
    assert!(rt.main_win().sub.pending_frame_save.is_none());
    assert_eq!(
        rt.main_win()
            .sub
            .session_persistence
            .app_state
            .window
            .map(|f| (f.rect.width, f.rect.height)),
        Some((1440.0, 900.0))
    );
    assert_eq!(rt.main_win().sub.launcher_selected, 0);

    rt.press_key(Key::Enter);
    assert!(rt.state.has_workspace && rt.main_win().sub.session_mode.is_quick_note());
    assert_eq!(
        rt.main_win().window_size_profile,
        crate::window::WindowSizeProfile::Notebook
    );

    rt.with_tx(|s, tx| crate::workbench_host::show_workspace_launcher(s, MAIN_WINDOW_KEY, tx));
    assert!(
        !rt.state.has_workspace
            && rt.main_win().window_size_profile == crate::window::WindowSizeProfile::Launcher
    );

    {
        let sp = &mut rt.main_win_mut().sub.session_persistence;
        sp.record_recent(ws_second.clone(), pica_settings::RecentKind::Folder);
        sp.record_recent(qhwiki.clone(), pica_settings::RecentKind::Folder);
        sp.record_recent(solo.clone(), pica_settings::RecentKind::File);
    }
    rt.invalidate();
    rt.step();

    rt.press_key(Key::Up);
    assert_eq!(rt.main_win().sub.launcher_selected, 5);
    rt.press_key(Key::Down);
    assert_eq!(rt.main_win().sub.launcher_selected, 0);
    rt.press_key(Key::Down);
    assert_eq!(rt.main_win().sub.launcher_selected, 1);
    rt.press_key(Key::Down);
    assert_eq!(rt.main_win().sub.launcher_selected, 2);

    rt.press_key(Key::Enter);
    assert!(rt.state.has_workspace && rt.state.workspace.root() == qhwiki.canonicalize().unwrap());
    assert_eq!(
        rt.main_win().window_size_profile,
        crate::window::WindowSizeProfile::Workbench
    );

    rt.with_tx(|s, tx| crate::workbench_host::show_workspace_launcher(s, MAIN_WINDOW_KEY, tx));
    {
        let sub = &mut rt.main_win_mut().sub;
        sub.session_persistence
            .record_recent(ws_second.clone(), pica_settings::RecentKind::Folder);
        sub.session_persistence
            .record_recent(qhwiki.clone(), pica_settings::RecentKind::Folder);
        sub.launcher_filter = rune::TextEdit::new("second-vault");
    }
    rt.invalidate();
    rt.step();
    rt.press_key(Key::Escape);
    assert!(
        rt.main_win().sub.launcher_filter.text.is_empty()
            && rt.main_win().sub.launcher_selected == 0
    );

    rt.main_win_mut().sub.launcher_filter = rune::TextEdit::new("second-vault");
    rt.invalidate();
    rt.step();
    rt.press_key(Key::Enter);
    assert!(
        rt.state.has_workspace && rt.state.workspace.root() == ws_second.canonicalize().unwrap()
    );
}

#[test]
fn sidebar_click_on_already_open_file_switches_to_existing_tab_and_pane() {
    let mut rt = TestWorkbench::new()
        .with_files(&[
            ("alpha.md", "# Alpha\n\nBody A.\n"),
            ("beta.md", "# Beta\n\nBody B.\n"),
        ])
        .boot((1280.0, 800.0), false);

    rt.with_tx(|s, tx| {
        crate::workbench_host::dispatch_files_action(
            s,
            MAIN_WINDOW_KEY,
            crate::files_panel::FilesAction::OpenFile("alpha.md".to_owned()),
            tx,
        );
        crate::workbench_host::dispatch_files_action(
            s,
            MAIN_WINDOW_KEY,
            crate::files_panel::FilesAction::OpenFile("beta.md".to_owned()),
            tx,
        );
    });
    let find_doc = |rt: &TestRuntime, name: &str| {
        rt.state
            .workspace
            .open_documents()
            .find_map(|(id, p)| (p.as_str() == name).then_some(id))
            .unwrap()
    };
    let (alpha_id, beta_id) = (find_doc(&rt, "alpha.md"), find_doc(&rt, "beta.md"));
    assert_eq!(rt.state.active_document(), Some(beta_id));

    rt.with_tx(|s, tx| {
        crate::workbench_host::dispatch_files_action(
            s,
            MAIN_WINDOW_KEY,
            crate::files_panel::FilesAction::PreviewFile("alpha.md".to_owned()),
            tx,
        );
    });
    assert_eq!(rt.state.active_document(), Some(alpha_id));
    assert_eq!(
        rt.main_win().sub.dock.active_tab(),
        Some(&crate::dock::PaneTab::Document(alpha_id))
    );

    rt.with_tx(|s, tx| {
        crate::workbench_host::dispatch_menu_command(
            s,
            MAIN_WINDOW_KEY,
            crate::menus::MenuCommand::Action(pica_workbench::actions::OPEN_SETTINGS_ID),
            tx,
        );
    });
    assert_eq!(rt.main_win().sub.active_surface, ActiveSurface::Settings);
    rt.with_tx(|s, tx| {
        crate::workbench_host::dispatch_files_action(
            s,
            MAIN_WINDOW_KEY,
            crate::files_panel::FilesAction::OpenFile("beta.md".to_owned()),
            tx,
        );
    });
    assert_eq!(rt.state.active_document(), Some(beta_id));
    assert_eq!(rt.main_win().sub.active_surface, ActiveSurface::Document);

    let pane1 = rt.main_win().sub.dock.active_pane;
    rt.with_tx(|s, tx| {
        crate::workbench_host::dispatch_files_action(
            s,
            MAIN_WINDOW_KEY,
            crate::files_panel::FilesAction::OpenSplit("beta.md".to_owned()),
            tx,
        );
    });
    let pane2 = rt.main_win().sub.dock.active_pane;
    assert_ne!(pane1, pane2);
    assert!(
        rt.main_win().sub.dock.panes[&pane2].contains(&crate::dock::PaneTab::Document(beta_id))
    );

    rt.with_tx(|s, tx| {
        crate::workbench_host::dispatch_files_action(
            s,
            MAIN_WINDOW_KEY,
            crate::files_panel::FilesAction::OpenFile("alpha.md".to_owned()),
            tx,
        );
    });
    assert_eq!(rt.main_win().sub.dock.active_pane, pane1);
    assert_eq!(rt.state.active_document(), Some(alpha_id));
    assert!(
        !rt.main_win().sub.dock.panes[&pane2].contains(&crate::dock::PaneTab::Document(alpha_id))
    );
}

#[test]
fn pdf_split_panes_have_independent_state_unique_keys_visibility_and_session_restore() {
    let pdf_a = crate::pdf_viewer::tests::build_fixture_pdf(&[
        ("BT /F1 12 Tf 20 170 Td (Page One Alpha) Tj ET", ""),
        ("BT /F1 12 Tf 20 170 Td (Page Two Beta) Tj ET", ""),
        ("BT /F1 12 Tf 20 170 Td (Page Three Gamma) Tj ET", ""),
    ]);
    let pdf_b = crate::pdf_viewer::tests::build_fixture_pdf(&[
        ("BT /F1 12 Tf 20 170 Td (Ref Page One) Tj ET", ""),
        ("BT /F1 12 Tf 20 170 Td (Ref Page Two) Tj ET", ""),
    ]);
    let mut rt = parity_wb()
        .with_file("文档/指南.pdf", pdf_a)
        .with_file("reference.pdf", pdf_b)
        .boot((1280.0, 800.0), false);
    let root = rt.root();
    let cjk_pdf = rt.state.workspace.resolve("文档/指南.pdf").unwrap();
    let ref_pdf = rt.state.workspace.resolve("reference.pdf").unwrap();

    rt.with_tx(|s, tx| {
        crate::workbench_host::open_workspace_path(s, MAIN_WINDOW_KEY, "文档/指南.pdf", false, tx)
            .unwrap();
    });
    let pane1 = rt.main_win().sub.dock.active_pane;
    wait_until(10, 5, "pane1 PDF load", || {
        rt.update(|s, tx| {
            let _ = crate::workbench_host::poll_all(s, MAIN_WINDOW_KEY, 1.0, tx);
        });
        rt.main_win()
            .sub
            .pdf_tab(pane1, &cjk_pdf)
            .and_then(|p| p.document())
            .is_some()
    });

    rt.with_tx(|s, tx| {
        crate::workbench_host::dispatch_command_effect(
            s,
            MAIN_WINDOW_KEY,
            crate::commands::CommandEffect::SplitRight,
            tx,
        );
    });
    let pane2 = rt.main_win().sub.dock.active_pane;
    assert_ne!(pane1, pane2);
    rt.settle_frames(2);

    let (doc1_ptr, doc2_ptr) = {
        let sub = &rt.main_win().sub;
        let (p1, p2) = (
            sub.pdf_tab(pane1, &cjk_pdf).unwrap(),
            sub.pdf_tab(pane2, &cjk_pdf).unwrap(),
        );
        assert!(p1.is_visible() && p2.is_visible());
        (
            std::sync::Arc::as_ptr(p1.document().unwrap()),
            std::sync::Arc::as_ptr(p2.document().unwrap()),
        )
    };
    assert_eq!(doc1_ptr, doc2_ptr);

    let pdf_keys: Vec<String> = rt
        .elements()
        .into_iter()
        .filter_map(|e| e.key)
        .filter(|k| k.contains("pdf-"))
        .collect();
    let unique: std::collections::HashSet<&str> = pdf_keys.iter().map(String::as_str).collect();
    assert_eq!(pdf_keys.len(), unique.len());
    for expected in [
        format!("{}-pdf-viewer", pane1.key()),
        format!("{}-pdf-viewer", pane2.key()),
        format!("{}-pdf-viewport", pane1.key()),
        format!("{}-pdf-viewport", pane2.key()),
    ] {
        assert!(pdf_keys.contains(&expected));
    }

    let p1_page_before = rt
        .main_win()
        .sub
        .pdf_tab(pane1, &cjk_pdf)
        .unwrap()
        .current_page();
    let p1_vp_before = rt
        .main_win()
        .sub
        .pdf_tab(pane1, &cjk_pdf)
        .unwrap()
        .viewport();
    rt.with_tx(|s, tx| {
        let p2 = s
            .windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .pdf_tab_mut(pane2, &cjk_pdf)
            .unwrap();
        p2.set_viewport(420.0, 600.0);
        p2.set_zoom(crate::pdf_viewer::PdfZoomMode::custom(1.5), Some(tx));
        assert_eq!(p2.jump_to_page_tx(3, tx), Some(3));
        p2.open_find(Some(tx));
    });
    {
        let sub = &rt.main_win().sub;
        let (p1, p2) = (
            sub.pdf_tab(pane1, &cjk_pdf).unwrap(),
            sub.pdf_tab(pane2, &cjk_pdf).unwrap(),
        );
        assert_eq!(
            (
                p1.current_page(),
                p1.viewport(),
                p1.zoom(),
                p1.find().is_open()
            ),
            (
                p1_page_before,
                p1_vp_before,
                crate::pdf_viewer::PdfZoomMode::FitWidth,
                false
            )
        );
        assert_eq!(
            (p2.current_page(), p2.zoom(), p2.find().is_open()),
            (3, crate::pdf_viewer::PdfZoomMode::Custom(1.5), true)
        );
    }

    // Session capture & restore preserves BOTH split panes' independent page & zoom.
    let captured = crate::workbench_host::capture_session_state(&rt.state, MAIN_WINDOW_KEY);
    let mut restored_state = WorkbenchState::open_for_tests(&root).unwrap();
    {
        let p = &mut restored_state
            .windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .settings_panel;
        p.set_plugin_enabled(plugin_ids::PDF_READER, true);
        assert!(p.save());
    }
    let mut rt_restored = TestRuntime::from_state(restored_state, (1280.0, 800.0), false);
    rt_restored.with_tx(|s, tx| {
        crate::workbench_host::restore_session_state(s, MAIN_WINDOW_KEY, &captured, tx)
    });
    let r_slots = rt_restored.main_win().sub.dock.pane_order();
    assert_eq!(r_slots.len(), 2);
    wait_until(10, 5, "restored PDF panes", || {
        rt_restored.update(|s, tx| {
            let _ = crate::workbench_host::poll_all(s, MAIN_WINDOW_KEY, 1.0, tx);
        });
        let sub = &rt_restored.main_win().sub;
        sub.pdf_tab(r_slots[0], &cjk_pdf)
            .and_then(|p| p.document())
            .is_some()
            && sub
                .pdf_tab(r_slots[1], &cjk_pdf)
                .and_then(|p| p.document())
                .is_some()
    });
    {
        let sub = &rt_restored.main_win().sub;
        let (rp1, rp2) = (
            sub.pdf_tab(r_slots[0], &cjk_pdf).unwrap(),
            sub.pdf_tab(r_slots[1], &cjk_pdf).unwrap(),
        );
        assert_eq!(
            (rp1.current_page(), rp1.zoom()),
            (p1_page_before, crate::pdf_viewer::PdfZoomMode::FitWidth)
        );
        assert_eq!(
            (rp2.current_page(), rp2.zoom()),
            (3, crate::pdf_viewer::PdfZoomMode::Custom(1.5))
        );
    }

    // Different-path split visibility & pane close cleanup.
    rt.update(|s, tx| {
        s.windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .dock
            .active_pane = pane2;
        crate::workbench_host::open_workspace_path(s, MAIN_WINDOW_KEY, "reference.pdf", false, tx)
            .unwrap();
    });
    assert!(
        rt.main_win()
            .sub
            .pdf_tab(pane1, &cjk_pdf)
            .unwrap()
            .is_visible()
    );
    assert!(
        rt.main_win()
            .sub
            .pdf_tab(pane2, &ref_pdf)
            .unwrap()
            .is_visible()
    );
    assert!(
        !rt.main_win()
            .sub
            .pdf_tab(pane2, &cjk_pdf)
            .unwrap()
            .is_visible()
    );

    rt.update(|s, tx| {
        crate::workbench_host::dispatch_command_effect(
            s,
            MAIN_WINDOW_KEY,
            crate::commands::CommandEffect::FocusNextPane,
            tx,
        );
    });
    assert!(
        rt.main_win()
            .sub
            .pdf_tab(pane1, &cjk_pdf)
            .unwrap()
            .is_visible()
    );
    assert!(
        rt.main_win()
            .sub
            .pdf_tab(pane2, &ref_pdf)
            .unwrap()
            .is_visible()
    );

    rt.update(|s, tx| {
        crate::workbench_host::close_split_pane_guarded(s, MAIN_WINDOW_KEY, pane2, tx)
    });
    let sub = &rt.main_win().sub;
    assert!(sub.pdf_tab(pane2, &cjk_pdf).is_none() && sub.pdf_tab(pane2, &ref_pdf).is_none());
    assert!(sub.pdf_tab(pane1, &cjk_pdf).unwrap().is_visible());
}

#[test]
fn mermaid_zoom_state_cleans_up_on_close_reopen_split_detach_preview_and_edit() {
    let mermaid_doc = "# Diagrams\n\n```mermaid\nflowchart LR\n  A[Start] --> B[End]\n```\n";
    let offset = mermaid_doc.find("```mermaid").unwrap();
    let mut rt = TestWorkbench::new()
        .with_files(&[
            ("diagram.md", mermaid_doc),
            ("other.md", "# Other\n\nPlain note.\n"),
        ])
        .enable_plugin(plugin_ids::CODE_HIGHLIGHTING)
        .boot((1280.0, 800.0), false);

    rt.with_tx(|s, tx| {
        crate::workbench_host::open_workspace_path(s, MAIN_WINDOW_KEY, "diagram.md", false, tx)
            .unwrap();
    });
    let doc_id = rt.active_doc();
    let pane1_slot = rt.main_win().sub.dock.active_pane;
    let pane1_id = rt
        .main_win()
        .pane_id_for_slot(Some(pane1_slot), doc_id)
        .unwrap();
    rt.with_tx(|s, tx| {
        s.windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .mermaid_zoom
            .get_mut_for(doc_id, pane1_id, offset)
            .zoom_by(rune_kit::zoom_pan::ZOOM_STEP, tx);
    });
    assert_eq!(rt.main_win().sub.mermaid_zoom.len(), 1);

    rt.with_tx(|s, tx| {
        crate::workbench_host::dispatch_command_effect(
            s,
            MAIN_WINDOW_KEY,
            crate::commands::CommandEffect::SplitRight,
            tx,
        );
    });
    let pane2_slot = rt.main_win().sub.dock.active_pane;
    let pane2_id = rt
        .main_win()
        .pane_id_for_slot(Some(pane2_slot), doc_id)
        .unwrap();
    assert_ne!(pane1_id, pane2_id);
    rt.with_tx(|s, tx| {
        s.windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .mermaid_zoom
            .get_mut_for(doc_id, pane2_id, offset)
            .zoom_by(rune_kit::zoom_pan::ZOOM_STEP, tx);
    });
    assert_eq!(rt.main_win().sub.mermaid_zoom.len(), 2);

    rt.with_tx(|s, tx| {
        crate::workbench_host::close_split_pane_guarded(s, MAIN_WINDOW_KEY, pane2_slot, tx)
    });
    assert_eq!(rt.main_win().sub.mermaid_zoom.len(), 1);
    assert!(
        rt.main_win()
            .sub
            .mermaid_zoom
            .get(&crate::rich_islands::MermaidZoomMap::diagram_key(
                doc_id, pane1_id, offset
            ))
            .is_some()
    );

    rt.state.insert_text("prefix\n");
    assert_eq!(rt.main_win().sub.mermaid_zoom.len(), 0);
    {
        use crate::state::WindowHost as _;
        rt.state.route(MAIN_WINDOW_KEY, |w| {
            let _ = w.force_close(doc_id);
        });
    }

    for _ in 0..4 {
        rt.with_tx(|s, tx| {
            crate::workbench_host::open_workspace_path(s, MAIN_WINDOW_KEY, "diagram.md", false, tx)
                .unwrap();
        });
        let id = rt.active_doc();
        let pid = rt.main_win().active_pane_id(id).unwrap();
        rt.with_tx(|s, tx| {
            s.windows
                .get_mut(MAIN_WINDOW_KEY)
                .unwrap()
                .sub
                .mermaid_zoom
                .get_mut_for(id, pid, offset)
                .zoom_by(rune_kit::zoom_pan::ZOOM_STEP, tx);
        });
        assert_eq!(rt.main_win().sub.mermaid_zoom.len(), 1);
        let slot = rt.main_win().sub.dock.active_pane;
        rt.with_tx(|s, _| {
            crate::workbench_host::close_pane_tab(
                s,
                MAIN_WINDOW_KEY,
                slot,
                &crate::dock::PaneTab::Document(id),
            );
        });
        assert_eq!(rt.main_win().sub.mermaid_zoom.len(), 0);
    }

    rt.with_tx(|s, tx| {
        crate::workbench_host::open_workspace_path(s, MAIN_WINDOW_KEY, "diagram.md", true, tx)
            .unwrap();
    });
    let prev_id = rt.active_doc();
    let prev_pid = rt.main_win().active_pane_id(prev_id).unwrap();
    rt.with_tx(|s, tx| {
        s.windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .mermaid_zoom
            .get_mut_for(prev_id, prev_pid, offset)
            .zoom_by(rune_kit::zoom_pan::ZOOM_STEP, tx);
    });
    assert_eq!(rt.main_win().sub.mermaid_zoom.len(), 1);
    rt.with_tx(|s, tx| {
        crate::workbench_host::open_workspace_path(s, MAIN_WINDOW_KEY, "other.md", true, tx)
            .unwrap();
    });
    assert_eq!(rt.main_win().sub.mermaid_zoom.len(), 0);
}

#[cfg(feature = "syntax-highlighting")]
#[test]
fn highlight_owner_cancellation_in_workbench_split_rapid_edits_and_plugin_toggle() {
    let mut rt = TestWorkbench::new()
        .with_files(&[
            (
                "doc_a.md",
                "# A\n\n```rust\n// 中文 😀\r\nfn alpha() -> i32 { 1 }\r\n```\n",
            ),
            ("doc_b.md", "# B\n\n```rust\nfn beta() -> i32 { 2 }\n```\n"),
        ])
        .enable_plugin(plugin_ids::CODE_HIGHLIGHTING)
        .boot((1280.0, 800.0), false);

    rt.with_tx(|s, tx| {
        crate::workbench_host::open_workspace_path(s, MAIN_WINDOW_KEY, "doc_a.md", false, tx)
            .unwrap();
    });
    let doc_a = rt.active_doc();
    rt.with_tx(|s, tx| {
        crate::workbench_host::dispatch_command_effect(
            s,
            MAIN_WINDOW_KEY,
            crate::commands::CommandEffect::SplitRight,
            tx,
        );
        crate::workbench_host::open_workspace_path(s, MAIN_WINDOW_KEY, "doc_b.md", false, tx)
            .unwrap();
    });
    let doc_b = rt.active_doc();
    assert_ne!(doc_a, doc_b);

    let pane1 = rt.main_win().sub.dock.pane_order()[0];
    rt.with_tx(|s, tx| {
        crate::workbench_host::activate_pane_tab(
            s,
            MAIN_WINDOW_KEY,
            pane1,
            &crate::dock::PaneTab::Document(doc_a),
            tx,
        );
    });
    rt.place_caret_at("fn alpha");
    for i in 0..8 {
        rt.with_tx(|s, _| {
            s.insert_text(&format!("// edit_{i} "));
        });
    }

    wait_until(10, 2, "highlight store settle", || {
        let _ = rt.state.app.islands.highlight.poll();
        rt.state.app.islands.highlight.is_settled()
    });
    let _ = rt.state.app.islands.highlight.poll();
    assert!(rt.state.app.islands.highlight.stats().ready >= 2);

    let transition = crate::plugins::PluginTransition {
        disabled: vec![plugin_ids::CODE_HIGHLIGHTING],
        clear_syntax_cache: true,
        ..Default::default()
    };
    rt.state.app.islands.apply_plugin_transition(&transition);
    assert_eq!(rt.state.app.islands.highlight.stats().ready, 0);
    assert_eq!(rt.state.app.islands.highlight.stats().pending, 0);
}
