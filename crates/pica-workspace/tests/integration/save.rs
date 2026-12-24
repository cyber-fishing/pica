//! Atomic, byte-exact saving.

// Tests assert with unwrap and expect on purpose; a failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;

use crate::common::{path, workspace, write};
use pica_buffer::{BufferOffset, TextEdit, Timestamp, Transaction};
use pica_workspace::{DocumentId, WorkspaceError, WorkspaceSession};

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
    assert_eq!(fresh, id);
    assert!(!ws.document(id).unwrap().is_dirty());
    assert_eq!(ws.document(id).unwrap().text().to_string(), external);
    assert_eq!(
        fs::read(ws.root().join("x.md")).unwrap(),
        external.as_bytes()
    );
    assert_ne!(edited, fs::read(ws.root().join("x.md")).unwrap());
}

#[test]
fn guarded_disk_reload_is_one_undoable_transaction_on_the_same_session() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "x.md", ORIGINAL);
    let id = ws.open_document(&path(&ws, "x.md")).unwrap();
    let pane = ws.document_mut(id).unwrap().attach_pane();
    edit_line_two(&mut ws, id);
    let edited = ws.document(id).unwrap().text().to_string();
    let external = "external\r\n中文🙂\r\n";
    write(ws.root(), "x.md", external);
    let expected = ws.disk_base(id).unwrap();
    assert!(expected.same_content(external.as_bytes()));

    let fresh = ws
        .reload_document_from_disk_if_matches(id, expected)
        .unwrap();
    assert_eq!(fresh, id);
    assert_eq!(ws.document(id).unwrap().text().to_string(), external);
    assert!(!ws.document(id).unwrap().is_dirty());
    assert!(ws.document(id).unwrap().pane(pane).is_some());
    let reloaded_revision = ws.document(id).unwrap().revision();
    assert_eq!(ws.document(id).unwrap().saved_revision(), reloaded_revision);
    assert_eq!(
        fs::read(ws.root().join("x.md")).unwrap(),
        external.as_bytes(),
        "reload never writes"
    );

    ws.document_mut(id).unwrap().undo(None).unwrap();
    assert_eq!(ws.document(id).unwrap().text().to_string(), edited);
    assert!(ws.document(id).unwrap().is_dirty());
    assert_eq!(ws.document(id).unwrap().saved_revision(), reloaded_revision);
    assert!(ws.document(id).unwrap().pane(pane).is_some());
}

#[test]
fn guarded_disk_reload_rejects_same_length_changes_during_confirmation() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "x.md", ORIGINAL);
    let id = ws.open_document(&path(&ws, "x.md")).unwrap();
    edit_line_two(&mut ws, id);
    let edited = ws.document(id).unwrap().text().to_string();
    let revision = ws.document(id).unwrap().revision();
    let saved_revision = ws.document(id).unwrap().saved_revision();
    let confirmed = "external\r\n中文🙂\r\n";
    let changed = "external\r\n中文🙃\r\n";
    assert_eq!(confirmed.len(), changed.len(), "same-length external edit");
    write(ws.root(), "x.md", confirmed);
    let expected = ws.disk_base(id).unwrap();

    write(ws.root(), "x.md", changed);
    assert!(!expected.same_content(changed.as_bytes()));
    assert!(matches!(
        ws.reload_document_from_disk_if_matches(id, expected),
        Err(WorkspaceError::DiskChanged { .. })
    ));

    let document = ws.document(id).unwrap();
    assert_eq!(document.text().to_string(), edited);
    assert_eq!(document.revision(), revision);
    assert_eq!(document.saved_revision(), saved_revision);
    assert!(document.is_dirty());
    assert_eq!(ws.document_path(id).unwrap().as_str(), "x.md");
    assert_eq!(
        fs::read(ws.root().join("x.md")).unwrap(),
        changed.as_bytes(),
        "a rejected reload never writes"
    );
}

