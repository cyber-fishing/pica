//! Saving in the background: the window stays editable while a document is
//! written, only the written revision becomes saved, each tab shows its own
//! save state, and closing or quitting never loses a write in flight.

#![allow(
    clippy::expect_used,
    reason = "integration test crates do not inherit the lib test allowances"
)]

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gpui::{AppContext as _, Entity, TestAppContext, VisualTestContext, px, size};
use pica_buffer::{BufferOffset, TextEdit, Timestamp, Transaction};
use pica_settings::AutoSaveMode;
use pica_ui::keymap::Quit;
use pica_ui::{DocumentSaveState, Theme, WorkbenchView};
use pica_workspace::{DocumentId, RecoveryStore};

/// BOM, CRLF, CJK and emoji, so a save writes exactly what the buffer holds.
const NOTE: &[u8] = b"\xEF\xBB\xBF# \xE6\xA0\x87\xE9\xA2\x98 \xF0\x9F\x99\x82\r\n\r\nbody\r\n";

struct Fixture {
    dir: tempfile::TempDir,
    view: Entity<WorkbenchView>,
    exits: Rc<Cell<usize>>,
}

fn fixture(cx: &mut TestAppContext) -> (Fixture, &mut VisualTestContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("笔记 🙂.md"), NOTE).expect("note");
    let exits = Rc::new(Cell::new(0));
    let counter = Rc::clone(&exits);
    cx.update(|cx| {
        Theme::light().install(cx);
        pica_ui::components::init(cx);
        pica_ui::keymap::install(cx);
        pica_ui::shell::install_quit(cx, move |_| counter.set(counter.get() + 1));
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
    let manager = view.read_with(visual, |view, _| view.settings_manager().clone());
    manager.update(visual, |manager, cx| {
        let mut next = manager.settings().clone();
        next.files.auto_save = AutoSaveMode::Off;
        manager.save(next, cx).expect("valid settings");
    });
    (Fixture { dir, view, exits }, visual)
}

fn open_note(fx: &Fixture, cx: &mut VisualTestContext) -> DocumentId {
    let files = fx
        .view
        .read_with(cx, |view, _| view.files().cloned())
        .expect("files");
    files.update(cx, |files, cx| files.click_row(0, cx));
    cx.run_until_parked();
    fx.view
        .read_with(cx, |view, _| view.active_document())
        .expect("active document")
}

/// Commits an insertion at the start of the text without letting background work run.
fn type_text(fx: &Fixture, cx: &mut VisualTestContext, doc: DocumentId, text: &str) {
    let model = fx
        .view
        .read_with(cx, |view, _| view.model().cloned())
        .expect("model");
    model.update(cx, |model, cx| {
        model.update_document(doc, cx, |document| {
            let edit = TextEdit::insert(BufferOffset::ZERO, text);
            document
                .commit(
                    None,
                    &Transaction::new(vec![edit]),
                    None,
                    Timestamp::from_millis(1),
                )
                .expect("commit");
        });
    });
}

fn dirty(fx: &Fixture, cx: &mut VisualTestContext, doc: DocumentId) -> bool {
    let model = fx
        .view
        .read_with(cx, |view, _| view.model().cloned())
        .expect("model");
    model.read_with(cx, |model, _| {
        model.document(doc).is_some_and(|d| d.is_dirty())
    })
}

fn state(fx: &Fixture, cx: &mut VisualTestContext, doc: DocumentId) -> Option<DocumentSaveState> {
    fx.view
        .read_with(cx, |view, cx| view.document_save_state(doc, cx))
}

fn on_disk(fx: &Fixture) -> Vec<u8> {
    std::fs::read(fx.dir.path().join("笔记 🙂.md")).expect("read")
}

fn save_command(fx: &Fixture, cx: &mut VisualTestContext) {
    fx.view
        .update_in(cx, |view, window, cx| view.save_active(window, cx));
}

fn expected(inserted: &str) -> Vec<u8> {
    let mut bytes = NOTE.to_vec();
    bytes.splice(3..3, inserted.bytes());
    bytes
}

#[gpui::test]
fn the_save_command_shows_saving_and_marks_the_document_clean(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let doc = open_note(&fx, cx);
    type_text(&fx, cx, doc, "新");
    save_command(&fx, cx);
    assert_eq!(state(&fx, cx, doc), Some(DocumentSaveState::Saving));
    assert!(dirty(&fx, cx, doc), "nothing is recorded before the write");
    cx.run_until_parked();
    assert_eq!(state(&fx, cx, doc), None);
    assert!(!dirty(&fx, cx, doc));
    assert_eq!(on_disk(&fx), expected("新"));
}

#[gpui::test]
fn an_edit_made_while_writing_stays_dirty_and_is_saved_by_the_next_save(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let doc = open_note(&fx, cx);
    type_text(&fx, cx, doc, "一");
    save_command(&fx, cx);
    type_text(&fx, cx, doc, "二");
    cx.run_until_parked();
    assert_eq!(
        on_disk(&fx),
        expected("一"),
        "only the captured revision was written"
    );
    assert!(dirty(&fx, cx, doc), "the late edit is still unsaved");
    assert_eq!(state(&fx, cx, doc), None);

    save_command(&fx, cx);
    cx.run_until_parked();
    assert!(!dirty(&fx, cx, doc));
    assert_eq!(on_disk(&fx), expected("二一"));
}

#[gpui::test]
fn a_save_requested_while_writing_runs_again_afterwards(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let doc = open_note(&fx, cx);
    type_text(&fx, cx, doc, "一");
    save_command(&fx, cx);
    type_text(&fx, cx, doc, "二");
    save_command(&fx, cx);
    cx.run_until_parked();
    assert!(!dirty(&fx, cx, doc));
    assert_eq!(on_disk(&fx), expected("二一"));
}

#[gpui::test]
fn a_file_changed_before_the_write_is_a_conflict_on_the_tab(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let doc = open_note(&fx, cx);
    type_text(&fx, cx, doc, "新");
    save_command(&fx, cx);
    std::fs::write(fx.dir.path().join("笔记 🙂.md"), "someone else, longer\n").expect("external");
    cx.run_until_parked();
    assert_eq!(state(&fx, cx, doc), Some(DocumentSaveState::Conflict));
    assert!(dirty(&fx, cx, doc));
    assert_eq!(on_disk(&fx), b"someone else, longer\n");
}

#[cfg(unix)]
#[gpui::test]
fn a_failed_write_keeps_the_edits_and_marks_the_tab(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt as _;

    let (fx, cx) = fixture(cx);
    let doc = open_note(&fx, cx);
    type_text(&fx, cx, doc, "新");
    let file = fx.dir.path().join("笔记 🙂.md");
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o444)).expect("read-only");
    save_command(&fx, cx);
    cx.run_until_parked();
    assert_eq!(state(&fx, cx, doc), Some(DocumentSaveState::Failed));
    assert!(dirty(&fx, cx, doc));
    assert_eq!(on_disk(&fx), NOTE);

    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).expect("writable");
    save_command(&fx, cx);
    cx.run_until_parked();
    assert_eq!(state(&fx, cx, doc), None, "a good write clears the state");
    assert!(!dirty(&fx, cx, doc));
}

