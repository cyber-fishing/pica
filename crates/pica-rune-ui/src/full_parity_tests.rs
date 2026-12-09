//! End-to-end headless `rune::Runtime` parity tests exercising the integrated
//! `WorkbenchState` + `view::view` + `window::app` across every major GPUI
//! feature area and Rune-native capability.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;

use pica_editor::ProjectionPolicy;
use pica_workbench::plugins::ids as plugin_ids;
use rune::{Env, Key, KeyEvent, Mods, Runtime};
use tempfile::TempDir;

use crate::state::{MAIN_WINDOW_KEY, WorkbenchState};
use crate::workbench_chrome::{
    ACTIVITY_FILES_KEY, ACTIVITY_FOLDERS_KEY, ACTIVITY_GIT_KEY, ACTIVITY_OUTLINE_KEY,
    ACTIVITY_PROBLEMS_KEY, ACTIVITY_PUBLISH_KEY, ACTIVITY_REVIEW_KEY, ACTIVITY_SEARCH_KEY,
    ACTIVITY_SETTINGS_KEY,
};
use crate::workbench_host::{ActiveSurface, SidebarTab};

fn make_workspace() -> (TempDir, WorkbenchState) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("workspace");
    fs::create_dir(&root).unwrap();
    fs::write(
        root.join("welcome.md"),
        "---\ntitle: 欢迎 🙂\ndraft: true\n---\n\n# 欢迎使用 Pica\r\n\r\n- [ ] 待办事项\r\n\r\n> [!NOTE]\r\n> 这是一条提示\r\n\r\n---\r\n\r\n$$\r\nE = mc^2\r\n$$\r\n\r\n| 名称 | 状态 |\r\n| --- | --- |\r\n| Rune | 就绪 |\r\n\r\n```rust\r\nfn main() {}\r\n```\r\n\r\n```mermaid\r\ngraph LR\r\n  A[Start] --> B[End]\r\n```\r\n\r\nEnd paragraph.\r\n",
    )
    .unwrap();
    fs::write(root.join("second.md"), "# Second Note\n\nHello Rune!\n").unwrap();
    fs::create_dir(root.join("notes")).unwrap();
    fs::write(root.join("notes/nested.md"), "# Nested 中文\n").unwrap();

    let mut state = WorkbenchState::open_for_tests(&root).unwrap();
    // Enable all official plugins so parity paths are active for verification.
    {
        let w = state.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        let all = pica_workbench::plugins::all_plugins_enabled();
        for plugin in pica_workbench::plugins::OFFICIAL_PLUGINS {
            w.settings_panel
                .set_plugin_enabled(plugin.id, all.enabled(plugin.id));
        }
        assert!(w.settings_panel.save());
    }
    state.open_markdown("welcome.md").unwrap();
    (temp, state)
}

fn boot(state: WorkbenchState, size: (f32, f32)) -> Runtime<WorkbenchState> {
    let mut rt = crate::window::app(state).headless_runtime(size, Env::new(false, 1.0));
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    rt
}

fn has_key(rt: &Runtime<WorkbenchState>, key: &str) -> bool {
    rt.elements()
        .iter()
        .any(|el| el.key.as_deref() == Some(key) && !el.exiting)
}

