//! Re-pulling a linked online document: revisions decide, text merges.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

mod common;

use std::fs;

use common::{DirSink, Linked, fake_with_document, linked, remote_v1, session};
use pica_buffer::{BufferOffset, TextEdit, Timestamp, Transaction};
use pica_lark::docx::{DocxPlan, MediaLimits, SyncContext, plan_docx_sync};
use pica_lark::testing::FakeLark;
use pica_lark::{CancelToken, LarkError, LocalSnapshot, PullKind};

fn plan(fake: &FakeLark, link: &Linked, text: &str) -> Result<DocxPlan, LarkError> {
    let session = session(text);
    let mut cli = fake.cli();
    let mut sink = DirSink(link.root.clone());
    let cancel = CancelToken::new();
    let mut context = SyncContext {
        transport: &mut cli,
        sink: &mut sink,
        limits: MediaLimits::default(),
        cancel: &cancel,
    };
    plan_docx_sync(
        &link.record,
        LocalSnapshot::capture(&session),
        &mut context,
        &mut |_| {},
    )
}

fn edit(base: &str, from: &str, to: &str) -> String {
    base.replacen(from, to, 1)
}

#[test]
fn unchanged_sides_are_up_to_date_and_never_download() {
    let fake = fake_with_document();
    let dir = tempfile::tempdir().unwrap();
    let link = linked(&fake, dir.path());
    let before = fake.log().matches("+media-download").count();
    let plan = plan(&fake, &link, &link.record.base.content).unwrap();
    assert!(matches!(plan, DocxPlan::UpToDate), "{plan:?}");
    assert_eq!(fake.log().matches("+media-download").count(), before);
}

#[test]
fn a_local_edit_alone_is_a_local_change_to_push() {
    let fake = fake_with_document();
    let dir = tempfile::tempdir().unwrap();
    let link = linked(&fake, dir.path());
    let local = edit(&link.record.base.content, "完成导入", "完成导入 ✅");
    assert!(matches!(
        plan(&fake, &link, &local).unwrap(),
        DocxPlan::LocalChanges
    ));
}

#[test]
fn a_remote_edit_pulls_into_one_undoable_transaction_and_advances_base() {
    let fake = fake_with_document();
    let dir = tempfile::tempdir().unwrap();
    let link = linked(&fake, dir.path());
    let remote = remote_v1().replace("完成推送", "完成推送与同步");
    fake.set_doc("doc1", 2, &remote, 0).unwrap();
    let base = link.record.base.content.clone();
    let DocxPlan::Pull(pull) = plan(&fake, &link, &base).unwrap() else {
        panic!("expected a pull");
    };
    assert_eq!(pull.kind, PullKind::Pull);
    assert!(pull.result.contains("\\- 完成推送与同步\n"));
    let mut session = session(&base);
    pull.recheck_remote(&mut fake.cli(), &CancelToken::new())
        .unwrap();
    let record = pull
        .apply(&mut session, &link.store, Timestamp::from_millis(1))
        .unwrap();
    assert_eq!(session.text(), pull.result.as_str());
    assert_eq!(record.base.remote_version.as_str(), "2");
    assert_eq!(record.base.content, pull.result);
    assert_eq!(link.store.load(&record.id).unwrap(), record);
    assert!(
        session.undo(None).unwrap().is_some(),
        "one undo restores the old text"
    );
    assert_eq!(session.text(), base.as_str());
}

#[test]
fn disjoint_edits_merge_and_keep_the_unsynced_local_change() {
    let fake = fake_with_document();
    let dir = tempfile::tempdir().unwrap();
    let link = linked(&fake, dir.path());
    let base = link.record.base.content.clone();
    fake.set_doc(
        "doc1",
        2,
        &remote_v1().replace("**阶段目标**", "**阶段目标 v2**"),
        0,
    )
    .unwrap();
    let local = edit(&base, "完成推送", "完成推送 ✅");
    let DocxPlan::Pull(pull) = plan(&fake, &link, &local).unwrap() else {
        panic!("expected a merge");
    };
    assert_eq!(pull.kind, PullKind::Merge);
    assert!(pull.result.contains("**阶段目标 v2**") && pull.result.contains("完成推送 ✅"));
    let mut session = session(&local);
    let record = pull
        .apply(&mut session, &link.store, Timestamp::from_millis(1))
        .unwrap();
    assert_eq!(
        record.base.content, pull.remote_text,
        "Base is the remote text, not the merge"
    );
    assert_ne!(
        record.last_local_hash, record.base.content_hash,
        "the merge still has to be pushed"
    );
}

#[test]
fn overlapping_edits_are_a_conflict_and_nothing_is_overwritten() {
    let fake = fake_with_document();
    let dir = tempfile::tempdir().unwrap();
    let link = linked(&fake, dir.path());
    let base = link.record.base.content.clone();
    fake.set_doc("doc1", 2, &remote_v1().replace("完成导入", "远端改了"), 0)
        .unwrap();
    let local = edit(&base, "完成导入", "本地改了");
    let DocxPlan::Conflict(conflict) = plan(&fake, &link, &local).unwrap() else {
        panic!("expected a conflict");
    };
    assert_eq!(conflict.blocks.len(), 1);
    assert!(conflict.blocks[0].remote.contains("远端改了"));
    assert!(conflict.blocks[0].local.contains("本地改了"));
    assert_eq!(
        fs::read_to_string(&link.note).unwrap(),
        base,
        "the file on disk is untouched"
    );
}

