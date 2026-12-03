//! File tree moves, Finder imports and keyboard navigation on gpui's test
//! platform.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "clippy's allow-*-in-tests covers `#[cfg(test)]` modules, not integration test crates"
)]

use gpui::{
    AppContext as _, Entity, Focusable as _, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent,
    TestAppContext, VisualTestContext, point, px, size,
};
use gpui_kit::test::TestWindowExt as _;
use pica_buffer::{BufferOffset, TextEdit, TextSource as _, Timestamp, Transaction};
use pica_ui::components::{has_dialog, toast_count};
use pica_ui::{FilesPanel, Theme, WorkbenchView};
use pica_workspace::WorkspacePath;

#[cfg(target_os = "macos")]
const DELETE: &str = "cmd-backspace";
#[cfg(not(target_os = "macos"))]
const DELETE: &str = "ctrl-backspace";

struct Fixture {
    dir: tempfile::TempDir,
    view: Entity<WorkbenchView>,
}

fn fixture(cx: &mut TestAppContext) -> (Fixture, &mut VisualTestContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::create_dir_all(dir.path().join("notes/deep")).expect("dirs");
    std::fs::create_dir_all(dir.path().join("文档 目录")).expect("dirs");
    std::fs::write(dir.path().join("a.md"), "# a\n[b](notes/b.md)\n").expect("a");
    std::fs::write(dir.path().join("报告 🙂.md"), "# r\n").expect("r");
    std::fs::write(dir.path().join("notes/b.md"), "# b\n").expect("b");
    std::fs::write(dir.path().join("notes/deep/c.md"), "# c\n").expect("c");
    cx.update(|cx| {
        Theme::light().install(cx);
        pica_ui::components::init(cx);
        pica_ui::keymap::install(cx);
    });
    let slot: std::rc::Rc<std::cell::RefCell<Option<Entity<WorkbenchView>>>> =
        std::rc::Rc::default();
    let out = std::rc::Rc::clone(&slot);
    let (_, visual) = cx.add_window_view(move |window, cx| {
        let view = cx.new(|cx| WorkbenchView::new(window, cx));
        *out.borrow_mut() = Some(view.clone());
        pica_ui::components::window_root(view, window, cx)
    });
    let view = slot.borrow_mut().take().expect("workbench built");
    visual.simulate_resize(size(px(1000.0), px(700.0)));
    let root = dir.path().to_path_buf();
    view.update_in(visual, |view, window, cx| {
        view.open_folder(&root, window, cx).expect("open folder");
    });
    visual.run_until_parked();
    (Fixture { dir, view }, visual)
}

fn files(fx: &Fixture, cx: &mut VisualTestContext) -> Entity<FilesPanel> {
    fx.view
        .read_with(cx, |view, _| view.files().cloned())
        .expect("files")
}

fn names(files: &Entity<FilesPanel>, cx: &mut VisualTestContext) -> Vec<String> {
    files.read_with(cx, |files, _| {
        files
            .rows()
            .iter()
            .map(|row| row.entry.name.clone())
            .collect()
    })
}

fn path(files: &Entity<FilesPanel>, cx: &mut VisualTestContext, name: &str) -> WorkspacePath {
    files.read_with(cx, |files, _| {
        files
            .rows()
            .iter()
            .find(|row| row.entry.path.as_str() == name)
            .map(|row| row.entry.path.clone())
            .expect("visible row")
    })
}

fn selected(files: &Entity<FilesPanel>, cx: &mut VisualTestContext) -> Option<String> {
    files.read_with(cx, |files, _| {
        files.selected_path().map(ToString::to_string)
    })
}

fn expand(files: &Entity<FilesPanel>, cx: &mut VisualTestContext, name: &str) {
    let index = files.read_with(cx, |files, _| {
        files
            .rows()
            .iter()
            .position(|row| row.entry.path.as_str() == name)
            .expect("row")
    });
    files.update(cx, |files, cx| files.click_row(index, cx));
}