/// Opens `x.md` (CRLF, CJK, emoji), leaves an unsaved edit and returns the
/// edited text.
#[cfg(unix)]
fn open_dirty(ws: &mut WorkspaceSession, name: &str) -> (DocumentId, String) {
    write(ws.root(), name, ORIGINAL);
    let id = ws.open_document(&path(ws, name)).unwrap();
    edit_line_two(ws, id);
    (id, ws.document(id).unwrap().text().to_string())
}

/// A refused Load Disk left the document, its unsaved text and the registry
/// exactly as they were.
#[cfg(unix)]
fn assert_untouched(ws: &WorkspaceSession, id: DocumentId, edited: &str) {
    let document = ws.document(id).expect("the original session is still open");
    assert!(document.is_dirty());
    assert_eq!(document.text().to_string(), edited);
    let open: Vec<DocumentId> = ws.open_documents().map(|(open, _)| open).collect();
    assert_eq!(open, [id], "no document was inserted or removed");
}

#[cfg(unix)]
#[test]
fn disk_reload_refuses_a_file_replaced_by_a_link_leaving_the_workspace() {
    let (_dir, mut ws) = workspace();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("secret.md"), "TOP SECRET 机密🙂\r\n").unwrap();
    let (id, edited) = open_dirty(&mut ws, "x.md");
    fs::remove_file(ws.root().join("x.md")).unwrap();
    std::os::unix::fs::symlink(outside.path().join("secret.md"), ws.root().join("x.md")).unwrap();

    assert!(matches!(
        ws.reload_document_from_disk(id),
        Err(WorkspaceError::OutsideWorkspace { .. })
    ));
    assert_untouched(&ws, id, &edited);
    assert!(matches!(
        ws.reconcile_with_disk(id),
        Err(WorkspaceError::OutsideWorkspace { .. })
    ));
    assert_untouched(&ws, id, &edited);
}

#[cfg(unix)]
#[test]
fn disk_reload_refuses_a_directory_replaced_by_a_link_leaving_the_workspace() {
    let (_dir, mut ws) = workspace();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("x.md"), "TOP SECRET 机密🙂\n").unwrap();
    let (id, edited) = open_dirty(&mut ws, "sub/x.md");
    fs::remove_dir_all(ws.root().join("sub")).unwrap();
    std::os::unix::fs::symlink(outside.path(), ws.root().join("sub")).unwrap();

    assert!(matches!(
        ws.reload_document_from_disk(id),
        Err(WorkspaceError::OutsideWorkspace { .. })
    ));
    assert_untouched(&ws, id, &edited);
}

#[cfg(unix)]
#[test]
fn disk_reload_refuses_a_file_replaced_by_a_directory() {
    let (_dir, mut ws) = workspace();
    let (id, edited) = open_dirty(&mut ws, "x.md");
    fs::remove_file(ws.root().join("x.md")).unwrap();
    fs::create_dir(ws.root().join("x.md")).unwrap();

    assert!(matches!(
        ws.reload_document_from_disk(id),
        Err(WorkspaceError::NotAFile { .. })
    ));
    assert_untouched(&ws, id, &edited);
    assert!(matches!(
        ws.reconcile_with_disk(id),
        Err(WorkspaceError::NotAFile { .. })
    ));
    assert!(matches!(
        ws.save_document(id),
        Err(WorkspaceError::NotAFile { .. })
    ));
    assert_untouched(&ws, id, &edited);
    assert!(ws.root().join("x.md").is_dir(), "nothing was written");
}

/// A socket cannot even be opened for reading, so `NotAFile` (rather than an
/// I/O error) shows the entry is refused before it is opened, the check that
/// also keeps a FIFO from blocking the read.
#[cfg(unix)]
#[test]
fn disk_reload_refuses_a_file_replaced_by_a_special_file() {
    let (_dir, mut ws) = workspace();
    let (id, edited) = open_dirty(&mut ws, "x.md");
    fs::remove_file(ws.root().join("x.md")).unwrap();
    let _socket = std::os::unix::net::UnixListener::bind(ws.root().join("x.md")).unwrap();

    assert!(matches!(
        ws.reload_document_from_disk(id),
        Err(WorkspaceError::NotAFile { .. })
    ));
    assert_untouched(&ws, id, &edited);
    assert!(matches!(
        ws.reconcile_with_disk(id),
        Err(WorkspaceError::NotAFile { .. })
    ));
    assert_untouched(&ws, id, &edited);
}

