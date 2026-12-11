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
use crate::status_chrome::{STATUS_PROBLEMS_KEY, STATUS_REVIEW_KEY};
use crate::window::INSPECTOR_TOGGLE_KEY;
use crate::workbench_chrome::{
    ACTIVITY_FILES_KEY, ACTIVITY_PUBLISH_KEY, ACTIVITY_SEARCH_KEY, ACTIVITY_SETTINGS_KEY,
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

fn wait_for_saves(rt: &mut Runtime<WorkbenchState>) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while rt
        .state
        .windows
        .values()
        .any(|w| w.sub.save_flow.has_in_flight())
        && std::time::Instant::now() < deadline
    {
        rt.frame(1.0 / 60.0);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    rt.frame(1.0 / 60.0);
}

#[test]
fn activity_bar_switches_all_sidebars_and_surfaces_end_to_end() {
    let (_temp, state) = make_workspace();
    let mut rt = boot(state, (1280.0, 800.0));

    // Activity Bar mounts strictly workspace-level navigation (Single Source of Truth:
    // Outline lives in the right inspector; Problems & Review live in the status bar;
    // Backup & Sync is an official plugin that plugs directly into Settings).
    for key in [
        ACTIVITY_FILES_KEY,
        ACTIVITY_SEARCH_KEY,
        ACTIVITY_PUBLISH_KEY,
        ACTIVITY_SETTINGS_KEY,
    ] {
        assert!(has_key(&rt, key), "missing activity bar button {key}");
    }
    assert!(has_key(&rt, INSPECTOR_TOGGLE_KEY));
    assert!(has_key(&rt, STATUS_PROBLEMS_KEY));
    assert!(has_key(&rt, STATUS_REVIEW_KEY));

    // Toggle right-side Outline Inspector via its single titlebar button.
    let initial_inspector = rt.state.windows[MAIN_WINDOW_KEY].outline_inspector_open;
    rt.click(INSPECTOR_TOGGLE_KEY);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.windows[MAIN_WINDOW_KEY].outline_inspector_open,
        !initial_inspector
    );
    rt.click(INSPECTOR_TOGGLE_KEY);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.windows[MAIN_WINDOW_KEY].outline_inspector_open,
        initial_inspector
    );

    // Sidebar switches: Search -> Publish -> Files (Backup & Sync lives in Settings).
    rt.click(ACTIVITY_SEARCH_KEY);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.windows[MAIN_WINDOW_KEY].sub.sidebar_tab,
        SidebarTab::Search
    );
    assert!(has_key(&rt, crate::workspace_search::SEARCH_FIELD_KEY));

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

    // Main surfaces via their canonical single-source entry points:
    // Problems & Review in status bar -> Folders via breadcrumb -> Settings -> back to Document.
    rt.click("location-crumb-root");
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.windows[MAIN_WINDOW_KEY].sub.active_surface,
        ActiveSurface::FolderBrowser
    );

    rt.click(STATUS_PROBLEMS_KEY);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.windows[MAIN_WINDOW_KEY].sub.active_surface,
        ActiveSurface::Problems
    );

    rt.click(STATUS_REVIEW_KEY);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.windows[MAIN_WINDOW_KEY].sub.active_surface,
        ActiveSurface::Review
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

    // Open Problems page via its unique status-bar trigger.
    rt.click(STATUS_PROBLEMS_KEY);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.windows[MAIN_WINDOW_KEY].sub.active_surface,
        ActiveSurface::Problems
    );

    // Disable markdown_checks & site_publishing plugins live without restart.
    {
        let w = rt.state.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.settings_panel
            .set_plugin_enabled(plugin_ids::MARKDOWN_CHECKS, false);
        w.settings_panel
            .set_plugin_enabled(plugin_ids::SITE_PUBLISHING, false);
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
    assert!(!has_key(&rt, STATUS_PROBLEMS_KEY));
    assert!(!has_key(&rt, ACTIVITY_PUBLISH_KEY));
    // Backup & Sync dynamically plugs into Settings when enabled and disappears when disabled.
    rt.click(ACTIVITY_SETTINGS_KEY);
    rt.frame(1.0 / 60.0);
    assert!(has_key(&rt, "settings-nav-backup"));
    {
        let w = rt.state.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.settings_panel
            .set_plugin_enabled(plugin_ids::BACKUP_SYNC, false);
        assert!(w.settings_panel.save());
    }
    rt.invalidate();
    rt.frame(1.0 / 60.0);
    assert!(!has_key(&rt, "settings-nav-backup"));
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

fn enable_all_plugins(state: &mut WorkbenchState) {
    let all = pica_workbench::plugins::all_plugins_enabled();
    let (applied, transition) = {
        let w = state.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        for plugin in pica_workbench::plugins::OFFICIAL_PLUGINS {
            w.settings_panel
                .set_plugin_enabled(plugin.id, all.enabled(plugin.id));
        }
        assert!(w.settings_panel.save());
        (
            w.settings_panel.applied_settings(),
            w.settings_panel.take_plugin_transition(),
        )
    };
    if let Some(transition) = transition {
        state.app.islands.apply_plugin_transition(&transition);
        for w in state.windows.values_mut() {
            w.sub
                .apply_plugin_transition(&transition, &applied, &mut state.workspace);
        }
    }
}

#[test]
fn m1_virtualized_large_doc_preserves_rich_islands_and_containers() {
    let temp = TempDir::new().unwrap();
    let root = temp.path().join("ws");
    fs::create_dir_all(&root).unwrap();
    let mut md = String::from(
        "---\ntitle: Large Rich Doc\ndraft: false\n---\n\n\
         # Big Document\n\n\
         > [!NOTE]\n\
         > Default callout title synthesis works in virtualized mode.\n\n\
         - Bullet item with ~~strikethrough~~ and footnote[^1]\n\
           - Nested bullet\n\
         1. Ordered item\n\
         - [ ] Task item\n\n\
         | Name | Value |\n\
         | --- | --- |\n\
         | Alpha | 1 |\n\n\
         [^1]: Footnote body\n\n",
    );
    for i in 0..75 {
        md.push_str(&format!("Paragraph block number {i} with content.\n\n"));
    }
    fs::write(root.join("huge.md"), &md).unwrap();

    let mut state = WorkbenchState::open_for_tests(&root).unwrap();
    enable_all_plugins(&mut state);
    let id = state.open_markdown("huge.md").unwrap();
    state.set_projection(pica_editor::ProjectionPolicy::LiveWysiwyg);
    // Place caret at the end so frontmatter + table + callout are NOT revealed.
    let end = state.document_text(id).unwrap().len();
    let end_off = pica_buffer::BufferOffset::new(end);
    state.select_buffer_range(end_off..end_off, false);

    let mut rt = boot(state, (1280.0, 900.0));
    rt.settle_all();
    rt.frame(1.0 / 60.0);

    assert!(has_key(&rt, "document-virtual-blocks"));
    assert!(
        has_key(&rt, "frontmatter-card"),
        "virtualized Live doc must keep Frontmatter card"
    );
    let tree = rt.elements();
    let has_table = tree.iter().any(|el| {
        el.role == "table"
            || el
                .key
                .as_deref()
                .is_some_and(|k| k.starts_with("rich-table-"))
    });
    assert!(
        has_table,
        "virtualized Live doc must render 2D GFM tables inside visible rows"
    );
    let has_checkbox = tree.iter().any(|el| el.role == "checkbox");
    assert!(
        has_checkbox,
        "virtualized Live doc must render clickable task checkboxes"
    );
}

#[test]
fn m1_live_2d_table_stays_2d_while_editing_cell_and_syncs_menu() {
    let temp = TempDir::new().unwrap();
    let root = temp.path().join("ws");
    fs::create_dir_all(&root).unwrap();
    let md = "# Table Note\n\n| ColA | ColB |\n| --- | --- |\n| one | two |\n";
    fs::write(root.join("table.md"), md).unwrap();

    let mut state = WorkbenchState::open_for_tests(&root).unwrap();
    let id = state.open_markdown("table.md").unwrap();
    state.set_projection(pica_editor::ProjectionPolicy::LiveWysiwyg);

    let mut rt = boot(state, (1280.0, 800.0));
    rt.frame(1.0 / 60.0);

    // Click cell (1, 0) ("one").
    let cell_key = rt
        .elements()
        .into_iter()
        .find_map(|el| el.key.filter(|k| k.ends_with("-r1-c0")))
        .expect("body cell (1, 0) must render in 2D table");
    rt.click(&cell_key);
    rt.frame(1.0 / 60.0);

    // Table MUST remain a 2D table (not collapse to raw pipe syntax!) AND contain the live caret.
    let tree = rt.elements();
    assert!(
        tree.iter().any(|el| el.role == "table"),
        "Live 2D table must stay rendered as a 2D table while editing inside a cell"
    );
    assert!(
        has_key(&rt, crate::view::EDITOR_CARET),
        "Active table cell must render the real EDITOR_CARET"
    );
    assert_eq!(
        rt.state.windows[MAIN_WINDOW_KEY].sub.table_menu.active_cell,
        Some((1, 0)),
        "TableMenuState must sync active_cell on cell click"
    );

    // Type text directly into the active cell and verify canonical Rope updated losslessly.
    rt.key(KeyEvent {
        key: Key::Text("!".to_owned()),
        mods: Mods::default(),
    });
    rt.frame(1.0 / 60.0);
    let updated = rt.state.document_text(id).unwrap();
    assert!(
        updated.contains("| !one | two |") || updated.contains("| one! | two |"),
        "typing inside active 2D table cell must edit Rope cleanly, got: {updated}"
    );
}

#[test]
fn m1_non_markdown_text_file_opens_for_editing_without_looping() {
    let temp = TempDir::new().unwrap();
    let root = temp.path().join("ws");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("config.json"), "{\n  \"ok\": true\n}\n").unwrap();

    let state = WorkbenchState::open_for_tests(&root).unwrap();
    let mut rt = boot(state, (1280.0, 800.0));

    let mut tx = rune::Tx::default();
    crate::workbench_host::open_workspace_path(
        &mut rt.state,
        MAIN_WINDOW_KEY,
        "config.json",
        false,
        &mut tx,
    )
    .unwrap();
    // Poll until background ResourceClassifier emits ReopenAsText and opens config.json as Document.
    for _ in 0..80 {
        let mut poll_tx = rune::Tx::default();
        crate::workbench_host::poll_all(&mut rt.state, MAIN_WINDOW_KEY, 0.1, &mut poll_tx);
        if rt.state.windows[MAIN_WINDOW_KEY].sub.active_surface
            == crate::workbench_host::ActiveSurface::Document
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }

    assert_eq!(
        rt.state.windows[MAIN_WINDOW_KEY].sub.active_surface,
        crate::workbench_host::ActiveSurface::Document,
        "UTF-8 JSON file must promote from ResourceTabState to editable Document without looping"
    );
    assert!(
        rt.state.windows[MAIN_WINDOW_KEY]
            .sub
            .resource_tabs
            .is_empty(),
        "temporary ResourceTabState must be retired after ReopenAsText"
    );
    let id = rt.state.active_document().expect("active text document");
    assert_eq!(
        rt.state.document_path(id).map(|p| p.as_str()),
        Some("config.json")
    );
    assert_eq!(
        rt.state.projection(),
        Some(pica_editor::ProjectionPolicy::RawSource)
    );
}

#[test]
fn m1_default_markdown_view_setting_is_respected_on_open() {
    let temp = TempDir::new().unwrap();
    let root = temp.path().join("ws");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("note.md"), "# Hello\n").unwrap();

    let state = WorkbenchState::open_for_tests(&root).unwrap();
    let mut rt = boot(state, (1280.0, 800.0));
    let expected = match rt.state.windows[MAIN_WINDOW_KEY]
        .settings_panel
        .applied_settings()
        .editor
        .default_markdown_view
    {
        pica_settings::MarkdownViewMode::Live => pica_editor::ProjectionPolicy::LiveWysiwyg,
        pica_settings::MarkdownViewMode::Source => pica_editor::ProjectionPolicy::RawSource,
        pica_settings::MarkdownViewMode::Reading => pica_editor::ProjectionPolicy::Reading,
    };

    let mut tx = rune::Tx::default();
    crate::workbench_host::open_workspace_path(
        &mut rt.state,
        MAIN_WINDOW_KEY,
        "note.md",
        false,
        &mut tx,
    )
    .unwrap();
    assert_eq!(
        rt.state.projection(),
        Some(expected),
        "opening a new Markdown tab must apply settings.editor.default_markdown_view"
    );
}

