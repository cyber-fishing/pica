//! Linking an existing note to an existing document, and fetching the
//! document's rendering for a diff, on a fake CLI.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

mod common;

use std::fs;

use common::{DirSink, NOTE_DIR, canonical, fake_with_document, session};
use pica_buffer::Timestamp;
use pica_lark::docx::{
    DocSource, DocxPlan, FirstLink, LinkRequest, MediaLimits, SyncContext, fetch_rendering,
    plan_docx_sync, prepare_link,
};
use pica_lark::testing::FakeLark;
use pica_lark::{CancelToken, LarkError, LocalSnapshot, RecoveryReason, SyncRecord, SyncStore};

struct Space {
    _dir: tempfile::TempDir,
    root: std::path::PathBuf,
    note: std::path::PathBuf,
    store: SyncStore,
}

fn space(text: &str) -> Space {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("workspace");
    fs::create_dir_all(root.join(NOTE_DIR)).unwrap();
    let root = canonical(&root);
    let note = root.join(NOTE_DIR).join("已有 笔记 🙂.md");
    fs::write(&note, text).unwrap();
    let store = SyncStore::new(dir.path().join("private")).unwrap();
    Space {
        note: canonical(&note),
        _dir: dir,
        root,
        store,
    }
}

fn with_context<T>(
    fake: &FakeLark,
    space: &Space,
    run: impl FnOnce(&mut SyncContext<'_>) -> T,
) -> T {
    let mut cli = fake.cli();
    let mut sink = DirSink(space.root.clone());
    let cancel = CancelToken::new();
    let mut context = SyncContext {
        transport: &mut cli,
        sink: &mut sink,
        limits: MediaLimits::default(),
        cancel: &cancel,
    };
    run(&mut context)
}

fn first_link(fake: &FakeLark, space: &Space, text: &str) -> FirstLink {
    let request = LinkRequest {
        workspace_root: space.root.clone(),
        local_path: space.note.clone(),
        source: DocSource::parse("https://tenant.feishu.cn/docx/doc1").unwrap(),
    };
    let local = LocalSnapshot::capture(&session(text));
    with_context(fake, space, |context| {
        prepare_link(&request, local, context, &mut |_| {})
    })
    .unwrap()
}

fn plan(fake: &FakeLark, space: &Space, record: &SyncRecord, text: &str) -> DocxPlan {
    let local = LocalSnapshot::capture(&session(text));
    with_context(fake, space, |context| {
        plan_docx_sync(record, local, context, &mut |_| {})
    })
    .unwrap()
}

#[test]
fn keeping_the_note_links_without_touching_it_and_offers_a_push_next() {
    let fake = fake_with_document();
    let text = "# 我的笔记\n\n本地内容 🙂\n";
    let space = space(text);
    let link = first_link(&fake, &space, text);
    assert!(!link.is_identical());
    assert!(
        link.remote_text.contains("\\- 完成导入"),
        "{}",
        link.remote_text
    );
    assert_eq!(
        fake.recorded("update.args"),
        "",
        "nothing is written to Feishu"
    );
    let record = link.keep_local(&space.store).unwrap();
    assert_eq!(
        record.base.content, link.remote_text,
        "Base is the document"
    );
    assert_eq!(record.file_name, "项目 进度 🙂");
    assert_eq!(fs::read_to_string(&space.note).unwrap(), text);
    assert!(matches!(
        plan(&fake, &space, &record, text),
        DocxPlan::LocalChanges
    ));
    let again = link.keep_local(&space.store);
    assert!(
        matches!(again, Err(LarkError::InvalidInput(_))),
        "{again:?}"
    );
}

#[test]
fn keeping_feishu_replaces_the_note_undoably_with_a_recovery_copy() {
    let fake = fake_with_document();
    let text = "本地内容\r\n";
    let space = space(text);
    let link = first_link(&fake, &space, text);
    let pull = link
        .keep_remote(&space.store)
        .unwrap()
        .expect("the texts differ");
    let mut note = session(text);
    let record = pull
        .apply(&mut note, &space.store, Timestamp::from_millis(1))
        .unwrap();
    assert_eq!(note.text(), link.remote_text.as_str());
    let kept = space.store.recoveries(&record.id).unwrap();
    assert_eq!(kept[0].reason, RecoveryReason::BeforePull);
    assert_eq!(kept[0].attempted_content, text);
    let current = note.text().to_string();
    assert!(matches!(
        plan(&fake, &space, &record, &current),
        DocxPlan::UpToDate
    ));
    assert!(note.undo(None).unwrap().is_some());
    assert_eq!(note.text(), text);
}

#[test]
fn an_identical_note_links_as_synced() {
    let fake = FakeLark::new().unwrap();
    fake.set_doc("doc1", 3, "<title>T</title>\n\n正文\n", 0)
        .unwrap();
    let text = "---\ntitle: T\n---\n\n正文\n";
    let space = space(text);
    let link = first_link(&fake, &space, text);
    assert!(link.is_identical(), "{}", link.remote_text);
    assert!(link.keep_remote(&space.store).unwrap().is_none());
    let record = &space.store.list().unwrap()[0];
    assert!(matches!(
        plan(&fake, &space, record, text),
        DocxPlan::UpToDate
    ));
}

#[test]
fn the_rendering_for_a_diff_is_the_base_until_the_document_moves() {
    let fake = fake_with_document();
    let text = "x\n";
    let space = space(text);
    let record = first_link(&fake, &space, text)
        .keep_local(&space.store)
        .unwrap();
    let unchanged = with_context(&fake, &space, |context| {
        fetch_rendering(&record, context, &mut |_| {})
    })
    .unwrap();
    assert_eq!(unchanged.text, record.base.content);
    fake.set_doc("doc1", 2, "<title>新</title>\n\n远端 🙂\n", 0)
        .unwrap();
    let moved = with_context(&fake, &space, |context| {
        fetch_rendering(&record, context, &mut |_| {})
    })
    .unwrap();
    assert_eq!(moved.revision.as_str(), "2");
    assert_eq!(moved.text, "---\ntitle: 新\n---\n\n远端 🙂\n");
    assert_eq!(
        space.store.load(&record.id).unwrap(),
        record,
        "nothing stored"
    );
}