#[cfg(unix)]
#[test]
fn disk_reload_follows_a_link_that_stays_inside_the_workspace() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "real/x.md", ORIGINAL);
    std::os::unix::fs::symlink(ws.root().join("real/x.md"), ws.root().join("link.md")).unwrap();
    let id = ws.open_document(&path(&ws, "link.md")).unwrap();
    edit_line_two(&mut ws, id);
    let external = "外部\r\n🙂 emoji\r\n";
    write(ws.root(), "real/x.md", external);

    let fresh = ws.reload_document_from_disk(id).unwrap();
    assert_eq!(fresh, id);
    assert_eq!(ws.document(id).unwrap().text().to_string(), external);
    assert!(!ws.document(id).unwrap().is_dirty());
    assert_eq!(ws.document_path(id).unwrap().as_str(), "link.md");
    assert!(
        fs::symlink_metadata(ws.root().join("link.md"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
}

#[test]
fn a_snapshot_save_marks_only_the_written_revision_saved() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "x.md", ORIGINAL);
    let id = ws.open_document(&path(&ws, "x.md")).unwrap();
    edit_line_two(&mut ws, id);
    let plan = ws.begin_save(id).unwrap();
    let written = plan.revision();
    let expected_bytes = ws.document(id).unwrap().to_bytes();

    // An edit made while the plan is being written elsewhere.
    let transaction = Transaction::new(vec![TextEdit::insert(BufferOffset::ZERO, "late ")]);
    ws.document_mut(id)
        .unwrap()
        .commit(None, &transaction, None, Timestamp::from_millis(1))
        .unwrap();

    let receipt = std::thread::spawn(move || plan.write())
        .join()
        .unwrap()
        .unwrap();
    assert_eq!(receipt.revision(), written);
    ws.finish_save(receipt).unwrap();

    assert_eq!(fs::read(ws.root().join("x.md")).unwrap(), expected_bytes);
    let session = ws.document(id).unwrap();
    assert!(session.is_dirty(), "the late edit was not written");
    assert_eq!(session.saved_revision(), written);

    // The follow-up save accepts the fingerprint the first one recorded.
    ws.save_document(id).unwrap();
    assert!(!ws.document(id).unwrap().is_dirty());
    assert!(
        fs::read(ws.root().join("x.md"))
            .unwrap()
            .starts_with(b"\xEF\xBB\xBFlate ")
    );
}

#[test]
fn a_snapshot_write_refuses_a_file_changed_after_the_snapshot() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "笔记 🙂.md", "old\n");
    let id = ws.open_document(&path(&ws, "笔记 🙂.md")).unwrap();
    let transaction = Transaction::new(vec![TextEdit::insert(BufferOffset::ZERO, "new ")]);
    ws.document_mut(id)
        .unwrap()
        .commit(None, &transaction, None, Timestamp::from_millis(0))
        .unwrap();
    let plan = ws.begin_save(id).unwrap();
    write(ws.root(), "笔记 🙂.md", "someone else, longer\n");
    assert!(matches!(
        plan.write(),
        Err(WorkspaceError::DiskChanged { .. })
    ));
    assert_eq!(
        fs::read_to_string(ws.root().join("笔记 🙂.md")).unwrap(),
        "someone else, longer\n"
    );
    assert!(ws.document(id).unwrap().is_dirty());
}