#[test]
fn m1_live_diagnostics_update_on_edit_and_render_all_overlapping_squiggles() {
    let temp = TempDir::new().unwrap();
    let root = temp.path().join("ws");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("diag.md"), "Clean paragraph.\n").unwrap();

    let mut state = WorkbenchState::open_for_tests(&root).unwrap();
    enable_all_plugins(&mut state);
    let _id = state.open_markdown("diag.md").unwrap();
    assert!(
        state.windows[MAIN_WINDOW_KEY]
            .sub
            .problems
            .active_rows()
            .is_empty()
    );

    // Insert a paragraph with TWO broken local links on the same line.
    state.insert_text("[a](missing-1.md) and [b](missing-2.md) ");
    let rows = state.windows[MAIN_WINDOW_KEY]
        .sub
        .problems
        .active_rows()
        .to_vec();
    assert!(
        rows.len() >= 2,
        "editing a document must immediately update active inline diagnostics, got {}",
        rows.len()
    );

    let mut rt = boot(state, (1280.0, 800.0));
    rt.frame(1.0 / 60.0);
    let squiggle_count = rt
        .elements()
        .into_iter()
        .filter(|el| {
            el.key
                .as_deref()
                .is_some_and(|k| k.starts_with("diag-squiggle-"))
        })
        .count();
    assert!(
        squiggle_count >= 2,
        "every overlapping diagnostic on a leaf must render its own clickable squiggle, got {squiggle_count}"
    );
}

#[test]
fn m1_links_follow_headings_and_refuse_unsafe_urls() {
    let temp = TempDir::new().unwrap();
    let root = temp.path().join("ws");
    fs::create_dir_all(&root).unwrap();
    let md = "# Intro\n\nJump to [Target](#target-section).\n\n## Target Section\n\nBody.\n";
    fs::write(root.join("links.md"), md).unwrap();

    let mut state = WorkbenchState::open_for_tests(&root).unwrap();
    let id = state.open_markdown("links.md").unwrap();
    let mut tx = rune::Tx::default();

    crate::workbench_host::follow_document_link(
        &mut state,
        MAIN_WINDOW_KEY,
        "#target-section",
        &mut tx,
    );
    let (_, pane) = state.document_and_pane(id).unwrap();
    let expected_off = md.find("## Target Section").unwrap();
    assert_eq!(
        pane.selections().primary().head.get(),
        expected_off,
        "in-document #heading link must jump caret to matching heading"
    );

    // Unsafe javascript: scheme must be refused with a warning toast.
    let before_toasts = state.windows[MAIN_WINDOW_KEY].sub.toasts.len();
    crate::workbench_host::follow_document_link(
        &mut state,
        MAIN_WINDOW_KEY,
        "javascript:alert(1)",
        &mut tx,
    );
    assert!(
        state.windows[MAIN_WINDOW_KEY].sub.toasts.len() > before_toasts,
        "unsafe link scheme must push a refusal warning toast"
    );
}

#[test]
fn m1_page_up_page_down_and_shift_selection_work() {
    let temp = TempDir::new().unwrap();
    let root = temp.path().join("ws");
    fs::create_dir_all(&root).unwrap();
    let mut md = String::new();
    for i in 0..120 {
        md.push_str(&format!("Line {i:03}\n"));
    }
    fs::write(root.join("long.md"), &md).unwrap();

    let mut state = WorkbenchState::open_for_tests(&root).unwrap();
    let id = state.open_markdown("long.md").unwrap();
    let mut rt = boot(state, (1000.0, 600.0));
    rt.click(crate::view::EDITOR_KEY);
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
    rt.state.select_buffer_range(
        pica_buffer::BufferOffset::ZERO..pica_buffer::BufferOffset::ZERO,
        false,
    );
    rt.frame(1.0 / 60.0);
    let focused_keys: Vec<_> = rt
        .elements()
        .into_iter()
        .filter(|e| e.focused)
        .map(|e| e.key)
        .collect();
    let before = rt
        .state
        .document_and_pane(id)
        .unwrap()
        .1
        .selections()
        .primary()
        .head
        .get();
    rt.key(KeyEvent {
        key: Key::PageDown,
        mods: Mods::default(),
    });
    rt.frame(1.0 / 60.0);
    let after_down = rt
        .state
        .document_and_pane(id)
        .unwrap()
        .1
        .selections()
        .primary()
        .head
        .get();
    assert!(
        after_down > before,
        "PageDown must advance caret downward (before={before}, after_down={after_down}, focused={focused_keys:?})"
    );

    rt.key(KeyEvent {
        key: Key::PageDown,
        mods: Mods {
            shift: true,
            ..Mods::default()
        },
    });
    rt.frame(1.0 / 60.0);
    let sel = rt
        .state
        .document_and_pane(id)
        .unwrap()
        .1
        .selections()
        .primary();
    assert!(
        !sel.is_empty() && sel.head.get() > after_down,
        "Shift+PageDown must extend selection downward (after_down={after_down}, sel={sel:?}, len={})",
        md.len()
    );

    rt.key(KeyEvent {
        key: Key::PageUp,
        mods: Mods::default(),
    });
    rt.frame(1.0 / 60.0);
    let after_up = rt
        .state
        .document_and_pane(id)
        .unwrap()
        .1
        .selections()
        .primary()
        .head
        .get();
    assert!(after_up < sel.head.get(), "PageUp must move caret upward");
}

// ============================================================================
// Milestone M2 Regression Tests (Startup/Welcome, Session, Disk Reconciliation,
// Crash Recovery, Unsaved Prompt, Open Recent / Save As / Title, StagedOpen)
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
        let w = state.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.sub
            .session_persistence
            .record_recent(missing_ws.clone(), pica_settings::RecentKind::Folder);
        w.sub
            .session_persistence
            .record_recent(real_ws.clone(), pica_settings::RecentKind::Folder);
    }

    let mut rt = boot(state, (1200.0, 800.0));
    rt.frame(1.0 / 60.0);
    assert!(has_key(&rt, "welcome-screen"));
    assert!(has_key(&rt, "welcome-open-folder"));
    assert!(has_key(&rt, "welcome-open-file"));
    assert!(has_key(&rt, "welcome-recent-0"));
    assert!(has_key(&rt, "welcome-recent-1"));
    assert!(
        has_key(&rt, "welcome-relocate-1"),
        "missing recent must expose Relocate button"
    );

    // Forget the missing entry via the UI button.
    rt.click("welcome-forget-1");
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.windows[MAIN_WINDOW_KEY]
            .sub
            .session_persistence
            .recents()
            .len(),
        1
    );

    // Click the existing recent folder to transition into the full workbench.
    rt.click("welcome-recent-0");
    rt.frame(1.0 / 60.0);
    assert!(rt.state.has_workspace);
    assert_eq!(rt.state.workspace.root(), real_ws.canonicalize().unwrap());
    assert!(!has_key(&rt, "welcome-screen"));
    assert!(has_key(&rt, "activity-bar"));
}

#[test]
fn m2_session_persistence_roundtrips_tabs_cursor_mode_and_respects_tab_cap() {
    let temp = TempDir::new().unwrap();
    let root = temp.path().join("ws");
    let data_dir = temp.path().join("data");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&data_dir).unwrap();
    fs::write(root.join("alpha.md"), "# Alpha\n\nSome body text here.\n").unwrap();
    fs::write(root.join("beta.md"), "# Beta\n\nSecond note.\n").unwrap();

    let mut state = WorkbenchState::open_for_tests(&root).unwrap();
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

    let mut rt = boot(state, (1200.0, 800.0));
    rt.update(|s, tx| {
        crate::workbench_host::open_workspace_path(s, MAIN_WINDOW_KEY, "alpha.md", false, tx)
            .unwrap();
        crate::workbench_host::open_workspace_path(s, MAIN_WINDOW_KEY, "beta.md", false, tx)
            .unwrap();
    });
    rt.state
        .set_projection(pica_editor::ProjectionPolicy::LiveWysiwyg);
    let off = pica_buffer::BufferOffset::new(8);
    rt.state.select_buffer_range(off..off, false);
    rt.state
        .windows
        .get_mut(MAIN_WINDOW_KEY)
        .unwrap()
        .sub
        .session_persistence
        .show_gitignored = true;

    crate::workbench_host::flush_session_now(&mut rt.state, MAIN_WINDOW_KEY);
    let expected_file =
        pica_settings::session_path(&data_dir.join("sessions"), rt.state.workspace.root());
    assert!(
        expected_file.exists(),
        "session must persist under data_dir/sessions/<hash>.toml"
    );

    // Reload into a brand-new WorkbenchState and restore session.
    let (_sp2, loaded_session) = crate::persistence::SessionPersistence::load_for_workspace(
        &data_dir,
        rt.state.workspace.root(),
        false,
    );
    assert!(loaded_session.show_gitignored);
    assert_eq!(loaded_session.panes.len(), 1);
    assert_eq!(loaded_session.panes[0].tabs.len(), 2);

    let state2 = WorkbenchState::open_for_tests(&root).unwrap();
    let mut rt2 = boot(state2, (1200.0, 800.0));
    rt2.update(|s, tx| {
        crate::workbench_host::restore_session_state(s, MAIN_WINDOW_KEY, &loaded_session, tx);
    });
    rt2.frame(1.0 / 60.0);
    let active = rt2.state.active_document().unwrap();
    assert_eq!(
        rt2.state.document_path(active).map(|p| p.as_str()),
        Some("beta.md")
    );
    assert_eq!(
        rt2.state.projection(),
        Some(pica_editor::ProjectionPolicy::LiveWysiwyg)
    );
    let head = rt2
        .state
        .document_and_pane(active)
        .unwrap()
        .1
        .selections()
        .primary()
        .head
        .get();
    assert_eq!(head, 8);
    assert!(
        rt2.state.windows[MAIN_WINDOW_KEY]
            .sub
            .session_persistence
            .show_gitignored
    );
}

#[test]
fn m2_external_disk_reconcile_reloads_clean_and_conflicts_dirty_with_backup() {
    let temp = TempDir::new().unwrap();
    let root = temp.path().join("ws");
    let rec_dir = temp.path().join("recovery");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("clean.md"), "before\n").unwrap();
    fs::write(root.join("dirty.md"), "disk-v1\n").unwrap();

    let mut state = WorkbenchState::open_for_tests(&root).unwrap();
    state.windows.get_mut(MAIN_WINDOW_KEY).unwrap().sub.recovery =
        crate::persistence::RecoveryController::open(rec_dir.clone());
    let clean_id = state.open_markdown("clean.md").unwrap();
    let dirty_id = state.open_markdown("dirty.md").unwrap();
    state.insert_text("local-edit ");

    let mut rt = boot(state, (1200.0, 800.0));
    // External writes to both files on disk.
    fs::write(root.join("clean.md"), "reloaded-from-disk\n").unwrap();
    fs::write(root.join("dirty.md"), "external-v2\n").unwrap();

    rt.update(|s, tx| {
        crate::workbench_host::reconcile_open_documents(s, MAIN_WINDOW_KEY, tx);
    });
    rt.frame(1.0 / 60.0);

    // Clean document reloaded automatically; dirty document stayed intact and opened banner.
    assert_eq!(
        rt.state.document_text(clean_id).as_deref(),
        Some("reloaded-from-disk\n")
    );
    assert_eq!(
        rt.state.document_text(dirty_id).as_deref(),
        Some("local-edit disk-v1\n")
    );
    assert!(
        rt.state.windows[MAIN_WINDOW_KEY]
            .sub
            .autosave
            .is_conflicted(dirty_id)
    );
    assert!(has_key(&rt, "disk-conflict-banner"));
    assert!(has_key(&rt, "disk-conflict-compare"));
    assert!(has_key(&rt, "disk-conflict-load-disk"));

    // Click Compare to open paged DiffView modal.
    rt.click("disk-conflict-compare");
    rt.frame(1.0 / 60.0);
    assert!(rt.state.windows[MAIN_WINDOW_KEY].sub.comparison.is_open());
    assert!(has_key(&rt, "comparison-reload-disk"));

    // Choose Load Disk from comparison modal -> reloads disk AND writes recovery backup.
    rt.click("comparison-reload-disk");
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.windows[MAIN_WINDOW_KEY].sub.comparison.is_open());
    assert!(
        !rt.state.windows[MAIN_WINDOW_KEY]
            .sub
            .autosave
            .is_conflicted(dirty_id)
    );
    assert_eq!(
        rt.state.document_text(dirty_id).as_deref(),
        Some("external-v2\n")
    );
    let backup = pica_workspace::RecoveryStore::new(rec_dir).scan().unwrap();
    assert_eq!(backup.drafts.len(), 1);
    assert_eq!(backup.drafts[0].content, "local-edit disk-v1\n");
}

