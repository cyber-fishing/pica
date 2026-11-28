//! Opening a document in stages: begin, load off-thread, finish.

// Tests assert with unwrap and expect on purpose; a failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::atomic::AtomicBool;

use common::{path, workspace, write};
use pica_workspace::{OpenStart, StagedOpen, WorkspaceError};

const NOTE: &str = "# 标题 🙂\r\n\r\n正文 *強調*\r\n";

fn staged(start: OpenStart) -> StagedOpen {
    match start {
        OpenStart::Load(staged) => staged,
        OpenStart::Ready(_) => panic!("expected a file that is not open yet"),
    }
}

#[test]
fn staged_open_builds_the_same_document_as_open_document() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "笔记 🙂.md", NOTE);
    write(ws.root(), "twin.md", NOTE);
    let note = path(&ws, "笔记 🙂.md");
    let twin = path(&ws, "twin.md");
    let staged = staged(ws.begin_open(&note).unwrap());
    assert_eq!(staged.path(), &note);
    assert_eq!(staged.byte_len(), NOTE.len() as u64);
    let loaded = std::thread::spawn(move || staged.load())
        .join()
        .unwrap()
        .unwrap();
    assert!(
        ws.find_open(&note).is_none(),
        "not registered before finish"
    );
    let id = ws.finish_open(loaded).unwrap();
    let twin = ws.open_document(&twin).unwrap();
    let (a, b) = (ws.document(id).unwrap(), ws.document(twin).unwrap());
    assert_eq!(a.to_bytes(), b.to_bytes());
    assert_eq!(a.syntax().root().kind(), b.syntax().root().kind());
    assert!(!a.is_dirty());
}

#[test]
fn an_open_file_is_answered_without_loading() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "a.md", NOTE);
    let a = path(&ws, "a.md");
    let id = ws.open_document(&a).unwrap();
    assert!(matches!(
        ws.begin_open(&a).unwrap(),
        OpenStart::Ready(open) if open == id
    ));
}

#[test]
fn finishing_after_another_open_of_the_same_file_shares_one_document() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "a.md", NOTE);
    let a = path(&ws, "a.md");
    let loaded = staged(ws.begin_open(&a).unwrap()).load().unwrap();
    let first = ws.open_document(&a).unwrap();
    assert_eq!(ws.finish_open(loaded).unwrap(), first);
    assert_eq!(ws.open_documents().count(), 1);
}

#[test]
fn a_cancelled_load_builds_nothing() {
    let (_dir, ws) = workspace();
    write(ws.root(), "a.md", NOTE);
    let a = path(&ws, "a.md");
    let staged = staged(ws.begin_open(&a).unwrap());
    assert!(
        staged
            .load_unless_cancelled(&AtomicBool::new(true))
            .unwrap()
            .is_none()
    );
    assert_eq!(ws.open_documents().count(), 0);
}

#[test]
fn invalid_utf8_fails_the_load_and_registers_nothing() {
    let (_dir, ws) = workspace();
    write(ws.root(), "bad.md", b"\xFF\xFE");
    let bad = path(&ws, "bad.md");
    let staged = staged(ws.begin_open(&bad).unwrap());
    assert!(matches!(staged.load(), Err(WorkspaceError::Decode { .. })));
    assert_eq!(ws.open_documents().count(), 0);
}
