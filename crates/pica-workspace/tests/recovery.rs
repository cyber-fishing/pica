//! Crash-draft persistence and non-destructive restoration.

#![allow(
    clippy::expect_used,
    reason = "integration tests use explicit failures instead of production error handling"
)]

use pica_buffer::{BufferOffset, TextEdit, Timestamp, Transaction};
use pica_workspace::{
    DocumentId, RecoveryDraft, RecoveryError, RecoveryStore, WorkspaceConfig, WorkspaceSession,
};

fn replace(session: &mut WorkspaceSession, id: DocumentId, text: &str) {
    let document = session.document_mut(id).expect("document");
    let edit = TextEdit::replace(BufferOffset::ZERO..document.text().end(), text);
    document
        .commit(
            None,
            &Transaction::new(vec![edit]),
            None,
            Timestamp::from_millis(1),
        )
        .expect("commit");
}

#[test]
fn recovery_preserves_bom_crlf_cjk_emoji_and_one_step_undo_without_touching_disk() {
    let dir = tempfile::tempdir().expect("workspace");
    let original = b"\xef\xbb\xbf# \xe6\xa0\x87\xe9\xa2\x98\r\n\r\nold\r\n";
    std::fs::write(dir.path().join("笔记.md"), original).expect("write original");
    let mut session = WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).expect("open");
    let path = session.resolve("笔记.md").expect("resolve");
    let id = session.open_document(&path).expect("open document");
    replace(&mut session, id, "# 标题🙂\r\n\r\nrecovered 中文\r\n");
    let draft = RecoveryDraft::capture(&session, id, 1234)
        .expect("capture")
        .expect("dirty");
    let store = RecoveryStore::new(dir.path().join("recovery"));
    let stored = store.save(&draft).expect("save draft");
    assert!(stored.is_file());
    #[cfg(unix)]
    {
        let mode = std::os::unix::fs::PermissionsExt::mode(
            &std::fs::metadata(&stored).expect("metadata").permissions(),
        );
        assert_eq!(mode & 0o777, 0o600);
    }
    assert_eq!(store.scan().expect("scan").drafts, vec![draft.clone()]);
    assert_eq!(store.load(session.root(), &path).expect("load"), draft);

    let mut restarted =
        WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).expect("restart");
    let restored = store.restore(&mut restarted, &draft).expect("restore");
    let document = restarted.document(restored).expect("restored document");
    let mut expected = b"\xef\xbb\xbf".to_vec();
    expected.extend_from_slice("# 标题🙂\r\n\r\nrecovered 中文\r\n".as_bytes());
    assert_eq!(document.to_bytes(), expected);
    assert!(document.is_dirty());
    assert_eq!(
        std::fs::read(dir.path().join("笔记.md")).expect("disk"),
        original
    );
    restarted
        .document_mut(restored)
        .expect("document")
        .undo(None)
        .expect("undo");
    assert!(!restarted.document(restored).expect("document").is_dirty());
    store.discard(restarted.root(), &path).expect("discard");
    assert!(store.scan().expect("empty").drafts.is_empty());
}

#[test]
fn restoration_refuses_stale_disk_and_existing_unsaved_changes() {
    let dir = tempfile::tempdir().expect("workspace");
    std::fs::write(dir.path().join("doc.md"), "base\n").expect("write");
    let mut session = WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).expect("open");
    let path = session.resolve("doc.md").expect("resolve");
    let id = session.open_document(&path).expect("open document");
    replace(&mut session, id, "draft\n");
    let draft = RecoveryDraft::capture(&session, id, 1)
        .expect("capture")
        .expect("dirty");
    let store = RecoveryStore::new(dir.path().join("recovery"));
    assert!(matches!(
        store.restore(&mut session, &draft),
        Err(RecoveryError::DirtyDocument)
    ));

    let mut restarted =
        WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).expect("restart");
    std::fs::write(dir.path().join("doc.md"), "someone else\n").expect("external edit");
    assert!(matches!(
        store.restore(&mut restarted, &draft),
        Err(RecoveryError::BaseChanged)
    ));
    assert_eq!(
        std::fs::read(dir.path().join("doc.md")).expect("disk"),
        b"someone else\n"
    );
}

