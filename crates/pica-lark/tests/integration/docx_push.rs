//! Overwriting a linked document on a fake CLI that honours `--revision-id`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

use crate::common;

use crate::common::{DirSink, Linked, NOTE_DIR, RootResolver, fake_with_document, linked, session};
use pica_lark::docx::{
    DocxPush, DocxTransport, MediaLimits, OverwriteApproval, RichKind, SyncContext, WriteOutcome,
    prepare_push,
};
use pica_lark::testing::FakeLark;
use pica_lark::{CancelToken, LarkError, LocalSnapshot, RemoteVersion};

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

fn plan(fake: &FakeLark, link: &Linked, local: LocalSnapshot) -> Result<DocxPush, LarkError> {
    prepare_push(
        &link.record,
        local,
        &resolver(link),
        &mut fake.cli(),
        &CancelToken::new(),
    )
}

fn execute(
    plan: &DocxPush,
    approval: &OverwriteApproval,
    fake: &FakeLark,
    link: &Linked,
    cancel: &CancelToken,
) -> Result<WriteOutcome, LarkError> {
    let mut cli = fake.cli();
    let mut sink = DirSink(link.root.clone());
    let mut context = SyncContext {
        transport: &mut cli,
        sink: &mut sink,
        limits: MediaLimits::default(),
        cancel,
    };
    plan.execute(approval, &mut context, &link.store)
}

const ALL: [RichKind; 3] = [RichKind::Image, RichKind::Attachment, RichKind::TableMedia];

#[test]
fn push_lists_what_is_lost_and_writes_only_after_acknowledgement() {
    let fake = fake_with_document();
    let dir = tempfile::tempdir().unwrap();
    let link = linked(&fake, dir.path());
    let plan = plan(&fake, &link, edited(&link)).unwrap();
    let kinds: Vec<_> = plan.losses.iter().map(|loss| loss.kind).collect();
    assert_eq!(kinds, ALL);
    assert!(
        plan.approve(&ALL[..2]).is_err(),
        "every class must be acknowledged"
    );
    assert_eq!(
        fake.recorded("update.args"),
        "",
        "nothing written before approval"
    );

    fake.set_update_reply(2).unwrap();
    let after = "<title>项目 进度 🙂</title>\n\n**阶段目标**\n\n\\- 完成导入\n\\- 完成推送 ✅\n";
    fake.set_doc_after_update("doc1", 2, after).unwrap();
    let approval = plan.approve(&ALL).unwrap();
    let outcome = execute(&plan, &approval, &fake, &link, &CancelToken::new()).unwrap();
    let record = &outcome.record;
    assert_eq!(record.base.remote_version.as_str(), "2");
    assert_eq!(
        record.base.content,
        "---\ntitle: 项目 进度 🙂\n---\n\n**阶段目标**\n\n\\- 完成导入\n\\- 完成推送 ✅\n",
        "Base is Feishu's rendering of what was written"
    );
    assert_eq!(link.store.load(&record.id).unwrap(), *record);
    let follow_up = outcome
        .follow_up
        .expect("the rendering differs from the note");
    assert_eq!(follow_up.result, record.base.content);

    let args = fake.recorded("update.args");
    assert!(args.contains("--doc doc1 --command overwrite --doc-format markdown --content - --revision-id 1 --as user"), "{args}");
    let sent = fake.recorded("update.stdin");
    assert!(
        sent.starts_with("<title>项目 进度 🙂</title>\n\n**阶段目标**\n\n\\- 完成导入\n"),
        "{sent}"
    );
    assert!(sent.contains("<img src=\"img_tok1\"/>"), "{sent}");
    assert!(
        !sent.contains("feishu-alt"),
        "the alt comment is folded back"
    );
    assert!(
        sent.contains("<td><figure view-type=\"Preview\"><source token=\"vid_tok1\" name=\"演示 录屏 🙂.mp4\"/></figure></td>"),
        "{sent}"
    );
    assert!(!sent.contains("title:"), "front matter is not sent as text");
    assert_eq!(
        fake.recorded("update.files").trim(),
        "",
        "nothing is uploaded again"
    );
}

