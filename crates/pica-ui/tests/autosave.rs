//! Autosave: idle documents are written by themselves, quietly, and never over
//! a file that changed on disk.

#![allow(
    clippy::expect_used,
    reason = "integration test crates do not inherit the lib test allowances"
)]

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    AppContext as _, Entity, EntityInputHandler as _, TestAppContext, VisualTestContext, px, size,
};
use pica_buffer::{BufferOffset, TextEdit, Timestamp, Transaction};
use pica_settings::{AutoSaveMode, FilesSettings};
use pica_ui::keymap::Quit;
use pica_ui::{Theme, WorkbenchView};
use pica_workspace::{DocumentId, RecoveryDraft, RecoveryStore, WorkspaceConfig, WorkspaceSession};

/// CRLF, CJK and emoji, so a save writes exactly what the buffer holds.
const NOTE: &str = "# 标题 🙂\r\n\r\n正文 text\r\n";
const OTHER: &str = "# Other\n";
const DELAY: Duration = Duration::from_millis(1_000);

struct Fixture {
    dir: tempfile::TempDir,
    view: Entity<WorkbenchView>,
    exits: Rc<Cell<usize>>,
}

fn fixture(cx: &mut TestAppContext) -> (Fixture, &mut VisualTestContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("note.md"), NOTE).expect("note");
    std::fs::write(dir.path().join("other.md"), OTHER).expect("other");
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
    (Fixture { dir, view, exits }, visual)
}

fn configure(fx: &Fixture, cx: &mut VisualTestContext, change: impl FnOnce(&mut FilesSettings)) {
    let manager = fx
        .view
        .read_with(cx, |view, _| view.settings_manager().clone());
    manager.update(cx, |manager, cx| {
        let mut next = manager.settings().clone();
        change(&mut next.files);
        manager.save(next, cx).expect("valid settings");
    });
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
    fx.view
        .read_with(cx, |view, _| view.active_document())
        .expect("active document")
}

/// Commits an insertion at the start of the document.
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

fn on_disk(fx: &Fixture, name: &str) -> Vec<u8> {
    std::fs::read(fx.dir.path().join(name)).expect("read")
}

fn idle(cx: &mut VisualTestContext, time: Duration) {
    cx.executor().advance_clock(time);
    cx.run_until_parked();
}

/// The user switches to another application.
fn blur(cx: &mut VisualTestContext) {
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    cx.deactivate_window();
}

fn notice(fx: &Fixture, cx: &mut VisualTestContext) -> Option<String> {
    let status = fx
        .view
        .read_with(cx, |view, _| view.status().cloned())
        .expect("status");
    status.read_with(cx, |status, _| status.notice().map(str::to_owned))
}

fn clear_notice(fx: &Fixture, cx: &mut VisualTestContext) {
    let status = fx
        .view
        .read_with(cx, |view, _| view.status().cloned())
        .expect("status");
    status.update(cx, |status, cx| status.clear_notice(cx));
}

#[gpui::test]
fn an_idle_edit_is_saved_after_the_delay_and_not_before(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let doc = open(&fx, cx, "note.md");
    edit(&fx, cx, doc, "新🙂");
    idle(cx, DELAY - Duration::from_millis(1));
    assert!(dirty(&fx, cx, doc), "not before the delay");
    assert_eq!(on_disk(&fx, "note.md"), NOTE.as_bytes());
    idle(cx, Duration::from_millis(1));
    assert!(!dirty(&fx, cx, doc));
    assert_eq!(
        on_disk(&fx, "note.md"),
        format!("新🙂{NOTE}").as_bytes(),
        "CJK, emoji and CRLF are written exactly"
    );
    assert_eq!(notice(&fx, cx), None, "a success is silent");
}

#[gpui::test]
fn continued_editing_postpones_the_save(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let doc = open(&fx, cx, "note.md");
    edit(&fx, cx, doc, "a");
    idle(cx, Duration::from_millis(600));
    edit(&fx, cx, doc, "b");
    idle(cx, Duration::from_millis(600));
    assert!(dirty(&fx, cx, doc), "the second edit restarted the timer");
    idle(cx, Duration::from_millis(400));
    assert!(!dirty(&fx, cx, doc));
    assert_eq!(on_disk(&fx, "note.md"), format!("ba{NOTE}").as_bytes());
}

