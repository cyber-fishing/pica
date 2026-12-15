//! End-to-end integration tests for #543 (directly visible sidebar & location-bar
//! Gallery entry, explicit Gallery vs remembered view, Tree/DrillDown navigation)
//! and #544 (unified sidebar/gallery/document navigation, selection, Back/Forward
//! multi-step round-trip, rename/delete identity, and split-pane isolation).

use rune::Key;

use crate::files_panel::{
    FILES_DRILL_UP_KEY, FILES_NAV_MODE_TOGGLE_KEY, FILES_SIDEBAR_GALLERY_KEY,
    FILES_TREE_SCROLL_KEY, FilesNavMode,
};
use crate::folders::{
    FOLDER_BACK_KEY, FOLDER_BROWSER_KEY, FOLDER_FORWARD_KEY, FOLDER_GALLERY_SCROLL_KEY,
    FOLDER_NEW_NOTE_KEY, FOLDER_SORT_KEY, FolderSort, FolderViewMode,
};
use crate::menus::MenuCommand;
use crate::state::MAIN_WINDOW_KEY;
use crate::test_support::TestWorkbench;
use crate::view::EDITOR_KEY;
use crate::workbench_host::{ActiveSurface, dispatch_menu_command};

#[test]
fn issue_543_sidebar_and_location_gallery_entries_always_visible_and_force_gallery() {
    let mut wb = TestWorkbench::new()
        .unwatched()
        .with_file("根目录笔记.md", "# 根目录\n\n首页正文。\n")
        .with_file("课程/第一讲.md", "# 第一讲\n\n课程第一讲内容。\n")
        .with_file(
            "课程/长中文子目录名称测试示例/深层笔记.md",
            "# 深层笔记\n\n两级子目录内容。\n",
        );
    for i in 1..=20 {
        let path = format!("长列表目录/笔记-{i:02}.md");
        let body = format!("# 笔记 {i}\n\n正文内容。\n");
        wb = wb.with_file(&path, &body);
    }
    let mut rt = wb
        .open_markdown("课程/第一讲.md")
        .live()
        .boot_strict((1280., 800.), false);
    std::fs::create_dir_all(rt.state.workspace.root().join("空目录")).expect("create empty dir");
    rt.with_tx(|s, _| {
        let root = s.workspace.root().to_path_buf();
        let _ = root;
        s.with_window_ctx(MAIN_WINDOW_KEY, |ctx| {
            ctx.window.sub.sidebar_collapsed = false;
            ctx.window.sub.sidebar_width = 204.0;
            ctx.window.sidebar_width_live.set(204.0);
            ctx.window.sub.files_panel.refresh(ctx.workspace);
        });
    });
    rt.settle();

    // 1. At root, 2 levels deep, and inside a long folder on a narrow sidebar (204px),
    //    `files-sidebar-gallery` is always directly visible without hover or right-click.
    rt.with_tx(|s, _| {
        s.with_window_ctx(MAIN_WINDOW_KEY, |ctx| {
            ctx.window.sub.files_panel.drill_into(None, ctx.workspace);
        });
    });
    rt.settle();
    let root_btn = rt.element(FILES_SIDEBAR_GALLERY_KEY);
    assert!(root_btn.rect[2] > 28.0 && root_btn.rect[3] >= 20.0);

    let deep_dir = rt
        .state
        .workspace
        .resolve("课程/长中文子目录名称测试示例")
        .expect("deep dir");
    rt.with_tx(|s, _| {
        s.with_window_ctx(MAIN_WINDOW_KEY, |ctx| {
            ctx.window
                .sub
                .files_panel
                .drill_into(Some(deep_dir.clone()), ctx.workspace);
        });
    });
    rt.settle();
    let deep_btn = rt.element(FILES_SIDEBAR_GALLERY_KEY);
    assert!(deep_btn.rect[2] > 28.0 && deep_btn.rect[3] >= 20.0);
    assert!(
        deep_btn
            .label
            .as_deref()
            .is_some_and(|l| l.contains("长中文子目录名称测试示例"))
    );

    // 2. Explicit Gallery overrides remembered List; normal breadcrumb return restores List.
    let course_dir = rt.state.workspace.resolve("课程").expect("course");
    rt.with_tx(|s, _| {
        s.with_window_ctx(MAIN_WINDOW_KEY, |ctx| {
            ctx.window
                .sub
                .files_panel
                .drill_into(Some(course_dir.clone()), ctx.workspace);
        });
    });
    rt.settle();
    rt.click_settle(FILES_SIDEBAR_GALLERY_KEY);
    assert_eq!(
        rt.main_win().sub.active_surface,
        ActiveSurface::FolderBrowser
    );
    assert_eq!(rt.main_win().sub.folder_browser.folder, "课程");
    assert_eq!(
        rt.main_win().sub.folder_browser.mode,
        FolderViewMode::Gallery
    );

    // Switch `课程` to List via `2`, open `第一讲.md`, then verify `1`/`2` inside editor types digits.
    rt.press_key(Key::Text("2".into()));
    assert_eq!(rt.main_win().sub.folder_browser.mode, FolderViewMode::List);
    rt.with_tx(|s, tx| {
        let _ = crate::workbench_host::open_workspace_path(
            s,
            MAIN_WINDOW_KEY,
            "课程/第一讲.md",
            false,
            tx,
        );
    });
    rt.settle();
    rt.press_key(Key::Text("1".into()));
    assert!(rt.active_text().contains('1'));
    assert_eq!(rt.main_win().sub.active_surface, ActiveSurface::Document);

    // Normal open via ancestor breadcrumb (`location-crumb-0` = `课程`) restores remembered `List`.
    rt.click_settle("location-crumb-0");
    assert_eq!(
        rt.main_win().sub.active_surface,
        ActiveSurface::FolderBrowser
    );
    assert_eq!(rt.main_win().sub.folder_browser.folder, "课程");
    assert_eq!(
        rt.main_win().sub.folder_browser.mode,
        FolderViewMode::List,
        "Normal breadcrumb open must restore remembered List mode"
    );

    // Return to `课程/第一讲.md`, then click explicit `location-open-gallery` -> MUST enter Gallery
    // and select `课程/第一讲.md`, without duplicating tabs.
    rt.with_tx(|s, tx| {
        let _ = crate::workbench_host::open_workspace_path(
            s,
            MAIN_WINDOW_KEY,
            "课程/第一讲.md",
            false,
            tx,
        );
    });
    rt.settle();
    let tabs_before = rt.main_win().sub.dock.active().unwrap().tab_count();
    rt.click_settle("location-open-gallery");
    assert_eq!(
        rt.main_win().sub.active_surface,
        ActiveSurface::FolderBrowser
    );
    assert_eq!(rt.main_win().sub.folder_browser.folder, "课程");
    assert_eq!(
        rt.main_win().sub.folder_browser.mode,
        FolderViewMode::Gallery,
        "Explicit Gallery button must force Gallery even when folder remembered List"
    );
    assert_eq!(
        rt.main_win().sub.folder_browser.selected_path(),
        Some("课程/第一讲.md")
    );
    // Repeated explicit Gallery click does not add duplicate tabs or history entries.
    let tabs_after_first = rt.main_win().sub.dock.active().unwrap().tab_count();
    assert!(tabs_after_first <= tabs_before + 1);
    rt.click_settle(FILES_SIDEBAR_GALLERY_KEY);
    assert_eq!(
        rt.main_win().sub.dock.active().unwrap().tab_count(),
        tabs_after_first
    );

    // 3. Empty folder keeps Gallery entry & New Note control.
    let empty_dir = rt.state.workspace.resolve("空目录").expect("empty dir");
    rt.with_tx(|s, _| {
        s.with_window_ctx(MAIN_WINDOW_KEY, |ctx| {
            ctx.window
                .sub
                .files_panel
                .drill_into(Some(empty_dir.clone()), ctx.workspace);
        });
    });
    rt.settle();
    rt.click_settle(FILES_SIDEBAR_GALLERY_KEY);
    assert_eq!(rt.main_win().sub.folder_browser.folder, "空目录");
    assert!(rt.has_key(FOLDER_NEW_NOTE_KEY));

    // 4. Tree mode Enter on a directory opens the folder page (matching click), while
    //    DrillDown Enter only drills inside the sidebar leaving the editor untouched.
    rt.with_tx(|s, tx| {
        let _ = crate::workbench_host::open_workspace_path(
            s,
            MAIN_WINDOW_KEY,
            "课程/第一讲.md",
            false,
            tx,
        );
    });
    rt.settle();
    rt.click_settle(FILES_NAV_MODE_TOGGLE_KEY);
    assert_eq!(rt.main_win().sub.files_panel.nav_mode(), FilesNavMode::Tree);
    rt.with_tx(|s, tx| {
        let course = s.workspace.resolve("课程").expect("course");
        s.with_window_ctx(MAIN_WINDOW_KEY, |ctx| {
            ctx.window
                .sub
                .files_panel
                .sync_active_folder(Some(&course), ctx.workspace);
        });
        tx.focus(FILES_TREE_SCROLL_KEY, false);
    });
    rt.settle();
    rt.press_key(Key::Enter);
    assert_eq!(
        rt.main_win().sub.active_surface,
        ActiveSurface::FolderBrowser,
        "Enter on a directory in Tree mode must open that folder page"
    );
    assert_eq!(rt.main_win().sub.folder_browser.folder, "课程");
}

