//! Renaming or moving with an unreadable Markdown file in the workspace asks
//! for confirmation instead of failing (#127).

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "clippy's allow-*-in-tests covers `#[cfg(test)]` modules, not integration test crates"
)]

use gpui::{AppContext as _, Entity, TestAppContext, VisualTestContext, px, size};
use gpui_kit::test::TestWindowExt as _;
use pica_ui::components::{CANCEL_BUTTON, CONFIRM_BUTTON};
use pica_ui::{FilesPanel, Theme, WorkbenchView};
use pica_workspace::WorkspacePath;

struct Fixture {
    dir: tempfile::TempDir,
    view: Entity<WorkbenchView>,
}

fn fixture(cx: &mut TestAppContext) -> (Fixture, &mut VisualTestContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::create_dir_all(dir.path().join("文档 目录")).expect("dirs");
    std::fs::write(dir.path().join("报告 🙂.md"), "# r\n").expect("r");
    std::fs::write(dir.path().join("ref.md"), "[r](<报告 🙂.md>)\n").expect("ref");
    std::fs::write(dir.path().join("坏 文件.md"), [0xff, 0xfe, b'x']).expect("bad");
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

fn has_dialog(cx: &mut VisualTestContext) -> bool {
    cx.update(pica_ui::components::has_dialog)
}

fn settle(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
}

fn drag_into_folder(files: &Entity<FilesPanel>, cx: &mut VisualTestContext) {
    let from = path(files, cx, "报告 🙂.md");
    let target = path(files, cx, "文档 目录");
    cx.update(|window, cx| {
        files.update(cx, |files, cx| {
            files.move_entry(&from, Some(&target), window, cx);
        });
    });
    settle(cx);
}

fn start_rename_to(files: &Entity<FilesPanel>, cx: &mut VisualTestContext, name: &str) {
    let from = path(files, cx, "报告 🙂.md");
    files.update_in(cx, |files, window, cx| files.start_rename(from, window, cx));
    let field = files.read_with(cx, |files, _| files.name_field().expect("dialog").clone());
    cx.update(|window, cx| {
        field.update(cx, |field, cx| field.set_text(name.to_owned(), window, cx))
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    settle(cx);
}

fn press(cx: &mut VisualTestContext, id: &'static str) {
    cx.update(|window, cx| window.click(id, cx));
    settle(cx);
}

fn reference(fx: &Fixture) -> String {
    std::fs::read_to_string(fx.dir.path().join("ref.md")).expect("ref")
}

#[gpui::test]
fn move_asks_first_and_cancel_changes_nothing(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let files = files(&fx, cx);
    drag_into_folder(&files, cx);
    assert!(has_dialog(cx), "the unreadable file needs confirmation");
    assert!(fx.dir.path().join("报告 🙂.md").is_file());

    press(cx, CANCEL_BUTTON);
    assert!(!has_dialog(cx));
    assert!(fx.dir.path().join("报告 🙂.md").is_file());
    assert_eq!(reference(&fx), "[r](<报告 🙂.md>)\n");
}

#[gpui::test]
fn move_rename_anyway_updates_the_links_that_were_readable(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let files = files(&fx, cx);
    drag_into_folder(&files, cx);
    press(cx, CONFIRM_BUTTON);

    assert!(!has_dialog(cx));
    assert!(!fx.dir.path().join("报告 🙂.md").exists());
    assert!(fx.dir.path().join("文档 目录/报告 🙂.md").is_file());
    assert_eq!(reference(&fx), "[r](<文档%20目录/报告%20🙂.md>)\n");
}

#[gpui::test]
fn rename_dialog_confirms_then_cancel_keeps_the_name(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let files = files(&fx, cx);
    start_rename_to(&files, cx, "新 名.md");
    assert!(has_dialog(cx), "the confirmation replaces the name prompt");
    assert!(files.read_with(cx, |files, _| files.renaming().is_none()));
    assert!(fx.dir.path().join("报告 🙂.md").is_file());

    press(cx, CANCEL_BUTTON);
    assert!(fx.dir.path().join("报告 🙂.md").is_file());
    assert!(!fx.dir.path().join("新 名.md").exists());
}

#[gpui::test]
fn rename_anyway_renames_through_the_same_plan(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let files = files(&fx, cx);
    start_rename_to(&files, cx, "新 名.md");
    press(cx, CONFIRM_BUTTON);

    assert!(!fx.dir.path().join("报告 🙂.md").exists());
    assert!(fx.dir.path().join("新 名.md").is_file());
    assert_eq!(reference(&fx), "[r](<新%20名.md>)\n");
}
