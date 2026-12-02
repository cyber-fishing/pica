//! Overwriting a linked document and creating a new one, on a fake CLI.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

mod common;

use std::fs;

use common::{Linked, NOTE_DIR, RootResolver, canonical, fake_with_document, linked, session};
use pica_lark::docx::{CreateParent, NewDocument, RichKind, create_document, prepare_push};
use pica_lark::testing::FakeLark;
use pica_lark::{CancelToken, LarkError, LocalSnapshot, SyncStore};

fn resolver(link: &Linked) -> RootResolver {
    RootResolver {
        root: link.root.clone(),
        note_dir: NOTE_DIR.into(),
    }
}

fn edited(link: &Linked) -> LocalSnapshot {
    let text = link.record.base.content.replace("完成推送", "完成推送 ✅");
    LocalSnapshot::capture(&session(&text))
}

#[test]
fn push_lists_what_is_lost_and_writes_only_after_acknowledgement() {
    let fake = fake_with_document();
    let dir = tempfile::tempdir().unwrap();
    let link = linked(&fake, dir.path());
    let plan = prepare_push(
        &link.record,
        edited(&link),
        &resolver(&link),
        &mut fake.cli(),
        &CancelToken::new(),
    )
    .unwrap();
    let kinds: Vec<_> = plan.losses.iter().map(|loss| loss.kind).collect();
    assert_eq!(kinds, [RichKind::Attachment, RichKind::TableMedia]);
    assert!(
        plan.approve(&[RichKind::Attachment]).is_err(),
        "every class must be acknowledged"
    );
    assert_eq!(
        fake.recorded("update.args"),
        "",
        "nothing written before approval"
    );

    fake.set_update_reply(2).unwrap();
    fake.set_doc_after_update("doc1", 2, "<title>x</title>\n")
        .unwrap();
    let approval = plan
        .approve(&[RichKind::Attachment, RichKind::TableMedia])
        .unwrap();
    let record = plan
        .execute(&approval, &mut fake.cli(), &link.store, &CancelToken::new())
        .unwrap();
    assert_eq!(record.base.remote_version.as_str(), "2");
    assert!(
        record.base.content.contains("完成推送 ✅"),
        "Base is the text that was sent"
    );
    assert_eq!(link.store.load(&record.id).unwrap(), record);

    let args = fake.recorded("update.args");
    assert!(args.contains("--doc doc1 --command overwrite --doc-format markdown --content - --revision-id 1 --as user"), "{args}");
    let sent = fake.recorded("update.stdin");
    assert!(
        sent.starts_with("<title>项目 进度 🙂</title>\n\n**阶段目标**"),
        "{sent}"
    );
    assert!(sent.contains("<img token=\"img_tok1\" alt=\""), "{sent}");
    assert!(
        !sent.contains("feishu-alt"),
        "the alt comment is folded back"
    );
    assert!(
        sent.contains(
            "<source name=\"演示 录屏 🙂.mp4\" mime=\"video/mp4\" size=\"5\" token=\"vid_tok1\"/>"
        ),
        "{sent}"
    );
    assert!(!sent.contains("title:"), "front matter is not sent as text");
    assert_eq!(
        fake.recorded("update.files").trim(),
        "",
        "remote-origin media is not uploaded again"
    );
}

#[test]
fn an_approval_belongs_to_one_plan() {
    let fake = fake_with_document();
    let dir = tempfile::tempdir().unwrap();
    let link = linked(&fake, dir.path());
    let first = prepare_push(
        &link.record,
        edited(&link),
        &resolver(&link),
        &mut fake.cli(),
        &CancelToken::new(),
    )
    .unwrap();
    let other = LocalSnapshot::capture(&session(
        &link.record.base.content.replace("完成导入", "别的"),
    ));
    let second = prepare_push(
        &link.record,
        other,
        &resolver(&link),
        &mut fake.cli(),
        &CancelToken::new(),
    )
    .unwrap();
    let all = [RichKind::Attachment, RichKind::TableMedia];
    let approval = first.approve(&all).unwrap();
    let result = second.execute(&approval, &mut fake.cli(), &link.store, &CancelToken::new());
    assert!(matches!(result, Err(LarkError::WrongPlan)), "{result:?}");
    assert_eq!(fake.recorded("update.args"), "");
}

