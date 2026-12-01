//! The find bar searches in the background: debounced, stale results are
//! dropped, and Replace All never writes matches of an older revision (#118).

#![allow(
    clippy::expect_used,
    reason = "integration test crates do not inherit the lib test allowances"
)]

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{AppContext as _, Entity, TestAppContext, VisualTestContext, px, size};
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use pica_buffer::{BufferOffset, TextEdit, Timestamp, Transaction};
use pica_ui::findbar::DEBOUNCE;
use pica_ui::{FindBar, Theme, WorkbenchView};
use pica_workspace::DocumentId;

/// CRLF, CJK and emoji: the document must come out of the test unchanged.
const NOTE: &str = "# 标题 🙂\r\n\r\nfoo 正文 foo\r\n";

struct Fixture {
    _dir: tempfile::TempDir,
    view: Entity<WorkbenchView>,
}

/// A workbench under the component layer's window root, as in the app.
fn fixture(cx: &mut TestAppContext) -> (Fixture, &mut VisualTestContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("note.md"), NOTE).expect("note");
    cx.update(|cx| {
        Theme::light().install(cx);
        pica_ui::components::init(cx);
        pica_ui::keymap::install(cx);
    });
    let slot: Rc<RefCell<Option<Entity<WorkbenchView>>>> = Rc::default();
    let out = Rc::clone(&slot);
    let (_, visual) = cx.add_window_view(move |window, cx| {
        let view = cx.new(|cx| WorkbenchView::new(window, cx));
        *out.borrow_mut() = Some(view.clone());
        pica_ui::components::window_root(view, window, cx)
    });
    visual.simulate_resize(size(px(1000.0), px(700.0)));
    let view = slot.borrow_mut().take().expect("the workbench was built");
    let root = dir.path().to_path_buf();
    view.update_in(visual, |view, window, cx| {
        view.open_folder(&root, window, cx).expect("open folder");
    });
    visual.run_until_parked();
    (Fixture { _dir: dir, view }, visual)
}

fn frame(cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.render_frame(cx));
    cx.run_until_parked();
}

fn open_with_find(fx: &Fixture, cx: &mut VisualTestContext) -> (DocumentId, Entity<FindBar>) {
    let files = fx
        .view
        .read_with(cx, |view, _| view.files().cloned())
        .expect("files");
    let row = files
        .read_with(cx, |files, _| {
            files
                .rows()
                .iter()
                .position(|row| row.entry.name == "note.md")
        })
        .expect("row");
    files.update(cx, |files, cx| files.click_row(row, cx));
    cx.run_until_parked();
    fx.view
        .update_in(cx, |view, window, cx| view.show_find(window, cx));
    frame(cx);
    let doc = fx
        .view
        .read_with(cx, |view, _| view.active_document())
        .expect("active document");
    let bar = fx
        .view
        .read_with(cx, |view, _| view.find_bar().cloned())
        .expect("find bar");
    (doc, bar)
}

fn type_query(bar: &Entity<FindBar>, text: &str, cx: &mut VisualTestContext) {
    let query = bar.read_with(cx, |bar, _| bar.query_field().clone());
    cx.update(|window, cx| {
        query.update(cx, |field, cx| field.set_text(text.to_owned(), window, cx))
    });
}

fn settle(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(DEBOUNCE);
    cx.run_until_parked();
}

fn text_of(fx: &Fixture, cx: &mut VisualTestContext, doc: DocumentId) -> String {
    let model = fx
        .view
        .read_with(cx, |view, _| view.model().cloned())
        .expect("model");
    model.read_with(cx, |model, _| {
        model
            .document(doc)
            .map(|document| document.text().to_string())
            .expect("document")
    })
}

fn insert_foo(fx: &Fixture, cx: &mut VisualTestContext, doc: DocumentId) {
    let model = fx
        .view
        .read_with(cx, |view, _| view.model().cloned())
        .expect("model");
    let pane = fx
        .view
        .read_with(cx, |view, cx| {
            view.editor(doc).map(|e| e.read(cx).pane_id())
        })
        .expect("pane");
    let edit = Transaction::new(vec![TextEdit::insert(BufferOffset::ZERO, "foo ")]);
    model.update(cx, |model, cx| {
        model.update_document(doc, cx, |document| {
            document
                .commit(Some(pane), &edit, None, Timestamp::from_millis(1))
                .expect("commit");
        });
    });
}

