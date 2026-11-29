//! Public push verification, stale-plan and collaborator-race regressions.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

use std::collections::VecDeque;
use std::fs;
use std::path::Path;

use pica_buffer::{BufferMetadata, BufferOffset, Rope, TextEdit, Timestamp, Transaction};
use pica_editor::DocumentSession;
use pica_lark::{
    AccountId, BaseSnapshot, CancelToken, ContentHash, CreateReceipt, FetchPayload, FileToken,
    LarkError, LarkTransport, LocalSnapshot, RecoveryReason, RemoteSnapshot, RemoteVersion,
    SyncPlan, SyncRecord, SyncStore, VersionEntry, VersionHistoryPage, WriteReceipt, plan_sync,
};
use pica_markdown::DialectFlags;

struct FakeTransport {
    account: AccountId,
    pages: VecDeque<VersionHistoryPage>,
    fetched: VecDeque<FetchPayload>,
    receipt: WriteReceipt,
    overwrites: usize,
    on_last_history: Option<Box<dyn FnMut()>>,
}

impl LarkTransport for FakeTransport {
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
        _token: &FileToken,
        _cancel: &CancelToken,
    ) -> Result<FetchPayload, LarkError> {
        self.fetched
            .pop_front()
            .ok_or(LarkError::InvalidOutput("unexpected fetch"))
    }

    fn overwrite(
        &mut self,
        _token: &FileToken,
        _content: &Rope,
        _cancel: &CancelToken,
    ) -> Result<WriteReceipt, LarkError> {
        self.overwrites += 1;
        Ok(self.receipt.clone())
    }

    fn version_history_page(
        &mut self,
        _token: &FileToken,
        cursor: Option<&str>,
        _cancel: &CancelToken,
    ) -> Result<VersionHistoryPage, LarkError> {
        assert!(cursor.is_none(), "the short test chains need one page");
        let page = self
            .pages
            .pop_front()
            .ok_or(LarkError::InvalidOutput("unexpected history call"))?;
        if self.pages.is_empty()
            && let Some(hook) = self.on_last_history.as_mut()
        {
            hook();
        }
        Ok(page)
    }
}

struct Fixture {
    store: SyncStore,
    record: SyncRecord,
    session: DocumentSession,
    plan: pica_lark::PushPlan,
    base_remote: RemoteSnapshot,
    new_remote: RemoteSnapshot,
}

fn fixture(root: &Path, local_body: &str) -> Fixture {
    let workspace = root.join("workspace");
    fs::create_dir_all(&workspace).expect("workspace");
    let path = workspace.join("笔记.md");
    fs::write(&path, "base").expect("local");
    let record = SyncRecord::new(
        fs::canonicalize(workspace).expect("workspace"),
        fs::canonicalize(path).expect("local"),
        AccountId::parse("ou_example").expect("account"),
        FileToken::parse("boxcnexample").expect("token"),
        "笔记.md".to_owned(),
        BaseSnapshot::new(
            "base".to_owned(),
            RemoteVersion::parse("100").expect("version"),
        ),
        Some(0),
    )
    .expect("record");
    let store = SyncStore::new(root.join("private")).expect("store");
    store.save(&record).expect("save");
    let session = DocumentSession::new(
        Rope::from(local_body),
        BufferMetadata::default(),
        DialectFlags::default(),
    );
    let base_remote = snapshot(&record, "base", "100");
    let new_remote = snapshot(&record, local_body, "101");
    let plan = match plan_sync(
        &record,
        LocalSnapshot::capture(&session),
        base_remote.clone(),
    )
    .expect("plan")
    {
        SyncPlan::Push(plan) => plan,
        _ => panic!("expected push"),
    };
    Fixture {
        store,
        record,
        session,
        plan,
        base_remote,
        new_remote,
    }
}

fn snapshot(record: &SyncRecord, content: &str, version: &str) -> RemoteSnapshot {
    RemoteSnapshot {
        file_token: record.file_token.clone(),
        file_name: record.file_name.clone(),
        version: RemoteVersion::parse(version).expect("version"),
        content: content.to_owned(),
        content_hash: ContentHash::from_bytes(content.as_bytes()),
    }
}

fn entry(snapshot: &RemoteSnapshot) -> VersionEntry {
    VersionEntry {
        version: snapshot.version.clone(),
        name: snapshot.file_name.clone(),
        edited_at: "1777013761763".to_owned(),
        edited_by: "ou_example".to_owned(),
        size_bytes: snapshot.content.len() as u64,
        action_type: "upload".to_owned(),
        is_deleted: false,
        tag: 7,
    }
}