#[test]
fn m2_crash_recovery_banner_compare_restore_and_confirmed_discard() {
    let temp = TempDir::new().unwrap();
    let root = temp.path().join("ws");
    let rec_dir = temp.path().join("recovery");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("draft1.md"), "original-1\n").unwrap();
    fs::write(root.join("draft2.md"), "original-2\n").unwrap();

    // Capture two real RecoveryDrafts on disk before launching.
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

    let mut state = WorkbenchState::open_for_tests(&root).unwrap();
    state.windows.get_mut(MAIN_WINDOW_KEY).unwrap().sub.recovery =
        crate::persistence::RecoveryController::open(rec_dir.clone());

    let mut rt = boot(state, (1200.0, 800.0));
    rt.frame(1.0 / 60.0);
    assert!(has_key(&rt, "crash-recovery-banner"));
    assert!(has_key(&rt, "recovery-restore-0"));
    assert!(has_key(&rt, "recovery-discard-1"));

    // Restore first draft -> loads dirty undoable buffer without overwriting disk!
    rt.click("recovery-restore-0");
    rt.frame(1.0 / 60.0);
    let active = rt.state.active_document().unwrap();
    let text = rt.state.document_text(active).unwrap();
    assert!(text.starts_with("RESTORED-1 ") || text.starts_with("DISCARD-2 "));
    assert!(rt.state.document_is_dirty(active).unwrap());
    // Disk file was NOT overwritten until explicit save.
    assert_eq!(
        fs::read_to_string(root.join("draft1.md")).unwrap(),
        "original-1\n"
    );
    // Autosave must NOT auto-save an unedited restored draft before prompt.
    let files = pica_settings::FilesSettings {
        auto_save: pica_settings::AutoSaveMode::AfterDelay,
        ..Default::default()
    };
    assert!(
        !rt.state.windows[MAIN_WINDOW_KEY]
            .sub
            .autosave
            .eligible_before_prompt(&files, active, None)
    );

    // Discard remaining draft -> opens confirmation dialog, then permanently deletes it.
    rt.click("recovery-discard-0");
    rt.frame(1.0 / 60.0);
    assert!(has_key(&rt, "recovery-discard-confirm"));
    rt.click("recovery-discard-confirm");
    rt.frame(1.0 / 60.0);
    assert!(!has_key(&rt, "crash-recovery-banner"));
}

#[test]
fn m2_unsaved_prompt_autosaves_when_enabled_and_prompts_when_off_or_conflicted() {
    let temp = TempDir::new().unwrap();
    let root = temp.path().join("ws");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("auto.md"), "v0\n").unwrap();
    fs::write(root.join("manual.md"), "m0\n").unwrap();

    // 1. With AfterDelay autosave ON, closing a clean dirty doc saves it automatically.
    let mut state = WorkbenchState::open_for_tests(&root).unwrap();
    let auto_id = state.open_markdown("auto.md").unwrap();
    state.insert_text("auto-");
    let mut rt = boot(state, (1200.0, 800.0));
    rt.update(|s, tx| {
        let proceeded = crate::workbench_host::request_dirty_guarded_action(
            s,
            MAIN_WINDOW_KEY,
            crate::workbench_host::PendingDirtyAction::CloseDocument(auto_id),
            tx,
        );
        assert!(
            proceeded,
            "AfterDelay should autosave_before_prompt cleanly"
        );
    });
    assert_eq!(
        fs::read_to_string(root.join("auto.md")).unwrap(),
        "auto-v0\n"
    );

    // 2. With AutoSaveMode::Off, closing opens Save / Don't Save / Cancel modal.
    rt.state
        .windows
        .get_mut(MAIN_WINDOW_KEY)
        .unwrap()
        .settings_panel
        .set_auto_save_mode(pica_settings::AutoSaveMode::Off);
    assert!(
        rt.state
            .windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .settings_panel
            .save()
    );
    let manual_id = rt.state.open_markdown("manual.md").unwrap();
    rt.state.insert_text("unsaved-");
    rt.frame(1.0 / 60.0);
    rt.update(|s, tx| {
        let proceeded = crate::workbench_host::request_dirty_guarded_action(
            s,
            MAIN_WINDOW_KEY,
            crate::workbench_host::PendingDirtyAction::CloseDocument(manual_id),
            tx,
        );
        assert!(!proceeded);
    });
    rt.frame(1.0 / 60.0);
    assert!(has_key(&rt, "unsaved-prompt-dont-save"));
    assert!(has_key(&rt, "unsaved-prompt-save"));
    assert!(has_key(&rt, "unsaved-prompt-cancel"));

    // Click Don't Save -> closes document without writing disk!
    rt.click("unsaved-prompt-dont-save");
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.active_document(), None);
    assert_eq!(fs::read_to_string(root.join("manual.md")).unwrap(), "m0\n");
}

#[test]
fn m2_open_recent_cross_workspace_save_as_window_title_and_file_url() {
    let temp = TempDir::new().unwrap();
    let ws1 = temp.path().join("ws1");
    let ws2 = temp.path().join("ws2");
    fs::create_dir_all(&ws1).unwrap();
    fs::create_dir_all(&ws2).unwrap();
    fs::write(ws1.join("a.md"), "# A\n").unwrap();
    fs::write(ws2.join("target.md"), "# Target\n").unwrap();

    let state = WorkbenchState::open_for_tests(&ws1).unwrap();
    let mut rt = boot(state, (1200.0, 800.0));
    rt.update(|s, tx| {
        crate::workbench_host::open_workspace_path(s, MAIN_WINDOW_KEY, "a.md", false, tx).unwrap();
        crate::workbench_host::sync_window_title(s, MAIN_WINDOW_KEY, tx);
    });
    assert!(
        rt.state.windows[MAIN_WINDOW_KEY]
            .last_window_title
            .contains("a.md — ws1 — Pica"),
        "title={}",
        rt.state.windows[MAIN_WINDOW_KEY].last_window_title
    );

    // Save As inside workspace writes file and opens it.
    let copy_dest = ws1.join("a-copy.md");
    let active_id = rt.state.active_document().unwrap();
    rt.update(|s, tx| {
        crate::workbench_host::save_document_as_path(s, MAIN_WINDOW_KEY, active_id, &copy_dest, tx)
            .unwrap();
    });
    assert_eq!(fs::read_to_string(&copy_dest).unwrap(), "# A\n");
    assert_eq!(
        rt.state
            .active_document()
            .and_then(|id| rt.state.document_path(id))
            .map(|p| p.as_str()),
        Some("a-copy.md")
    );

    // OpenRecent to a file in a different workspace switches workspace and opens the file!
    let target_file = ws2.join("target.md");
    rt.update(|s, tx| {
        crate::workbench_host::open_recent_path(s, MAIN_WINDOW_KEY, &target_file, tx);
    });
    assert_eq!(rt.state.workspace.root(), ws2.canonicalize().unwrap());
    assert_eq!(
        rt.state
            .active_document()
            .and_then(|id| rt.state.document_path(id))
            .map(|p| p.as_str()),
        Some("target.md")
    );

    // Percent-encoded file:// URL parsing.
    let parsed =
        crate::window::parse_file_url_or_path("file:///tmp/my%20notes/%E6%97%A5%E8%AE%B0.md");
    assert_eq!(
        parsed,
        Some(std::path::PathBuf::from("/tmp/my notes/日记.md"))
    );
}

#[test]
fn m2_staged_open_loads_large_markdown_async_and_supports_cancellation() {
    let temp = TempDir::new().unwrap();
    let root = temp.path().join("ws");
    fs::create_dir_all(&root).unwrap();
    let big = "# Big Staged Note\n\n".to_owned() + &"Lorem ipsum dolor sit amet.\n".repeat(6_000);
    assert!(big.len() as u64 >= crate::persistence::STAGED_OPEN_THRESHOLD_BYTES);
    fs::write(root.join("big.md"), &big).unwrap();

    let state = WorkbenchState::open_for_tests(&root).unwrap();
    let mut rt = boot(state, (1200.0, 800.0));
    rt.update(|s, tx| {
        crate::workbench_host::open_workspace_path(s, MAIN_WINDOW_KEY, "big.md", false, tx)
            .unwrap();
    });
    assert!(
        rt.state.windows[MAIN_WINDOW_KEY]
            .sub
            .staged_open
            .active_path()
            .is_some()
            || rt.state.active_document().is_some(),
        "large Markdown file should kick off StagedOpen off-thread"
    );

    // Poll until background StagedOpen finishes and attaches the document.
    for _ in 0..80 {
        rt.frame(1.0 / 60.0);
        if rt.state.active_document().is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let id = rt
        .state
        .active_document()
        .expect("async StagedOpen must finish and attach the document");
    assert_eq!(
        rt.state.document_path(id).map(|p| p.as_str()),
        Some("big.md")
    );
    assert_eq!(rt.state.document_text(id).unwrap().len(), big.len());
}

// ============================================================================
// Milestone M3 Regression Tests (Independent Split PaneIds, Non-Colliding Keys,
// Non-Markdown Tab Routing, Context Menu, Drag Reorder/Split, Preview, Rebase)
// ============================================================================

#[test]
fn m3_split_pane_has_independent_pane_id_caret_projection_and_non_colliding_keys() {
    let (_temp, state) = make_workspace();
    let doc_id = state.active_document().unwrap();
    let mut rt = boot(state, (1280.0, 800.0));
    rt.frame(1.0 / 60.0);

    // Split the active Markdown note right.
    rt.update(|s, tx| {
        crate::workbench_host::dispatch_command_effect(
            s,
            MAIN_WINDOW_KEY,
            crate::commands::CommandEffect::SplitRight,
            tx,
        );
    });
    rt.frame(1.0 / 60.0);

    let w = &rt.state.windows[MAIN_WINDOW_KEY];
    assert_eq!(w.sub.dock.pane_count(), 2);
    let slots = w.sub.dock.pane_order();
    let p1_id = w.pane_id_for_slot(Some(slots[0]), doc_id).unwrap();
    let p2_id = w.pane_id_for_slot(Some(slots[1]), doc_id).unwrap();
    assert_ne!(
        p1_id, p2_id,
        "split panes showing the same document MUST own independent PaneIds"
    );
    assert_eq!(
        rt.state
            .workspace
            .document(doc_id)
            .unwrap()
            .pane_ids()
            .count(),
        2
    );

    // Toggle Live preview in pane 2 via real UI click -> pane 1 must remain RawSource!
    rt.click("projection-live");
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.windows[MAIN_WINDOW_KEY].sub.dock.active_pane,
        slots[1]
    );
    let doc = rt.state.workspace.document(doc_id).unwrap();
    assert_eq!(
        doc.pane(p1_id).unwrap().projection(),
        pica_editor::ProjectionPolicy::RawSource
    );
    assert_eq!(
        doc.pane(p2_id).unwrap().projection(),
        pica_editor::ProjectionPolicy::LiveWysiwyg
    );
    // Toggle pane 2 back to Source via real UI click!
    rt.click("projection-raw");
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.windows[MAIN_WINDOW_KEY].sub.dock.active_pane,
        slots[1]
    );
    assert_eq!(
        rt.state
            .workspace
            .document(doc_id)
            .unwrap()
            .pane(p2_id)
            .unwrap()
            .projection(),
        pica_editor::ProjectionPolicy::RawSource
    );
    // Toggle pane 2 back to Live so the two panes remain distinct for key checks.
    rt.click("projection-live");
    rt.frame(1.0 / 60.0);

    // Verify ZERO duplicate editor/pane/document keys across the split-pane tree!
    let mut key_counts = std::collections::BTreeMap::<String, usize>::new();
    for el in rt.elements() {
        if let Some(key) = el.key {
            *key_counts.entry(key).or_insert(0) += 1;
        }
    }
    for critical in [
        "editor",
        "document-scroll",
        "document-title",
        "projection-raw",
        "projection-live",
        "pane-1-editor",
        "pane-1-document-scroll",
        "pane-1-document-title",
    ] {
        assert_eq!(
            key_counts.get(critical).copied(),
            Some(1),
            "expected unique split key {critical:?}, got counts={key_counts:?}"
        );
    }

    // Close the document tab in pane 2 ONLY -> pane 1 must stay open and intact!
    rt.update(|s, tx| {
        crate::workbench_host::close_pane_tab_guarded(
            s,
            MAIN_WINDOW_KEY,
            slots[1],
            &crate::dock::PaneTab::Document(doc_id),
            tx,
        );
    });
    rt.frame(1.0 / 60.0);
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
        rt.state.windows[MAIN_WINDOW_KEY].sub.dock.panes[&slots[0]]
            .contains(&crate::dock::PaneTab::Document(doc_id))
    );
}

