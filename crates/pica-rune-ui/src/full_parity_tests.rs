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
            w.sub.apply_plugin_transition(
                &transition,
                &applied,
                &state.workspace,
                &mut state.app.mcp_server,
            );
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