fn page(snapshots: &[&RemoteSnapshot]) -> VersionHistoryPage {
    VersionHistoryPage {
        versions: snapshots.iter().map(|snapshot| entry(snapshot)).collect(),
        has_more: false,
        next_cursor: None,
    }
}

fn fetched(snapshot: &RemoteSnapshot) -> FetchPayload {
    FetchPayload {
        file_token: snapshot.file_token.clone(),
        file_name: snapshot.file_name.clone(),
        content: snapshot.content.clone(),
        size_bytes: snapshot.content.len() as u64,
    }
}

fn transport(
    fixture: &Fixture,
    history: Vec<VersionHistoryPage>,
    fetched_bodies: Vec<FetchPayload>,
    observed_version: &RemoteVersion,
) -> FakeTransport {
    FakeTransport {
        account: fixture.record.account.clone(),
        pages: history.into(),
        fetched: fetched_bodies.into(),
        receipt: WriteReceipt {
            file_token: fixture.record.file_token.clone(),
            file_name: fixture.record.file_name.clone(),
            version: observed_version.clone(),
            size_bytes: fixture.plan.local.rope.len() as u64,
        },
        overwrites: 0,
        on_last_history: None,
    }
}

#[test]
fn a_verified_push_advances_only_the_frozen_rope() {
    let directory = tempfile::tempdir().expect("dir");
    let body = "本地中文 🙂\r\n";
    let mut fixture = fixture(directory.path(), body);
    let base = &fixture.base_remote;
    let new = &fixture.new_remote;
    let mut transport = transport(
        &fixture,
        vec![
            page(&[base]),
            page(&[base]),
            page(&[new]),
            page(&[new]),
            page(&[new, base]),
        ],
        vec![fetched(base), fetched(new)],
        &new.version,
    );
    let updated = fixture
        .plan
        .execute(
            &fixture.session,
            &mut transport,
            &fixture.store,
            &CancelToken::new(),
        )
        .expect("verified push");
    assert_eq!(updated.base.content, body);
    assert_eq!(updated.base.remote_version.as_str(), "101");
    assert_eq!(transport.overwrites, 1);

    let end = fixture.session.text().end();
    fixture
        .session
        .commit(
            None,
            &Transaction::new(vec![TextEdit::insert(end, "later")]),
            Some(fixture.plan.local.revision),
            Timestamp::from_millis(1),
        )
        .expect("later edit");
    assert_eq!(
        fixture
            .store
            .load(&fixture.record.id)
            .expect("stored")
            .base
            .content,
        body,
        "a later local edit was incorrectly included in Base"
    );
}

#[test]
fn an_intermediate_collaborator_version_is_recoverable_not_success() {
    let directory = tempfile::tempdir().expect("dir");
    let body = "local";
    let fixture = fixture(directory.path(), body);
    let base = &fixture.base_remote;
    let new = &fixture.new_remote;
    let collaborator = snapshot(&fixture.record, "collaborator", "1001");
    let mut transport = transport(
        &fixture,
        vec![
            page(&[base]),
            page(&[base]),
            page(&[new]),
            page(&[new]),
            page(&[new, &collaborator, base]),
        ],
        vec![fetched(base), fetched(new)],
        &new.version,
    );
    let error = fixture.plan.execute(
        &fixture.session,
        &mut transport,
        &fixture.store,
        &CancelToken::new(),
    );
    assert!(
        matches!(error, Err(LarkError::VerificationFailed)),
        "{error:?}"
    );
    assert_eq!(transport.overwrites, 1);
    assert_eq!(
        fixture
            .store
            .load(&fixture.record.id)
            .expect("stored")
            .base
            .content,
        "base",
        "Base advanced despite an intermediate remote version"
    );
    let recoveries = fixture
        .store
        .recoveries(&fixture.record.id)
        .expect("recovery");
    assert_eq!(recoveries.len(), 1);
    assert_eq!(recoveries[0].reason, RecoveryReason::RemoteChanged);
    assert_eq!(recoveries[0].attempted_content, body);
    assert_eq!(
        recoveries[0].observed.as_ref().expect("observed").content,
        body
    );
}

#[test]
fn a_changed_remote_before_write_never_calls_overwrite() {
    let directory = tempfile::tempdir().expect("dir");
    let fixture = fixture(directory.path(), "local");
    let changed = snapshot(&fixture.record, "changed remotely", "102");
    let mut transport = transport(
        &fixture,
        vec![page(&[&changed]), page(&[&changed])],
        vec![fetched(&changed)],
        &fixture.new_remote.version,
    );
    let error = fixture.plan.execute(
        &fixture.session,
        &mut transport,
        &fixture.store,
        &CancelToken::new(),
    );
    assert!(matches!(error, Err(LarkError::RemoteChanged)), "{error:?}");
    assert_eq!(transport.overwrites, 0);
    assert!(
        fixture
            .store
            .recoveries(&fixture.record.id)
            .expect("none")
            .is_empty()
    );
}