#[gpui::test]
fn the_delay_setting_applies_without_a_restart(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    configure(&fx, cx, |files| files.auto_save_delay_ms = 3_000);
    let doc = open(&fx, cx, "note.md");
    edit(&fx, cx, doc, "x");
    idle(cx, Duration::from_millis(2_999));
    assert!(dirty(&fx, cx, doc));
    idle(cx, Duration::from_millis(1));
    assert!(!dirty(&fx, cx, doc));
}

#[gpui::test]
fn off_never_saves(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    configure(&fx, cx, |files| files.auto_save = AutoSaveMode::Off);
    let doc = open(&fx, cx, "note.md");
    edit(&fx, cx, doc, "x");
    idle(cx, Duration::from_secs(30));
    blur(cx);
    assert!(dirty(&fx, cx, doc));
    assert_eq!(on_disk(&fx, "note.md"), NOTE.as_bytes());
}

#[gpui::test]
fn a_file_changed_on_disk_is_not_overwritten_and_the_notice_is_not_repeated(
    cx: &mut TestAppContext,
) {
    let (fx, cx) = fixture(cx);
    let doc = open(&fx, cx, "note.md");
    edit(&fx, cx, doc, "mine ");
    let external = "changed elsewhere, quite differently\n";
    std::fs::write(fx.dir.path().join("note.md"), external).expect("external write");
    idle(cx, DELAY);
    assert_eq!(on_disk(&fx, "note.md"), external.as_bytes());
    assert!(dirty(&fx, cx, doc));
    let first = notice(&fx, cx).expect("the conflict is announced once");
    assert!(first.contains("changed on disk"), "{first}");

    clear_notice(&fx, cx);
    edit(&fx, cx, doc, "more ");
    idle(cx, DELAY);
    assert_eq!(notice(&fx, cx), None, "not announced on every tick");

    fx.view.update(cx, |view, cx| view.keep_editing(doc, cx));
    edit(&fx, cx, doc, "again ");
    idle(cx, DELAY);
    assert_eq!(
        on_disk(&fx, "note.md"),
        external.as_bytes(),
        "'keep editing' is not permission to overwrite"
    );
    assert!(dirty(&fx, cx, doc));
}

#[gpui::test]
fn a_document_is_left_alone_while_an_input_method_composes(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let doc = open(&fx, cx, "note.md");
    let editor = fx
        .view
        .read_with(cx, |view, _| view.editor(doc).cloned())
        .expect("editor");
    editor.update_in(cx, |view, window, cx| {
        view.replace_and_mark_text_in_range(Some(0..0), "ni", Some(2..2), window, cx);
    });
    idle(cx, DELAY * 5);
    assert!(dirty(&fx, cx, doc), "a composition is never cut in half");
    assert_eq!(on_disk(&fx, "note.md"), NOTE.as_bytes());

    editor.update_in(cx, |view, window, cx| {
        view.replace_text_in_range(None, "你", window, cx);
    });
    idle(cx, DELAY);
    assert!(!dirty(&fx, cx, doc), "saved once the composition ended");
    assert_eq!(on_disk(&fx, "note.md"), format!("你{NOTE}").as_bytes());
}

#[gpui::test]
fn focus_change_mode_saves_when_the_tab_changes_or_the_window_blurs(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    configure(&fx, cx, |files| {
        files.auto_save = AutoSaveMode::OnFocusChange
    });
    let note = open(&fx, cx, "note.md");
    edit(&fx, cx, note, "x");
    idle(cx, Duration::from_secs(30));
    assert!(dirty(&fx, cx, note), "no timer in this mode");

    let other = open(&fx, cx, "other.md");
    assert!(!dirty(&fx, cx, note), "switching tabs saved it");
    assert_eq!(on_disk(&fx, "note.md"), format!("x{NOTE}").as_bytes());

    edit(&fx, cx, other, "y");
    blur(cx);
    assert!(!dirty(&fx, cx, other), "blurring the window saved it");
    assert_eq!(on_disk(&fx, "other.md"), format!("y{OTHER}").as_bytes());
}