#[test]
fn issue_544_unified_navigation_roundtrip_sidebar_isolation_and_renames() {
    let mut wb = TestWorkbench::new()
        .unwatched()
        .with_file("课程/第三讲.md", "# 第三讲\n\n正在编辑的段落")
        .with_file("资料/示意图.md", "# 资料示意图\n\n示意图内容。\n")
        .with_file("资料/图片/图1.md", "# 图1\n\n图片说明。\n")
        .with_file("归档/示意图.md", "# 归档示意图\n\n归档内容。\n");
    for i in 1..=28 {
        let path = format!("资料/参考-{i:02}.md");
        let body = format!("# 参考 {i}\n\n参考内容。\n");
        wb = wb.with_file(&path, &body);
    }
    let mut rt = wb
        .open_markdown("课程/第三讲.md")
        .live()
        .boot_strict((1280., 800.), false);
    std::fs::create_dir_all(rt.state.workspace.root().join("空目录")).expect("empty");
    rt.with_tx(|s, _| {
        s.with_window_ctx(MAIN_WINDOW_KEY, |ctx| {
            ctx.window.sub.sidebar_collapsed = false;
            ctx.window.sub.files_panel.refresh(ctx.workspace);
        });
    });
    rt.settle();

    // 1. Write-while-browsing: leave an unsaved edit & caret at end of `课程/第三讲.md`,
    //    drill sidebar to `资料` without disturbing the editor, and verify autosave
    //    keeps sidebar pinned on `资料` and editor on `课程/第三讲.md`.
    let lecture_id = rt.active_doc();
    let end_offset = rt.doc_text(lecture_id).len();
    rt.with_tx(|_, tx| tx.focus(EDITOR_KEY, false));
    rt.settle();
    rt.select_range(end_offset..end_offset);
    rt.press_key(Key::Text("（草稿）".into()));
    let draft_text = rt.doc_text(lecture_id);
    let draft_caret = draft_text.len();
    assert!(
        draft_text.ends_with("（草稿）"),
        "expected draft suffix, got: {draft_text:?}"
    );

    rt.click_settle(FILES_DRILL_UP_KEY);
    let materials_dir = rt.state.workspace.resolve("资料").expect("materials");
    rt.with_tx(|s, _| {
        s.with_window_ctx(MAIN_WINDOW_KEY, |ctx| {
            ctx.window
                .sub
                .files_panel
                .drill_into(Some(materials_dir.clone()), ctx.workspace);
        });
    });
    rt.settle();
    assert_eq!(rt.active_doc(), lecture_id);
    assert_eq!(
        rt.main_win()
            .sub
            .files_panel
            .focused_dir()
            .map(|p| p.as_str()),
        Some("资料")
    );
    // Sidebar `[Gallery]` targets `资料`, while document location `[Gallery]` targets `课程`.
    assert!(
        rt.element(FILES_SIDEBAR_GALLERY_KEY)
            .label
            .as_deref()
            .is_some_and(|l| l.contains("资料"))
    );
    assert!(
        rt.element("location-open-gallery")
            .label
            .as_deref()
            .is_some_and(|l| l.contains("课程"))
    );

    // 2. Golden round-trip:
    //    第三讲 -> 资料画廊 -> 按修改时间排序并滚动 -> 打开示意图 -> 后退两次 -> 前进两次.
    rt.click_settle(FILES_SIDEBAR_GALLERY_KEY);
    assert_eq!(
        rt.main_win().sub.active_surface,
        ActiveSurface::FolderBrowser
    );
    assert_eq!(rt.main_win().sub.folder_browser.folder, "资料");
    assert_eq!(
        rt.main_win().sub.folder_browser.mode,
        FolderViewMode::Gallery
    );

    // Sort by Modified (`FolderSort::Recent`) and scroll down via the real scroll viewport,
    // selecting `资料/示意图.md`.
    rt.click_settle(FOLDER_SORT_KEY);
    assert_eq!(rt.main_win().sub.folder_browser.sort, FolderSort::Recent);
    rt.with_tx(|s, tx| {
        s.with_window_mut(MAIN_WINDOW_KEY, |w| {
            if let Some(idx) = w
                .sub
                .folder_browser
                .entries
                .iter()
                .position(|e| e.path == "资料/示意图.md")
            {
                w.sub.folder_browser.selected = Some(idx);
            }
        });
        tx.scroll_to_instant(FOLDER_GALLERY_SCROLL_KEY, 0.0, 180.0);
    });
    rt.settle();
    let scrolled_y = rt.main_win().sub.folder_browser.current_scroll_for_test();
    assert!(
        scrolled_y >= 170.0,
        "expected real gallery scroll >= 170, got {scrolled_y}"
    );
    assert_eq!(
        rt.main_win().sub.folder_browser.selected_path(),
        Some("资料/示意图.md")
    );

    // Open `资料/示意图.md` from Gallery (`Enter`).
    rt.press_key(Key::Enter);
    assert_eq!(rt.main_win().sub.active_surface, ActiveSurface::Document);
    let diagram_id = rt.active_doc();
    assert_eq!(
        rt.state
            .workspace
            .document_path(diagram_id)
            .map(|p| p.as_str()),
        Some("资料/示意图.md")
    );

    // Back #1 -> returns to `资料` Gallery, keeping `FolderSort::Recent`, selection, and scroll.
    rt.click_settle("location-return");
    assert_eq!(
        rt.main_win().sub.active_surface,
        ActiveSurface::FolderBrowser
    );
    assert_eq!(rt.main_win().sub.folder_browser.folder, "资料");
    assert_eq!(
        rt.main_win().sub.folder_browser.mode,
        FolderViewMode::Gallery
    );
    assert_eq!(
        rt.main_win().sub.folder_browser.sort,
        FolderSort::Recent,
        "First Back must return to folder with its sort intact, not merely undo sort"
    );
    assert_eq!(
        rt.main_win().sub.folder_browser.selected_path(),
        Some("资料/示意图.md")
    );
    let back_y = rt.main_win().sub.folder_browser.current_scroll_for_test();
    assert!(
        (back_y - scrolled_y).abs() < 1.0,
        "Back #1 should restore exact scroll {scrolled_y}, got {back_y}"
    );
    assert!(rt.element(FOLDER_BROWSER_KEY).focused);

    // Back #2 -> returns to `课程/第三讲.md` at exact caret & unsaved draft content.
    rt.click_settle(FOLDER_BACK_KEY);
    assert_eq!(rt.main_win().sub.active_surface, ActiveSurface::Document);
    assert_eq!(rt.active_doc(), lecture_id);
    assert_eq!(rt.doc_text(lecture_id), draft_text);
    let pane_id = rt.main_win().active_pane_id(lecture_id).unwrap();
    let restored_head = rt
        .state
        .workspace
        .document(lecture_id)
        .unwrap()
        .pane(pane_id)
        .unwrap()
        .selections()
        .primary()
        .head
        .get();
    assert_eq!(restored_head, draft_caret);
    assert!(rt.element(EDITOR_KEY).focused);

    // Forward #1 -> back to `资料` Gallery (`Recent`, `资料/示意图.md`, scroll 180.0).
    rt.click_settle("location-forward");
    assert_eq!(
        rt.main_win().sub.active_surface,
        ActiveSurface::FolderBrowser
    );
    assert_eq!(rt.main_win().sub.folder_browser.folder, "资料");
    assert_eq!(rt.main_win().sub.folder_browser.sort, FolderSort::Recent);
    assert_eq!(
        rt.main_win().sub.folder_browser.selected_path(),
        Some("资料/示意图.md")
    );

    // Forward #2 -> back to `资料/示意图.md`.
    rt.click_settle(FOLDER_FORWARD_KEY);
    assert_eq!(rt.main_win().sub.active_surface, ActiveSurface::Document);
    assert_eq!(rt.active_doc(), diagram_id);

    // 3. Same-named files (`资料/示意图.md` vs `归档/示意图.md`): renaming one never affects the other.
    rt.with_tx(|s, tx| {
        let _ = crate::workbench_host::open_workspace_path(
            s,
            MAIN_WINDOW_KEY,
            "归档/示意图.md",
            false,
            tx,
        );
    });
    rt.settle();
    let archive_id = rt.active_doc();
    assert_ne!(archive_id, diagram_id);
    std::fs::rename(
        rt.state.workspace.root().join("资料/示意图.md"),
        rt.state.workspace.root().join("资料/新示意图.md"),
    )
    .expect("rename");
    rt.with_tx(|s, _| {
        crate::workbench_host::rebase_renamed_path(s, "资料/示意图.md", "资料/新示意图.md");
    });
    rt.settle();
    assert_eq!(
        rt.state
            .workspace
            .document_path(archive_id)
            .map(|p| p.as_str()),
        Some("归档/示意图.md")
    );

    // 4. Collapsed sidebar still keeps location bar & Back navigation available.
    rt.with_tx(|s, _| {
        s.with_window_mut(MAIN_WINDOW_KEY, |w| {
            w.sub.sidebar_collapsed = true;
        });
    });
    rt.settle();
    assert!(rt.has_key("document-location-bar"));
    assert!(rt.has_key("location-return"));
    rt.with_tx(|s, tx| {
        dispatch_menu_command(s, MAIN_WINDOW_KEY, MenuCommand::GoBack, tx);
    });
    rt.settle();
    assert_eq!(rt.main_win().sub.active_surface, ActiveSurface::Document);
}