fn move_to(
    files: &Entity<FilesPanel>,
    cx: &mut VisualTestContext,
    from: &str,
    target: Option<&str>,
) {
    let from = path(files, cx, from);
    let target = target.map(|name| path(files, cx, name));
    cx.update(|window, cx| {
        files.update(cx, |files, cx| {
            files.move_entry(&from, target.as_ref(), window, cx);
        });
    });
    cx.run_until_parked();
}

fn toasts(cx: &mut VisualTestContext) -> usize {
    cx.update(toast_count)
}

#[gpui::test]
fn dropping_a_file_on_a_folder_moves_it_and_selects_it(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let files = files(&fx, cx);
    move_to(&files, cx, "a.md", Some("文档 目录"));

    assert!(!fx.dir.path().join("a.md").exists());
    assert!(fx.dir.path().join("文档 目录/a.md").is_file());
    let folder = path(&files, cx, "文档 目录");
    assert!(files.read_with(cx, |files, _| files.is_expanded(&folder)));
    assert_eq!(selected(&files, cx).as_deref(), Some("文档 目录/a.md"));
    assert!(names(&files, cx).contains(&"a.md".to_owned()));
    assert_eq!(toasts(cx), 0);
}

#[gpui::test]
fn moving_rewrites_relative_links_in_the_moved_document(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let files = files(&fx, cx);
    move_to(&files, cx, "a.md", Some("notes"));
    let moved = std::fs::read_to_string(fx.dir.path().join("notes/a.md")).expect("moved");
    assert!(moved.contains("(b.md)"), "{moved}");
}

#[gpui::test]
fn dropping_on_empty_space_moves_a_nested_entry_to_the_root(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let files = files(&fx, cx);
    expand(&files, cx, "notes");
    move_to(&files, cx, "notes/b.md", None);
    assert!(fx.dir.path().join("b.md").is_file());
    assert!(!fx.dir.path().join("notes/b.md").exists());
}

#[gpui::test]
fn a_folder_moves_with_its_contents(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let files = files(&fx, cx);
    move_to(&files, cx, "notes", Some("文档 目录"));
    assert!(fx.dir.path().join("文档 目录/notes/deep/c.md").is_file());
}

#[gpui::test]
fn refused_targets_change_nothing(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let files = files(&fx, cx);
    expand(&files, cx, "notes");
    expand(&files, cx, "notes/deep");
    move_to(&files, cx, "notes", Some("notes"));
    move_to(&files, cx, "notes", Some("notes/deep"));
    move_to(&files, cx, "notes/b.md", Some("notes"));
    move_to(&files, cx, "a.md", None);
    assert!(fx.dir.path().join("notes/deep/c.md").is_file());
    assert!(fx.dir.path().join("notes/b.md").is_file());
    assert!(fx.dir.path().join("a.md").is_file());
    assert_eq!(toasts(cx), 0);
}

#[gpui::test]
fn a_name_collision_shows_an_error_toast_and_overwrites_nothing(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    std::fs::write(fx.dir.path().join("notes/a.md"), "# keep\n").expect("existing");
    let files = files(&fx, cx);
    files.update(cx, |files, cx| files.refresh(cx));
    move_to(&files, cx, "a.md", Some("notes"));

    assert_eq!(
        std::fs::read_to_string(fx.dir.path().join("notes/a.md")).expect("kept"),
        "# keep\n"
    );
    assert!(fx.dir.path().join("a.md").is_file());
    assert_eq!(toasts(cx), 1);
}