#[gpui::test]
fn undo_still_works_after_an_autosave(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let doc = open(&fx, cx, "note.md");
    edit(&fx, cx, doc, "新");
    idle(cx, DELAY);
    assert!(!dirty(&fx, cx, doc));

    cx.simulate_keystrokes("secondary-z");
    assert!(
        dirty(&fx, cx, doc),
        "undoing past the saved revision is dirty"
    );
    idle(cx, DELAY);
    assert!(!dirty(&fx, cx, doc));
    assert_eq!(on_disk(&fx, "note.md"), NOTE.as_bytes());

    cx.simulate_keystrokes("secondary-shift-z");
    idle(cx, DELAY);
    assert_eq!(on_disk(&fx, "note.md"), format!("新{NOTE}").as_bytes());
}

#[gpui::test]
fn quitting_saves_first_and_asks_about_nothing(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let doc = open(&fx, cx, "note.md");
    edit(&fx, cx, doc, "新");
    cx.dispatch_action(Quit);
    cx.run_until_parked();
    assert!(!cx.has_pending_prompt(), "nothing was left to ask about");
    assert_eq!(fx.exits.get(), 1);
    assert_eq!(on_disk(&fx, "note.md"), format!("新{NOTE}").as_bytes());
}

#[gpui::test]
fn quitting_with_autosave_off_still_asks(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    configure(&fx, cx, |files| files.auto_save = AutoSaveMode::Off);
    let doc = open(&fx, cx, "note.md");
    edit(&fx, cx, doc, "新");
    cx.dispatch_action(Quit);
    cx.run_until_parked();
    assert!(cx.has_pending_prompt());
    assert_eq!(fx.exits.get(), 0);
}

#[cfg(unix)]
#[gpui::test]
fn a_failing_save_is_reported_once(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt as _;

    let (fx, cx) = fixture(cx);
    let doc = open(&fx, cx, "note.md");
    let directory = fx.dir.path();
    std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o555)).expect("chmod");
    edit(&fx, cx, doc, "a");
    idle(cx, DELAY);
    let first = notice(&fx, cx);
    clear_notice(&fx, cx);
    edit(&fx, cx, doc, "b");
    idle(cx, DELAY);
    let second = notice(&fx, cx);
    std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o755)).expect("restore");
    if first.is_none() {
        // The account can write anyway (root); there is no failure to report.
        return;
    }
    assert_eq!(second, None, "the same failure is not shown again");
    assert!(dirty(&fx, cx, doc));
    edit(&fx, cx, doc, "c");
    idle(cx, DELAY);
    assert!(
        !dirty(&fx, cx, doc),
        "saved once the folder is writable again"
    );
}

fn compose(
    fx: &Fixture,
    cx: &mut VisualTestContext,
    doc: DocumentId,
) -> Entity<pica_ui::EditorView> {
    let editor = fx
        .view
        .read_with(cx, |view, _| view.editor(doc).cloned())
        .expect("editor");
    editor.update_in(cx, |view, window, cx| {
        view.replace_and_mark_text_in_range(Some(0..0), "ni", Some(2..2), window, cx);
    });
    editor
}

#[gpui::test]
fn closing_a_tab_saves_first_and_only_asks_about_what_could_not_be_saved(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let doc = open(&fx, cx, "note.md");
    edit(&fx, cx, doc, "新");
    fx.view
        .update_in(cx, |view, window, cx| view.close_tab(doc, window, cx));
    cx.run_until_parked();
    assert!(!cx.has_pending_prompt(), "it was saved, so nothing to ask");
    assert_eq!(on_disk(&fx, "note.md"), format!("新{NOTE}").as_bytes());
    assert!(fx.view.read_with(cx, |view, _| view.tabs().is_empty()));
}

