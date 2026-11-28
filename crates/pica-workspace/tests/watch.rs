//! Native watcher integration. Event assertions use a deadline rather than a
//! fixed sleep because inotify, FSEvents and ReadDirectoryChangesW have
//! different delivery latencies.

// Tests assert with unwrap and expect on purpose; a failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::fs;
use std::time::{Duration, Instant};

use common::{path, workspace, write};
use pica_buffer::{BufferOffset, TextEdit, Timestamp, Transaction};
use pica_workspace::{DiskState, WorkspaceSession};

const TIMEOUT: Duration = Duration::from_secs(10);

fn wait_for_change(session: &mut WorkspaceSession) {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let update = session.poll_file_events();
        assert!(update.degraded.is_none(), "watcher degraded: {update:?}");
        if !update.changes.is_none() {
            return;
        }
        assert!(Instant::now() < deadline, "no native file event arrived");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn native_events_observe_external_edits_and_tree_operations() {
    let (_dir, mut session) = workspace();
    write(session.root(), "a.md", "old\n");
    let id = session.open_document(&path(&session, "a.md")).unwrap();
    fs::write(session.root().join("a.md"), "外部🙂\r\n新正文\r\n").unwrap();
    wait_for_change(&mut session);
    assert_eq!(
        session.reconcile_with_disk(id).unwrap(),
        DiskState::Reloaded(id)
    );
    assert_eq!(
        session.document(id).unwrap().text().to_string(),
        "外部🙂\r\n新正文\r\n"
    );

    write(session.root(), "目录/新文件.md", "created\n");
    wait_for_change(&mut session);
    let directory = path(&session, "目录");
    assert!(
        session
            .list_dir(Some(&directory))
            .unwrap()
            .iter()
            .any(|entry| entry.name == "新文件.md")
    );

    fs::rename(
        session.root().join("目录/新文件.md"),
        session.root().join("目录/改名🚀.md"),
    )
    .unwrap();
    wait_for_change(&mut session);
    let names: Vec<_> = session
        .list_dir(Some(&directory))
        .unwrap()
        .into_iter()
        .map(|entry| entry.name)
        .collect();
    assert_eq!(names, ["改名🚀.md"]);

    fs::remove_file(session.root().join("目录/改名🚀.md")).unwrap();
    wait_for_change(&mut session);
    assert!(session.list_dir(Some(&directory)).unwrap().is_empty());
}

#[test]
fn atomic_save_events_never_reload_the_document_they_just_saved() {
    let (_dir, mut session) = workspace();
    write(session.root(), "a.md", "old\n");
    let id = session.open_document(&path(&session, "a.md")).unwrap();
    let transaction = Transaction::new(vec![TextEdit::insert(BufferOffset::ZERO, "自己保存🙂\n")]);
    session
        .document_mut(id)
        .unwrap()
        .commit(None, &transaction, None, Timestamp::from_millis(1))
        .unwrap();
    session.save_document(id).unwrap();
    let revision = session.document(id).unwrap().revision();
    let saved = session.document(id).unwrap().text().to_string();

    let deadline = Instant::now() + TIMEOUT;
    let mut observed = false;
    let mut last_change = None;
    loop {
        let update = session.poll_file_events();
        assert!(update.degraded.is_none(), "watcher degraded: {update:?}");
        if !update.changes.is_none() {
            observed = true;
            last_change = Some(Instant::now());
            assert_eq!(
                session.reconcile_with_disk(id).unwrap(),
                DiskState::Unchanged,
                "an own-save echo must not create a reload transaction"
            );
            assert_eq!(session.document(id).unwrap().revision(), revision);
            assert_eq!(session.document(id).unwrap().text().to_string(), saved);
            assert!(!session.document(id).unwrap().is_dirty());
        }
        if last_change.is_some_and(|last| last.elapsed() >= Duration::from_millis(300)) {
            break;
        }
        assert!(Instant::now() < deadline, "no own-save file event arrived");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(observed);
}
