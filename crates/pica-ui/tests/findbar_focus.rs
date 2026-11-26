//! A press on a find bar field focuses that field, not the editor below it
//! (#51), while presses on the editor and the tab strip still pick a pane.

#![allow(
    clippy::expect_used,
    reason = "integration test crates do not inherit the lib test allowances"
)]

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{
    AppContext as _, Bounds, Entity, Focusable as _, Modifiers, MouseButton, Pixels,
    TestAppContext, VisualTestContext, px, size,
};
use gpui_kit::test::TestWindowExt as _;
use pica_ui::components::TextInput;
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
        // The labels below are English: install the settings first (their
        // default language follows the system), then pin the locale.
        pica_ui::settings::SettingsManager::ensure(cx);
        pica_ui::i18n::set_locale(pica_ui::i18n::ENGLISH, cx);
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

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds: Bounds<Pixels> = cx.debug_bounds(selector).expect("drawn");
    cx.simulate_click(bounds.center(), Modifiers::none());
    cx.run_until_parked();
    frame(cx);
}

fn focused(cx: &mut VisualTestContext, field: &Entity<TextInput>) -> bool {
    cx.update(|window, cx| field.read(cx).focus_handle(cx).is_focused(window))
}

fn editor_focused(fx: &Fixture, cx: &mut VisualTestContext) -> bool {
    let editor = fx
        .view
        .read_with(cx, |view, _| view.active_editor().cloned())
        .expect("editor");
    cx.update(|window, cx| editor.read(cx).focus().is_focused(window))
}

fn document_text(fx: &Fixture, cx: &mut VisualTestContext, doc: DocumentId) -> String {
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

fn value(cx: &mut VisualTestContext, field: &Entity<TextInput>) -> String {
    field.read_with(cx, |field, cx| field.value(cx).to_string())
}

#[gpui::test]
fn clicking_the_replace_field_types_into_it_not_the_document(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let (doc, bar) = open_with_find(&fx, cx);
    let query = bar.read_with(cx, |bar, _| bar.query_field().clone());
    let replacement = bar.read_with(cx, |bar, _| bar.replacement_field().clone());

    click(cx, "find-replacement");
    assert!(focused(cx, &replacement), "the Replace field has focus");
    assert!(!editor_focused(&fx, cx));
    cx.simulate_input("替换🙂");
    assert_eq!(value(cx, &replacement), "替换🙂");
    assert_eq!(
        document_text(&fx, cx, doc),
        NOTE,
        "the document is unchanged"
    );

    click(cx, "find-query");
    assert!(focused(cx, &query), "the query field has focus");
    assert!(!editor_focused(&fx, cx));
    cx.simulate_input("foo");
    assert_eq!(value(cx, &query), "foo");
    assert_eq!(
        document_text(&fx, cx, doc),
        NOTE,
        "the document is unchanged"
    );
}

#[gpui::test]
fn find_icon_buttons_keep_field_focus_and_drive_every_action(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let (doc, bar) = open_with_find(&fx, cx);
    let query = bar.read_with(cx, |bar, _| bar.query_field().clone());
    let replacement = bar.read_with(cx, |bar, _| bar.replacement_field().clone());
    for (id, label) in [
        ("find-prev", "Previous Match (Shift+Enter)"),
        ("find-next", "Next Match (Enter)"),
        ("find-regex", "Use Regular Expression"),
        ("find-case", "Match Case"),
        ("find-word", "Match Whole Word"),
        ("find-close", "Close Find Bar (Escape)"),
        ("find-replace", "Replace (Enter)"),
        ("find-replace-all", "Replace All"),
    ] {
        let actual = cx.update(|window, _| window.find(id).label().map(str::to_owned));
        assert_eq!(actual.as_deref(), Some(label), "{id}");
    }

    cx.update(|window, cx| query.update(cx, |field, cx| field.set_text("foo", window, cx)));
    cx.update(|window, cx| replacement.update(cx, |field, cx| field.set_text("quux", window, cx)));
    cx.run_until_parked();
    for id in ["find-regex", "find-case", "find-word"] {
        cx.update(|window, cx| window.click(id, cx));
        frame(cx);
        assert!(focused(cx, &query), "{id} must not take field focus");
    }
    let options = bar.read_with(cx, |bar, _| bar.options());
    assert!(options.regex && options.case_sensitive && options.whole_word);

    cx.update(|window, cx| window.click("find-next", cx));
    frame(cx);
    assert_eq!(bar.read_with(cx, |bar, cx| bar.counts(cx)).1, Some(2));
    cx.update(|window, cx| window.click("find-prev", cx));
    frame(cx);
    assert_eq!(bar.read_with(cx, |bar, cx| bar.counts(cx)).1, Some(1));

    cx.update(|window, cx| window.click("find-replace", cx));
    frame(cx);
    cx.update(|window, cx| window.click("find-replace-all", cx));
    frame(cx);
    let text = document_text(&fx, cx, doc);
    assert!(!text.contains("foo"), "{text}");
    assert_eq!(text.matches("quux").count(), 2, "{text}");

    cx.update(|window, cx| window.click("find-close", cx));
    frame(cx);
    assert!(!fx.view.read_with(cx, |view, _| view.find_visible()));
}

#[gpui::test]
fn clicking_the_editor_below_the_find_bar_still_focuses_it(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let (_, bar) = open_with_find(&fx, cx);
    let replacement = bar.read_with(cx, |bar, _| bar.replacement_field().clone());
    click(cx, "find-replacement");
    assert!(focused(cx, &replacement));

    let bounds: Bounds<Pixels> = cx.debug_bounds("pane-editor-0").expect("drawn");
    let inside = bounds.origin + gpui::point(px(40.0), bounds.size.height - px(20.0));
    cx.simulate_event(gpui::MouseDownEvent {
        position: inside,
        button: MouseButton::Left,
        modifiers: Modifiers::none(),
        click_count: 1,
        first_mouse: false,
    });
    cx.simulate_event(gpui::MouseUpEvent {
        position: inside,
        button: MouseButton::Left,
        modifiers: Modifiers::none(),
        click_count: 1,
    });
    cx.run_until_parked();
    assert!(editor_focused(&fx, cx), "the editor took focus back");
}