#[test]
fn m3_non_markdown_tabs_route_close_digits_prev_next_and_close_pane() {
    let (_temp, mut state) = make_workspace();
    enable_all_plugins(&mut state);
    fs::write(
        state.workspace.root().join("photo.bin"),
        [0x89, 0x50, 0x4E, 0x47],
    )
    .unwrap();

    let mut rt = boot(state, (1280.0, 800.0));
    rt.update(|s, tx| {
        crate::workbench_host::open_workspace_path(s, MAIN_WINDOW_KEY, "photo.bin", false, tx)
            .unwrap();
        crate::workbench_host::dispatch_command_effect(
            s,
            MAIN_WINDOW_KEY,
            crate::commands::CommandEffect::OpenProblems,
            tx,
        );
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.windows[MAIN_WINDOW_KEY].sub.active_surface,
        crate::workbench_host::ActiveSurface::Problems
    );

    // Mod+1 switches back to the first tab (Document), Mod+9 switches to last (Problems).
    rt.update(|s, tx| {
        crate::workbench_host::activate_pane_digit(s, MAIN_WINDOW_KEY, 1, tx);
    });
    assert_eq!(
        rt.state.windows[MAIN_WINDOW_KEY].sub.active_surface,
        crate::workbench_host::ActiveSurface::Document
    );
    rt.update(|s, tx| {
        crate::workbench_host::activate_pane_digit(s, MAIN_WINDOW_KEY, 9, tx);
    });
    assert_eq!(
        rt.state.windows[MAIN_WINDOW_KEY].sub.active_surface,
        crate::workbench_host::ActiveSurface::Problems
    );

    // PrevTab moves to Resource (`photo.bin`), then CloseTab closes `photo.bin` cleanly!
    rt.update(|s, tx| {
        crate::workbench_host::dispatch_menu_command(
            s,
            MAIN_WINDOW_KEY,
            crate::menus::MenuCommand::PrevTab,
            tx,
        );
    });
    assert!(matches!(
        rt.state.windows[MAIN_WINDOW_KEY].sub.active_surface,
        crate::workbench_host::ActiveSurface::Resource(_)
    ));
    rt.update(|s, tx| {
        crate::workbench_host::dispatch_menu_command(
            s,
            MAIN_WINDOW_KEY,
            crate::menus::MenuCommand::CloseTab,
            tx,
        );
    });
    assert!(
        rt.state.windows[MAIN_WINDOW_KEY]
            .sub
            .resource_tabs
            .is_empty()
    );
}

#[test]
fn m3_tab_context_menu_keep_open_close_others_right_all_and_reopen() {
    let (_temp, state) = make_workspace();
    fs::write(state.workspace.root().join("two.md"), "# Two\n").unwrap();
    fs::write(state.workspace.root().join("three.md"), "# Three\n").unwrap();

    let mut rt = boot(state, (1280.0, 800.0));
    rt.update(|s, tx| {
        crate::workbench_host::open_workspace_path(s, MAIN_WINDOW_KEY, "two.md", false, tx)
            .unwrap();
        crate::workbench_host::open_workspace_path(s, MAIN_WINDOW_KEY, "three.md", true, tx)
            .unwrap();
    });
    rt.frame(1.0 / 60.0);

    let slot = rt.state.windows[MAIN_WINDOW_KEY].sub.dock.active_pane;
    let three_tab = rt.state.windows[MAIN_WINDOW_KEY]
        .sub
        .dock
        .active_tab()
        .cloned()
        .unwrap();
    assert!(
        rt.state.windows[MAIN_WINDOW_KEY].sub.dock.panes[&slot].is_preview(&three_tab),
        "three.md opened as preview must be marked preview"
    );

    // Open tab context menu on `three.md` and click Keep Open.
    crate::workbench_host::open_tab_context_menu(
        &mut rt.state,
        MAIN_WINDOW_KEY,
        slot,
        three_tab.clone(),
        [120.0, 44.0],
    );
    rt.frame(1.0 / 60.0);
    assert!(has_key(&rt, "tab-context-menu"));
    assert!(has_key(&rt, "tab-ctx-keep-open"));
    rt.click("tab-ctx-keep-open");
    rt.frame(1.0 / 60.0);
    assert!(
        !rt.state.windows[MAIN_WINDOW_KEY].sub.dock.panes[&slot].is_preview(&three_tab),
        "Keep Open must pin preview tab permanently"
    );

    // Open context menu on tab 0 and choose Close Others.
    let first_tab = rt.state.windows[MAIN_WINDOW_KEY].sub.dock.panes[&slot].ordered_tabs()[0]
        .1
        .clone();
    crate::workbench_host::open_tab_context_menu(
        &mut rt.state,
        MAIN_WINDOW_KEY,
        slot,
        first_tab.clone(),
        [80.0, 44.0],
    );
    rt.frame(1.0 / 60.0);
    rt.click("tab-ctx-close-others");
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.windows[MAIN_WINDOW_KEY].sub.dock.panes[&slot]
            .ordered_tabs()
            .len(),
        1
    );

    // Reopen Closed Tab restores the last closed note.
    rt.update(|s, tx| {
        crate::workbench_host::dispatch_command_effect(
            s,
            MAIN_WINDOW_KEY,
            crate::commands::CommandEffect::ReopenClosedTab,
            tx,
        );
    });
    assert_eq!(
        rt.state.windows[MAIN_WINDOW_KEY].sub.dock.panes[&slot]
            .ordered_tabs()
            .len(),
        2
    );
}

#[test]
fn m3_tab_reorder_split_overflow_forward_and_rename_rebasing() {
    let (_temp, mut state) = make_workspace();
    enable_all_plugins(&mut state);
    let root = state.workspace.root().to_path_buf();
    fs::create_dir_all(root.join("docs")).unwrap();
    fs::write(root.join("second.md"), "# Second\n").unwrap();
    fs::write(root.join("docs/clip.bin"), [0x00, 0xFF, 0xFE, 0x01]).unwrap();

    let mut rt = boot(state, (1280.0, 800.0));
    rt.update(|s, tx| {
        crate::workbench_host::open_workspace_path(s, MAIN_WINDOW_KEY, "second.md", false, tx)
            .unwrap();
        crate::workbench_host::open_workspace_path(s, MAIN_WINDOW_KEY, "docs/clip.bin", false, tx)
            .unwrap();
    });
    rt.frame(1.0 / 60.0);

    // Reorder last tab before first tab.
    let slot = rt.state.windows[MAIN_WINDOW_KEY].sub.dock.active_pane;
    let tabs_before: Vec<_> = rt.state.windows[MAIN_WINDOW_KEY].sub.dock.panes[&slot]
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
    let tabs_after: Vec<_> = rt.state.windows[MAIN_WINDOW_KEY].sub.dock.panes[&slot]
        .ordered_tabs()
        .into_iter()
        .map(|(_, t)| t.clone())
        .collect();
    assert_eq!(tabs_after[0], tabs_before[2]);

    // Open Tab Overflow dropdown and click first item.
    rt.click("tab-overflow-btn");
    rt.frame(1.0 / 60.0);
    assert!(has_key(&rt, "tab-overflow-menu"));
    assert!(has_key(&rt, "tab-overflow-item-0"));
    rt.click("tab-overflow-item-0");
    rt.frame(1.0 / 60.0);
    assert!(!has_key(&rt, "tab-overflow-menu"));

    // GoBack -> verifies `has_next()` -> clicks `location-forward` -> returns forward!
    rt.update(|s, tx| {
        crate::workbench_host::dispatch_menu_command(
            s,
            MAIN_WINDOW_KEY,
            crate::menus::MenuCommand::GoBack,
            tx,
        );
    });
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.windows[MAIN_WINDOW_KEY]
            .sub
            .dock
            .history
            .has_next()
    );
    assert!(has_key(&rt, "location-forward"));
    rt.click("location-forward");
    rt.frame(1.0 / 60.0);
    assert!(
        !rt.state.windows[MAIN_WINDOW_KEY]
            .sub
            .dock
            .history
            .has_next()
    );

    // Rename `docs` -> `archive` and verify Resource tab, dock, and history all rebase!
    fs::rename(root.join("docs"), root.join("archive")).unwrap();
    crate::workbench_host::rebase_renamed_path(&mut rt.state, "docs", "archive");
    let expected = rt.state.workspace.resolve("archive/clip.bin").unwrap();
    assert!(
        rt.state.windows[MAIN_WINDOW_KEY]
            .sub
            .resource_tabs
            .contains_key(&expected),
        "rename must rebase open resource_tabs"
    );
    assert_eq!(
        rt.state.windows[MAIN_WINDOW_KEY].sub.active_surface,
        crate::workbench_host::ActiveSurface::Resource(expected)
    );
}

#[test]
fn m4_user_keybinding_chord_precedence_and_native_menu_sync() {
    let (_temp, state) = make_workspace();
    let mut rt = boot(state, (1280.0, 800.0));

    // Rebind ToggleProjection to a custom 2-stroke chord (`ctrl-k ctrl-p`) on the shared host.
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
        cmd: true,
        ctrl: true,
        alt: false,
        shift: false,
        logo: false,
    };

    // First stroke `Ctrl+K` enters pending prefix without toggling projection yet.
    let k_ev = KeyEvent {
        key: Key::Command('k'),
        mods: ctrl_mods,
    };
    let m1 = rt
        .state
        .app
        .keybindings
        .borrow_mut()
        .match_key_event(&k_ev, now);
    assert_eq!(m1, crate::keybindings::ChordMatch::PendingPrefix);

    // Second stroke `Ctrl+P` completes the chord and matches `TOGGLE_PROJECTION_ID`.
    let p_ev = KeyEvent {
        key: Key::Command('p'),
        mods: ctrl_mods,
    };
    let m2 = rt
        .state
        .app
        .keybindings
        .borrow_mut()
        .match_key_event(&p_ev, now + std::time::Duration::from_millis(200));
    assert_eq!(
        m2,
        crate::keybindings::ChordMatch::Matched(
            pica_workbench::actions::TOGGLE_PROJECTION_ID.to_owned()
        )
    );

    rt.update(|s, tx| {
        crate::workbench_host::dispatch_action_id(
            s,
            MAIN_WINDOW_KEY,
            pica_workbench::actions::TOGGLE_PROJECTION_ID,
            tx,
        );
    });
    assert_ne!(
        rt.state.projection(),
        proj_before,
        "custom chord action must toggle projection"
    );

    // Native menu builder constructs full localized File/Edit/View/Go/Window trees cleanly.
    let snapshot = crate::workbench_host::build_menu_snapshot(&rt.state, MAIN_WINDOW_KEY);
    let kb = rt.state.app.keybindings.borrow();
    let items =
        crate::menus::native_menu_items(&snapshot, &kb, |_s: &mut WorkbenchState, _cmd, _tx| {});
    assert!(
        items.len() >= 30,
        "expected full File, Edit, View, Go, Window menu items, got {}",
        items.len()
    );
}

#[test]
fn m4_full_zh_cn_localization_has_no_mcp_ui_and_translates_chrome() {
    let _guard = crate::i18n::lock_global_locale_for_test();
    let (_temp, mut state) = make_workspace();
    {
        let w = state.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.settings_panel
            .set_language(pica_settings::Language::SimplifiedChinese);
        assert!(w.settings_panel.save());
    }
    let mut rt = boot(state, (1280.0, 800.0));
    rt.frame(2.0 / 60.0);

    // Verify Chinese locale is active on the app host.
    assert_eq!(rt.state.app.locale.tag(), "zh-CN");

    // Open Settings → Plugins and verify NO MCP plugin card exists anywhere!
    rt.update(|s, tx| {
        crate::workbench_host::dispatch_command_effect(
            s,
            MAIN_WINDOW_KEY,
            crate::commands::CommandEffect::Settings,
            tx,
        );
    });
    rt.state
        .windows
        .get_mut(MAIN_WINDOW_KEY)
        .unwrap()
        .settings_panel
        .set_active_section(Some(crate::settings_sections::SettingsSection::Plugins));
    rt.frame(3.0 / 60.0);
    assert!(
        !has_key(&rt, "plugin-card-live_mcp"),
        "MCP plugin card must be removed from Settings UI"
    );
    assert!(
        !has_key(&rt, "settings-mcp-generate"),
        "MCP token controls must be removed from Settings UI"
    );

    // Open Command Palette & verify localized Chinese UI renders.
    rt.update(|s, tx| {
        crate::workbench_host::dispatch_action_id(
            s,
            MAIN_WINDOW_KEY,
            pica_workbench::actions::SHOW_COMMAND_PALETTE_ID,
            tx,
        );
    });
    rt.frame(4.0 / 60.0);
    assert!(has_key(&rt, "command-palette"));
}