#[test]
fn a_remote_that_moved_refuses_to_plan_and_to_execute() {
    let fake = fake_with_document();
    let dir = tempfile::tempdir().unwrap();
    let link = linked(&fake, dir.path());
    let all = [RichKind::Attachment, RichKind::TableMedia];
    let plan = prepare_push(
        &link.record,
        edited(&link),
        &resolver(&link),
        &mut fake.cli(),
        &CancelToken::new(),
    )
    .unwrap();
    let approval = plan.approve(&all).unwrap();
    fake.set_doc("doc1", 5, "<title>t</title>\nremote moved on\n", 0)
        .unwrap();
    let moved = plan.execute(&approval, &mut fake.cli(), &link.store, &CancelToken::new());
    assert!(matches!(moved, Err(LarkError::RemoteChanged)), "{moved:?}");
    assert_eq!(
        fake.recorded("update.args"),
        "",
        "a moved remote is never overwritten"
    );
    let replanned = prepare_push(
        &link.record,
        edited(&link),
        &resolver(&link),
        &mut fake.cli(),
        &CancelToken::new(),
    );
    assert!(
        matches!(replanned, Err(LarkError::RemoteChanged)),
        "{replanned:?}"
    );
}

#[test]
fn cancelling_before_the_write_writes_nothing() {
    let fake = fake_with_document();
    let dir = tempfile::tempdir().unwrap();
    let link = linked(&fake, dir.path());
    let plan = prepare_push(
        &link.record,
        edited(&link),
        &resolver(&link),
        &mut fake.cli(),
        &CancelToken::new(),
    )
    .unwrap();
    let approval = plan
        .approve(&[RichKind::Attachment, RichKind::TableMedia])
        .unwrap();
    let cancel = CancelToken::new();
    cancel.cancel();
    let result = plan.execute(&approval, &mut fake.cli(), &link.store, &cancel);
    assert!(matches!(result, Err(LarkError::Cancelled)), "{result:?}");
    assert_eq!(fake.recorded("update.args"), "");
    assert_eq!(
        link.store.load(&link.record.id).unwrap(),
        link.record,
        "Base unchanged"
    );
}

#[test]
fn an_unverifiable_write_keeps_the_old_base_and_a_recovery_record() {
    let fake = fake_with_document();
    let dir = tempfile::tempdir().unwrap();
    let link = linked(&fake, dir.path());
    let plan = prepare_push(
        &link.record,
        edited(&link),
        &resolver(&link),
        &mut fake.cli(),
        &CancelToken::new(),
    )
    .unwrap();
    let approval = plan
        .approve(&[RichKind::Attachment, RichKind::TableMedia])
        .unwrap();
    fake.set_update_reply(2).unwrap();
    fake.set_doc_after_update("doc1", 9, "<title>t</title>\n")
        .unwrap();
    let result = plan.execute(&approval, &mut fake.cli(), &link.store, &CancelToken::new());
    assert!(
        matches!(result, Err(LarkError::VerificationFailed)),
        "{result:?}"
    );
    assert_eq!(link.store.load(&link.record.id).unwrap(), link.record);
    assert_eq!(link.store.recoveries(&link.record.id).unwrap().len(), 1);
}

#[test]
fn pushing_a_plain_document_needs_no_acknowledgement() {
    let fake = FakeLark::new().unwrap();
    fake.set_doc("doc1", 1, "<title>纯文本</title>\n\n正文\n", 0)
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let link = linked(&fake, dir.path());
    let plan = prepare_push(
        &link.record,
        edited(&link),
        &resolver(&link),
        &mut fake.cli(),
        &CancelToken::new(),
    )
    .unwrap();
    assert!(plan.losses.is_empty());
    assert!(plan.approve(&[]).is_ok());
}

