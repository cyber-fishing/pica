//! Disk fingerprints: reconciling open documents with outside changes and
//! refusing to overwrite them.

// Tests assert with unwrap and expect on purpose; a failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::fs;
use std::time::{Duration, SystemTime};

use common::{path, workspace, write};
use pica_buffer::{BufferOffset, LineEnding, SelectionSet, TextEdit, Timestamp, Transaction};
use pica_workspace::{DiskState, DocumentId, WorkspaceError, WorkspaceSession};

fn type_at_start(ws: &mut WorkspaceSession, id: DocumentId, text: &str) {
    let transaction = Transaction::new(vec![TextEdit::insert(BufferOffset::ZERO, text)]);
    ws.document_mut(id)
        .unwrap()
        .commit(None, &transaction, None, Timestamp::from_millis(0))
        .unwrap();
}

fn set_modified(root: &std::path::Path, name: &str, at: SystemTime) {
    let file = fs::OpenOptions::new()
        .write(true)
        .open(root.join(name))
        .unwrap();
    file.set_modified(at).unwrap();
}

#[test]
fn an_external_edit_reloads_a_clean_document_in_place() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "a.md", "old\n");
    let id = ws.open_document(&path(&ws, "a.md")).unwrap();
    assert_eq!(ws.reconcile_with_disk(id).unwrap(), DiskState::Unchanged);

    write(ws.root(), "a.md", "新内容 🙂\n");
    assert_eq!(ws.reconcile_with_disk(id).unwrap(), DiskState::Reloaded(id));
    assert_eq!(ws.document(id).unwrap().text().to_string(), "新内容 🙂\n");
    assert!(!ws.document(id).unwrap().is_dirty());
    assert_eq!(ws.document_path(id).unwrap().as_str(), "a.md");
    assert_eq!(ws.find_open(&path(&ws, "a.md")), Some(id));
    assert_eq!(ws.reconcile_with_disk(id).unwrap(), DiskState::Unchanged);

    ws.document_mut(id).unwrap().undo(None).unwrap();
    assert_eq!(ws.document(id).unwrap().text().to_string(), "old\n");
    assert!(ws.document(id).unwrap().is_dirty());
    ws.document_mut(id).unwrap().redo(None).unwrap();
    assert_eq!(ws.document(id).unwrap().text().to_string(), "新内容 🙂\n");
    assert!(!ws.document(id).unwrap().is_dirty());
}

#[test]
fn touching_without_changing_the_content_is_unchanged_and_keeps_the_document() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "a.md", "same\n");
    let id = ws.open_document(&path(&ws, "a.md")).unwrap();
    set_modified(
        ws.root(),
        "a.md",
        SystemTime::now() + Duration::from_secs(3600),
    );
    assert_eq!(ws.reconcile_with_disk(id).unwrap(), DiskState::Unchanged);
    assert!(ws.document(id).is_some(), "same id, same session");
    // The fingerprint was refreshed: the next check is a pure stat.
    assert_eq!(ws.reconcile_with_disk(id).unwrap(), DiskState::Unchanged);
    type_at_start(&mut ws, id, "x");
    ws.save_document(id).unwrap();
}

#[test]
fn identical_length_and_mtime_are_trusted_without_reading() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "a.md", "aaaa\n");
    let id = ws.open_document(&path(&ws, "a.md")).unwrap();
    let modified = fs::metadata(ws.root().join("a.md"))
        .unwrap()
        .modified()
        .unwrap();
    write(ws.root(), "a.md", "bbbb\n");
    set_modified(ws.root(), "a.md", modified);
    assert_eq!(ws.reconcile_with_disk(id).unwrap(), DiskState::Unchanged);
}

#[test]
fn a_dirty_document_diverges_and_save_refuses_to_clobber() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "a.md", "mine\n");
    let id = ws.open_document(&path(&ws, "a.md")).unwrap();
    type_at_start(&mut ws, id, "typed ");
    write(ws.root(), "a.md", "theirs, longer than before\n");

    assert_eq!(ws.reconcile_with_disk(id).unwrap(), DiskState::Diverged);
    assert_eq!(
        ws.document(id).unwrap().text().to_string(),
        "typed mine\n",
        "nothing changed"
    );
    assert!(matches!(
        ws.save_document(id),
        Err(WorkspaceError::DiskChanged { .. })
    ));
    assert_eq!(
        fs::read_to_string(ws.root().join("a.md")).unwrap(),
        "theirs, longer than before\n"
    );
    assert!(ws.document(id).unwrap().is_dirty());
}