#[gpui::test]
fn quitting_while_a_write_is_in_flight_waits_for_it(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let doc = open_note(&fx, cx);
    type_text(&fx, cx, doc, "新");
    save_command(&fx, cx);
    cx.dispatch_action(Quit);
    cx.run_until_parked();
    assert!(!cx.has_pending_prompt(), "the write finished first");
    assert_eq!(fx.exits.get(), 1);
    assert_eq!(on_disk(&fx), expected("新"));
}

#[gpui::test]
fn closing_a_tab_while_writing_keeps_the_written_text(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let doc = open_note(&fx, cx);
    type_text(&fx, cx, doc, "新");
    save_command(&fx, cx);
    fx.view
        .update_in(cx, |view, window, cx| view.close_tab(doc, window, cx));
    cx.run_until_parked();
    assert!(!cx.has_pending_prompt());
    assert_eq!(on_disk(&fx), expected("新"));
}

#[gpui::test]
fn a_draft_written_during_a_save_is_rebased_on_the_file_the_save_wrote(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let recovery = tempfile::tempdir().expect("recovery dir");
    let store = RecoveryStore::new(recovery.path().join("recovery"));
    fx.view
        .update(cx, |view, cx| view.enable_recovery(store.clone(), cx));
    let doc = open_note(&fx, cx);
    type_text(&fx, cx, doc, "一");
    save_command(&fx, cx);
    type_text(&fx, cx, doc, "二");
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    fx.view
        .read_with(cx, |view, _| view.flush_recovery(Duration::from_secs(5)))
        .expect("flush the draft");

    let report = store.scan().expect("scan");
    assert_eq!(report.drafts.len(), 1, "the unsaved edit keeps its draft");
    assert!(
        report.drafts[0].base.same_content(&on_disk(&fx)),
        "the draft is based on the bytes the save wrote, so it restores"
    );
    assert!(report.drafts[0].content.starts_with("二一"));
}

#[gpui::test]
fn comparing_with_the_disk_during_a_write_causes_no_false_conflict(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let doc = open_note(&fx, cx);
    type_text(&fx, cx, doc, "新");
    save_command(&fx, cx);
    fx.view
        .update_in(cx, |view, window, cx| view.refresh_from_disk(window, cx));
    cx.run_until_parked();
    assert_eq!(state(&fx, cx, doc), None);
    assert!(!dirty(&fx, cx, doc));
    assert_eq!(on_disk(&fx), expected("新"));
}
