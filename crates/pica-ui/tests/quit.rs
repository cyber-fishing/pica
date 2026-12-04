//! Quitting never skips the question about unsaved documents, even when the
//! focused element left the window or nothing is focused (#59).

#![allow(
    clippy::expect_used,
    reason = "integration test crates do not inherit the lib test allowances"
)]

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui::{
    AppContext as _, Entity, Focusable as _, IntoElement, Render, TestAppContext,
    VisualTestContext, Window, div, px, size,
};
use gpui_kit::test::TestWindowExt as _;
use pica_buffer::{BufferOffset, TextEdit, Timestamp, Transaction};
use pica_ui::keymap::{Quit, Save};
use pica_ui::sidebar::SidebarPanel;
use pica_ui::{Theme, WorkbenchView};
use pica_workspace::DocumentId;

/// CRLF, CJK and emoji, so a save writes exactly what the buffer holds.
const NOTE: &str = "# 标题 🙂\r\n\r\n正文 text\r\n";
const OTHER: &str = "# Other\n";

struct Fixture {
    dir: tempfile::TempDir,
    view: Entity<WorkbenchView>,
    /// How often the application was told to end.
    exits: Rc<Cell<usize>>,
}

/// These tests are about unsaved work, so nothing may save it by itself
/// (autosave has its own tests in `autosave.rs`).
fn manual_saving_only(cx: &mut gpui::App) {
    let manager = pica_ui::SettingsManager::ensure(cx);
    manager.update(cx, |manager, cx| {
        let mut settings = manager.settings().clone();
        settings.plugins.set_enabled("workspace_tools", true);
        settings.plugins.set_enabled("agent_review", true);
        settings.plugins.set_enabled("markdown_checks", true);
        settings.files.auto_save = pica_settings::AutoSaveMode::Off;
        manager.save(settings, cx).expect("valid settings");
    });
}

/// Installs the application the way `launch` does, with `exit` recorded.
fn install(cx: &mut TestAppContext) -> Rc<Cell<usize>> {
    let exits = Rc::new(Cell::new(0));
    let counter = Rc::clone(&exits);
    cx.update(|cx| {
        Theme::light().install(cx);
        pica_ui::components::init(cx);
        pica_ui::keymap::install(cx);
        pica_ui::shell::install_quit(cx, move |_| counter.set(counter.get() + 1));
        manual_saving_only(cx);
    });
    exits
}

/// A workbench under the component layer's window root, as in the app.
fn fixture(cx: &mut TestAppContext) -> (Fixture, &mut VisualTestContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("note.md"), NOTE).expect("note");
    std::fs::write(dir.path().join("other.md"), OTHER).expect("other");
    let exits = install(cx);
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
    (Fixture { dir, view, exits }, visual)
}

fn frame(cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.render_frame(cx));
    cx.run_until_parked();
}

fn open(fx: &Fixture, cx: &mut VisualTestContext, name: &str) -> DocumentId {
    let files = fx
        .view
        .read_with(cx, |view, _| view.files().cloned())
        .expect("files");
    let row = files
        .read_with(cx, |files, _| {
            files.rows().iter().position(|row| row.entry.name == name)
        })
        .expect("row");
    files.update(cx, |files, cx| files.click_row(row, cx));
    cx.run_until_parked();
    frame(cx);
    fx.view
        .read_with(cx, |view, _| view.active_document())
        .expect("active document")
}

/// Types `text` at the start of the document, leaving it unsaved.
fn edit(fx: &Fixture, cx: &mut VisualTestContext, doc: DocumentId, text: &str) {
    let model = fx
        .view
        .read_with(cx, |view, _| view.model().cloned())
        .expect("model");
    let pane = fx
        .view
        .read_with(cx, |view, cx| {
            view.editor(doc).map(|e| e.read(cx).pane_id())
        })
        .expect("editor");
    model.update(cx, |model, cx| {
        model.update_document(doc, cx, |document| {
            let edit = TextEdit::insert(BufferOffset::ZERO, text);
            document
                .commit(
                    Some(pane),
                    &Transaction::new(vec![edit]),
                    None,
                    Timestamp::from_millis(1),
                )
                .expect("commit");
        });
    });
    cx.run_until_parked();
}