#[test]
fn post_write_content_mismatch_retains_the_old_base() {
    let directory = tempfile::tempdir().expect("dir");
    let fixture = fixture(directory.path(), "local");
    let base = &fixture.base_remote;
    let wrong = snapshot(&fixture.record, "not the attempted body", "101");
    let mut transport = transport(
        &fixture,
        vec![
            page(&[base]),
            page(&[base]),
            page(&[&wrong]),
            page(&[&wrong]),
        ],
        vec![fetched(base), fetched(&wrong)],
        &wrong.version,
    );
    let error = fixture.plan.execute(
        &fixture.session,
        &mut transport,
        &fixture.store,
        &CancelToken::new(),
    );
    assert!(
        matches!(error, Err(LarkError::VerificationFailed)),
        "{error:?}"
    );
    assert_eq!(
        fixture
            .store
            .load(&fixture.record.id)
            .expect("stored")
            .base
            .content,
        "base"
    );
    let recoveries = fixture
        .store
        .recoveries(&fixture.record.id)
        .expect("recovery");
    assert_eq!(recoveries[0].reason, RecoveryReason::ContentMismatch);
}

#[test]
fn a_newer_record_at_completion_is_not_overwritten_and_keeps_recovery() {
    let directory = tempfile::tempdir().expect("dir");
    let fixture = fixture(directory.path(), "local");
    let base = &fixture.base_remote;
    let new = &fixture.new_remote;
    let mut transport = transport(
        &fixture,
        vec![
            page(&[base]),
            page(&[base]),
            page(&[new]),
            page(&[new]),
            page(&[new, base]),
        ],
        vec![fetched(base), fetched(new)],
        &new.version,
    );
    let store = fixture.store.clone();
    let mut newer = fixture.record.clone();
    newer.last_runtime_revision = Some(999);
    let expected = newer.clone();
    transport.on_last_history = Some(Box::new(move || {
        store.save(&newer).expect("concurrent record update");
    }));
    let error = fixture.plan.execute(
        &fixture.session,
        &mut transport,
        &fixture.store,
        &CancelToken::new(),
    );
    assert!(
        matches!(error, Err(LarkError::VerificationFailed)),
        "{error:?}"
    );
    assert_eq!(transport.overwrites, 1);
    assert_eq!(
        fixture.store.load(&fixture.record.id).expect("stored"),
        expected
    );
    let recoveries = fixture
        .store
        .recoveries(&fixture.record.id)
        .expect("recovery");
    assert_eq!(recoveries.len(), 1);
    assert_eq!(recoveries[0].reason, RecoveryReason::BasePersist);
    assert_eq!(recoveries[0].attempted_content, "local");
    assert_eq!(
        recoveries[0].observed.as_ref().expect("observed").version,
        new.version
    );
}

#[test]
fn a_renamed_document_or_changed_stored_identity_stops_before_remote_io() {
    {
        let directory = tempfile::tempdir().expect("dir");
        let fixture = fixture(directory.path(), "local");
        let renamed = fixture.record.local_path.with_file_name("renamed.md");
        fs::rename(&fixture.record.local_path, renamed).expect("rename");
        let mut transport = transport(
            &fixture,
            Vec::new(),
            Vec::new(),
            &fixture.new_remote.version,
        );
        let error = fixture.plan.execute(
            &fixture.session,
            &mut transport,
            &fixture.store,
            &CancelToken::new(),
        );
        assert!(matches!(error, Err(LarkError::Store(_))), "{error:?}");
        assert_eq!(transport.overwrites, 0);
        assert!(transport.pages.is_empty());
    }

    let directory = tempfile::tempdir().expect("dir");
    let fixture = fixture(directory.path(), "local");
    let mut changed = fixture.record.clone();
    changed.file_name = "different.md".to_owned();
    fixture.store.save(&changed).expect("changed identity");
    let mut transport = transport(
        &fixture,
        Vec::new(),
        Vec::new(),
        &fixture.new_remote.version,
    );
    let error = fixture.plan.execute(
        &fixture.session,
        &mut transport,
        &fixture.store,
        &CancelToken::new(),
    );
    assert!(matches!(error, Err(LarkError::StalePlan)), "{error:?}");
    assert_eq!(transport.overwrites, 0);
    assert!(transport.pages.is_empty());
}