fn type_first(ws: &mut WorkspaceSession, id: DocumentId, text: &str) {
    let transaction = Transaction::new(vec![TextEdit::insert(BufferOffset::ZERO, text)]);
    ws.document_mut(id)
        .unwrap()
        .commit(None, &transaction, None, Timestamp::from_millis(0))
        .unwrap();
}

#[test]
fn other_writers_refuse_while_a_save_is_in_flight() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "笔记 🙂.md", "old\n");
    let id = ws.open_document(&path(&ws, "笔记 🙂.md")).unwrap();
    type_first(&mut ws, id, "new ");
    let plan = ws.begin_save(id).unwrap();
    assert!(ws.is_saving(id));

    // An MCP-style synchronous save, a second plan, Save As and a rename.
    for result in [ws.save_document(id), ws.begin_save(id).map(|_| ())] {
        assert!(matches!(result, Err(WorkspaceError::SaveInProgress { .. })));
    }
    assert!(matches!(
        ws.save_document_as(id, &path(&ws, "副本.md")),
        Err(WorkspaceError::SaveInProgress { .. })
    ));
    assert!(matches!(
        ws.rename(&path(&ws, "笔记 🙂.md"), &path(&ws, "改名.md")),
        Err(WorkspaceError::SaveInProgress { .. })
    ));
    assert!(ws.root().join("笔记 🙂.md").exists());
    assert!(!ws.root().join("副本.md").exists());
    assert!(!ws.root().join("改名.md").exists());

    let receipt = plan.write().unwrap();
    assert_eq!(
        ws.finish_save(receipt).unwrap(),
        pica_workspace::SaveOutcome::Saved
    );
    assert!(!ws.is_saving(id));
    ws.rename(&path(&ws, "笔记 🙂.md"), &path(&ws, "改名.md"))
        .unwrap();
    assert_eq!(
        fs::read_to_string(ws.root().join("改名.md")).unwrap(),
        "new old\n"
    );
}

#[test]
fn a_folder_rename_refuses_while_a_document_inside_is_saving() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "目录/a.md", "a\n");
    let id = ws.open_document(&path(&ws, "目录/a.md")).unwrap();
    type_first(&mut ws, id, "x");
    let plan = ws.begin_save(id).unwrap();
    assert!(matches!(
        ws.check_rename(&path(&ws, "目录"), &path(&ws, "其他")),
        Err(WorkspaceError::SaveInProgress { .. })
    ));
    ws.cancel_save(id);
    drop(plan);
    ws.check_rename(&path(&ws, "目录"), &path(&ws, "其他"))
        .unwrap();
}

#[test]
fn a_failed_write_is_cancelled_so_later_saves_work() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "x.md", "old\n");
    let id = ws.open_document(&path(&ws, "x.md")).unwrap();
    type_first(&mut ws, id, "new ");
    write(ws.root(), "x.md", "someone else, longer\n");
    assert!(matches!(
        ws.save_document(id),
        Err(WorkspaceError::DiskChanged { .. })
    ));
    assert!(!ws.is_saving(id), "a failed save releases the document");
}

#[test]
fn a_write_for_a_reloaded_document_is_superseded_not_recorded() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "x.md", "old\n");
    let id = ws.open_document(&path(&ws, "x.md")).unwrap();
    type_first(&mut ws, id, "new ");
    let plan = ws.begin_save(id).unwrap();
    let receipt = plan.write().unwrap();
    // The user discards their buffer for the disk version before it lands.
    ws.reload_document_from_disk(id).unwrap();
    assert_eq!(
        ws.finish_save(receipt).unwrap(),
        pica_workspace::SaveOutcome::Superseded
    );
    assert!(!ws.is_saving(id));
}

