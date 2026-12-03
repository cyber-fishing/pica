//! Opening large documents in the background against a real workbench window.

#![allow(
    clippy::expect_used,
    reason = "tests use explicit fixtures and failures"
)]

use gpui::{Entity, TestAppContext, VisualTestContext, px, size};

use super::super::WorkbenchView;
use super::STAGED_OPEN_BYTES;
use crate::Theme;

const LARGE: &str = "大文档 🙂 draft.md";
const SMALL: &str = "small.md";

fn large_text() -> String {
    let line = "段落 🙂 with `code` and a [link](https://example.com)\r\n";
    let count = STAGED_OPEN_BYTES as usize / line.len() + 1;
    line.repeat(count)
}

fn fixture(
    cx: &mut TestAppContext,
) -> (
    tempfile::TempDir,
    Entity<WorkbenchView>,
    &mut VisualTestContext,
) {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join(LARGE), large_text()).expect("large note");
    std::fs::write(dir.path().join(SMALL), "# small\n").expect("small note");
    cx.update(|cx| {
        Theme::light().install(cx);
        crate::components::init(cx);
        crate::keymap::install(cx);
    });
    let (view, visual) = cx.add_window_view(WorkbenchView::new);
    visual.simulate_resize(size(px(1200.0), px(700.0)));
    let root = dir.path().to_path_buf();
    view.update_in(visual, |view, window, cx| {
        view.open_folder(&root, window, cx).expect("open folder");
    });
    visual.run_until_parked();
    (dir, view, visual)
}

fn request(view: &Entity<WorkbenchView>, cx: &mut VisualTestContext, name: &str) {
    view.update_in(cx, |view, window, cx| {
        let model = view.open.as_ref().expect("workspace").model.clone();
        let path = model.read(cx).session().resolve(name).expect("path");
        view.open_or_report(&path, None, window, cx);
    });
}

fn pending(view: &Entity<WorkbenchView>, cx: &VisualTestContext) -> Vec<u64> {
    view.read_with(cx, |view, _| {
        view.open
            .as_ref()
            .map(|open| open.staged.pending.iter().map(|entry| entry.id).collect())
            .unwrap_or_default()
    })
}

fn tab_count(view: &Entity<WorkbenchView>, cx: &VisualTestContext) -> usize {
    view.read_with(cx, |view, _| view.pane_tabs(0).map_or(0, <[_]>::len))
}

fn open_documents(view: &Entity<WorkbenchView>, cx: &VisualTestContext) -> usize {
    view.read_with(cx, |view, cx| {
        view.model()
            .map_or(0, |model| model.read(cx).session().open_documents().count())
    })
}

#[gpui::test]
fn a_large_file_opens_in_the_background_and_then_appears_complete(cx: &mut TestAppContext) {
    let (_dir, view, cx) = fixture(cx);
    request(&view, cx, LARGE);
    assert_eq!(pending(&view, cx).len(), 1, "an Opening entry is shown");
    assert_eq!(tab_count(&view, cx), 0, "no document exists yet");
    assert_eq!(open_documents(&view, cx), 0);
    cx.run_until_parked();
    assert!(pending(&view, cx).is_empty());
    assert_eq!(tab_count(&view, cx), 1);
    let doc = view
        .read_with(cx, |view, _| view.pane_tabs(0).map(|tabs| tabs[0]))
        .expect("tab");
    let editor = view.read_with(cx, |view, _| view.editor(doc).cloned());
    assert!(editor.is_some(), "the finished document has its editor");
}

#[gpui::test]
fn cancelling_leaves_no_document_or_editor(cx: &mut TestAppContext) {
    let (_dir, view, cx) = fixture(cx);
    request(&view, cx, LARGE);
    let id = pending(&view, cx)[0];
    view.update(cx, |view, cx| view.cancel_staged_open(id, cx));
    cx.run_until_parked();
    assert!(pending(&view, cx).is_empty());
    assert_eq!(tab_count(&view, cx), 0);
    assert_eq!(open_documents(&view, cx), 0);
}