#[cfg(unix)]
#[test]
fn a_symlink_replacement_stops_before_remote_io() {
    use std::os::unix::fs::symlink;

    let directory = tempfile::tempdir().expect("dir");
    let fixture = fixture(directory.path(), "local");
    let outside = directory.path().join("outside.md");
    fs::write(&outside, "outside").expect("outside");
    fs::remove_file(&fixture.record.local_path).expect("remove original");
    symlink(&outside, &fixture.record.local_path).expect("symlink");
    let mut transport = transport(
        &fixture,
        Vec::new(),
        Vec::new(),
        &fixture.new_remote.version,
    );
    let error = fixture.plan.execute(
        &fixture.session,
        &mut transport,
        &fixture.store,
        &CancelToken::new(),
    );
    assert!(matches!(error, Err(LarkError::Store(_))), "{error:?}");
    assert_eq!(transport.overwrites, 0);
    assert!(transport.pages.is_empty());
}

#[cfg(unix)]
#[test]
fn a_verified_write_whose_base_save_fails_retains_the_receipt_and_snapshot() {
    use std::os::unix::fs::PermissionsExt;

    let directory = tempfile::tempdir().expect("dir");
    let fixture = fixture(directory.path(), "local");
    let base = &fixture.base_remote;
    let new = &fixture.new_remote;
    let mut transport = transport(
        &fixture,
        vec![
            page(&[base]),
            page(&[base]),
            page(&[new]),
            page(&[new]),
            page(&[new, base]),
        ],
        vec![fetched(base), fetched(new)],
        &new.version,
    );
    let links = fixture.store.root().join("links");
    fs::set_permissions(&links, fs::Permissions::from_mode(0o500)).expect("read-only links");
    let error = fixture.plan.execute(
        &fixture.session,
        &mut transport,
        &fixture.store,
        &CancelToken::new(),
    );
    fs::set_permissions(&links, fs::Permissions::from_mode(0o700)).expect("restore links");
    assert!(matches!(error, Err(LarkError::Store(_))), "{error:?}");
    assert_eq!(transport.overwrites, 1);
    assert_eq!(
        fixture
            .store
            .load(&fixture.record.id)
            .expect("old base")
            .base
            .content,
        "base"
    );
    let recoveries = fixture
        .store
        .recoveries(&fixture.record.id)
        .expect("recovery");
    assert_eq!(recoveries.len(), 1);
    assert_eq!(recoveries[0].reason, RecoveryReason::BasePersist);
    assert_eq!(
        recoveries[0].receipt_version.as_ref().expect("receipt"),
        &new.version
    );
    assert_eq!(
        recoveries[0].observed.as_ref().expect("observed").content,
        "local"
    );
}

#[test]
fn account_switch_stops_before_any_remote_read_or_write() {
    let directory = tempfile::tempdir().expect("dir");
    let fixture = fixture(directory.path(), "local");
    let mut transport = transport(
        &fixture,
        Vec::new(),
        Vec::new(),
        &fixture.new_remote.version,
    );
    transport.account = AccountId::parse("ou_other").expect("other account");
    let error = fixture.plan.execute(
        &fixture.session,
        &mut transport,
        &fixture.store,
        &CancelToken::new(),
    );
    assert!(
        matches!(error, Err(LarkError::AccountMismatch)),
        "{error:?}"
    );
    assert_eq!(transport.overwrites, 0);
    assert_eq!(transport.pages.len(), 0);
    assert_eq!(
        fixture
            .store
            .load(&fixture.record.id)
            .expect("stored")
            .base
            .content,
        "base"
    );
}

#[test]
fn local_edits_before_execution_make_the_push_stale() {
    let directory = tempfile::tempdir().expect("dir");
    let mut fixture = fixture(directory.path(), "local");
    fixture
        .session
        .commit(
            None,
            &Transaction::new(vec![TextEdit::insert(BufferOffset::new(5), " newer")]),
            Some(fixture.plan.local.revision),
            Timestamp::from_millis(1),
        )
        .expect("edit");
    let mut transport = transport(
        &fixture,
        Vec::new(),
        Vec::new(),
        &fixture.new_remote.version,
    );
    let error = fixture.plan.execute(
        &fixture.session,
        &mut transport,
        &fixture.store,
        &CancelToken::new(),
    );
    assert!(matches!(error, Err(LarkError::StalePlan)), "{error:?}");
    assert_eq!(transport.overwrites, 0);
}
