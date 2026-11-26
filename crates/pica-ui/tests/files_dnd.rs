//! File tree moves, Finder imports and keyboard navigation on gpui's test
//! platform.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "clippy's allow-*-in-tests covers `#[cfg(test)]` modules, not integration test crates"
)]

use gpui::{AppContext as _, Entity, Focusable as _, TestAppContext, VisualTestContext, px, size};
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
    }
    cx.run_until_parked();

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
    assert_eq!(toasts(cx), 1);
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