#[gpui::test]
fn finder_files_are_copied_into_a_folder_without_overwriting(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let files = files(&fx, cx);
    let outside = tempfile::tempdir().expect("outside");
    let first = outside.path().join("报告 🙂.md");
    let second = outside.path().join("资料 folder");
    std::fs::write(&first, "# outside\n").expect("file");
    std::fs::create_dir(&second).expect("dir");
    std::fs::write(second.join("x.txt"), "x").expect("file");
    let sources = [first, second];

    let target = path(&files, cx, "文档 目录");
    for _ in 0..2 {
        cx.update(|window, cx| {
            files.update(cx, |files, cx| {
                files.import_external(&sources, Some(&target), window, cx);
            });
        });
        cx.run_until_parked();
    }

    assert!(fx.dir.path().join("文档 目录/报告 🙂.md").is_file());
    assert!(fx.dir.path().join("文档 目录/报告 🙂 2.md").is_file());
    assert!(fx.dir.path().join("文档 目录/资料 folder/x.txt").is_file());
    assert!(
        fx.dir
            .path()
            .join("文档 目录/资料 folder 2/x.txt")
            .is_file()
    );
    assert_eq!(
        selected(&files, cx).as_deref(),
        Some("文档 目录/报告 🙂 2.md")
    );
    assert_eq!(toasts(cx), 0);
}

#[gpui::test]
fn an_import_failure_is_a_toast(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let files = files(&fx, cx);
    let missing = fx.dir.path().join("../definitely-missing-源.md");
    cx.update(|window, cx| {
        files.update(cx, |files, cx| {
            files.import_external(&[missing], None, window, cx);
        });
    });
    cx.run_until_parked();
    assert_eq!(toasts(cx), 1);
}

#[gpui::test]
fn nested_rows_keep_their_indent_without_drawing_vertical_guides(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let files = files(&fx, cx);
    expand(&files, cx, "notes");
    expand(&files, cx, "notes/deep");
    cx.update(|window, cx| window.render_frame(cx));
    let _ = row_center(cx, "c.md");
    assert_eq!(
        path(&files, cx, "notes/deep/c.md").as_str(),
        "notes/deep/c.md"
    );
    for (level, selector) in [(0, "list-indent-guide:0"), (1, "list-indent-guide:1")] {
        assert!(
            cx.debug_bounds(selector).is_none(),
            "file rows must not paint the old ancestor guide at level {level}"
        );
    }
}

#[gpui::test]
fn arrow_keys_walk_expand_and_collapse_the_tree(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let files = files(&fx, cx);
    let focus = files.read_with(cx, |files, cx| files.focus_handle(cx));
    cx.update(|window, cx| window.focus(&focus, cx));

    assert_eq!(
        names(&files, cx),
        ["notes", "文档 目录", "a.md", "报告 🙂.md"]
    );
    cx.simulate_keystrokes("down");
    assert_eq!(selected(&files, cx).as_deref(), Some("notes"));
    cx.simulate_keystrokes("right");
    assert_eq!(
        names(&files, cx),
        ["notes", "deep", "b.md", "文档 目录", "a.md", "报告 🙂.md"]
    );
    cx.simulate_keystrokes("right down");
    assert_eq!(selected(&files, cx).as_deref(), Some("notes/b.md"));
    cx.simulate_keystrokes("left");
    assert_eq!(selected(&files, cx).as_deref(), Some("notes"));
    cx.simulate_keystrokes("left");
    assert_eq!(
        names(&files, cx),
        ["notes", "文档 目录", "a.md", "报告 🙂.md"]
    );
    cx.simulate_keystrokes("up");
    assert_eq!(selected(&files, cx).as_deref(), Some("notes"));
}

#[gpui::test]
fn enter_toggles_folders_and_opens_files(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let files = files(&fx, cx);
    let focus = files.read_with(cx, |files, cx| files.focus_handle(cx));
    cx.update(|window, cx| window.focus(&focus, cx));
    cx.simulate_keystrokes("down enter");
    assert_eq!(names(&files, cx).len(), 6);
    cx.simulate_keystrokes("enter");
    assert_eq!(names(&files, cx).len(), 4);

    cx.simulate_keystrokes("down down down enter");
    cx.run_until_parked();
    assert!(
        fx.view
            .read_with(cx, |view, _| view.active_document())
            .is_some()
    );
}