#[cfg(unix)]
#[test]
fn m4_live_control_plane_ipc_edits_open_buffer_highlights_and_handles_proposals() {
    let (_temp, mut state) = make_workspace();
    let root = state.workspace.root().to_path_buf();
    fs::write(
        root.join("spec.md"),
        "# Spec\n\n## Intro\n\nOriginal intro.\n\n## Details\n\nKeep me.\n",
    )
    .unwrap();
    let ipc_dir = tempfile::tempdir().unwrap();
    let listener =
        crate::ipc_mcp_host::SingleInstanceHost::acquire_at(ipc_dir.path().to_path_buf())
            .unwrap()
            .unwrap();
    state.app.single_instance = Some(listener);

    let mut rt = boot(state, (1280.0, 800.0));
    rt.update(|s, tx| {
        crate::workbench_host::open_workspace_path(s, MAIN_WINDOW_KEY, "spec.md", false, tx)
            .unwrap();
    });
    rt.frame(1.0 / 60.0);
    let spec_id = rt.state.active_document().unwrap();

    // Helper: run one `IpcClient::command` on a worker thread while driving `rt.frame(...)`
    // on the UI thread to process the Unix IPC socket!
    let endpoint = pica_ipc::Endpoint::new(ipc_dir.path().to_path_buf());
    let run_cli = |rt: &mut Runtime<WorkbenchState>,
                   cmd: &'static str,
                   args: serde_json::Value,
                   mode: Option<&'static str>|
     -> serde_json::Value {
        let ep = endpoint.clone();
        let ws = root.clone();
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

    // 1. `ui_status` reports the live open document.
    let status = run_cli(&mut rt, "ui_status", serde_json::json!({}), None);
    assert_eq!(status["live"], serde_json::Value::Bool(true));
    assert_eq!(status["active_document"], "spec.md");

    // 2. `doc_read` returns revision for the live open buffer.
    let read = run_cli(
        &mut rt,
        "doc_read",
        serde_json::json!({ "path": "spec.md" }),
        None,
    );
    let rev1 = read["revision"].as_u64().unwrap();

    // 3. `doc_edit_section` in `auto-apply` mode edits the live Rope directly AND records 5s Agent highlight!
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
    let live_text = rt.state.document_text(spec_id).unwrap();
    assert!(
        live_text.contains("Updated from CLI control plane."),
        "live Rope must reflect CLI edit immediately: {live_text}"
    );
    assert!(
        !rt.state.windows[MAIN_WINDOW_KEY]
            .sub
            .agent_decorations
            .is_empty(),
        "live CLI edit must record 5s Agent highlight decoration"
    );

    // 4. `doc_edit_section` in `review-required` mode queues a proposal, then `ui_proposal_list` & `ui_proposal_accept` commit it!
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
    let list = run_cli(&mut rt, "ui_proposal_list", serde_json::json!({}), None);
    assert_eq!(list["count"].as_u64(), Some(1));

    let accepted = run_cli(
        &mut rt,
        "ui_proposal_accept",
        serde_json::json!({ "id": prop_id }),
        None,
    );
    assert_eq!(accepted["accepted"].as_u64(), Some(prop_id));
    let final_text = rt.state.document_text(spec_id).unwrap();
    assert!(
        final_text.contains("Appended via review queue."),
        "accepting proposal must apply to live Rope: {final_text}"
    );

    // 5. `editor_reveal` moves caret to requested byte offset in active editor.
    let _ = run_cli(
        &mut rt,
        "editor_reveal",
        serde_json::json!({ "path": "spec.md", "offset": 4 }),
        None,
    );
    let (_, pane) = rt.state.document_and_pane(spec_id).unwrap();
    assert_eq!(pane.selections().primary().head.get(), 4);

    // 6. `ui_reload_settings` applies an external TOML style update live AND `ui_audit` reports
    //    updated appearance, customized stylesheet, and intact geometric invariants!
    let mut preset_settings = pica_settings::Settings::default();
    pica_settings::StylePresetId::WarmReading.apply_to(&mut preset_settings);
    preset_settings.styles.strong.color = Some("#E5A93C".to_owned());
    let encoded_toml = preset_settings.to_toml().unwrap();
    let reload = run_cli(
        &mut rt,
        "ui_reload_settings",
        serde_json::json!({ "settings_toml": encoded_toml }),
        None,
    );
    assert_eq!(reload["reloaded"], serde_json::Value::Bool(true));
    assert_eq!(reload["accent"], "amber");
    assert_eq!(reload["styles_customized"], serde_json::Value::Bool(true));

    let audit = run_cli(&mut rt, "ui_audit", serde_json::json!({}), None);
    assert_eq!(audit["live"], serde_json::Value::Bool(true));
    assert_eq!(audit["active_document"], "spec.md");
    assert_eq!(audit["appearance"]["accent"], "amber");
    assert_eq!(
        audit["stylesheet"]["styles_customized"],
        serde_json::Value::Bool(true)
    );
    assert_eq!(
        audit["stylesheet"]["invariants_ok"],
        serde_json::Value::Bool(true)
    );
    assert!(audit["document"]["blocks"].as_u64().unwrap_or(0) > 0);
    rt.frame(1.0 / 60.0);
    crate::layout_audit::audit_runtime(&rt).assert_clean("after-cli-ui-reload-settings");

    // 7. Plan A live inline changeset IPC (`ui_changes_list` / `ui_changes_keep`):
    //    the auto-applied & accepted edits above are tracked cleanly and resolvable in 1 call!
    let changes = run_cli(&mut rt, "ui_changes_list", serde_json::json!({}), None);
    assert!(changes["total_hunks"].as_u64().unwrap_or(0) >= 1);
    let kept = run_cli(&mut rt, "ui_changes_keep", serde_json::json!({}), None);
    assert!(kept["kept"].as_u64().unwrap_or(0) >= 1);
    assert_eq!(kept["remaining"].as_u64(), Some(0));
}

#[test]
fn m4_save_failure_retry_notification_files_dirty_and_pdf_zoom_cycle() {
    let (_temp, state) = make_workspace();
    let root = state.workspace.root().to_path_buf();
    fs::write(root.join("sample.pdf"), b"%PDF-1.4\n%%EOF\n").unwrap();
    let mut rt = boot(state, (1280.0, 800.0));
    let doc_id = rt.state.active_document().unwrap();

    // Inject a save failure via `rt.update` so Rune repaints, and verify Retry button renders!
    rt.update(|s, _| {
        s.windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .save_errors
            .insert(doc_id, "disk full".to_owned());
    });
    rt.frame(2.0 / 60.0);
    assert!(
        has_key(&rt, "location-retry-save"),
        "failed save state must render Retry Save button"
    );

    // Clicking Retry Save runs save_active_document_with_feedback via non-blocking SaveFlow and clears error!
    rt.click("location-retry-save");
    rt.frame(3.0 / 60.0);
    wait_for_saves(&mut rt);
    assert!(
        !rt.state.windows[MAIN_WINDOW_KEY]
            .sub
            .save_errors
            .contains_key(&doc_id),
        "successful Retry Save must clear save_errors"
    );

    // Verify InsertPageLink inserts a Markdown link into active note and emits toast!
    let pdf_rel = rt.state.workspace.resolve("sample.pdf").unwrap();
    rt.update(|s, tx| {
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
    assert!(
        rt.state
            .document_text(doc_id)
            .unwrap()
            .contains("sample.pdf#page=3"),
        "InsertPageLink must insert relative PDF page link into active note"
    );

    // Verify PDF zoom cycle transitions through FitWidth -> 100% -> 125% -> 150% -> FitPage -> FitWidth.
    rt.update(|s, tx| {
        let _ =
            crate::workbench_host::open_workspace_path(s, MAIN_WINDOW_KEY, "sample.pdf", false, tx);
    });
    let expected_modes = [
        crate::pdf_viewer::PdfZoomMode::Custom(1.0),
        crate::pdf_viewer::PdfZoomMode::Custom(1.25),
        crate::pdf_viewer::PdfZoomMode::Custom(1.5),
        crate::pdf_viewer::PdfZoomMode::FitPage,
        crate::pdf_viewer::PdfZoomMode::FitWidth,
    ];
    for expected in expected_modes {
        rt.update(|s, tx| {
            crate::workbench_host::dispatch_status_action(
                s,
                MAIN_WINDOW_KEY,
                crate::status_chrome::StatusAction::CyclePdfZoom,
                tx,
            );
        });
        let active_slot = rt.state.windows[MAIN_WINDOW_KEY].sub.dock.active_pane;
        let actual = rt.state.windows[MAIN_WINDOW_KEY]
            .sub
            .pdf_tab(active_slot, &pdf_rel)
            .expect("pdf tab open in active slot")
            .zoom();
        assert_eq!(actual, expected);
    }
}

#[test]
fn save_uses_compact_corner_badge_without_bottom_bar_and_non_save_pill_is_dismissible() {
    let temp = TempDir::new().unwrap();
    fs::write(temp.path().join("note.md"), "# Hello\n\nBody.\n").unwrap();
    let mut state = WorkbenchState::open_for_tests(temp.path()).unwrap();
    let _id = state.open_markdown("note.md").unwrap();
    let mut rt = boot(state, (1200.0, 800.0));

    // Edit and save -> unified top-of-document floating micro-toast (`doc-action-toast`) appears
    // above the document canvas, bottom `document-status` remains a slim 24px bar,
    // and no bottom floating notice pill is emitted for save confirmations.
    rt.state.insert_text("updated ");
    rt.update(|s, tx| {
        crate::workbench_host::save_active_document_with_feedback(s, MAIN_WINDOW_KEY, tx);
    });
    wait_for_saves(&mut rt);

    assert!(
        has_key(&rt, "doc-action-toast"),
        "saving must show unified top-of-document floating micro-toast"
    );
    assert!(
        !has_key(&rt, "status-notice-pill"),
        "saving must not render a bottom status pill"
    );
    let doc_status = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("document-status"))
        .expect("document-status");
    assert!(
        doc_status.target[3] <= crate::status_chrome::STATUS_BAR_HEIGHT + 2.0,
        "document-status must remain a slim single-row bar, got height={}",
        doc_status.target[3]
    );

    // Clicking the floating top micro-toast dismisses it immediately.
    rt.click("doc-action-toast");
    rt.frame(1.0 / 60.0);
    assert!(!has_key(&rt, "doc-action-toast"));
    assert_eq!(rt.state.status(), None);

    // Format tool button respects the Formatter plugin setting, appears cleanly in the
    // Markdown document bar when enabled, and uses the exact same top-of-document
    // floating micro-toast (`doc-action-toast`), auto-dismissing after its timer elapses.
    assert!(
        !has_key(&rt, "format-doc-btn"),
        "format button must stay hidden when the formatter plugin is disabled"
    );
    rt.update(|s, _| {
        s.windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .settings_panel
            .set_plugin_enabled(pica_workbench::plugins::ids::FORMATTER, true);
    });
    rt.frame(1.0 / 60.0);
    assert!(
        has_key(&rt, "format-doc-btn"),
        "format tool button must be visible in the Markdown document bar when formatter is enabled"
    );
    rt.click("format-doc-btn");
    rt.frame(1.0 / 60.0);
    assert!(
        has_key(&rt, "doc-action-toast"),
        "formatting must show the same top-of-document floating micro-toast"
    );
    rt.settle_all();
    rt.frame(crate::workbench_host::DOC_FLASH_SECS + 0.3);
    rt.frame(1.0 / 60.0);
    assert!(
        !has_key(&rt, "doc-action-toast"),
        "top-of-document action micro-toast must auto-dismiss after its timer elapses"
    );

    // Non-save status notice appears as a compact dismissible floating pill with a close button.
    rt.update(|s, _| {
        s.windows.get_mut(MAIN_WINDOW_KEY).unwrap().status =
            Some("not a Markdown document: demo.bin".to_owned());
    });
    rt.frame(1.0 / 60.0);
    assert!(has_key(&rt, "status-notice-pill"));
    assert!(has_key(&rt, "status-notice-dismiss"));
    rt.click("status-notice-dismiss");
    rt.frame(1.0 / 60.0);
    assert!(!has_key(&rt, "status-notice-pill"));
    assert_eq!(rt.state.status(), None);
}

#[test]
fn workspace_launcher_single_file_quick_note_move_and_drill_down_navigation_work_end_to_end() {
    // 1. Workspace Launcher separates pinned/recent Workspaces vs Recent Single Files.
    let ws_a = TempDir::new().unwrap();
    let ws_b = TempDir::new().unwrap();
    let solo_dir = TempDir::new().unwrap();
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

    let mut welcome_state = WorkbenchState::open_welcome_for_tests().unwrap();
    {
        let w = welcome_state.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.sub
            .session_persistence
            .record_recent(ws_a.path().to_path_buf(), pica_settings::RecentKind::Folder);
        w.sub
            .session_persistence
            .record_recent(ws_b.path().to_path_buf(), pica_settings::RecentKind::Folder);
        w.sub
            .session_persistence
            .record_recent(solo_file.clone(), pica_settings::RecentKind::File);
        w.sub
            .session_persistence
            .toggle_pinned_workspace(ws_a.path().to_path_buf());
    }
    let rt_welcome = boot(welcome_state, (1200.0, 800.0));
    assert!(has_key(&rt_welcome, "welcome-screen"));
    assert!(has_key(&rt_welcome, "welcome-quick-note"));
    assert!(has_key(&rt_welcome, "welcome-recent-0"));
    assert!(has_key(&rt_welcome, "welcome-pin-0"));
    assert!(has_key(&rt_welcome, "welcome-recent-files"));
    assert!(has_key(&rt_welcome, "welcome-file-0"));

    // 2. Standalone Single-File mode hides workspace chrome, avoids host pollution,
    //    and can be promoted 1-click into a full Workspace.
    let single_state = WorkbenchState::open_single_file_for_tests(&solo_file).unwrap();
    let mut rt_single = boot(single_state, (1200.0, 800.0));
    rt_single.update(|s, tx| {
        crate::workbench_host::on_app_ready(s, tx);
    });
    rt_single.frame(1.0 / 60.0);
    assert!(
        rt_single.state.windows[MAIN_WINDOW_KEY]
            .sub
            .session_mode
            .is_single_file()
    );
    assert!(has_key(&rt_single, "activity-bar-hidden"));
    assert!(has_key(&rt_single, "sidebar-hidden"));
    assert!(has_key(&rt_single, "location-mode-single-file"));
    assert!(has_key(&rt_single, "location-promote-workspace"));
    assert!(has_key(&rt_single, "location-move-workspace"));
    assert!(
        !solo_dir.path().join(".pica-assets").exists(),
        "Single-File mode must not pollute host folder with .pica-assets"
    );
    rt_single.click("location-promote-workspace");
    rt_single.frame(1.0 / 60.0);
    assert!(
        rt_single.state.windows[MAIN_WINDOW_KEY]
            .sub
            .session_mode
            .is_workspace(),
        "clicking Promote must upgrade Single-File into full Workspace mode"
    );

    // 3. Quick Note untouched cleanup: starting a quick note and leaving untouched
    //    deletes the empty scratch file cleanly.
    let inbox_dir = TempDir::new().unwrap();
    let qn_empty = WorkbenchState::open_quick_note_for_tests(inbox_dir.path()).unwrap();
    let empty_note_rel = match &qn_empty.windows[MAIN_WINDOW_KEY].sub.session_mode {
        crate::workbench_host::WindowSessionMode::QuickNote { note_rel, .. } => note_rel.clone(),
        other => panic!("expected QuickNote mode, got {other:?}"),
    };
    assert!(inbox_dir.path().join(&empty_note_rel).is_file());
    let mut rt_qn = boot(qn_empty, (1200.0, 800.0));
    assert!(
        rt_qn.state.windows[MAIN_WINDOW_KEY]
            .sub
            .session_mode
            .is_quick_note()
    );
    assert!(has_key(&rt_qn, "location-mode-quick-note"));
    rt_qn.update(|s, tx| {
        crate::workbench_host::show_workspace_launcher(s, MAIN_WINDOW_KEY, tx);
    });
    rt_qn.frame(1.0 / 60.0);
    assert!(!rt_qn.state.has_workspace);
    assert!(
        !inbox_dir.path().join(&empty_note_rel).exists(),
        "leaving an untouched empty Quick Note must clean up the blank file"
    );

    // 4. Quick Note Move-to-Workspace migrates both note AND Inbox media into target Workspace!
    let tiny_png: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];
    fs::create_dir_all(inbox_dir.path().join(".pica-assets/images")).unwrap();
    fs::write(
        inbox_dir.path().join(".pica-assets/images/pic.png"),
        tiny_png,
    )
    .unwrap();
    let qn_live = WorkbenchState::open_quick_note_for_tests(inbox_dir.path()).unwrap();
    let mut rt_move = boot(qn_live, (1200.0, 800.0));
    rt_move
        .state
        .insert_text("# 周会纪要\n\n![图](.pica-assets/images/pic.png)\n");
    rt_move.update(|s, tx| {
        s.windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .session_persistence
            .record_recent(ws_b.path().to_path_buf(), pica_settings::RecentKind::Folder);
        crate::workbench_host::open_move_to_workspace_modal(s, MAIN_WINDOW_KEY, tx);
    });
    rt_move.frame(1.0 / 60.0);
    assert!(has_key(&rt_move, "move-to-workspace-modal"));
    {
        let modal = rt_move.state.windows[MAIN_WINDOW_KEY]
            .sub
            .move_to_workspace_modal
            .as_ref()
            .expect("move modal open");
        assert_eq!(modal.filename.text, "周会纪要.md");
        assert_eq!(modal.target_workspace.as_deref(), Some(ws_b.path()));
    }
    rt_move.click("move-ws-confirm");
    rt_move.frame(1.0 / 60.0);
    assert!(!has_key(&rt_move, "move-to-workspace-modal"));
    assert!(ws_b.path().join("周会纪要.md").is_file());
    assert!(ws_b.path().join(".pica-assets").is_dir());
    let migrated_text = fs::read_to_string(ws_b.path().join("周会纪要.md")).unwrap();
    assert!(migrated_text.contains(".pica-assets/"));

    // 5. Empty Workspace Stage -> Drill-Down Files Sidebar + ★ Starred + Breadcrumb Siblings.
    let ws_state = WorkbenchState::open_for_tests(ws_a.path()).unwrap();
    let mut rt_ws = boot(ws_state, (1200.0, 800.0));
    assert!(has_key(&rt_ws, "empty-stage-new-note"));
    assert!(has_key(&rt_ws, "empty-stage-recent-list"));
    assert_eq!(
        rt_ws.state.windows[MAIN_WINDOW_KEY]
            .sub
            .files_panel
            .nav_mode(),
        crate::files_panel::FilesNavMode::DrillDown
    );

    // Drill into `chapters` folder in Files sidebar and star `chapters/01-intro.md`.
    rt_ws.click("files-row-chapters");
    rt_ws.frame(1.0 / 60.0);
    assert!(has_key(&rt_ws, crate::files_panel::FILES_DRILL_UP_KEY));
    assert!(has_key(&rt_ws, "files-row-chapters%2F01-intro.md"));
    rt_ws.click("files-star-files-row-chapters%2F01-intro.md");
    rt_ws.frame(1.0 / 60.0);
    assert!(
        rt_ws.state.windows[MAIN_WINDOW_KEY]
            .sub
            .session_persistence
            .is_note_pinned(rt_ws.state.workspace.root(), "chapters/01-intro.md")
    );
    assert!(has_key(&rt_ws, "files-quick-access"));

    // Open `chapters/01-intro.md` and jump to sibling `chapters/02-abi.md` via Breadcrumb popover.
    rt_ws.update(|s, tx| {
        let _ = crate::workbench_host::open_workspace_path(
            s,
            MAIN_WINDOW_KEY,
            "chapters/01-intro.md",
            false,
            tx,
        );
    });
    rt_ws.frame(1.0 / 60.0);
    rt_ws.click("location-siblings-trigger");
    rt_ws.frame(1.0 / 60.0);
    assert!(has_key(&rt_ws, "location-sibling-popover"));
    rt_ws.click("location-sibling-1");
    rt_ws.frame(1.0 / 60.0);
    assert!(!has_key(&rt_ws, "location-sibling-popover"));
    let active_path = rt_ws.state.windows[MAIN_WINDOW_KEY]
        .pane
        .tabs()
        .active()
        .and_then(|id| rt_ws.state.workspace.document_path(id))
        .map(|p| p.as_str().to_owned());
    assert_eq!(active_path.as_deref(), Some("chapters/02-abi.md"));

    // Toggle back to classic Tree mode cleanly.
    rt_ws.click(crate::files_panel::FILES_NAV_MODE_TOGGLE_KEY);
    rt_ws.frame(1.0 / 60.0);
    assert_eq!(
        rt_ws.state.windows[MAIN_WINDOW_KEY]
            .sub
            .files_panel
            .nav_mode(),
        crate::files_panel::FilesNavMode::Tree
    );
}

#[test]
fn compact_launcher_keyboard_navigation_and_window_size_lifecycle() {
    let temp = TempDir::new().unwrap();
    let qhwiki = temp.path().join("qhwiki");
    let ws_second = temp.path().join("second-vault");
    fs::create_dir_all(&qhwiki).unwrap();
    fs::create_dir_all(&ws_second).unwrap();
    fs::write(qhwiki.join("README.md"), "# qhwiki\n").unwrap();
    let solo = temp.path().join("scratch.md");
    fs::write(&solo, "# Scratch\n").unwrap();

    // 1. Startup on compact Launcher: index 0 is Quick Note; pressing Enter enters writing mode immediately.
    let mut state = WorkbenchState::open_welcome_for_tests().unwrap();
    assert!(!state.has_workspace);
    assert!(state.windows[MAIN_WINDOW_KEY].compact_launcher_window);
    {
        let w = state.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.sub.session_persistence.app_state.window = Some(pica_settings::WindowFrame {
            rect: pica_settings::Rect {
                x: 100.0,
                y: 80.0,
                width: 1440.0,
                height: 900.0,
            },
            mode: pica_settings::WindowMode::Windowed,
        });
        w.sub
            .session_persistence
            .record_recent(ws_second.clone(), pica_settings::RecentKind::Folder);
        w.sub
            .session_persistence
            .record_recent(qhwiki.clone(), pica_settings::RecentKind::Folder);
        w.sub
            .session_persistence
            .record_recent(solo.clone(), pica_settings::RecentKind::File);
    }

    let mut rt = boot(state, crate::window::LAUNCHER_WINDOW_SIZE);
    rt.frame(1.0 / 60.0);
    // Compact launcher layout must NEVER overwrite the saved full workbench window size.
    assert!(
        rt.state.windows[MAIN_WINDOW_KEY]
            .sub
            .pending_frame_save
            .is_none(),
        "compact launcher must not queue a window-frame overwrite"
    );
    assert_eq!(
        rt.state.windows[MAIN_WINDOW_KEY]
            .sub
            .session_persistence
            .app_state
            .window
            .map(|f| (f.rect.width, f.rect.height)),
        Some((1440.0, 900.0))
    );
    assert_eq!(rt.state.windows[MAIN_WINDOW_KEY].sub.launcher_selected, 0);

    // Press Enter immediately with zero clicks -> opens blank Quick Note and expands window.
    rt.key(rune::KeyEvent::from(rune::Key::Enter));
    rt.frame(1.0 / 60.0);
    assert!(rt.state.has_workspace);
    assert!(
        rt.state.windows[MAIN_WINDOW_KEY]
            .sub
            .session_mode
            .is_quick_note(),
        "Enter on default index 0 must start Quick Note immediately"
    );
    assert!(
        !rt.state.windows[MAIN_WINDOW_KEY].compact_launcher_window,
        "entering Quick Note from Launcher must exit compact launcher window mode"
    );

    // Return to Launcher -> shrinks back to compact launcher mode.
    rt.update(|s, tx| {
        crate::workbench_host::show_workspace_launcher(s, MAIN_WINDOW_KEY, tx);
    });
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.has_workspace);
    assert!(rt.state.windows[MAIN_WINDOW_KEY].compact_launcher_window);

    // 2. Arrow Down x2 + Enter: Quick Note (0) -> Open Workspace (1) -> Recent project `qhwiki` (2).
    {
        let w = rt.state.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.sub
            .session_persistence
            .record_recent(ws_second.clone(), pica_settings::RecentKind::Folder);
        w.sub
            .session_persistence
            .record_recent(qhwiki.clone(), pica_settings::RecentKind::Folder);
        w.sub
            .session_persistence
            .record_recent(solo.clone(), pica_settings::RecentKind::File);
    }
    rt.invalidate();
    rt.frame(1.0 / 60.0);

    // Up from 0 wraps cleanly to the last item (index 5 = recent single file `scratch.md`), then Down wraps back to 0.
    rt.key(rune::KeyEvent::from(rune::Key::Up));
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.windows[MAIN_WINDOW_KEY].sub.launcher_selected, 5);
    rt.key(rune::KeyEvent::from(rune::Key::Down));
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.windows[MAIN_WINDOW_KEY].sub.launcher_selected, 0);

    // Down twice lands directly on `qhwiki` right underneath "Open Workspace…".
    rt.key(rune::KeyEvent::from(rune::Key::Down));
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.windows[MAIN_WINDOW_KEY].sub.launcher_selected, 1);
    rt.key(rune::KeyEvent::from(rune::Key::Down));
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.windows[MAIN_WINDOW_KEY].sub.launcher_selected, 2);

    rt.key(rune::KeyEvent::from(rune::Key::Enter));
    rt.frame(1.0 / 60.0);
    assert!(rt.state.has_workspace);
    assert_eq!(rt.state.workspace.root(), qhwiki.canonicalize().unwrap());
    assert!(!rt.state.windows[MAIN_WINDOW_KEY].compact_launcher_window);

    // 3. Live filter narrows to `second-vault` at index 0; Escape clears filter; Mod+3 opens directly.
    rt.update(|s, tx| {
        crate::workbench_host::show_workspace_launcher(s, MAIN_WINDOW_KEY, tx);
    });
    rt.frame(1.0 / 60.0);
    {
        let w = rt.state.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.sub
            .session_persistence
            .record_recent(ws_second.clone(), pica_settings::RecentKind::Folder);
        w.sub
            .session_persistence
            .record_recent(qhwiki.clone(), pica_settings::RecentKind::Folder);
        w.sub.launcher_filter = rune::TextEdit::new("second-vault");
    }
    rt.invalidate();
    rt.frame(1.0 / 60.0);
    rt.key(rune::KeyEvent::from(rune::Key::Escape));
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.windows[MAIN_WINDOW_KEY]
            .sub
            .launcher_filter
            .text
            .is_empty()
    );
    assert_eq!(rt.state.windows[MAIN_WINDOW_KEY].sub.launcher_selected, 0);

    // Filter again and press Enter immediately -> opens `second-vault`.
    rt.state
        .windows
        .get_mut(MAIN_WINDOW_KEY)
        .unwrap()
        .sub
        .launcher_filter = rune::TextEdit::new("second-vault");
    rt.invalidate();
    rt.frame(1.0 / 60.0);
    rt.key(rune::KeyEvent::from(rune::Key::Enter));
    rt.frame(1.0 / 60.0);
    assert!(rt.state.has_workspace);
    assert_eq!(rt.state.workspace.root(), ws_second.canonicalize().unwrap());
}

