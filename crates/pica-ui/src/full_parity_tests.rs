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

    // Clicking Retry Save runs save_active_document_with_feedback and clears error!
    rt.click("location-retry-save");
    rt.frame(3.0 / 60.0);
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
        let actual = rt.state.windows[MAIN_WINDOW_KEY].sub.pdf_tabs[&pdf_rel].zoom();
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
    rt.frame(1.0 / 60.0);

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