#[test]
fn comments_are_listed_as_a_loss() {
    let fake = FakeLark::new().unwrap();
    fake.set_doc("doc1", 1, "<title>t</title>\nbody\n", 3)
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let link = linked(&fake, dir.path());
    let plan = prepare_push(
        &link.record,
        edited(&link),
        &resolver(&link),
        &mut fake.cli(),
        &CancelToken::new(),
    )
    .unwrap();
    assert_eq!(plan.losses.len(), 1);
    assert_eq!(
        (plan.losses[0].kind, plan.losses[0].count),
        (RichKind::Comments, 3)
    );
}

#[test]
fn create_uploads_local_media_with_the_document_and_links_it() {
    let fake = FakeLark::new().unwrap();
    fake.set_create_reply("newdoc", 1).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let root = canonical(&{
        let root = dir.path().join("workspace");
        fs::create_dir_all(root.join("图 片")).unwrap();
        root
    });
    fs::write(root.join("图 片/封面 🙂.png"), b"PNG").unwrap();
    fs::write(root.join("图 片/录屏.mp4"), b"MP4").unwrap();
    let text = "---\ntitle: \"新文档 🙂\"\n---\n\n正文\n\n![封面](<图 片/封面 🙂.png>)\n\n![录屏](<图 片/录屏.mp4>)\n";
    let note = root.join("新.md");
    fs::write(&note, text).unwrap();
    fake.set_doc("newdoc", 1, "<title>新文档 🙂</title>\n", 0)
        .unwrap();
    let store = SyncStore::new(dir.path().join("private")).unwrap();
    let request = NewDocument {
        workspace_root: root.clone(),
        local_path: canonical(&note),
        fallback_title: "新".to_owned(),
        parent: CreateParent::Position("my_library".to_owned()),
    };
    let resolver = RootResolver {
        root: root.clone(),
        note_dir: "".into(),
    };
    let record = create_document(
        &request,
        LocalSnapshot::capture(&session(text)),
        &resolver,
        &mut fake.cli(),
        &store,
        &CancelToken::new(),
    )
    .unwrap();

    let args = fake.recorded("create.args");
    assert!(args.contains("docs +create --doc-format markdown --title 新文档 🙂 --content - --parent-position my_library --as user"), "{args}");
    let sent = fake.recorded("create.stdin");
    assert!(sent.contains("![封面](@./media/0.png)"), "{sent}");
    assert!(
        sent.contains("<figure view-type=\"Preview\"><source path=\"@./media/1.mp4\"/></figure>"),
        "{sent}"
    );
    assert!(
        !sent.contains("title:") && !sent.contains("<title>"),
        "title travels as an argument: {sent}"
    );
    let files = fake.recorded("create.files");
    assert!(
        files.contains("./media/0.png") && files.contains("./media/1.mp4"),
        "{files}"
    );
    assert_eq!(record.file_token.as_str(), "newdoc");
    assert_eq!(record.base.content, text);
    assert_eq!(record.base.remote_version.as_str(), "1");
    assert_eq!(store.load(&record.id).unwrap(), record);
}

#[test]
fn create_that_cannot_be_verified_is_reported_unlinked() {
    let fake = FakeLark::new().unwrap();
    fake.set_create_reply("newdoc", 1).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let root = canonical(dir.path());
    let note = root.join("a.md");
    fs::write(&note, "x\n").unwrap();
    let store = SyncStore::new(dir.path().join("private")).unwrap();
    let request = NewDocument {
        workspace_root: root.clone(),
        local_path: canonical(&note),
        fallback_title: "a".to_owned(),
        parent: CreateParent::Root,
    };
    let resolver = RootResolver {
        root,
        note_dir: "".into(),
    };
    let result = create_document(
        &request,
        LocalSnapshot::capture(&session("x\n")),
        &resolver,
        &mut fake.cli(),
        &store,
        &CancelToken::new(),
    );
    assert!(
        matches!(result, Err(LarkError::CreatedUnlinked)),
        "{result:?}"
    );
    assert!(store.list().unwrap().is_empty());
}