#[test]
fn a_clean_document_with_panes_reloads_and_maps_all_selections() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "a.md", "one\n");
    let id = ws.open_document(&path(&ws, "a.md")).unwrap();
    let first = ws.document_mut(id).unwrap().attach_pane();
    ws.document_mut(id)
        .unwrap()
        .pane_mut(first)
        .unwrap()
        .set_selections(SelectionSet::caret(BufferOffset::new(4)));
    let second = ws
        .document_mut(id)
        .unwrap()
        .attach_pane_from(first)
        .unwrap();
    write(ws.root(), "a.md", "two two\n");

    assert_eq!(ws.reconcile_with_disk(id).unwrap(), DiskState::Reloaded(id));
    let document = ws.document(id).unwrap();
    assert_eq!(document.text().to_string(), "two two\n");
    for pane in [first, second] {
        let pane = document.pane(pane).expect("the pane stays attached");
        assert_eq!(pane.selections().primary().head, BufferOffset::new(8));
        pane.selections().check(document.text()).unwrap();
    }
}

#[test]
fn save_refuses_after_an_outside_change_even_without_reconciling() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "a.md", "one\n");
    let id = ws.open_document(&path(&ws, "a.md")).unwrap();
    type_at_start(&mut ws, id, "x");
    write(ws.root(), "a.md", "outside edit\n");
    assert!(matches!(
        ws.save_document(id),
        Err(WorkspaceError::DiskChanged { .. })
    ));
    assert_eq!(
        fs::read_to_string(ws.root().join("a.md")).unwrap(),
        "outside edit\n"
    );
}

#[test]
fn save_refuses_when_the_file_is_gone_and_reconcile_reports_not_found() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "a.md", "one\n");
    let id = ws.open_document(&path(&ws, "a.md")).unwrap();
    type_at_start(&mut ws, id, "x");
    fs::remove_file(ws.root().join("a.md")).unwrap();
    assert!(matches!(
        ws.reconcile_with_disk(id),
        Err(WorkspaceError::NotFound { .. })
    ));
    assert!(matches!(
        ws.save_document(id),
        Err(WorkspaceError::DiskChanged { .. })
    ));
    assert!(!ws.root().join("a.md").exists(), "nothing was written");
}

#[test]
fn a_successful_save_refreshes_the_fingerprint() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "a.md", "one\n");
    let id = ws.open_document(&path(&ws, "a.md")).unwrap();
    type_at_start(&mut ws, id, "1");
    ws.save_document(id).unwrap();
    assert_eq!(ws.reconcile_with_disk(id).unwrap(), DiskState::Unchanged);
    type_at_start(&mut ws, id, "2");
    ws.save_document(id).unwrap();
    assert_eq!(
        fs::read_to_string(ws.root().join("a.md")).unwrap(),
        "21one\n"
    );
    assert_eq!(ws.reconcile_with_disk(id).unwrap(), DiskState::Unchanged);
}

#[test]
fn a_reloaded_crlf_bom_file_keeps_its_metadata() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "a.md", b"\xEF\xBB\xBFa\r\nb\r\n");
    let id = ws.open_document(&path(&ws, "a.md")).unwrap();
    let outside = b"\xEF\xBB\xBF\xE4\xBD\xA0\r\n\xF0\x9F\x99\x82 d\r\n".as_slice();
    write(ws.root(), "a.md", outside);
    assert_eq!(ws.reconcile_with_disk(id).unwrap(), DiskState::Reloaded(id));
    let document = ws.document(id).unwrap();
    assert_eq!(document.metadata().line_ending, LineEnding::Crlf);
    assert_eq!(document.to_bytes(), outside, "BOM and CRLF survive");
}