#[gpui::test]
fn matches_appear_only_after_the_debounce_and_the_old_ones_stay_meanwhile(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let (_, bar) = open_with_find(&fx, cx);
    type_query(&bar, "foo", cx);
    cx.run_until_parked();
    assert_eq!(
        bar.read_with(cx, |bar, cx| bar.counts(cx)).0,
        0,
        "debounced"
    );
    settle(cx);
    assert_eq!(bar.read_with(cx, |bar, cx| bar.counts(cx)), (2, Some(1)));

    type_query(&bar, "正文", cx);
    cx.run_until_parked();
    assert_eq!(
        bar.read_with(cx, |bar, cx| bar.counts(cx)).0,
        2,
        "the previous matches stay until the new query is searched"
    );
    settle(cx);
    assert_eq!(bar.read_with(cx, |bar, cx| bar.counts(cx)), (1, Some(1)));
}

#[gpui::test]
fn only_the_last_of_several_quick_queries_is_searched(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let (_, bar) = open_with_find(&fx, cx);
    for text in ["f", "fo", "foo", "正"] {
        type_query(&bar, text, cx);
        cx.run_until_parked();
    }
    settle(cx);
    assert_eq!(bar.read_with(cx, |bar, cx| bar.counts(cx)), (1, Some(1)));
}

#[gpui::test]
fn an_edit_during_the_search_makes_the_scan_start_over(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let (doc, bar) = open_with_find(&fx, cx);
    type_query(&bar, "foo", cx);
    // `next` starts the scan at once; the edit lands while it is in flight.
    bar.update(cx, |bar, cx| bar.next(cx));
    insert_foo(&fx, cx, doc);
    cx.run_until_parked();
    assert_eq!(
        bar.read_with(cx, |bar, cx| bar.counts(cx)).0,
        3,
        "the published matches belong to the edited text"
    );
}

#[gpui::test]
fn replace_all_waits_for_current_matches_and_is_one_undo(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let (doc, bar) = open_with_find(&fx, cx);
    let replacement = bar.read_with(cx, |bar, _| bar.replacement_field().clone());
    cx.update(|window, cx| replacement.update(cx, |field, cx| field.set_text("🙂", window, cx)));
    type_query(&bar, "foo", cx);
    // Pressed before the debounce elapsed and before any match exists.
    bar.update(cx, |bar, cx| bar.replace_all(cx));
    assert_eq!(text_of(&fx, cx, doc), NOTE, "nothing is written yet");
    cx.run_until_parked();
    assert_eq!(text_of(&fx, cx, doc), "# 标题 🙂\r\n\r\n🙂 正文 🙂\r\n");

    let pane = fx
        .view
        .read_with(cx, |view, cx| {
            view.editor(doc).map(|e| e.read(cx).pane_id())
        })
        .expect("pane");
    let model = fx
        .view
        .read_with(cx, |view, _| view.model().cloned())
        .expect("model");
    model.update(cx, |model, cx| {
        model.update_document(doc, cx, |d| d.undo(Some(pane)).expect("undo"));
    });
    assert_eq!(text_of(&fx, cx, doc), NOTE, "one undo restores everything");
}

#[gpui::test]
fn replace_all_never_writes_matches_of_an_older_revision(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let (doc, bar) = open_with_find(&fx, cx);
    let replacement = bar.read_with(cx, |bar, _| bar.replacement_field().clone());
    cx.update(|window, cx| replacement.update(cx, |field, cx| field.set_text("x", window, cx)));
    type_query(&bar, "foo", cx);
    settle(cx);
    insert_foo(&fx, cx, doc);
    // The matches are of the previous revision: Replace All re-searches first
    // and then replaces all three, not the two it knew.
    bar.update(cx, |bar, cx| bar.replace_all(cx));
    cx.run_until_parked();
    assert_eq!(text_of(&fx, cx, doc), "x # 标题 🙂\r\n\r\nx 正文 x\r\n");
}

#[gpui::test]
fn an_invalid_regex_reports_an_error_and_finds_nothing_new(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let (_, bar) = open_with_find(&fx, cx);
    type_query(&bar, "foo", cx);
    settle(cx);
    cx.update(|window, cx| window.click("find-options", cx));
    frame(cx);
    let item = cx.update(|window, _| {
        window
            .find_by_label("Use Regular Expression")
            .bounds()
            .center()
    });
    cx.simulate_click(item, gpui::Modifiers::default());
    type_query(&bar, "(", cx);
    settle(cx);
    frame(cx);
    assert!(bar.read_with(cx, |bar, _| bar.options().regex));
    assert_eq!(bar.read_with(cx, |bar, cx| bar.counts(cx)).0, 2, "kept");
}

#[gpui::test]
fn closing_the_bar_abandons_a_pending_search(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let (_, bar) = open_with_find(&fx, cx);
    type_query(&bar, "foo", cx);
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert_eq!(bar.read_with(cx, |bar, cx| bar.counts(cx)).0, 0);
}