#[test]
fn corrupt_future_and_excess_drafts_are_bounded_and_never_silently_deleted() {
    let dir = tempfile::tempdir().expect("workspace");
    std::fs::write(dir.path().join("a.md"), "a\n").expect("a");
    std::fs::write(dir.path().join("b.md"), "b\n").expect("b");
    let mut session = WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).expect("open");
    let a = session
        .open_document(&session.resolve("a.md").expect("resolve a"))
        .expect("open a");
    replace(&mut session, a, "dirty a\n");
    let draft = RecoveryDraft::capture(&session, a, 1)
        .expect("capture")
        .expect("dirty");
    let store = RecoveryStore::new(dir.path().join("recovery")).with_limits(1, 4096);
    let file = store.save(&draft).expect("first");
    let b = session
        .open_document(&session.resolve("b.md").expect("resolve b"))
        .expect("open b");
    replace(&mut session, b, "dirty b\n");
    let second = RecoveryDraft::capture(&session, b, 2)
        .expect("capture")
        .expect("dirty");
    assert!(matches!(
        store.save(&second),
        Err(RecoveryError::TooMany { limit: 1 })
    ));

    let mut value: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&file).expect("read")).expect("json");
    value["version"] = serde_json::Value::from(99);
    std::fs::write(&file, serde_json::to_vec(&value).expect("encode")).expect("future version");
    let report = store.scan().expect("scan");
    assert!(report.drafts.is_empty());
    assert_eq!(report.warnings.len(), 1);
    assert!(file.exists(), "unsupported drafts remain for diagnosis");

    let empty = RecoveryStore::new(dir.path().join("tiny")).with_limits(1, 8);
    assert!(matches!(
        empty.save(&draft),
        Err(RecoveryError::TooLarge { limit: 8 })
    ));
}

#[test]
fn clean_documents_do_not_create_drafts() {
    let dir = tempfile::tempdir().expect("workspace");
    std::fs::write(dir.path().join("doc.md"), "clean\n").expect("write");
    let mut session = WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).expect("open");
    let id = session
        .open_document(&session.resolve("doc.md").expect("resolve"))
        .expect("open document");
    assert_eq!(
        RecoveryDraft::capture(&session, id, 1).expect("capture"),
        None
    );
}

fn dirty_draft(dir: &std::path::Path, name: &str) -> (WorkspaceSession, RecoveryDraft) {
    std::fs::write(dir.join(name), "old\n").expect("seed");
    let mut session = WorkspaceSession::open(dir, WorkspaceConfig::default()).expect("open");
    let id = session
        .open_document(&session.resolve(name).expect("resolve"))
        .expect("open document");
    replace(&mut session, id, "新内容 🙂\r\n");
    let draft = RecoveryDraft::capture(&session, id, 1)
        .expect("capture")
        .expect("dirty");
    (session, draft)
}

#[test]
fn an_oversized_draft_file_is_rejected_from_metadata_without_being_read() {
    let dir = tempfile::tempdir().expect("workspace");
    let (session, draft) = dirty_draft(dir.path(), "大 文件.md");
    let store = RecoveryStore::new(dir.path().join("recovery")).with_limits(4, 4096);
    let file = store.save(&draft).expect("save");
    // A sparse 1 GiB file: reading it whole would allocate a gigabyte.
    std::fs::File::options()
        .write(true)
        .open(&file)
        .expect("open draft")
        .set_len(1 << 30)
        .expect("grow");
    assert!(matches!(
        store.load(session.root(), &draft.path),
        Err(RecoveryError::TooLarge { limit: 4096 })
    ));
    let report = store.scan().expect("scan");
    assert!(report.drafts.is_empty());
    assert_eq!(report.warnings.len(), 1);
    assert!(report.warnings[0].reason.contains("4096"));
}

#[test]
fn saving_counts_draft_names_without_parsing_their_bodies() {
    let dir = tempfile::tempdir().expect("workspace");
    let (_session, draft) = dirty_draft(dir.path(), "a.md");
    let root = dir.path().join("recovery");
    std::fs::create_dir_all(&root).expect("store dir");
    std::fs::write(root.join("0000.json"), "not json").expect("junk one");
    std::fs::write(root.join("0001.json"), "not json").expect("junk two");
    let store = RecoveryStore::new(root).with_limits(2, 4096);
    assert!(matches!(
        store.save(&draft),
        Err(RecoveryError::TooMany { limit: 2 })
    ));
}

#[test]
fn a_draft_whose_content_exceeds_the_limit_is_refused_before_encoding() {
    let dir = tempfile::tempdir().expect("workspace");
    let (_session, mut draft) = dirty_draft(dir.path(), "a.md");
    draft.content = "x".repeat(10_000);
    let store = RecoveryStore::new(dir.path().join("recovery")).with_limits(4, 4096);
    assert!(matches!(
        store.save(&draft),
        Err(RecoveryError::TooLarge { limit: 4096 })
    ));
}

#[test]
fn restoration_refuses_a_disk_file_of_a_different_length_before_reading_it() {
    let dir = tempfile::tempdir().expect("workspace");
    let (_session, draft) = dirty_draft(dir.path(), "a.md");
    let store = RecoveryStore::new(dir.path().join("recovery"));
    std::fs::write(dir.path().join("a.md"), "old but much longer now\n").expect("grow");
    let mut restarted =
        WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).expect("restart");
    assert!(matches!(
        store.restore(&mut restarted, &draft),
        Err(RecoveryError::BaseChanged)
    ));
}