fn dirty(fx: &Fixture, cx: &mut VisualTestContext, doc: DocumentId) -> bool {
    let model = fx
        .view
        .read_with(cx, |view, _| view.model().cloned())
        .expect("model");
    model.read_with(cx, |model, _| {
        model
            .document(doc)
            .is_some_and(|document| document.is_dirty())
    })
}

fn on_disk(fx: &Fixture, name: &str) -> String {
    std::fs::read_to_string(fx.dir.path().join(name)).expect("read")
}

fn search_field_focused(fx: &Fixture, cx: &mut VisualTestContext) -> bool {
    let search = fx
        .view
        .read_with(cx, |view, _| view.search().cloned())
        .expect("search");
    let field = search.read_with(cx, |search, _| search.field().clone());
    cx.update(|window, cx| field.read(cx).focus_handle(cx).is_focused(window))
}

fn active_editor_focused(fx: &Fixture, cx: &mut VisualTestContext) -> bool {
    let editor = fx
        .view
        .read_with(cx, |view, _| view.active_editor().cloned())
        .expect("editor");
    cx.update(|window, cx| editor.read(cx).focus().is_focused(window))
}

/// Focuses the Search field, then switches to `panel`, which stops drawing
/// it; returns once the frame without the field was drawn.
fn leave_search_for(fx: &Fixture, cx: &mut VisualTestContext, panel: SidebarPanel) {
    fx.view.update_in(cx, |view, window, cx| {
        view.show_panel(SidebarPanel::Search, window, cx);
    });
    frame(cx);
    assert!(search_field_focused(fx, cx), "the Search field took focus");
    fx.view
        .update_in(cx, |view, window, cx| view.show_panel(panel, window, cx));
    frame(cx);
}

fn quit(cx: &mut VisualTestContext) {
    cx.dispatch_action(Quit);
    cx.run_until_parked();
}

#[gpui::test]
fn leaving_the_search_panel_gives_focus_back_to_the_editor(cx: &mut TestAppContext) {
    for panel in [
        SidebarPanel::Files,
        SidebarPanel::Outline,
        SidebarPanel::Problems,
        SidebarPanel::Review,
    ] {
        let (fx, cx) = fixture(cx);
        let doc = open(&fx, cx, "note.md");
        edit(&fx, cx, doc, "改");
        leave_search_for(&fx, cx, panel);
        match panel {
            SidebarPanel::Problems | SidebarPanel::Review => {
                let focus = fx
                    .view
                    .read_with(cx, |view, cx| {
                        if panel == SidebarPanel::Problems {
                            view.problems().map(|page| page.read(cx).focus_handle())
                        } else {
                            view.review().map(|page| page.read(cx).focus_handle())
                        }
                    })
                    .expect("workspace page");
                assert!(
                    cx.update(|window, _| focus.is_focused(window)),
                    "{panel:?}: the main page takes focus from the hidden Search field"
                );
            }
            _ => assert!(
                active_editor_focused(&fx, cx),
                "{panel:?}: the editor has focus again"
            ),
        }
        quit(cx);
        assert!(cx.has_pending_prompt(), "{panel:?}: Quit asks first");
        assert_eq!(fx.exits.get(), 0, "{panel:?}: nothing quit yet");
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
    }
}

#[gpui::test]
fn quitting_after_leaving_search_asks_and_cancel_keeps_everything(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let doc = open(&fx, cx, "note.md");
    edit(&fx, cx, doc, "改");
    leave_search_for(&fx, cx, SidebarPanel::Files);

    quit(cx);
    assert!(cx.has_pending_prompt());
    cx.simulate_prompt_answer("Cancel");
    cx.run_until_parked();
    assert_eq!(fx.exits.get(), 0);
    assert!(dirty(&fx, cx, doc));
    assert_eq!(on_disk(&fx, "note.md"), NOTE);
}

#[gpui::test]
fn quitting_after_leaving_search_and_discarding_leaves_the_disk_alone(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let doc = open(&fx, cx, "note.md");
    edit(&fx, cx, doc, "改");
    leave_search_for(&fx, cx, SidebarPanel::Files);

    quit(cx);
    assert!(cx.has_pending_prompt());
    cx.simulate_prompt_answer("Discard");
    cx.run_until_parked();
    assert_eq!(fx.exits.get(), 1);
    assert_eq!(on_disk(&fx, "note.md"), NOTE);
}

