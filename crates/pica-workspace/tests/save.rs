//! Atomic, byte-exact saving.

// Tests assert with unwrap and expect on purpose; a failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::fs;

use common::{path, workspace, write};
use pica_buffer::{BufferOffset, TextEdit, Timestamp, Transaction};
use pica_workspace::{DocumentId, WorkspaceSession};

const ORIGINAL: &[u8] = b"\xEF\xBB\xBF# \xE6\xA0\x87\xE9\xA2\x98 \xF0\x9F\x99\x82\r\nline two \xE6\xAE\xB5\xE8\x90\xBD\r\nthird \xF0\x9F\x8E\x89\r\n";

fn edit_line_two(ws: &mut WorkspaceSession, id: DocumentId) {
    let session = ws.document_mut(id).unwrap();
    let text = session.text().to_string();
    let start = text.find("line two").unwrap();
    let range = BufferOffset::new(start)..BufferOffset::new(start + "line two".len());
    let transaction = Transaction::new(vec![TextEdit::replace(range, "LINE 2 🚀")]);
    session
        .commit(None, &transaction, None, Timestamp::from_millis(0))
        .unwrap();
}

fn entries(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn save_preserves_bytes_outside_the_edit() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "x.md", ORIGINAL);
    let id = ws.open_document(&path(&ws, "x.md")).unwrap();
    edit_line_two(&mut ws, id);
    assert!(ws.document(id).unwrap().is_dirty());
    ws.save_document(id).unwrap();
    assert!(!ws.document(id).unwrap().is_dirty());

    let saved = fs::read(ws.root().join("x.md")).unwrap();
    let mut expected = ORIGINAL.to_vec();
    let start = expected.windows(8).position(|w| w == b"line two").unwrap();
    expected.splice(start..start + 8, "LINE 2 🚀".bytes());
    assert_eq!(saved, expected);
    assert!(saved.starts_with(b"\xEF\xBB\xBF"), "BOM kept");
    assert_eq!(
        saved.iter().filter(|&&b| b == b'\r').count(),
        3,
        "CRLF kept"
    );
    assert_eq!(entries(ws.root()), ["x.md"], "no stray temp files");
}

#[test]
fn unmodified_document_round_trips_exactly() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "x.md", ORIGINAL);
    let id = ws.open_document(&path(&ws, "x.md")).unwrap();
    ws.save_document(id).unwrap();
    assert_eq!(fs::read(ws.root().join("x.md")).unwrap(), ORIGINAL);
}

#[cfg(unix)]
#[test]
fn save_preserves_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let (_dir, mut ws) = workspace();
    write(ws.root(), "x.md", "x\n");
    let file = ws.root().join("x.md");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
    let id = ws.open_document(&path(&ws, "x.md")).unwrap();
    insert_prefix(&mut ws, id);
    ws.save_document(id).unwrap();
    assert_eq!(
        fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o640
    );
}

#[cfg(unix)]
fn insert_prefix(ws: &mut WorkspaceSession, id: DocumentId) {
    let transaction = Transaction::new(vec![TextEdit::insert(BufferOffset::ZERO, "y")]);
    ws.document_mut(id)
        .unwrap()
        .commit(None, &transaction, None, Timestamp::from_millis(0))
        .unwrap();
}

#[cfg(unix)]
#[test]
fn save_through_symlink_updates_target_and_keeps_link() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "real/x.md", "x\n");
    std::os::unix::fs::symlink(ws.root().join("real/x.md"), ws.root().join("link.md")).unwrap();
    let id = ws.open_document(&path(&ws, "link.md")).unwrap();
    insert_prefix(&mut ws, id);
    ws.save_document(id).unwrap();
    assert!(
        fs::symlink_metadata(ws.root().join("link.md"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        fs::read_to_string(ws.root().join("real/x.md")).unwrap(),
        "yx\n"
    );
    assert_eq!(entries(&ws.root().join("real")), ["x.md"]);
}

#[cfg(unix)]
#[test]
fn failed_save_leaves_original_and_no_temp_file() {
    use std::os::unix::fs::PermissionsExt;
    let (_dir, mut ws) = workspace();
    write(ws.root(), "sub/x.md", "x\n");
    let id = ws.open_document(&path(&ws, "sub/x.md")).unwrap();
    insert_prefix(&mut ws, id);
    let sub = ws.root().join("sub");
    fs::set_permissions(&sub, fs::Permissions::from_mode(0o500)).unwrap();
    let result = ws.save_document(id);
    fs::set_permissions(&sub, fs::Permissions::from_mode(0o755)).unwrap();
    if result.is_ok() {
        return; // Running as a user who ignores directory permissions.
    }
    assert!(ws.document(id).unwrap().is_dirty());
    assert_eq!(fs::read_to_string(sub.join("x.md")).unwrap(), "x\n");
    assert_eq!(entries(&sub), ["x.md"]);
}

#[test]
fn save_as_preserves_the_original_and_retargets_the_same_session() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "x.md", ORIGINAL);
    let id = ws.open_document(&path(&ws, "x.md")).unwrap();
    let pane = ws.document_mut(id).unwrap().attach_pane();
    edit_line_two(&mut ws, id);
    let destination = path(&ws, "copy/中文🙂.md");
    ws.save_document_as(id, &destination).unwrap();

    assert_eq!(fs::read(ws.root().join("x.md")).unwrap(), ORIGINAL);
    assert_eq!(ws.document_path(id), Some(&destination));
    assert!(!ws.document(id).unwrap().is_dirty());
    assert!(ws.document(id).unwrap().pane(pane).is_some());
    let saved = fs::read(ws.root().join("copy/中文🙂.md")).unwrap();
    assert!(saved.starts_with(b"\xEF\xBB\xBF"));
    assert!(
        saved
            .windows("LINE 2 🚀".len())
            .any(|window| window == "LINE 2 🚀".as_bytes())
    );
    assert_eq!(saved.iter().filter(|&&byte| byte == b'\r').count(), 3);

    ws.document_mut(id).unwrap().undo(None).unwrap();
    assert!(ws.document(id).unwrap().is_dirty());
    assert_eq!(fs::read(ws.root().join("x.md")).unwrap(), ORIGINAL);
}

#[test]
fn explicit_disk_reload_discards_dirty_memory_without_writing() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "x.md", ORIGINAL);
    let id = ws.open_document(&path(&ws, "x.md")).unwrap();
    edit_line_two(&mut ws, id);
    let edited = ws.document(id).unwrap().to_bytes();
    let external = "external\r\n中文🙂\r\n";
    write(ws.root(), "x.md", external.as_bytes());

    let fresh = ws.reload_document_from_disk(id).unwrap();
    assert_ne!(fresh, id);
    assert!(ws.document(id).is_none());
    assert!(!ws.document(fresh).unwrap().is_dirty());
    assert_eq!(ws.document(fresh).unwrap().text().to_string(), external);
    assert_eq!(
        fs::read(ws.root().join("x.md")).unwrap(),
        external.as_bytes()
    );
    assert_ne!(edited, fs::read(ws.root().join("x.md")).unwrap());
}