#[test]
fn activity_bar_switches_all_sidebars_and_surfaces_end_to_end() {
    let (_temp, state) = make_workspace();
    let mut rt = boot(state, (1280.0, 800.0));

    // Activity Bar mounts every plugin-enabled entry.
    for key in [
        ACTIVITY_FILES_KEY,
        ACTIVITY_OUTLINE_KEY,
        ACTIVITY_SEARCH_KEY,
        ACTIVITY_GIT_KEY,
        ACTIVITY_PUBLISH_KEY,
        ACTIVITY_PROBLEMS_KEY,
        ACTIVITY_REVIEW_KEY,
        ACTIVITY_FOLDERS_KEY,
        ACTIVITY_SETTINGS_KEY,
    ] {
        assert!(has_key(&rt, key), "missing activity bar button {key}");
    }

    // Sidebar switches: Outline -> Search -> Git -> Publish -> Files.
    rt.click(ACTIVITY_OUTLINE_KEY);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.windows[MAIN_WINDOW_KEY].sub.sidebar_tab,
        SidebarTab::Outline
    );

    rt.click(ACTIVITY_SEARCH_KEY);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.windows[MAIN_WINDOW_KEY].sub.sidebar_tab,
        SidebarTab::Search
    );
    assert!(has_key(&rt, crate::workspace_search::SEARCH_FIELD_KEY));

    rt.click(ACTIVITY_GIT_KEY);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.windows[MAIN_WINDOW_KEY].sub.sidebar_tab,
        SidebarTab::Git
    );

    rt.click(ACTIVITY_PUBLISH_KEY);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.windows[MAIN_WINDOW_KEY].sub.sidebar_tab,
        SidebarTab::Publish
    );
    assert!(has_key(&rt, crate::publish_panel::PUBLISH_SIDEBAR_KEY));

    rt.click(ACTIVITY_FILES_KEY);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.windows[MAIN_WINDOW_KEY].sub.sidebar_tab,
        SidebarTab::Files
    );

    // Main surfaces: Problems -> Review -> Folders -> Settings -> back to Document.
    rt.click(ACTIVITY_PROBLEMS_KEY);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.windows[MAIN_WINDOW_KEY].sub.active_surface,
        ActiveSurface::Problems
    );

    rt.click(ACTIVITY_REVIEW_KEY);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.windows[MAIN_WINDOW_KEY].sub.active_surface,
        ActiveSurface::Review
    );

    rt.click(ACTIVITY_FOLDERS_KEY);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.windows[MAIN_WINDOW_KEY].sub.active_surface,
        ActiveSurface::FolderBrowser
    );

    rt.click(ACTIVITY_SETTINGS_KEY);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.windows[MAIN_WINDOW_KEY].settings_panel.is_open());
    assert!(has_key(&rt, crate::settings::PANEL_KEY));

    // Clicking the active document tab returns to the editor cleanly.
    let doc_id = rt.state.active_document().unwrap();
    rt.click(&format!("tab-{doc_id:?}"));
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.windows[MAIN_WINDOW_KEY].settings_panel.is_open());
    assert_eq!(
        rt.state.windows[MAIN_WINDOW_KEY].sub.active_surface,
        ActiveSurface::Document
    );
    assert!(has_key(&rt, crate::view::EDITOR_KEY));
}

#[test]
fn live_mode_renders_rich_islands_and_task_checkbox_toggles_single_rope() {
    let (_temp, mut state) = make_workspace();
    let doc_id = state.active_document().unwrap();
    // Place caret at end of document so frontmatter/math/table/mermaid render as rich islands.
    let end = state.workspace.document(doc_id).unwrap().text().end();
    state.select_buffer_range(end..end, false);
    state.set_projection(ProjectionPolicy::LiveWysiwyg);

    let mut rt = boot(state, (1280.0, 900.0));
    let keys: Vec<String> = rt.elements().into_iter().filter_map(|e| e.key).collect();

    assert!(
        keys.iter().any(|k| k.starts_with("task-checkbox-")),
        "expected clickable Live task checkbox in keys: {keys:?}"
    );
    assert!(
        keys.iter().any(|k| k.starts_with("rich-table-")),
        "expected interactive 2D Live table island"
    );
    assert!(
        keys.iter().any(|k| k.starts_with("mermaid-")),
        "expected native vector rune-mermaid diagram island"
    );

    // Click the Live task checkbox and verify the canonical Rope toggled `[ ]` -> `[x]`.
    let cb_key = keys
        .into_iter()
        .find(|k| k.starts_with("task-checkbox-"))
        .unwrap();
    rt.click(&cb_key);
    rt.frame(1.0 / 60.0);
    let updated = rt.state.document_text(doc_id).unwrap();
    assert!(
        updated.contains("- [x] 待办事项"),
        "expected single-Rope checkbox toggle, got:\n{updated}"
    );
}

#[test]
fn large_document_activates_virtual_rows_and_bounds_element_count() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("workspace");
    fs::create_dir(&root).unwrap();
    let mut large = String::new();
    for i in 0..120 {
        large.push_str(&format!("## Section {i}\n\nParagraph {i} 中文内容 🙂.\n\n"));
    }
    fs::write(root.join("big.md"), &large).unwrap();
    let mut state = WorkbenchState::open_for_tests(&root).unwrap();
    state.open_markdown("big.md").unwrap();

    let rt = boot(state, (1000.0, 700.0));
    assert!(
        has_key(&rt, "document-virtual-blocks"),
        "documents above 64 top-level blocks must mount virtual_rows container"
    );
    let rendered_blocks = rt
        .elements()
        .iter()
        .filter(|e| e.key.as_deref().is_some_and(|k| k.starts_with("block-")))
        .count();
    assert!(
        rendered_blocks > 0 && rendered_blocks < 100,
        "virtualized document should render only visible rows + overscan, rendered {rendered_blocks}"
    );
}