#[test]
fn a_write_that_renders_back_identically_needs_no_follow_up() {
    let fake = FakeLark::new().unwrap();
    fake.set_doc("doc1", 1, "<title>纯文本</title>\n\n正文\n", 0)
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let link = linked(&fake, dir.path());
    let local = link.record.base.content.replace("正文", "正文 ✅");
    let plan = plan(&fake, &link, LocalSnapshot::capture(&session(&local))).unwrap();
    assert!(plan.losses.is_empty());
    fake.set_update_reply(4).unwrap();
    fake.set_doc_after_update("doc1", 4, "<title>纯文本</title>\n\n正文 ✅\n")
        .unwrap();
    let outcome = execute(
        &plan,
        &plan.approve(&[]).unwrap(),
        &fake,
        &link,
        &CancelToken::new(),
    )
    .unwrap();
    assert_eq!(outcome.record.base.content, local);
    assert!(outcome.follow_up.is_none());
}

#[test]
fn an_approval_belongs_to_one_plan() {
    let fake = fake_with_document();
    let dir = tempfile::tempdir().unwrap();
    let link = linked(&fake, dir.path());
    let first = plan(&fake, &link, edited(&link)).unwrap();
    let other = link.record.base.content.replace("完成导入", "别的");
    let second = plan(&fake, &link, LocalSnapshot::capture(&session(&other))).unwrap();
    let approval = first.approve(&ALL).unwrap();
    let result = execute(&second, &approval, &fake, &link, &CancelToken::new());
    assert!(matches!(result, Err(LarkError::WrongPlan)), "{result:?}");
    assert_eq!(fake.recorded("update.args"), "");
}

#[test]
fn a_remote_that_moved_refuses_to_plan_and_to_execute() {
    let fake = fake_with_document();
    let dir = tempfile::tempdir().unwrap();
    let link = linked(&fake, dir.path());
    let plan_before = plan(&fake, &link, edited(&link)).unwrap();
    let approval = plan_before.approve(&ALL).unwrap();
    fake.set_doc("doc1", 5, "<title>t</title>\nremote moved on\n", 0)
        .unwrap();
    let moved = execute(&plan_before, &approval, &fake, &link, &CancelToken::new());
    assert!(matches!(moved, Err(LarkError::RemoteChanged)), "{moved:?}");
    assert_eq!(
        fake.recorded("update.args"),
        "",
        "a moved remote is never overwritten"
    );
    let replanned = plan(&fake, &link, edited(&link));
    assert!(
        matches!(replanned, Err(LarkError::RemoteChanged)),
        "{replanned:?}"
    );
}

#[test]
fn the_cli_rejects_a_write_locked_to_a_stale_revision() {
    let fake = fake_with_document();
    fake.set_doc("doc1", 3, "<title>t</title>\nmoved\n", 0)
        .unwrap();
    fake.set_update_reply(4).unwrap();
    let stale = RemoteVersion::parse("1").unwrap();
    let document = common::token("doc1");
    let result = fake
        .cli()
        .overwrite_doc(&document, &stale, "x\n", &[], &CancelToken::new());
    assert!(
        matches!(result, Err(LarkError::Remote { .. })),
        "{result:?}"
    );
    assert_eq!(
        fake.recorded("update.args"),
        "",
        "the stale write was refused"
    );
    let source = pica_lark::docx::DocSource::parse("doc1").unwrap();
    let old = fake
        .cli()
        .fetch_doc(&source, Some(&stale), &CancelToken::new())
        .unwrap();
    assert!(
        old.content.contains("项目 进度"),
        "old revisions stay readable"
    );
    let missing = fake.cli().fetch_doc(
        &source,
        Some(&RemoteVersion::parse("2").unwrap()),
        &CancelToken::new(),
    );
    assert!(
        matches!(missing, Err(LarkError::RemoteNotFound)),
        "{missing:?}"
    );
}

#[test]
fn cancelling_before_the_write_writes_nothing() {
    let fake = fake_with_document();
    let dir = tempfile::tempdir().unwrap();
    let link = linked(&fake, dir.path());
    let plan = plan(&fake, &link, edited(&link)).unwrap();
    let approval = plan.approve(&ALL).unwrap();
    let cancel = CancelToken::new();
    cancel.cancel();
    let result = execute(&plan, &approval, &fake, &link, &cancel);
    assert!(matches!(result, Err(LarkError::Cancelled)), "{result:?}");
    assert_eq!(fake.recorded("update.args"), "");
    assert_eq!(
        link.store.load(&link.record.id).unwrap(),
        link.record,
        "Base unchanged"
    );
}