#[gpui::test]
fn the_delete_chord_asks_before_deleting_the_selection(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let files = files(&fx, cx);
    let focus = files.read_with(cx, |files, cx| files.focus_handle(cx));
    cx.update(|window, cx| window.focus(&focus, cx));
    cx.simulate_keystrokes("down down down");
    cx.simulate_keystrokes(DELETE);
    cx.run_until_parked();
    assert!(cx.update(has_dialog));
    assert!(fx.dir.path().join("a.md").is_file());
}

fn settle(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });
}

fn row_center(cx: &mut VisualTestContext, label: &str) -> gpui::Point<gpui::Pixels> {
    let bounds = cx.update(|window, _| window.within("files-tree").find_by_label(label).bounds());
    bounds.center()
}

#[gpui::test]
fn file_previews_reuse_one_place_preserve_tree_focus_and_keep_edits(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let tree = files(&fx, cx);
    let focus = tree.read_with(cx, |files, cx| files.focus_handle(cx));
    settle(cx);
    let a = row_center(cx, "a.md");
    cx.simulate_click(a, Modifiers::none());
    assert!(cx.update(|window, _| focus.is_focused(window)));
    assert_eq!(
        fx.view
            .read_with(cx, |view, cx| view.pane_tab_paths_for_test(0, cx)),
        ["a.md"],
    );

    cx.simulate_keystrokes("down");
    assert_eq!(selected(&tree, cx).as_deref(), Some("报告 🙂.md"));
    assert_eq!(
        fx.view
            .read_with(cx, |view, cx| view.pane_tab_paths_for_test(0, cx)),
        ["报告 🙂.md"],
    );
    assert!(cx.update(|window, _| focus.is_focused(window)));

    let editor = fx
        .view
        .read_with(cx, |view, _| view.active_editor().cloned())
        .expect("the preview has an editor");
    let editor_focus = editor.read_with(cx, |editor, cx| editor.focus_handle(cx));
    cx.update(|window, cx| window.focus(&editor_focus, cx));
    cx.simulate_keystrokes("x");
    settle(cx);
    let a = row_center(cx, "a.md");
    cx.simulate_click(a, Modifiers::none());
    assert_eq!(
        fx.view
            .read_with(cx, |view, cx| view.pane_tab_paths_for_test(0, cx)),
        ["报告 🙂.md", "a.md"],
    );
    cx.simulate_event(MouseDownEvent {
        position: a,
        button: MouseButton::Left,
        modifiers: Modifiers::none(),
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_event(MouseUpEvent {
        position: a,
        button: MouseButton::Left,
        modifiers: Modifiers::none(),
        click_count: 2,
    });
    let b = row_center(cx, "报告 🙂.md");
    cx.simulate_click(b, Modifiers::none());
    settle(cx);
    assert_eq!(
        fx.view
            .read_with(cx, |view, cx| view.pane_tab_paths_for_test(0, cx)),
        ["报告 🙂.md", "a.md"],
    );
}

#[gpui::test]
fn a_late_large_preview_cannot_replace_a_newer_file_selection(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    std::fs::write(
        fx.dir.path().join("large.md"),
        "# 笔记\r\n\r\n内容 🙂\r\n".repeat(10_000),
    )
    .expect("large preview fixture");
    let tree = files(&fx, cx);
    tree.update(cx, |tree, cx| tree.refresh(cx));
    tree.update(cx, |tree, cx| {
        for path in ["large.md", "a.md"] {
            let row = tree
                .rows()
                .iter()
                .position(|row| row.entry.path.as_str() == path)
                .expect("visible row");
            tree.click_row(row, cx);
        }
    });
    cx.run_until_parked();
    assert_eq!(
        fx.view
            .read_with(cx, |view, cx| view.pane_tab_paths_for_test(0, cx)),
        ["a.md"],
    );
    let row = tree.read_with(cx, |tree, _| {
        tree.rows()
            .iter()
            .position(|row| row.entry.path.as_str() == "large.md")
            .expect("large preview row")
    });
    fx.view.update_in(cx, |view, window, cx| {
        tree.update(cx, |tree, cx| tree.click_row(row, cx));
        view.open_settings(window, cx);
    });
    cx.run_until_parked();
    assert!(fx.view.read_with(cx, |view, _| view.settings_open()));
    assert_eq!(
        fx.view
            .read_with(cx, |view, cx| view.pane_tab_paths_for_test(0, cx)),
        ["a.md"],
    );
}

#[gpui::test]
fn scroll_momentum_from_the_file_tree_does_not_scroll_the_editor(cx: &mut TestAppContext) {
    use gpui::{ScrollDelta, ScrollEvent, TouchPhase};

    let (fx, cx) = fixture(cx);
    std::fs::write(fx.dir.path().join("a.md"), "段落 🙂\n\n".repeat(240)).expect("long note");
    fx.view.update_in(cx, |view, window, cx| {
        view.open_file_named("a.md", window, cx).expect("note");
    });
    settle(cx);
    let editor = fx
        .view
        .read_with(cx, |view, _| view.active_editor().cloned())
        .expect("editor");
    let original = editor.read_with(cx, |editor, cx| editor.scroll_anchor(cx));
    let tree = row_center(cx, "a.md");
    let page = point(px(700.0), px(320.0));
    for (position, touch_phase, dy) in [
        (tree, TouchPhase::Started, 0.0),
        (tree, TouchPhase::Ended, 0.0),
        (page, TouchPhase::Moved, -250.0),
    ] {
        cx.simulate_event(ScrollEvent {
            position,
            touch_phase,
            delta: ScrollDelta::Pixels(point(px(0.0), px(dy))),
            ..ScrollEvent::default()
        });
    }
    settle(cx);
    assert_eq!(
        editor.read_with(cx, |editor, cx| editor.scroll_anchor(cx)),
        original
    );

    for (touch_phase, dy) in [(TouchPhase::Started, 0.0), (TouchPhase::Moved, -250.0)] {
        cx.simulate_event(ScrollEvent {
            position: page,
            touch_phase,
            delta: ScrollDelta::Pixels(point(px(0.0), px(dy))),
            ..ScrollEvent::default()
        });
    }
    settle(cx);
    assert_ne!(
        editor.read_with(cx, |editor, cx| editor.scroll_anchor(cx)),
        original
    );
}

#[gpui::test]
fn double_click_preference_selects_first_and_keeps_enter_an_open_action(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let files = files(&fx, cx);
    cx.update(|_, cx| {
        let manager = pica_ui::SettingsManager::ensure(cx);
        manager.update(cx, |manager, cx| {
            let mut settings = manager.settings().clone();
            settings.files.open_gesture = pica_settings::FileOpenGesture::DoubleClick;
            manager.save(settings, cx).expect("save gesture");
        });
    });
    settle(cx);
    let position = row_center(cx, "报告 🙂.md");
    cx.simulate_click(position, Modifiers::none());
    assert_eq!(selected(&files, cx).as_deref(), Some("报告 🙂.md"));
    assert!(
        fx.view
            .read_with(cx, |view, _| view.active_document().is_none())
    );
    cx.simulate_event(MouseDownEvent {
        position,
        button: MouseButton::Left,
        modifiers: Modifiers::none(),
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_event(MouseUpEvent {
        position,
        button: MouseButton::Left,
        modifiers: Modifiers::none(),
        click_count: 2,
    });
    let first = fx
        .view
        .read_with(cx, |view, _| view.active_document())
        .expect("double click opens");
    settle(cx);
    let next = row_center(cx, "a.md");
    cx.simulate_click(next, Modifiers::none());
    assert_eq!(
        fx.view.read_with(cx, |view, _| view.active_document()),
        Some(first)
    );
    cx.simulate_keystrokes("enter");
    assert_ne!(
        fx.view.read_with(cx, |view, _| view.active_document()),
        Some(first)
    );
}

/// A real pointer drag from one tree row to another.
fn drag_row(cx: &mut VisualTestContext, from: &str, to: &str) {
    settle(cx);
    let (start, end) = (row_center(cx, from), row_center(cx, to));
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    for position in [point(start.x + px(12.0), start.y), end] {
        cx.simulate_mouse_move(position, Some(MouseButton::Left), Modifiers::default());
    }
    cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
    settle(cx);
}

#[gpui::test]
fn a_real_pointer_drag_onto_a_folder_moves_the_file(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    drag_row(cx, "a.md", "文档 目录");
    assert!(fx.dir.path().join("文档 目录/a.md").is_file());
    assert!(!fx.dir.path().join("a.md").exists());
}

#[gpui::test]
fn a_real_pointer_drag_onto_its_own_descendant_is_refused(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let files = files(&fx, cx);
    expand(&files, cx, "notes");
    expand(&files, cx, "notes/deep");
    settle(cx);
    drag_row(cx, "notes", "deep");
    assert!(fx.dir.path().join("notes/deep/c.md").is_file());
    assert!(!fx.dir.path().join("notes/deep/notes").exists());
    assert_eq!(toasts(cx), 0);
    drag_row(cx, "notes", "notes");
    assert!(fx.dir.path().join("notes/b.md").is_file());
}

#[gpui::test]
fn moving_an_open_document_keeps_unsaved_edits_and_never_reports_a_disk_change(
    cx: &mut TestAppContext,
) {
    let (fx, cx) = fixture(cx);
    let files = files(&fx, cx);
    let index = files.read_with(cx, |files, _| {
        files
            .rows()
            .iter()
            .position(|row| row.entry.name == "a.md")
            .expect("row")
    });
    files.update(cx, |files, cx| files.click_row(index, cx));
    cx.run_until_parked();
    let doc = fx
        .view
        .read_with(cx, |view, _| view.active_document())
        .expect("open document");
    let pane = fx
        .view
        .read_with(cx, |view, cx| {
            view.editor(doc).map(|e| e.read(cx).pane_id())
        })
        .expect("editor");
    let model = fx
        .view
        .read_with(cx, |view, _| view.model().cloned())
        .expect("model");
    model.update(cx, |model, cx| {
        model.update_document(doc, cx, |document| {
            let at = BufferOffset::new(0);
            let edit = Transaction::new(vec![TextEdit::replace(at..at, "UNSAVED ")]);
            document
                .commit(Some(pane), &edit, None, Timestamp::from_millis(1))
                .expect("commit");
        });
    });
    cx.run_until_parked();

    move_to(&files, cx, "a.md", Some("notes"));
    fx.view.update_in(cx, |view, window, cx| {
        view.refresh_from_disk(window, cx);
    });
    cx.run_until_parked();

    let (dirty, text) = model.read_with(cx, |model, _| {
        let document = model.document(doc).expect("document");
        (
            document.is_dirty(),
            document
                .text()
                .slice(BufferOffset::ZERO..document.text().end())
                .into_owned(),
        )
    });
    assert!(dirty, "the buffer must stay dirty");
    assert!(text.starts_with("UNSAVED # a"), "{text:?}");
    let on_disk = std::fs::read_to_string(fx.dir.path().join("notes/a.md")).expect("moved");
    assert!(
        !on_disk.contains("UNSAVED"),
        "disk is untouched until a save"
    );
}

#[cfg(unix)]
#[gpui::test]
fn a_drop_of_only_links_explains_that_nothing_was_copied(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let files = files(&fx, cx);
    let outside = tempfile::tempdir().expect("outside");
    let target = outside.path().join("real.md");
    std::fs::write(&target, "x").expect("file");
    let link = outside.path().join("link.md");
    std::os::unix::fs::symlink(&target, &link).expect("link");
    cx.update(|window, cx| {
        files.update(cx, |files, cx| {
            files.import_external(&[link], None, window, cx)
        });
    });
    cx.run_until_parked();
    assert_eq!(toasts(cx), 1);
    assert!(!fx.dir.path().join("link.md").exists());
}