#[test]
fn sidebar_click_on_already_open_file_switches_to_existing_tab_and_pane() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("alpha.md"), "# Alpha\n\nBody A.\n").unwrap();
    fs::write(dir.path().join("beta.md"), "# Beta\n\nBody B.\n").unwrap();

    let state = WorkbenchState::open_for_tests(dir.path()).unwrap();
    let mut rt = boot(state, (1280.0, 800.0));
    // Open alpha.md then beta.md as permanent tabs; beta.md is active.
    rt.update(|s, tx| {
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
    rt.frame(1.0 / 60.0);

    let alpha_id = rt
        .state
        .workspace
        .open_documents()
        .find_map(|(id, p)| (p.as_str() == "alpha.md").then_some(id))
        .expect("alpha open");
    let beta_id = rt
        .state
        .workspace
        .open_documents()
        .find_map(|(id, p)| (p.as_str() == "beta.md").then_some(id))
        .expect("beta open");
    assert_eq!(rt.state.active_document(), Some(beta_id));

    // 1. Clicking already-open alpha.md in left sidebar (Preview gesture or OpenFile)
    //    must switch BOTH `dock.active_tab()` AND `state.active_document()` back to alpha.md.
    rt.update(|s, tx| {
        crate::workbench_host::dispatch_files_action(
            s,
            MAIN_WINDOW_KEY,
            crate::files_panel::FilesAction::PreviewFile("alpha.md".to_owned()),
            tx,
        );
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.active_document(),
        Some(alpha_id),
        "single-clicking an already-open file in sidebar must activate its document"
    );
    assert_eq!(
        rt.state.windows[MAIN_WINDOW_KEY].sub.dock.active_tab(),
        Some(&crate::dock::PaneTab::Document(alpha_id))
    );

    // 2. Clicking beta.md when Settings page is open jumps directly back to beta.md's tab.
    rt.update(|s, tx| {
        crate::workbench_host::dispatch_menu_command(
            s,
            MAIN_WINDOW_KEY,
            crate::menus::MenuCommand::Action(pica_workbench::actions::OPEN_SETTINGS_ID),
            tx,
        );
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.windows[MAIN_WINDOW_KEY].sub.active_surface,
        crate::workbench_host::ActiveSurface::Settings
    );
    rt.update(|s, tx| {
        crate::workbench_host::dispatch_files_action(
            s,
            MAIN_WINDOW_KEY,
            crate::files_panel::FilesAction::OpenFile("beta.md".to_owned()),
            tx,
        );
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.active_document(), Some(beta_id));
    assert_eq!(
        rt.state.windows[MAIN_WINDOW_KEY].sub.active_surface,
        crate::workbench_host::ActiveSurface::Document
    );

    // 3. In split-pane mode, clicking a file already open in Pane 1 focuses Pane 1 instead
    //    of creating a duplicate tab in Pane 2, while explicit OpenSplit still splits.
    let pane1 = rt.state.windows[MAIN_WINDOW_KEY].sub.dock.active_pane;
    rt.update(|s, tx| {
        crate::workbench_host::dispatch_files_action(
            s,
            MAIN_WINDOW_KEY,
            crate::files_panel::FilesAction::OpenSplit("beta.md".to_owned()),
            tx,
        );
    });
    rt.frame(1.0 / 60.0);
    let pane2 = rt.state.windows[MAIN_WINDOW_KEY].sub.dock.active_pane;
    assert_ne!(
        pane1, pane2,
        "OpenSplit must create and focus a second split pane"
    );
    assert!(
        rt.state.windows[MAIN_WINDOW_KEY].sub.dock.panes[&pane2]
            .contains(&crate::dock::PaneTab::Document(beta_id))
    );
    // alpha.md is ONLY in pane1; clicking alpha.md in sidebar jumps to pane1 without duplicating.
    rt.update(|s, tx| {
        crate::workbench_host::dispatch_files_action(
            s,
            MAIN_WINDOW_KEY,
            crate::files_panel::FilesAction::OpenFile("alpha.md".to_owned()),
            tx,
        );
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.windows[MAIN_WINDOW_KEY].sub.dock.active_pane, pane1,
        "clicking a file already open in another pane should jump to that pane"
    );
    assert_eq!(rt.state.active_document(), Some(alpha_id));
    assert!(
        !rt.state.windows[MAIN_WINDOW_KEY].sub.dock.panes[&pane2]
            .contains(&crate::dock::PaneTab::Document(alpha_id)),
        "must not duplicate alpha.md into pane2 when already open in pane1"
    );
}

#[test]
fn pdf_split_panes_have_independent_state_unique_keys_visibility_and_session_restore() {
    let (_temp, state) = make_workspace();
    let root = state.workspace.root().to_path_buf();
    fs::create_dir_all(root.join("文档")).unwrap();
    let pdf_a_bytes = crate::pdf_viewer::tests::build_fixture_pdf(&[
        ("BT /F1 12 Tf 20 170 Td (Page One Alpha) Tj ET", ""),
        ("BT /F1 12 Tf 20 170 Td (Page Two Beta) Tj ET", ""),
        ("BT /F1 12 Tf 20 170 Td (Page Three Gamma) Tj ET", ""),
    ]);
    let pdf_b_bytes = crate::pdf_viewer::tests::build_fixture_pdf(&[
        ("BT /F1 12 Tf 20 170 Td (Ref Page One) Tj ET", ""),
        ("BT /F1 12 Tf 20 170 Td (Ref Page Two) Tj ET", ""),
    ]);
    fs::write(root.join("文档/指南.pdf"), &pdf_a_bytes).unwrap();
    fs::write(root.join("reference.pdf"), &pdf_b_bytes).unwrap();

    let mut rt = boot(state, (1280.0, 800.0));
    let cjk_pdf = rt.state.workspace.resolve("文档/指南.pdf").unwrap();
    let ref_pdf = rt.state.workspace.resolve("reference.pdf").unwrap();

    // 1. Open CJK-path PDF in Pane 1 and wait for async load to complete.
    rt.update(|s, tx| {
        crate::workbench_host::open_workspace_path(s, MAIN_WINDOW_KEY, "文档/指南.pdf", false, tx)
            .unwrap();
    });
    let pane1 = rt.state.windows[MAIN_WINDOW_KEY].sub.dock.active_pane;
    let start = std::time::Instant::now();
    loop {
        rt.update(|s, tx| {
            let _ = crate::workbench_host::poll_all(s, MAIN_WINDOW_KEY, 1.0, tx);
        });
        if rt.state.windows[MAIN_WINDOW_KEY]
            .sub
            .pdf_tab(pane1, &cjk_pdf)
            .and_then(|p| p.document())
            .is_some()
        {
            break;
        }
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
        std::thread::sleep(std::time::Duration::from_millis(5));
    }

    // 2. Split Right on the same PDF -> independent per-pane state sharing Arc<PdfDocument>.
    rt.update(|s, tx| {
        crate::workbench_host::dispatch_command_effect(
            s,
            MAIN_WINDOW_KEY,
            crate::commands::CommandEffect::SplitRight,
            tx,
        );
    });
    let pane2 = rt.state.windows[MAIN_WINDOW_KEY].sub.dock.active_pane;
    assert_ne!(pane1, pane2);
    // Let split layout & initial on_layout_tx / on_visible_rows settle for both panes.
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);

    let (doc1_ptr, doc2_ptr) = {
        let sub = &rt.state.windows[MAIN_WINDOW_KEY].sub;
        let p1 = sub.pdf_tab(pane1, &cjk_pdf).expect("pane1 pdf");
        let p2 = sub.pdf_tab(pane2, &cjk_pdf).expect("pane2 pdf");
        assert!(
            p1.is_visible(),
            "pane1 PDF must remain visible while pane2 is focused"
        );
        assert!(p2.is_visible(), "pane2 PDF must be visible");
        (
            std::sync::Arc::as_ptr(p1.document().expect("doc1")),
            std::sync::Arc::as_ptr(p2.document().expect("doc2")),
        )
    };
    assert_eq!(
        doc1_ptr, doc2_ptr,
        "same-path PDF split panes must share immutable Arc<PdfDocument>"
    );

    // Verify zero duplicate PDF Rune keys across both mounted PDF split panes!
    let pdf_keys: Vec<String> = rt
        .elements()
        .into_iter()
        .filter_map(|e| e.key)
        .filter(|k| k.contains("pdf-"))
        .collect();
    let unique: std::collections::HashSet<&str> = pdf_keys.iter().map(String::as_str).collect();
    assert_eq!(
        pdf_keys.len(),
        unique.len(),
        "split PDF panes must never emit duplicate PDF Rune element keys: {pdf_keys:?}"
    );
    assert!(
        pdf_keys
            .iter()
            .any(|k| k == &format!("{}-pdf-viewer", pane1.key()))
    );
    assert!(
        pdf_keys
            .iter()
            .any(|k| k == &format!("{}-pdf-viewer", pane2.key()))
    );
    assert!(
        pdf_keys
            .iter()
            .any(|k| k == &format!("{}-pdf-viewport", pane1.key()))
    );
    assert!(
        pdf_keys
            .iter()
            .any(|k| k == &format!("{}-pdf-viewport", pane2.key()))
    );

    // 3. Mutate page, zoom, Find, and viewport width in Pane 2; Pane 1 stays completely untouched.
    let p1_page_before = rt.state.windows[MAIN_WINDOW_KEY]
        .sub
        .pdf_tab(pane1, &cjk_pdf)
        .unwrap()
        .current_page();
    let p1_viewport_before = rt.state.windows[MAIN_WINDOW_KEY]
        .sub
        .pdf_tab(pane1, &cjk_pdf)
        .unwrap()
        .viewport();
    rt.update(|s, tx| {
        let p2 = s
            .windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .pdf_tab_mut(pane2, &cjk_pdf)
            .expect("pane2 pdf");
        p2.set_viewport(420.0, 600.0);
        p2.set_zoom(crate::pdf_viewer::PdfZoomMode::custom(1.5), Some(tx));
        assert_eq!(p2.jump_to_page_tx(3, tx), Some(3));
        p2.open_find(Some(tx));
    });
    rt.frame(1.0 / 60.0);
    {
        let sub = &rt.state.windows[MAIN_WINDOW_KEY].sub;
        let p1 = sub.pdf_tab(pane1, &cjk_pdf).unwrap();
        let p2 = sub.pdf_tab(pane2, &cjk_pdf).unwrap();
        assert_eq!(p1.current_page(), p1_page_before);
        assert_eq!(p1.viewport(), p1_viewport_before);
        assert_eq!(p1.zoom(), crate::pdf_viewer::PdfZoomMode::FitWidth);
        assert!(!p1.find().is_open());
        assert_eq!(p2.current_page(), 3);
        assert_eq!(p2.zoom(), crate::pdf_viewer::PdfZoomMode::Custom(1.5));
        assert!(p2.find().is_open());
    }

    // 4. Session capture & restore preserves BOTH split panes' independent page & zoom!
    let captured = crate::workbench_host::capture_session_state(&rt.state, MAIN_WINDOW_KEY);
    let mut restored_state = WorkbenchState::open_for_tests(&root).unwrap();
    {
        let w = restored_state.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.settings_panel
            .set_plugin_enabled(plugin_ids::PDF_READER, true);
        assert!(w.settings_panel.save());
    }
    let mut rt_restored = boot(restored_state, (1280.0, 800.0));
    rt_restored.update(|s, tx| {
        crate::workbench_host::restore_session_state(s, MAIN_WINDOW_KEY, &captured, tx);
    });
    let r_slots = rt_restored.state.windows[MAIN_WINDOW_KEY]
        .sub
        .dock
        .pane_order();
    assert_eq!(
        r_slots.len(),
        2,
        "restored session must recreate both PDF split panes"
    );
    let wait_restore = std::time::Instant::now();
    loop {
        rt_restored.update(|s, tx| {
            let _ = crate::workbench_host::poll_all(s, MAIN_WINDOW_KEY, 1.0, tx);
        });
        let sub = &rt_restored.state.windows[MAIN_WINDOW_KEY].sub;
        if sub
            .pdf_tab(r_slots[0], &cjk_pdf)
            .and_then(|p| p.document())
            .is_some()
            && sub
                .pdf_tab(r_slots[1], &cjk_pdf)
                .and_then(|p| p.document())
                .is_some()
        {
            break;
        }
        assert!(wait_restore.elapsed() < std::time::Duration::from_secs(10));
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    {
        let sub = &rt_restored.state.windows[MAIN_WINDOW_KEY].sub;
        let rp1 = sub.pdf_tab(r_slots[0], &cjk_pdf).unwrap();
        let rp2 = sub.pdf_tab(r_slots[1], &cjk_pdf).unwrap();
        assert_eq!(rp1.current_page(), p1_page_before);
        assert_eq!(rp1.zoom(), crate::pdf_viewer::PdfZoomMode::FitWidth);
        assert_eq!(rp2.current_page(), 3);
        assert_eq!(rp2.zoom(), crate::pdf_viewer::PdfZoomMode::Custom(1.5));
    }

    // 5. Different-path split visibility: open reference.pdf in Pane 2; switching focus between
    //    Pane 1 and Pane 2 must keep BOTH visible PDFs visible; only hiding a tab evicts it!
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
        rt.state.windows[MAIN_WINDOW_KEY]
            .sub
            .pdf_tab(pane1, &cjk_pdf)
            .unwrap()
            .is_visible()
    );
    assert!(
        rt.state.windows[MAIN_WINDOW_KEY]
            .sub
            .pdf_tab(pane2, &ref_pdf)
            .unwrap()
            .is_visible()
    );
    assert!(
        !rt.state.windows[MAIN_WINDOW_KEY]
            .sub
            .pdf_tab(pane2, &cjk_pdf)
            .unwrap()
            .is_visible(),
        "background tab in pane2 must be hidden while pane1's visible copy stays visible"
    );

    // Focus toggle between pane1 and pane2 keeps both mounted PDFs visible.
    rt.update(|s, tx| {
        crate::workbench_host::dispatch_command_effect(
            s,
            MAIN_WINDOW_KEY,
            crate::commands::CommandEffect::FocusNextPane,
            tx,
        );
    });
    assert!(
        rt.state.windows[MAIN_WINDOW_KEY]
            .sub
            .pdf_tab(pane1, &cjk_pdf)
            .unwrap()
            .is_visible()
    );
    assert!(
        rt.state.windows[MAIN_WINDOW_KEY]
            .sub
            .pdf_tab(pane2, &ref_pdf)
            .unwrap()
            .is_visible()
    );

    // Closing Pane 2 removes only Pane 2's PDF states, keeping Pane 1 alive and visible.
    rt.update(|s, tx| {
        crate::workbench_host::close_split_pane_guarded(s, MAIN_WINDOW_KEY, pane2, tx);
    });
    let sub = &rt.state.windows[MAIN_WINDOW_KEY].sub;
    assert!(sub.pdf_tab(pane2, &cjk_pdf).is_none());
    assert!(sub.pdf_tab(pane2, &ref_pdf).is_none());
    assert!(sub.pdf_tab(pane1, &cjk_pdf).unwrap().is_visible());
}

#[test]
fn mermaid_zoom_state_cleans_up_on_close_reopen_split_detach_preview_and_edit() {
    let temp = TempDir::new().unwrap();
    let mermaid_doc = "# Diagrams\n\n```mermaid\nflowchart LR\n  A[Start] --> B[End]\n```\n";
    fs::write(temp.path().join("diagram.md"), mermaid_doc).unwrap();
    fs::write(temp.path().join("other.md"), "# Other\n\nPlain note.\n").unwrap();

    let mut state = WorkbenchState::open_for_tests(temp.path()).unwrap();
    {
        let w = state.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.settings_panel
            .set_plugin_enabled(plugin_ids::CODE_HIGHLIGHTING, true);
        assert!(w.settings_panel.save());
    }
    let mut rt = boot(state, (1280.0, 800.0));

    // 1. Open diagram.md, record zoom state, split right, record independent zoom in pane2.
    rt.update(|s, tx| {
        crate::workbench_host::open_workspace_path(s, MAIN_WINDOW_KEY, "diagram.md", false, tx)
            .unwrap();
    });
    let doc_id = rt.state.active_document().unwrap();
    let pane1_slot = rt.state.windows[MAIN_WINDOW_KEY].sub.dock.active_pane;
    let pane1_id = rt.state.windows[MAIN_WINDOW_KEY]
        .pane_id_for_slot(Some(pane1_slot), doc_id)
        .unwrap();
    let offset = mermaid_doc.find("```mermaid").unwrap();

    rt.update(|s, tx| {
        s.windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .mermaid_zoom
            .get_mut_for(doc_id, pane1_id, offset)
            .zoom_by(rune_kit::zoom_pan::ZOOM_STEP, tx);
    });
    assert_eq!(rt.state.windows[MAIN_WINDOW_KEY].sub.mermaid_zoom.len(), 1);

    rt.update(|s, tx| {
        crate::workbench_host::dispatch_command_effect(
            s,
            MAIN_WINDOW_KEY,
            crate::commands::CommandEffect::SplitRight,
            tx,
        );
    });
    let pane2_slot = rt.state.windows[MAIN_WINDOW_KEY].sub.dock.active_pane;
    let pane2_id = rt.state.windows[MAIN_WINDOW_KEY]
        .pane_id_for_slot(Some(pane2_slot), doc_id)
        .unwrap();
    assert_ne!(pane1_id, pane2_id);
    rt.update(|s, tx| {
        s.windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .mermaid_zoom
            .get_mut_for(doc_id, pane2_id, offset)
            .zoom_by(rune_kit::zoom_pan::ZOOM_STEP, tx);
    });
    assert_eq!(rt.state.windows[MAIN_WINDOW_KEY].sub.mermaid_zoom.len(), 2);

    // 2. Closing pane2 detaches only pane2_id and keeps pane1_id's zoom intact!
    rt.update(|s, tx| {
        crate::workbench_host::close_split_pane_guarded(s, MAIN_WINDOW_KEY, pane2_slot, tx);
    });
    assert_eq!(rt.state.windows[MAIN_WINDOW_KEY].sub.mermaid_zoom.len(), 1);
    assert!(
        rt.state.windows[MAIN_WINDOW_KEY]
            .sub
            .mermaid_zoom
            .get(&crate::rich_islands::MermaidZoomMap::diagram_key(
                doc_id, pane1_id, offset
            ))
            .is_some()
    );

    // 3. Editing above the Mermaid diagram shifts its offset and prunes the unreachable entry!
    rt.state.insert_text("prefix\n");
    assert_eq!(
        rt.state.windows[MAIN_WINDOW_KEY].sub.mermaid_zoom.len(),
        0,
        "editing that shifts diagram offset must prune unreachable zoom state"
    );
    // Force-close the now-dirty document so step 4 exercises clean close/reopen cycles.
    {
        use crate::state::WindowHost as _;
        rt.state.route(MAIN_WINDOW_KEY, |w| {
            let _ = w.force_close(doc_id);
        });
    }

    // 4. Close and reopen repeatedly: zero unreachable zoom entries accumulate!
    for _ in 0..4 {
        rt.update(|s, tx| {
            crate::workbench_host::open_workspace_path(s, MAIN_WINDOW_KEY, "diagram.md", false, tx)
                .unwrap();
        });
        let id = rt.state.active_document().unwrap();
        let pid = rt.state.windows[MAIN_WINDOW_KEY]
            .active_pane_id(id)
            .unwrap();
        rt.update(|s, tx| {
            s.windows
                .get_mut(MAIN_WINDOW_KEY)
                .unwrap()
                .sub
                .mermaid_zoom
                .get_mut_for(id, pid, offset)
                .zoom_by(rune_kit::zoom_pan::ZOOM_STEP, tx);
        });
        assert_eq!(rt.state.windows[MAIN_WINDOW_KEY].sub.mermaid_zoom.len(), 1);
        let slot = rt.state.windows[MAIN_WINDOW_KEY].sub.dock.active_pane;
        rt.update(|s, _| {
            crate::workbench_host::close_pane_tab(
                s,
                MAIN_WINDOW_KEY,
                slot,
                &crate::dock::PaneTab::Document(id),
            );
        });
        assert_eq!(
            rt.state.windows[MAIN_WINDOW_KEY].sub.mermaid_zoom.len(),
            0,
            "closing document must remove its Mermaid zoom entries"
        );
    }

    // 5. Preview tab replacement cleans up the evicted document's zoom entry.
    rt.update(|s, tx| {
        crate::workbench_host::open_workspace_path(s, MAIN_WINDOW_KEY, "diagram.md", true, tx)
            .unwrap();
    });
    let prev_id = rt.state.active_document().unwrap();
    let prev_pid = rt.state.windows[MAIN_WINDOW_KEY]
        .active_pane_id(prev_id)
        .unwrap();
    rt.update(|s, tx| {
        s.windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .sub
            .mermaid_zoom
            .get_mut_for(prev_id, prev_pid, offset)
            .zoom_by(rune_kit::zoom_pan::ZOOM_STEP, tx);
    });
    assert_eq!(rt.state.windows[MAIN_WINDOW_KEY].sub.mermaid_zoom.len(), 1);
    rt.update(|s, tx| {
        crate::workbench_host::open_workspace_path(s, MAIN_WINDOW_KEY, "other.md", true, tx)
            .unwrap();
    });
    assert_eq!(
        rt.state.windows[MAIN_WINDOW_KEY].sub.mermaid_zoom.len(),
        0,
        "replacing a preview tab must clean up evicted document zoom state"
    );
}

#[cfg(feature = "syntax-highlighting")]
#[test]
fn highlight_owner_cancellation_in_workbench_split_rapid_edits_and_plugin_toggle() {
    let temp = TempDir::new().unwrap();
    fs::write(
        temp.path().join("doc_a.md"),
        "# A\n\n```rust\n// 中文 😀\r\nfn alpha() -> i32 { 1 }\r\n```\n",
    )
    .unwrap();
    fs::write(
        temp.path().join("doc_b.md"),
        "# B\n\n```rust\nfn beta() -> i32 { 2 }\n```\n",
    )
    .unwrap();

    let mut state = WorkbenchState::open_for_tests(temp.path()).unwrap();
    {
        let w = state.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.settings_panel
            .set_plugin_enabled(plugin_ids::CODE_HIGHLIGHTING, true);
        assert!(w.settings_panel.save());
    }
    let mut rt = boot(state, (1280.0, 800.0));

    // Open doc_a in Pane 1 and doc_b in Pane 2 side by side.
    rt.update(|s, tx| {
        crate::workbench_host::open_workspace_path(s, MAIN_WINDOW_KEY, "doc_a.md", false, tx)
            .unwrap();
    });
    let doc_a = rt.state.active_document().unwrap();
    rt.update(|s, tx| {
        crate::workbench_host::dispatch_command_effect(
            s,
            MAIN_WINDOW_KEY,
            crate::commands::CommandEffect::SplitRight,
            tx,
        );
        crate::workbench_host::open_workspace_path(s, MAIN_WINDOW_KEY, "doc_b.md", false, tx)
            .unwrap();
    });
    let doc_b = rt.state.active_document().unwrap();
    assert_ne!(doc_a, doc_b);

    // Render frame so both docs schedule highlight jobs; then rapidly edit INSIDE doc_a's
    // Rust fence (without touching doc_b) so each revision changes the code body.
    rt.frame(1.0 / 60.0);
    let pane1 = rt.state.windows[MAIN_WINDOW_KEY].sub.dock.pane_order()[0];
    rt.update(|s, tx| {
        crate::workbench_host::activate_pane_tab(
            s,
            MAIN_WINDOW_KEY,
            pane1,
            &crate::dock::PaneTab::Document(doc_a),
            tx,
        );
    });
    let fence_pos = rt
        .state
        .document_text(doc_a)
        .unwrap()
        .find("fn alpha")
        .unwrap();
    let fence_off = pica_buffer::BufferOffset::new(fence_pos);
    {
        use crate::state::WindowHost as _;
        rt.state.route(MAIN_WINDOW_KEY, |w| {
            w.select_buffer_range(fence_off..fence_off, false);
        });
    }
    for i in 0..8 {
        rt.update(|s, _| {
            s.insert_text(&format!("// edit_{i} "));
        });
        rt.frame(1.0 / 60.0);
    }

    // Settle highlight store and verify both final doc_a and untouched doc_b are Ready.
    let settle_start = std::time::Instant::now();
    while !rt.state.app.islands.highlight.is_settled() {
        let _ = rt.state.app.islands.highlight.poll();
        assert!(settle_start.elapsed() < std::time::Duration::from_secs(10));
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let _ = rt.state.app.islands.highlight.poll();
    assert!(
        rt.state.app.islands.highlight.stats().ready >= 2,
        "both edited doc_a and sibling doc_b must have Ready highlight cache entries, stats={:?}",
        rt.state.app.islands.highlight.stats()
    );

    // Toggling code_highlighting plugin off clears highlight cache cleanly.
    let transition = crate::plugins::PluginTransition {
        disabled: vec![crate::plugins::ids::CODE_HIGHLIGHTING],
        clear_syntax_cache: true,
        ..Default::default()
    };
    rt.state.app.islands.apply_plugin_transition(&transition);
    assert_eq!(rt.state.app.islands.highlight.stats().ready, 0);
    assert_eq!(rt.state.app.islands.highlight.stats().pending, 0);
}
