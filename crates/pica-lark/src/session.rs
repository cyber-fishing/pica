//! Applying an approved pull/merge through the shared editor transaction path.

use pica_buffer::{BufferOffset, TextEdit, Timestamp, Transaction, TransactionOrigin, UndoPolicy};
use pica_editor::{DocumentChange, DocumentSession};

use crate::error::LarkError;
use crate::plan::{PullKind, PullPlan};
use crate::process::CancelToken;
use crate::remote::{LarkTransport, snapshot_with_retries};
use crate::store::{SyncRecord, SyncStore};

/// A successfully applied local plan and its newly persisted link/Base.
#[derive(Debug)]
pub struct AppliedPull {
    /// The single local transaction, or `None` for an already-converged body.
    pub change: Option<DocumentChange>,
    /// Updated private record.
    pub record: SyncRecord,
}

/// Replaces the whole document with `text` as one undoable agent transaction,
/// then checks that the committed Rope is exactly `text`.
pub(crate) fn commit_full_text(
    session: &mut DocumentSession,
    text: &str,
    expected: pica_buffer::Revision,
    at: Timestamp,
) -> Result<DocumentChange, LarkError> {
    let transaction = Transaction::new(vec![TextEdit::replace(
        BufferOffset::ZERO..session.text().end(),
        text.to_owned(),
    )])
    .with_undo_policy(UndoPolicy::Boundary)
    .with_origin(TransactionOrigin::Agent {
        client: "feishu-sync".to_owned(),
    });
    let change = session.commit(None, &transaction, Some(expected), at)?;
    if session.text() != text {
        return Err(LarkError::InvalidOutput(
            "committed Rope differs from the approved result",
        ));
    }
    Ok(change)
}