#[gpui::test]
fn nothing_is_written_while_a_close_prompt_is_open(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let doc = open(&fx, cx, "note.md");
    let editor = compose(&fx, cx, doc);
    fx.view
        .update_in(cx, |view, window, cx| view.close_tab(doc, window, cx));
    cx.run_until_parked();
    assert!(
        cx.has_pending_prompt(),
        "a composition cannot be saved, so it asks"
    );

    editor.update_in(cx, |view, window, cx| {
        view.replace_text_in_range(None, "你", window, cx);
    });
    idle(cx, DELAY * 3);
    blur(cx);
    assert_eq!(
        on_disk(&fx, "note.md"),
        NOTE.as_bytes(),
        "neither the timer nor the blur from the sheet may write"
    );
    cx.simulate_prompt_answer("Don't Save");
    cx.run_until_parked();
    assert_eq!(
        on_disk(&fx, "note.md"),
        NOTE.as_bytes(),
        "discarded means discarded"
    );
}

#[gpui::test]
fn a_cancelled_prompt_gives_the_document_its_timer_back(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let doc = open(&fx, cx, "note.md");
    let editor = compose(&fx, cx, doc);
    fx.view
        .update_in(cx, |view, window, cx| view.close_tab(doc, window, cx));
    cx.run_until_parked();
    editor.update_in(cx, |view, window, cx| {
        view.replace_text_in_range(None, "你", window, cx);
    });
    cx.simulate_prompt_answer("Cancel");
    cx.run_until_parked();
    idle(cx, DELAY);
    assert_eq!(on_disk(&fx, "note.md"), format!("你{NOTE}").as_bytes());
}

#[gpui::test]
fn a_restored_draft_waits_for_the_next_real_edit(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let recovery = tempfile::tempdir().expect("recovery dir");
    let store = RecoveryStore::new(recovery.path().to_path_buf());
    let draft = {
        let mut session =
            WorkspaceSession::open(fx.dir.path(), WorkspaceConfig::default()).expect("session");
        let path = session.resolve("note.md").expect("resolve");
        let id = session.open_document(&path).expect("open");
        let document = session.document_mut(id).expect("document");
        let edit = TextEdit::insert(BufferOffset::ZERO, "草稿🙂");
        document
            .commit(
                None,
                &Transaction::new(vec![edit]),
                None,
                Timestamp::from_millis(1),
            )
            .expect("commit");
        let draft = RecoveryDraft::capture(&session, id, 1)
            .expect("capture")
            .expect("dirty");
        store.save(&draft).expect("store");
        draft
    };
    fx.view.update_in(cx, |view, window, cx| {
        view.enable_recovery(store, cx);
        view.open_folder(fx.dir.path(), window, cx).expect("reopen");
    });
    cx.run_until_parked();
    assert_eq!(
        fx.view
            .read_with(cx, |view, _| view.recovery_drafts().len()),
        1
    );
    let doc = fx
        .view
        .update_in(cx, |view, window, cx| view.restore_recovery(0, window, cx))
        .expect("restore");
    assert!(dirty(&fx, cx, doc));
    idle(cx, DELAY * 3);
    blur(cx);
    assert!(
        dirty(&fx, cx, doc),
        "a recovered draft is not saved by itself"
    );
    assert_eq!(on_disk(&fx, "note.md"), NOTE.as_bytes());
    assert!(draft.content.starts_with("草稿🙂"));

    edit(&fx, cx, doc, "改");
    idle(cx, DELAY);
    assert!(!dirty(&fx, cx, doc), "the next real edit re-enables it");
    assert_eq!(
        on_disk(&fx, "note.md"),
        format!("改{}", draft.content).as_bytes()
    );
}

#[gpui::test]
fn switching_autosave_on_schedules_documents_that_are_already_dirty(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    configure(&fx, cx, |files| files.auto_save = AutoSaveMode::Off);
    let doc = open(&fx, cx, "note.md");
    edit(&fx, cx, doc, "新");
    idle(cx, DELAY * 3);
    assert!(dirty(&fx, cx, doc));
    configure(&fx, cx, |files| files.auto_save = AutoSaveMode::AfterDelay);
    idle(cx, DELAY);
    assert!(!dirty(&fx, cx, doc));
}
