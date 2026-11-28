//! Native file-watcher wiring in the workbench: external creates, renames and
//! deletes reach the Files panel without reactivating the window, and a dirty
//! document is never overwritten by an external edit.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "clippy's allow-*-in-tests covers `#[cfg(test)]` modules, not integration test crates"
)]

use std::time::{Duration, Instant};

use gpui::{AppContext as _, Entity, TestAppContext, VisualTestContext, px, size};
use pica_buffer::{BufferOffset, TextEdit, Timestamp, Transaction};
use pica_ui::{Theme, WorkbenchView};
use pica_workspace::DocumentId;

const DEADLINE: Duration = Duration::from_secs(10);

struct Fixture {
    dir: tempfile::TempDir,
    view: Entity<WorkbenchView>,
}

fn fixture(cx: &mut TestAppContext) -> (Fixture, &mut VisualTestContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::create_dir_all(dir.path().join("notes")).expect("dir");
    std::fs::write(dir.path().join("a.md"), "# Alpha\n").expect("a");
    std::fs::write(dir.path().join("notes/b.md"), "# Beta\n").expect("b");
    cx.update(|cx| {
        Theme::light().install(cx);
        pica_ui::components::init(cx);
        // Autosave would write the dirty-document test's edit to disk.
        let manager = pica_ui::SettingsManager::ensure(cx);
        manager.update(cx, |manager, cx| {
            let mut settings = manager.settings().clone();
            settings.files.auto_save = pica_settings::AutoSaveMode::Off;
            manager.save(settings, cx).expect("valid settings");
        });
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

fn files_names(fx: &Fixture, cx: &mut VisualTestContext) -> Vec<String> {
    let files = fx
        .view
        .read_with(cx, |v, _| v.files().cloned())
        .expect("files");
    files.read_with(cx, |f, _| {
        f.rows().iter().map(|r| r.entry.name.clone()).collect()
    })
}

/// Polls native events the way the window's timer does, without activating
/// the window, until `done` holds.
fn poll_until(
    fx: &Fixture,
    cx: &mut VisualTestContext,
    what: &str,
    done: impl Fn(&Fixture, &mut VisualTestContext) -> bool,
) {
    let deadline = Instant::now() + DEADLINE;
    loop {
        fx.view.update_in(cx, |view, window, cx| {
            view.poll_file_events(window, cx);
        });
        cx.run_until_parked();
        if done(fx, cx) {
            return;
        }
        assert!(Instant::now() < deadline, "native events did not {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn row_index(fx: &Fixture, cx: &mut VisualTestContext, name: &str) -> usize {
    let files = fx
        .view
        .read_with(cx, |v, _| v.files().cloned())
        .expect("files");
    files
        .read_with(cx, |f, _| {
            f.rows().iter().position(|r| r.entry.name == name)
        })
        .expect("row")
}

#[gpui::test]
fn pdfs_created_renamed_and_removed_in_an_expanded_folder_update_the_tree(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let notes = row_index(&fx, cx, "notes");
    let files = fx
        .view
        .read_with(cx, |v, _| v.files().cloned())
        .expect("files");
    files.update(cx, |f, cx| f.click_row(notes, cx));
    cx.run_until_parked();
    assert!(files_names(&fx, cx).contains(&"b.md".to_owned()));

    let created = fx.dir.path().join("notes/课件 🙂.PDF");
    std::fs::write(&created, b"%PDF-1.4 test").expect("external pdf");
    poll_until(&fx, cx, "list the new pdf", |fx, cx| {
        files_names(fx, cx).contains(&"课件 🙂.PDF".to_owned())
    });
    let model = fx
        .view
        .read_with(cx, |v, _| v.model().cloned())
        .expect("model");
    let notes_dir = model.read_with(cx, |m, _| m.session().resolve("notes").expect("notes"));
    assert!(files.read_with(cx, |f, _| f.is_expanded(&notes_dir)));

    let renamed = fx.dir.path().join("notes/改名 文件.pdf");
    std::fs::rename(&created, &renamed).expect("external rename");
    poll_until(&fx, cx, "list the renamed pdf", |fx, cx| {
        let names = files_names(fx, cx);
        names.contains(&"改名 文件.pdf".to_owned()) && !names.contains(&"课件 🙂.PDF".to_owned())
    });

    std::fs::remove_file(&renamed).expect("external delete");
    poll_until(&fx, cx, "drop the removed pdf", |fx, cx| {
        !files_names(fx, cx).contains(&"改名 文件.pdf".to_owned())
    });
    assert!(files_names(&fx, cx).contains(&"b.md".to_owned()));
}

#[gpui::test]
fn an_external_edit_never_overwrites_a_dirty_document(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    let doc = open_doc(&fx, cx, "a.md");
    let model = fx
        .view
        .read_with(cx, |v, _| v.model().cloned())
        .expect("model");
    let local = "未保存🙂\n";
    model.update(cx, |m, cx| {
        m.update_document(doc, cx, |d| {
            let tx = Transaction::new(vec![TextEdit::insert(BufferOffset::ZERO, local)]);
            d.commit(None, &tx, None, Timestamp::from_millis(1))
                .expect("local edit");
        });
    });
    cx.run_until_parked();

    std::fs::write(fx.dir.path().join("a.md"), "外部版本🚀\n").expect("external edit");
    poll_until(&fx, cx, "report the conflict", |fx, cx| {
        fx.view.read_with(cx, |v, _| v.has_disk_conflict(doc))
    });
    let text = model.read_with(cx, |m, _| m.document(doc).unwrap().text().to_string());
    assert!(
        text.starts_with(local),
        "dirty buffer was overwritten: {text:?}"
    );
    assert!(model.read_with(cx, |m, _| m.document(doc).unwrap().is_dirty()));
}

fn open_doc(fx: &Fixture, cx: &mut VisualTestContext, name: &str) -> DocumentId {
    let index = row_index(fx, cx, name);
    let files = fx
        .view
        .read_with(cx, |v, _| v.files().cloned())
        .expect("files");
    files.update(cx, |f, cx| f.click_row(index, cx));
    cx.run_until_parked();
    fx.view
        .read_with(cx, |v, _| v.active_document())
        .expect("active document")
}