/// Revalidates and applies one approved plan. The local disk is never written
/// and `saved_revision` is never moved by this function.
///
/// If the text commit succeeds but Base persistence fails, the error includes
/// the new revision; the applied transaction is intentionally not rolled back.
pub fn apply_pull(
    plan: &PullPlan,
    session: &mut DocumentSession,
    transport: &mut dyn LarkTransport,
    store: &SyncStore,
    at: Timestamp,
    cancel: &CancelToken,
) -> Result<AppliedPull, LarkError> {
    plan.local.verify_current(session)?;
    let stored = store.load(&plan.link_id)?;
    if !plan.matches_record(&stored) {
        return Err(LarkError::StalePlan);
    }
    stored.validate_current_location()?;
    if transport.current_account(cancel)? != plan.account {
        return Err(LarkError::AccountMismatch);
    }
    if snapshot_with_retries(transport, &plan.file_token, 3, cancel)? != plan.remote {
        return Err(LarkError::RemoteChanged);
    }
    stored.validate_current_location()?;

    let needs_commit = plan.kind != PullKind::Converged && session.text() != plan.result.as_str();
    let change = if needs_commit {
        let change = commit_full_text(session, &plan.result, plan.local.revision, at)?;
        Some(change)
    } else {
        if session.text() != plan.result.as_str() {
            return Err(LarkError::StalePlan);
        }
        None
    };

    let revision = session.revision();
    let mut record = stored.clone();
    let persist = (|| {
        if plan.kind == PullKind::Merge {
            record.advance_merged_base(
                plan.remote.content.clone(),
                &plan.result,
                plan.remote.version.clone(),
                Some(revision.get()),
            )?;
        } else {
            record.advance_base(
                plan.result.clone(),
                plan.remote.version.clone(),
                Some(revision.get()),
            )?;
        }
        store.compare_and_save(&stored, &record)
    })();
    if let Err(source) = persist {
        return Err(LarkError::BasePersist { revision, source });
    }
    Ok(AppliedPull { change, record })
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::fs;
    use std::path::Path;

    use pica_buffer::{BufferMetadata, Rope, SelectionSet};
    use pica_markdown::DialectFlags;

    use super::*;
    use crate::merge::SyncDecision;
    use crate::plan::{LocalSnapshot, plan_sync};
    use crate::remote::{
        CreateReceipt, FetchPayload, RemoteSnapshot, VersionEntry, VersionHistoryPage, WriteReceipt,
    };
    use crate::types::{AccountId, BaseSnapshot, ContentHash, FileToken, RemoteVersion};

    struct Fake {
        account: AccountId,
        pages: VecDeque<VersionHistoryPage>,
        fetched: VecDeque<FetchPayload>,
    }

    impl LarkTransport for Fake {
        fn current_account(&mut self, _cancel: &CancelToken) -> Result<AccountId, LarkError> {
            Ok(self.account.clone())
        }

        fn create(
            &mut self,
            _name: &str,
            _content: &Rope,
            _cancel: &CancelToken,
        ) -> Result<CreateReceipt, LarkError> {
            Err(LarkError::WrongPlan)
        }

        fn fetch(
            &mut self,
            token: &FileToken,
            _cancel: &CancelToken,
        ) -> Result<FetchPayload, LarkError> {
            let mut payload = self.fetched.pop_front().expect("fetch");
            payload.file_token = token.clone();
            Ok(payload)
        }

        fn overwrite(
            &mut self,
            _token: &FileToken,
            _content: &Rope,
            _cancel: &CancelToken,
        ) -> Result<WriteReceipt, LarkError> {
            Err(LarkError::WrongPlan)
        }

        fn version_history_page(
            &mut self,
            _token: &FileToken,
            _cursor: Option<&str>,
            _cancel: &CancelToken,
        ) -> Result<VersionHistoryPage, LarkError> {
            Ok(self.pages.pop_front().expect("history"))
        }
    }

    fn fixture(root: &Path, local: &str, remote: &str) -> (SyncStore, SyncRecord, RemoteSnapshot) {
        let workspace = root.join("workspace");
        fs::create_dir_all(&workspace).expect("workspace");
        let path = workspace.join("笔记.md");
        fs::write(&path, local).expect("local");
        let record = SyncRecord::new(
            fs::canonicalize(workspace).expect("workspace"),
            fs::canonicalize(path).expect("local"),
            AccountId::parse("ou_example").expect("account"),
            FileToken::parse("boxcnexample").expect("token"),
            "笔记.md".to_owned(),
            BaseSnapshot::new(
                local.to_owned(),
                RemoteVersion::parse("100").expect("version"),
            ),
            Some(0),
        )
        .expect("record");
        let store = SyncStore::new(root.join("private")).expect("store");
        store.save(&record).expect("save");
        let snapshot = RemoteSnapshot {
            file_token: record.file_token.clone(),
            file_name: record.file_name.clone(),
            version: RemoteVersion::parse("101").expect("version"),
            content: remote.to_owned(),
            content_hash: ContentHash::from_bytes(remote.as_bytes()),
        };
        (store, record, snapshot)
    }

    fn transport(record: &SyncRecord, snapshot: &RemoteSnapshot) -> Fake {
        let entry = VersionEntry {
            version: snapshot.version.clone(),
            name: snapshot.file_name.clone(),
            edited_at: "1".to_owned(),
            edited_by: "ou_example".to_owned(),
            size_bytes: snapshot.content.len() as u64,
            action_type: "upload".to_owned(),
            is_deleted: false,
            tag: 1,
        };
        let page = VersionHistoryPage {
            versions: vec![entry],
            has_more: false,
            next_cursor: None,
        };
        Fake {
            account: record.account.clone(),
            pages: VecDeque::from([page.clone(), page]),
            fetched: VecDeque::from([FetchPayload {
                file_token: record.file_token.clone(),
                file_name: record.file_name.clone(),
                content: snapshot.content.clone(),
                size_bytes: snapshot.content.len() as u64,
            }]),
        }
    }

    #[test]
    fn pull_is_one_undoable_dirty_transaction_for_every_pane() {
        let directory = tempfile::tempdir().expect("dir");
        let (store, record, remote) = fixture(directory.path(), "base\r\n", "远端中文 🙂\r\n");
        let mut session = DocumentSession::new(
            Rope::from("base\r\n"),
            BufferMetadata::default(),
            DialectFlags::default(),
        );
        let first = session.attach_pane();
        let second = session.attach_pane();
        session
            .pane_mut(second)
            .expect("pane")
            .set_selections(SelectionSet::caret(BufferOffset::new(2)));
        let saved = session.saved_revision();
        let local = LocalSnapshot::capture(&session);
        let plan = match plan_sync(&record, local, remote.clone()).expect("plan") {
            crate::plan::SyncPlan::Pull(plan) => plan,
            _ => panic!("expected pull"),
        };
        let mut transport = transport(&record, &remote);
        let applied = apply_pull(
            &plan,
            &mut session,
            &mut transport,
            &store,
            Timestamp::from_millis(10),
            &CancelToken::new(),
        )
        .expect("apply");
        assert!(applied.change.is_some());
        assert_eq!(session.text(), "远端中文 🙂\r\n");
        assert!(session.is_dirty());
        assert_eq!(session.saved_revision(), saved);
        assert_eq!(
            store.load(&record.id).expect("base").base.content,
            remote.content
        );
        for pane in [first, second] {
            let selections = session.pane(pane).expect("pane").selections();
            selections.check(session.text()).expect("valid selections");
        }
        session.undo(None).expect("undo");
        assert_eq!(session.text(), "base\r\n");
        assert!(!session.is_dirty(), "undo returned to the saved revision");
    }

    #[test]
    fn a_local_edit_after_planning_rejects_the_old_pull_without_a_commit() {
        let directory = tempfile::tempdir().expect("dir");
        let (store, record, remote) = fixture(directory.path(), "base", "remote");
        let mut session = DocumentSession::new(
            Rope::from("base"),
            BufferMetadata::default(),
            DialectFlags::default(),
        );
        let local = LocalSnapshot::capture(&session);
        let plan = match plan_sync(&record, local, remote.clone()).expect("plan") {
            crate::plan::SyncPlan::Pull(plan) => plan,
            _ => panic!("expected pull"),
        };
        session
            .commit(
                None,
                &Transaction::new(vec![TextEdit::insert(BufferOffset::new(4), " local")]),
                Some(plan.local.revision),
                Timestamp::from_millis(1),
            )
            .expect("local edit");
        let before = session.text().clone();
        let mut transport = transport(&record, &remote);
        let error = apply_pull(
            &plan,
            &mut session,
            &mut transport,
            &store,
            Timestamp::from_millis(2),
            &CancelToken::new(),
        );
        assert!(matches!(error, Err(LarkError::StalePlan)), "{error:?}");
        assert_eq!(session.text(), &before);
        assert_eq!(store.load(&record.id).expect("base").base.content, "base");
    }

    #[test]
    fn a_deleted_document_rejects_the_pull_without_touching_remote_or_rope() {
        let directory = tempfile::tempdir().expect("dir");
        let (store, record, remote) = fixture(directory.path(), "base", "remote");
        let mut session = DocumentSession::new(
            Rope::from("base"),
            BufferMetadata::default(),
            DialectFlags::default(),
        );
        let local = LocalSnapshot::capture(&session);
        let plan = match plan_sync(&record, local, remote.clone()).expect("plan") {
            crate::plan::SyncPlan::Pull(plan) => plan,
            _ => panic!("expected pull"),
        };
        fs::remove_file(&record.local_path).expect("delete local");
        let mut transport = transport(&record, &remote);
        let error = apply_pull(
            &plan,
            &mut session,
            &mut transport,
            &store,
            Timestamp::from_millis(2),
            &CancelToken::new(),
        );
        assert!(matches!(error, Err(LarkError::Store(_))), "{error:?}");
        assert_eq!(session.text(), "base");
        assert_eq!(transport.pages.len(), 2, "remote I/O occurred");
        assert_eq!(store.load(&record.id).expect("base").base.content, "base");
    }

    #[test]
    fn merged_unicode_and_crlf_result_uses_the_same_apply_path() {
        let directory = tempfile::tempdir().expect("dir");
        let (store, record, remote) = fixture(directory.path(), "base", "unused");
        let mut base_record = record.clone();
        base_record
            .advance_base(
                "零\r\n一\r\n二".to_owned(),
                RemoteVersion::parse("100").expect("version"),
                Some(0),
            )
            .expect("base");
        store.save(&base_record).expect("save base");
        let remote = RemoteSnapshot {
            content: "零\r\nREMOTE🙂\r\n二".to_owned(),
            content_hash: ContentHash::from_bytes("零\r\nREMOTE🙂\r\n二".as_bytes()),
            version: RemoteVersion::parse("101").expect("version"),
            ..remote
        };
        let mut session = DocumentSession::new(
            Rope::from("LOCAL界\r\n一\r\n二"),
            BufferMetadata::default(),
            DialectFlags::default(),
        );
        let local = LocalSnapshot::capture(&session);
        assert!(matches!(
            crate::merge::decide(
                &base_record.base.content,
                &local.rope.to_string(),
                &remote.content
            ),
            SyncDecision::MergeRequired(_)
        ));
        let plan = match plan_sync(&base_record, local, remote.clone()).expect("plan") {
            crate::plan::SyncPlan::Pull(plan) => plan,
            _ => panic!("expected merge"),
        };
        let mut first_transport = transport(&base_record, &remote);
        apply_pull(
            &plan,
            &mut session,
            &mut first_transport,
            &store,
            Timestamp::from_millis(10),
            &CancelToken::new(),
        )
        .expect("merge");
        assert_eq!(session.text(), "LOCAL界\r\nREMOTE🙂\r\n二");
        let stored = store.load(&base_record.id).expect("merged base");
        assert_eq!(
            stored.base.content, remote.content,
            "merge incorrectly claimed the result already existed remotely"
        );
        assert_eq!(
            stored.last_local_hash,
            ContentHash::from_bytes("LOCAL界\r\nREMOTE🙂\r\n二".as_bytes())
        );
        let next = plan_sync(&stored, LocalSnapshot::capture(&session), remote.clone())
            .expect("next plan");
        assert!(
            matches!(next, crate::plan::SyncPlan::Push(_)),
            "the next sync must push the local merge, not pull it away"
        );

        let last_line = session.text().len() - "二".len();
        let revision = session.revision();
        session
            .commit(
                None,
                &Transaction::new(vec![TextEdit::replace(
                    BufferOffset::new(last_line)..session.text().end(),
                    "本地二",
                )]),
                Some(revision),
                Timestamp::from_millis(11),
            )
            .expect("second local edit");
        let second_remote = RemoteSnapshot {
            content: "零\r\nREMOTE2🙂\r\n二".to_owned(),
            content_hash: ContentHash::from_bytes("零\r\nREMOTE2🙂\r\n二".as_bytes()),
            version: RemoteVersion::parse("102").expect("version"),
            ..remote
        };
        let second = match plan_sync(
            &stored,
            LocalSnapshot::capture(&session),
            second_remote.clone(),
        )
        .expect("second plan")
        {
            crate::plan::SyncPlan::Pull(plan) if plan.kind == PullKind::Merge => plan,
            other => panic!("expected a second merge, got {other:?}"),
        };
        let mut transport = transport(&stored, &second_remote);
        apply_pull(
            &second,
            &mut session,
            &mut transport,
            &store,
            Timestamp::from_millis(12),
            &CancelToken::new(),
        )
        .expect("second merge");
        assert_eq!(session.text(), "LOCAL界\r\nREMOTE2🙂\r\n本地二");
        let stored = store.load(&record.id).expect("second base");
        assert_eq!(stored.base.content, second_remote.content);
        assert_eq!(
            stored.last_local_hash,
            ContentHash::from_bytes("LOCAL界\r\nREMOTE2🙂\r\n本地二".as_bytes())
        );
        assert!(matches!(
            plan_sync(&stored, LocalSnapshot::capture(&session), second_remote,)
                .expect("third plan"),
            crate::plan::SyncPlan::Push(_)
        ));
    }

    #[test]
    fn base_persistence_failure_does_not_roll_back_or_hide_the_commit() {
        let directory = tempfile::tempdir().expect("dir");
        let (store, record, remote) = fixture(directory.path(), "base", "remote");
        let mut session = DocumentSession::new(
            Rope::from("base"),
            BufferMetadata::default(),
            DialectFlags::default(),
        );
        let local = LocalSnapshot::capture(&session);
        let plan = match plan_sync(&record, local, remote.clone()).expect("plan") {
            crate::plan::SyncPlan::Pull(plan) => plan,
            _ => panic!("expected pull"),
        };
        store.fail_next_save();
        let mut transport = transport(&record, &remote);
        let error = apply_pull(
            &plan,
            &mut session,
            &mut transport,
            &store,
            Timestamp::from_millis(10),
            &CancelToken::new(),
        );
        match error {
            Err(LarkError::BasePersist { revision, .. }) => {
                assert_eq!(revision, session.revision());
            }
            other => panic!("expected BasePersist, got {other:?}"),
        }
        assert_eq!(
            session.text(),
            "remote",
            "the applied transaction was rolled back"
        );
        assert!(session.is_dirty());
        assert_eq!(
            store.load(&record.id).expect("old base").base.content,
            "base",
            "Base advanced despite the injected save failure"
        );
    }
}