#[test]
fn a_revision_bump_without_text_change_only_rebases() {
    let fake = fake_with_document();
    let dir = tempfile::tempdir().unwrap();
    let link = linked(&fake, dir.path());
    fake.set_doc("doc1", 2, &remote_v1(), 0).unwrap();
    let base = link.record.base.content.clone();
    let DocxPlan::Pull(pull) = plan(&fake, &link, &base).unwrap() else {
        panic!("expected a rebase");
    };
    assert_eq!(pull.kind, PullKind::Converged);
    let mut session = session(&base);
    let record = pull
        .apply(&mut session, &link.store, Timestamp::from_millis(1))
        .unwrap();
    assert_eq!(record.base.remote_version.as_str(), "2");
    assert_eq!(session.text(), base.as_str());
}

#[test]
fn stale_plans_and_moved_remotes_are_rejected() {
    let fake = fake_with_document();
    let dir = tempfile::tempdir().unwrap();
    let link = linked(&fake, dir.path());
    let base = link.record.base.content.clone();
    fake.set_doc("doc1", 2, &remote_v1().replace("完成推送", "X"), 0)
        .unwrap();
    let DocxPlan::Pull(pull) = plan(&fake, &link, &base).unwrap() else {
        panic!("expected a pull");
    };
    let mut session = session(&base);
    let typed = Transaction::new(vec![TextEdit::insert(BufferOffset::ZERO, "typed ")]);
    session
        .commit(None, &typed, None, Timestamp::from_millis(1))
        .unwrap();
    let stale = pull.apply(&mut session, &link.store, Timestamp::from_millis(2));
    assert!(matches!(stale, Err(LarkError::StalePlan)), "{stale:?}");
    fake.set_doc("doc1", 3, &remote_v1(), 0).unwrap();
    let moved = pull.recheck_remote(&mut fake.cli(), &CancelToken::new());
    assert!(matches!(moved, Err(LarkError::RemoteChanged)), "{moved:?}");
}

#[test]
fn another_account_or_document_stops_the_plan() {
    let fake = fake_with_document();
    let dir = tempfile::tempdir().unwrap();
    let mut link = linked(&fake, dir.path());
    let base = link.record.base.content.clone();
    link.record.account = pica_lark::AccountId::parse("feishu:cli_fake:ou_other").unwrap();
    let result = plan(&fake, &link, &base);
    assert!(
        matches!(result, Err(LarkError::AccountMismatch)),
        "{result:?}"
    );
    link.record.account = pica_lark::AccountId::parse("feishu:cli_fake:ou_fake").unwrap();
    link.record.file_token = common::token("doc2");
    let result = plan(&fake, &link, &base).unwrap();
    assert!(matches!(result, DocxPlan::RelinkRequired(_)), "{result:?}");
}

#[test]
fn keeping_feishu_for_a_block_keeps_the_other_local_edits_and_a_recovery_copy() {
    use pica_lark::RecoveryReason;
    use pica_lark::docx::Keep;
    let fake = fake_with_document();
    let dir = tempfile::tempdir().unwrap();
    let link = linked(&fake, dir.path());
    let base = link.record.base.content.clone();
    fake.set_doc("doc1", 2, &remote_v1().replace("完成导入", "远端改了"), 0)
        .unwrap();
    let local = edit(
        &edit(&base, "完成导入", "本地改了"),
        "**阶段目标**",
        "**阶段目标 🙂**",
    );
    let DocxPlan::Conflict(conflict) = plan(&fake, &link, &local).unwrap() else {
        panic!("expected a conflict");
    };
    assert!(conflict.resolve(&[]).is_err(), "one choice per block");
    let pull = conflict.resolve(&[Keep::Remote]).unwrap();
    assert!(pull.result.contains("远端改了") && !pull.result.contains("本地改了"));
    assert!(
        pull.result.contains("**阶段目标 🙂**"),
        "the edit only the note made survives"
    );
    let mut note = session(&local);
    let record = pull
        .apply(&mut note, &link.store, Timestamp::from_millis(1))
        .unwrap();
    assert_eq!(note.text(), pull.result.as_str());
    assert_eq!(
        record.base.content, conflict.pull.remote_text,
        "Base is the remote"
    );
    let kept = link.store.recoveries(&link.record.id).unwrap();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].reason, RecoveryReason::BeforePull);
    assert_eq!(
        kept[0].attempted_content, local,
        "the replaced text is retained"
    );
    assert!(note.undo(None).unwrap().is_some());
    assert_eq!(note.text(), local.as_str());
}

#[test]
fn keeping_the_note_for_every_block_changes_nothing_locally() {
    use pica_lark::docx::Keep;
    let fake = fake_with_document();
    let dir = tempfile::tempdir().unwrap();
    let link = linked(&fake, dir.path());
    let base = link.record.base.content.clone();
    fake.set_doc("doc1", 2, &remote_v1().replace("完成导入", "远端改了"), 0)
        .unwrap();
    let local = edit(&base, "完成导入", "本地改了");
    let DocxPlan::Conflict(conflict) = plan(&fake, &link, &local).unwrap() else {
        panic!("expected a conflict");
    };
    let pull = conflict.resolve(&[Keep::Local]).unwrap();
    let mut note = session(&local);
    let record = pull
        .apply(&mut note, &link.store, Timestamp::from_millis(1))
        .unwrap();
    assert_eq!(note.text(), local.as_str(), "the note is untouched");
    assert_eq!(record.base.remote_version.as_str(), "2");
    assert!(
        link.store.recoveries(&link.record.id).unwrap().is_empty(),
        "nothing was replaced"
    );
}