#[gpui::test]
fn quitting_after_leaving_search_and_saving_writes_every_byte(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let doc = open(&fx, cx, "note.md");
    edit(&fx, cx, doc, "改");
    leave_search_for(&fx, cx, SidebarPanel::Files);

    quit(cx);
    assert!(cx.has_pending_prompt());
    cx.simulate_prompt_answer("Save All");
    cx.run_until_parked();
    assert_eq!(fx.exits.get(), 1);
    assert_eq!(on_disk(&fx, "note.md"), format!("改{NOTE}"));
}

/// Not only `Quit`: every workbench action reaches the workbench again.
#[gpui::test]
fn saving_after_leaving_search_reaches_the_workbench(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let doc = open(&fx, cx, "note.md");
    edit(&fx, cx, doc, "🙂");
    leave_search_for(&fx, cx, SidebarPanel::Outline);

    cx.dispatch_action(Save);
    cx.run_until_parked();
    assert!(!dirty(&fx, cx, doc));
    assert_eq!(on_disk(&fx, "note.md"), format!("🙂{NOTE}"));
}

#[gpui::test]
fn leaving_search_in_a_split_focuses_the_active_pane(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let doc = open(&fx, cx, "note.md");
    edit(&fx, cx, doc, "改");
    fx.view
        .update_in(cx, |view, window, cx| view.split_right(window, cx));
    frame(cx);
    let other = open(&fx, cx, "other.md");
    assert_eq!(
        fx.view.read_with(cx, |view, _| view.active_document()),
        Some(other)
    );
    leave_search_for(&fx, cx, SidebarPanel::Files);
    assert!(active_editor_focused(&fx, cx));

    quit(cx);
    assert!(cx.has_pending_prompt());
    cx.simulate_prompt_answer("Cancel");
    cx.run_until_parked();
    assert_eq!(fx.exits.get(), 0);
}

/// Focus that leaves the window entirely comes back to the workbench.
#[gpui::test]
fn blurring_the_window_gives_focus_back_and_quit_still_asks(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let doc = open(&fx, cx, "note.md");
    edit(&fx, cx, doc, "改");
    cx.update(|window, cx| window.blur(cx));
    frame(cx);
    assert!(active_editor_focused(&fx, cx));

    quit(cx);
    assert!(cx.has_pending_prompt());
    cx.simulate_prompt_answer("Cancel");
    cx.run_until_parked();
    assert_eq!(fx.exits.get(), 0);
    assert!(dirty(&fx, cx, doc));
}

/// The application-level handler, reached from a window with no workbench,
/// still asks the open workbench instead of quitting past it.
#[gpui::test]
fn quitting_from_another_window_asks_the_workbench(cx: &mut TestAppContext) {
    let (fx, visual) = fixture(cx);
    let doc = open(&fx, visual, "note.md");
    edit(&fx, visual, doc, "改");
    let (_, other) = visual.add_window_view(|window, cx| {
        let blank = cx.new(|_| Blank);
        pica_ui::components::window_root(blank, window, cx)
    });
    quit(other);
    assert!(other.has_pending_prompt());
    assert_eq!(fx.exits.get(), 0);
    other.simulate_prompt_answer("Discard");
    other.run_until_parked();
    assert_eq!(fx.exits.get(), 1);
    assert_eq!(on_disk(&fx, "note.md"), NOTE);
}

#[gpui::test]
fn quitting_without_unsaved_documents_ends_at_once(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    open(&fx, cx, "note.md");
    leave_search_for(&fx, cx, SidebarPanel::Files);

    quit(cx);
    assert!(!cx.has_pending_prompt());
    assert_eq!(fx.exits.get(), 1);
}

struct Blank;

impl Render for Blank {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        div()
    }
}

#[gpui::test]
fn quitting_without_a_workbench_ends_at_once(cx: &mut TestAppContext) {
    let exits = install(cx);
    let (_, cx) = cx.add_window_view(|window, cx| {
        let blank = cx.new(|_| Blank);
        pica_ui::components::window_root(blank, window, cx)
    });
    quit(cx);
    assert!(!cx.has_pending_prompt());
    assert_eq!(exits.get(), 1);
}