#[test]
fn quick_open_shortcut_opens_overlay_filters_and_switches_document() {
    let (_temp, state) = make_workspace();
    let mut rt = boot(state, (1200.0, 800.0));
    let mods = Mods {
        cmd: cfg!(target_os = "macos"),
        ctrl: !cfg!(target_os = "macos"),
        ..Mods::default()
    };
    rt.key(KeyEvent {
        key: Key::Command('p'),
        mods,
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.state.windows[MAIN_WINDOW_KEY].sub.quick_open.is_open());
    assert!(has_key(&rt, crate::quick_open::QUICK_OPEN_QUERY_KEY));

    // Wait for initial walk + type query to filter to nested.md, then press Enter.
    for _ in 0..40 {
        rt.frame(1.0 / 60.0);
        if !rt.state.windows[MAIN_WINDOW_KEY]
            .sub
            .quick_open
            .rows()
            .is_empty()
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    rt.key(Key::Text("nested".to_owned()).into());
    for _ in 0..50 {
        rt.frame(1.0 / 60.0);
        if rt.state.windows[MAIN_WINDOW_KEY]
            .sub
            .quick_open
            .rows()
            .first()
            .is_some_and(|r| r.path.as_str() == "notes/nested.md")
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(3));
    }
    rt.key(KeyEvent::from(Key::Enter));
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.windows[MAIN_WINDOW_KEY].sub.quick_open.is_open());
    let active = rt.state.active_document().unwrap();
    assert_eq!(
        rt.state.document_path(active).map(|p| p.as_str()),
        Some("notes/nested.md")
    );
}

#[test]
fn disabling_official_plugins_updates_activity_bar_and_closes_owned_surfaces() {
    let (_temp, state) = make_workspace();
    let mut rt = boot(state, (1280.0, 800.0));

    // Open Problems page first.
    rt.click(ACTIVITY_PROBLEMS_KEY);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.windows[MAIN_WINDOW_KEY].sub.active_surface,
        ActiveSurface::Problems
    );

    // Disable markdown_checks & git plugins live without restart.
    {
        let w = rt.state.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.settings_panel
            .set_plugin_enabled(plugin_ids::MARKDOWN_CHECKS, false);
        w.settings_panel.set_plugin_enabled(plugin_ids::GIT, false);
        assert!(w.settings_panel.save());
    }
    rt.invalidate();
    rt.frame(1.0 / 60.0);
    rt.settle_all();
    rt.frame(1.0 / 60.0);

    assert_eq!(
        rt.state.windows[MAIN_WINDOW_KEY].sub.active_surface,
        ActiveSurface::Document,
        "disabling markdown_checks must close the Problems page"
    );
    assert!(!has_key(&rt, ACTIVITY_PROBLEMS_KEY));
    assert!(!has_key(&rt, ACTIVITY_GIT_KEY));
}

#[test]
fn status_bar_and_location_bar_adapt_to_compact_viewport() {
    let (_temp, state) = make_workspace();
    let mut rt = boot(state, (600.0, 700.0));
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.windows[MAIN_WINDOW_KEY].sub.viewport_width <= 601.0,
        "on_layout must track compact viewport width"
    );
    assert!(has_key(&rt, crate::status_chrome::STATUS_BAR_KEY));
    assert!(has_key(&rt, "document-status"));
}

#[test]
fn split_pane_renders_real_rune_kit_dock_and_closes_cleanly() {
    let (_temp, state) = make_workspace();
    let mut rt = boot(state, (1280.0, 800.0));
    let mods = Mods {
        cmd: cfg!(target_os = "macos"),
        ctrl: !cfg!(target_os = "macos"),
        ..Mods::default()
    };
    rt.key(KeyEvent {
        key: Key::Command('\\'),
        mods,
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.windows[MAIN_WINDOW_KEY].sub.dock.pane_count(), 2);
    assert!(has_key(&rt, "workbench-dock-main"));
    assert!(has_key(&rt, "pane-1"));
    assert!(has_key(&rt, "pane-2"));

    rt.click("pane-2-close-pane");
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.windows[MAIN_WINDOW_KEY].sub.dock.pane_count(), 1);
    assert!(!has_key(&rt, "pane-2"));
}

#[test]
fn switch_workspace_rebinds_files_and_workspace_root() {
    let (_temp1, mut state) = make_workspace();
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