#[gpui::test]
fn a_small_file_opens_at_once(cx: &mut TestAppContext) {
    let (_dir, view, cx) = fixture(cx);
    request(&view, cx, SMALL);
    assert!(pending(&view, cx).is_empty());
    assert_eq!(tab_count(&view, cx), 1);
}

#[gpui::test]
fn another_tab_stays_usable_while_a_large_file_opens(cx: &mut TestAppContext) {
    let (_dir, view, cx) = fixture(cx);
    request(&view, cx, SMALL);
    request(&view, cx, LARGE);
    request(&view, cx, LARGE);
    assert_eq!(pending(&view, cx).len(), 1, "a second request is absorbed");
    assert_eq!(tab_count(&view, cx), 1);
    request(&view, cx, SMALL);
    assert_eq!(
        tab_count(&view, cx),
        1,
        "the small tab is simply reactivated"
    );
    cx.run_until_parked();
    assert_eq!(tab_count(&view, cx), 2);
    assert_eq!(open_documents(&view, cx), 2);
}

#[gpui::test]
fn leaving_a_folder_cancels_the_result_of_its_pending_preview(cx: &mut TestAppContext) {
    let (dir, view, cx) = fixture(cx);
    std::fs::create_dir(dir.path().join("other")).expect("other directory");
    view.update_in(cx, |view, window, cx| view.browse_folder(None, window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.simulate_keystrokes("end");
    view.update_in(cx, |view, window, cx| {
        let open = view.open.as_ref().expect("workspace");
        let session = open.model.read(cx).session();
        let note = session.resolve(LARGE).expect("large note path");
        let other = session.resolve("other").expect("other directory path");
        assert!(open.folders.read(cx).is_preview_target(&note, window));
        view.preview_file(&note, window, cx);
        assert_eq!(
            view.open.as_ref().expect("workspace").staged.pending.len(),
            1
        );
        view.browse_folder(Some(other), window, cx);
    });
    cx.run_until_parked();
    assert!(pending(&view, cx).is_empty());
    assert_eq!(open_documents(&view, cx), 0);
    assert_eq!(tab_count(&view, cx), 0);
}

#[gpui::test]
fn a_file_that_cannot_be_decoded_leaves_nothing_behind(cx: &mut TestAppContext) {
    let (dir, view, cx) = fixture(cx);
    let mut bytes = large_text().into_bytes();
    bytes.push(0xFF);
    std::fs::write(dir.path().join("bad 🙂.md"), bytes).expect("bad note");
    request(&view, cx, "bad 🙂.md");
    cx.run_until_parked();
    assert!(pending(&view, cx).is_empty());
    assert_eq!(tab_count(&view, cx), 0);
    assert_eq!(open_documents(&view, cx), 0);
}

#[gpui::test]
fn task_center_cancels_a_large_open_before_registering_a_document(cx: &mut TestAppContext) {
    use crate::task_center::{Scope, TaskKind};

    let (_dir, view, cx) = fixture(cx);
    request(&view, cx, LARGE);
    let (task, center) = view.read_with(cx, |view, cx| {
        let open = view.open.as_ref().expect("workspace");
        (
            open.staged.pending[0]
                .task
                .clone()
                .expect("registered task"),
            open.model.read(cx).task_center().expect("task center"),
        )
    });
    cx.update(|_, cx| {
        task.cancel(cx);
        assert!(center.read(cx).has_active(TaskKind::Open, Scope::Workspace));
    });
    cx.run_until_parked();
    assert!(pending(&view, cx).is_empty());
    assert_eq!(open_documents(&view, cx), 0);
    assert!(!center.read_with(cx, |center, _| {
        center.has_active(TaskKind::Open, Scope::Workspace)
    }));
}
