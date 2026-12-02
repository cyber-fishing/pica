//! Linking an existing note to an existing document, and fetching the
//! document's rendering for a diff, on a fake CLI.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;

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
    assert!(
        !space.root.join("assets").exists(),
        "showing the document writes no media"
    );
    let record = link.keep_local(&space.store).unwrap();
    assert!(
        !space.root.join("assets").exists(),
        "keeping the note neither"
    );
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
    assert!(space.store.list().unwrap().is_empty());
    with_context(&fake, &space, |context| link.fetch_media(context)).unwrap();
    let assets = space.root.join("assets/feishu/doc1");
    assert_eq!(
        fs::read_dir(&assets).unwrap().count(),
        2,
        "media of the choice"
    );
    let mut note = session(text);
    let record = link
        .keep_remote(&mut note, &space.store, Timestamp::from_millis(1))
        .unwrap();
    assert_eq!(space.store.list().unwrap(), std::slice::from_ref(&record));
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
    let mut note = session(text);
    link.keep_remote(&mut note, &space.store, Timestamp::from_millis(1))
        .unwrap();
    assert_eq!(note.text(), text);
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
        fetch_rendering(&record, text, context, &mut |_| {})
    })
    .unwrap();
    assert_eq!(unchanged.text, record.base.content);
    fake.set_doc("doc1", 2, "<title>新</title>\n\n远端 🙂\n", 0)
        .unwrap();
    let moved = with_context(&fake, &space, |context| {
        fetch_rendering(&record, text, context, &mut |_| {})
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

#[test]
fn a_failing_apply_leaves_no_link_behind() {
    let fake = fake_with_document();
    let text = "本地 🙂\n";
    let space = space(text);
    let link = first_link(&fake, &space, text);
    let mut edited = session("本地 🙂 改了\n");
    let stale = link.keep_remote(&mut edited, &space.store, Timestamp::from_millis(1));
    assert!(matches!(stale, Err(LarkError::StalePlan)), "{stale:?}");
    assert!(space.store.list().unwrap().is_empty(), "the note changed");

    let recovery = space.store.root().join("recovery");
    fs::set_permissions(&recovery, fs::Permissions::from_mode(0o500)).unwrap();
    let mut note = session(text);
    let failed = link.keep_remote(&mut note, &space.store, Timestamp::from_millis(1));
    fs::set_permissions(&recovery, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(failed.is_err(), "the recovery copy cannot be written");
    assert_eq!(note.text(), text, "the note is untouched");
    assert!(
        space.store.list().unwrap().is_empty(),
        "no link proposes overwriting Feishu with the note"
    );
}

#[test]
fn feishu_moving_before_the_choice_stores_no_media() {
    let fake = fake_with_document();
    let space = space("x\n");
    let link = first_link(&fake, &space, "x\n");
    fake.set_doc("doc1", 2, "<title>新</title>\n\n远端\n", 0)
        .unwrap();
    let moved = with_context(&fake, &space, |context| link.fetch_media(context));
    assert!(matches!(moved, Err(LarkError::RemoteChanged)), "{moved:?}");
    assert!(!space.root.join("assets").exists());
}

#[test]
fn viewing_a_moved_document_writes_nothing_and_keeps_local_keys() {
    let fake = FakeLark::new().unwrap();
    fake.set_doc("doc1", 1, "<title>T</title>\n\n正文\n", 0)
        .unwrap();
    let text = "---\ntitle: T\ntags: [周报, \"a b\"]\n---\n\n正文\n";
    let space = space(text);
    let record = first_link(&fake, &space, text)
        .keep_local(&space.store)
        .unwrap();
    fake.set_media("img_new", "png", b"PNG..").unwrap();
    let moved = "<title>T</title>\n\n正文 🙂\n\n![图](https://feishu.cn/file/img_new)\n";
    fake.set_doc("doc1", 2, moved, 0).unwrap();
    let rendering = with_context(&fake, &space, |context| {
        fetch_rendering(&record, text, context, &mut |_| {})
    })
    .unwrap();
    assert!(
        rendering
            .text
            .starts_with("---\ntitle: T\ntags: [周报, \"a b\"]\n---\n\n正文 🙂\n"),
        "{}",
        rendering.text
    );
    assert!(
        rendering.text.contains("assets/feishu/doc1/"),
        "{}",
        rendering.text
    );
    assert!(
        !space.root.join("assets").exists(),
        "the workspace is unchanged"
    );
}

#[test]
fn a_tagged_note_with_feishus_text_links_as_synced() {
    let fake = FakeLark::new().unwrap();
    fake.set_doc("doc1", 3, "<title>T</title>\n\n正文\n", 0)
        .unwrap();
    let text = "---\r\ntitle: T\r\ntags: [周报]\r\n---\r\n\r\n正文\n";
    let space = space(text);
    let link = first_link(&fake, &space, text);
    assert!(link.is_identical(), "{:?}", link.remote_text);
    let record = link.keep_local(&space.store).unwrap();
    assert!(matches!(
        plan(&fake, &space, &record, text),
        DocxPlan::UpToDate
    ));
}