#[test]
fn followup_save_coalesces_requests_and_only_writes_the_last_requested_revision() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "x.md", ORIGINAL);
    let id = ws.open_document(&path(&ws, "x.md")).unwrap();
    edit_line_two(&mut ws, id);
    let first = ws.request_save(id).unwrap().unwrap();
    let write_more = |ws: &mut WorkspaceSession, value: &str| {
        ws.document_mut(id)
            .unwrap()
            .commit(
                None,
                &Transaction::new(vec![TextEdit::insert(BufferOffset::ZERO, value)]),
                None,
                Timestamp::from_millis(4),
            )
            .unwrap();
    };
    for prefix in ["B ", "C "] {
        write_more(&mut ws, prefix);
        assert!(ws.request_save(id).unwrap().is_none());
    }
    let queued = ws.document(id).unwrap().to_bytes();
    write_more(&mut ws, "unsaved ");
    assert!(ws.is_saving(id));
    let (_, next) = ws.finish_requested_save(first.write().unwrap()).unwrap();
    assert!(ws.is_saving(id));
    let (_, next) = ws
        .finish_requested_save(next.unwrap().write().unwrap())
        .unwrap();
    assert!(next.is_none());
    assert!(!ws.is_saving(id));
    assert!(ws.document(id).unwrap().is_dirty());
    assert_eq!(fs::read(ws.root().join("x.md")).unwrap(), queued);
    ws.save_document(id).unwrap();
    assert!(!ws.document(id).unwrap().is_dirty());
}

#[test]
fn duplicate_save_is_a_noop_and_failed_writes_retire_the_queue() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "x.md", ORIGINAL);
    let id = ws.open_document(&path(&ws, "x.md")).unwrap();
    let plan = ws.request_save(id).unwrap().unwrap();
    assert!(ws.request_save(id).unwrap().is_none());
    assert!(
        ws.finish_requested_save(plan.write().unwrap())
            .unwrap()
            .1
            .is_none()
    );
    let plan = ws.request_save(id).unwrap().unwrap();
    edit_line_two(&mut ws, id);
    assert!(ws.request_save(id).unwrap().is_none());
    write(ws.root(), "x.md", b"other writer");
    assert!(matches!(
        plan.write(),
        Err(WorkspaceError::DiskChanged { .. })
    ));
    ws.cancel_save(id);
    assert!(!ws.is_saving(id));
    assert_eq!(fs::read(ws.root().join("x.md")).unwrap(), b"other writer");
    write(ws.root(), "x.md", ORIGINAL);
    let retry = ws.request_save(id).unwrap().unwrap();
    assert!(
        ws.finish_requested_save(retry.write().unwrap())
            .unwrap()
            .1
            .is_none()
    );
}

#[test]
fn reconcile_defers_while_an_async_save_is_in_flight() {
    let (_dir, mut ws) = workspace();
    write(ws.root(), "x.md", ORIGINAL);
    let id = ws.open_document(&path(&ws, "x.md")).unwrap();
    edit_line_two(&mut ws, id);

    let plan = ws.begin_save(id).unwrap();
    let receipt = plan.write().unwrap();
    assert!(ws.is_saving(id));
    assert_eq!(
        ws.reconcile_with_disk(id).unwrap(),
        pica_workspace::DiskState::Unchanged,
        "in-flight save must not be misreported as a disk conflict before finish_save"
    );

    assert_eq!(
        ws.finish_save(receipt).unwrap(),
        pica_workspace::SaveOutcome::Saved
    );
    assert!(!ws.is_saving(id));
    assert_eq!(
        ws.reconcile_with_disk(id).unwrap(),
        pica_workspace::DiskState::Unchanged
    );

    // Once the save settles, external edits reload clean documents and conflict with dirty ones.
    let external = b"external\nline two\n";
    write(ws.root(), "x.md", external);
    assert_eq!(
        ws.reconcile_with_disk(id).unwrap(),
        pica_workspace::DiskState::Reloaded(id)
    );
    assert_eq!(
        ws.document(id).unwrap().text().to_string(),
        "external\nline two\n"
    );

    edit_line_two(&mut ws, id);
    write(ws.root(), "x.md", b"concurrent external\n");
    assert_eq!(
        ws.reconcile_with_disk(id).unwrap(),
        pica_workspace::DiskState::Diverged
    );
}