#[test]
fn a_write_followed_by_another_writer_keeps_the_old_base_and_a_recovery_record() {
    let fake = fake_with_document();
    let dir = tempfile::tempdir().unwrap();
    let link = linked(&fake, dir.path());
    let plan = plan(&fake, &link, edited(&link)).unwrap();
    let approval = plan.approve(&ALL).unwrap();
    fake.set_update_reply(2).unwrap();
    fake.set_doc_after_update("doc1", 9, "<title>t</title>\n")
        .unwrap();
    let result = execute(&plan, &approval, &fake, &link, &CancelToken::new());
    assert!(
        matches!(result, Err(LarkError::VerificationFailed)),
        "{result:?}"
    );
    assert_eq!(link.store.load(&link.record.id).unwrap(), link.record);
    assert_eq!(link.store.recoveries(&link.record.id).unwrap().len(), 1);
}

#[test]
fn comments_references_and_remote_links_are_listed() {
    let fake = FakeLark::new().unwrap();
    let sidecar = serde_json::json!({
        "comments": {"c1": {}, "c2": {}, "tips": {"data": "truncated"}},
        "html5-block": {"h1": {}},
    });
    fake.set_doc_sidecar("doc1", 1, "<title>t</title>\nbody\n", sidecar)
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let link = linked(&fake, dir.path());
    let text = format!(
        "{}\n![远端](https://tenant.feishu.cn/file/far_tok)\n",
        link.record.base.content
    );
    let plan = plan(&fake, &link, LocalSnapshot::capture(&session(&text))).unwrap();
    let counts: Vec<_> = plan
        .losses
        .iter()
        .map(|loss| (loss.kind, loss.count))
        .collect();
    assert_eq!(
        counts,
        [
            (RichKind::Reference, 1),
            (RichKind::Comments, 2),
            (RichKind::RemoteReference, 1)
        ]
    );
}

#[test]
fn a_receipt_at_the_base_revision_is_not_a_verified_write() {
    let fake = FakeLark::new().unwrap();
    fake.set_doc("doc1", 1, "<title>纯文本</title>\n\n正文\n", 0)
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let link = linked(&fake, dir.path());
    let local = link.record.base.content.replace("正文", "正文 ✅");
    let plan = plan(&fake, &link, LocalSnapshot::capture(&session(&local))).unwrap();
    fake.set_update_reply(1).unwrap();
    let result = execute(
        &plan,
        &plan.approve(&[]).unwrap(),
        &fake,
        &link,
        &CancelToken::new(),
    );
    assert!(
        matches!(result, Err(LarkError::VerificationFailed)),
        "{result:?}"
    );
    assert_eq!(link.store.load(&link.record.id).unwrap(), link.record);
    let kept = link.store.recoveries(&link.record.id).unwrap();
    assert_eq!(kept[0].attempted_content, local);
}

#[test]
fn local_front_matter_keys_survive_a_push_and_feishus_rendering() {
    let fake = FakeLark::new().unwrap();
    fake.set_doc("doc1", 1, "<title>周报 🙂</title>\n\n正文\n", 0)
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let link = linked(&fake, dir.path());
    let local = link
        .record
        .base
        .content
        .replace(
            "title: 周报 🙂\n",
            "title: 周报 🙂\ntags: [工作, \"a b\"]\n",
        )
        .replace("正文", "正文 ✅");
    assert!(local.contains("tags:"), "{local}");
    let plan = plan(&fake, &link, LocalSnapshot::capture(&session(&local))).unwrap();
    assert!(
        !plan.upload.with_title().contains("tags"),
        "Feishu keeps only the title"
    );
    fake.set_update_reply(2).unwrap();
    fake.set_doc_after_update("doc1", 2, "<title>周报 🙂</title>\n\n正文 ✅ 飞书\n")
        .unwrap();
    let outcome = execute(
        &plan,
        &plan.approve(&[]).unwrap(),
        &fake,
        &link,
        &CancelToken::new(),
    )
    .unwrap();
    let expected = "---\ntitle: 周报 🙂\ntags: [工作, \"a b\"]\n---\n\n正文 ✅ 飞书\n";
    assert_eq!(outcome.record.base.content, expected);
    let follow_up = outcome
        .follow_up
        .expect("Feishu rendered the body differently");
    assert_eq!(follow_up.result, expected, "adopting it keeps the tags");
    let mut note = session(&local);
    follow_up
        .apply(
            &mut note,
            &link.store,
            pica_buffer::Timestamp::from_millis(1),
        )
        .unwrap();
    assert_eq!(note.text(), expected);
}
