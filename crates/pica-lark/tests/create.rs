//! Public create/link baseline tests with an entirely fake remote.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

use std::fs;
use std::path::Path;

use pica_buffer::{BufferMetadata, Rope};
use pica_editor::DocumentSession;
use pica_lark::{
    AccountId, CancelToken, ContentHash, CreatePlan, CreateReceipt, FetchPayload, FileToken,
    LarkError, LarkTransport, LocalSnapshot, RecoveryReason, RemoteSnapshot, RemoteVersion,
    SyncStore, VersionEntry, VersionHistoryPage, WriteReceipt,
};
use pica_markdown::DialectFlags;

struct Fake {
    account: AccountId,
    remote: RemoteSnapshot,
    creates: usize,
}

impl LarkTransport for Fake {
    fn current_account(&mut self, _cancel: &CancelToken) -> Result<AccountId, LarkError> {
        Ok(self.account.clone())
    }

    fn create(
        &mut self,
        name: &str,
        content: &Rope,
        _cancel: &CancelToken,
    ) -> Result<CreateReceipt, LarkError> {
        self.creates += 1;
        Ok(CreateReceipt {
            file_token: self.remote.file_token.clone(),
            file_name: name.to_owned(),
            size_bytes: content.len() as u64,
        })
    }

    fn fetch(
        &mut self,
        _token: &FileToken,
        _cancel: &CancelToken,
    ) -> Result<FetchPayload, LarkError> {
        Ok(FetchPayload {
            file_token: self.remote.file_token.clone(),
            file_name: self.remote.file_name.clone(),
            content: self.remote.content.clone(),
            size_bytes: self.remote.content.len() as u64,
        })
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
        Ok(VersionHistoryPage {
            versions: vec![VersionEntry {
                version: self.remote.version.clone(),
                name: self.remote.file_name.clone(),
                edited_at: "1".to_owned(),
                edited_by: "ou_example".to_owned(),
                size_bytes: self.remote.content.len() as u64,
                action_type: "upload".to_owned(),
                is_deleted: false,
                tag: 1,
            }],
            has_more: false,
            next_cursor: None,
        })
    }
}

fn create_plan(root: &Path, body: &str) -> (CreatePlan, SyncStore) {
    let workspace = root.join("workspace");
    fs::create_dir_all(&workspace).expect("workspace");
    let local = workspace.join("笔记.md");
    fs::write(&local, body).expect("local");
    let session = DocumentSession::new(
        Rope::from(body),
        BufferMetadata::default(),
        DialectFlags::default(),
    );
    (
        CreatePlan {
            workspace_root: fs::canonicalize(&workspace).expect("workspace"),
            local_path: fs::canonicalize(local).expect("local"),
            account: AccountId::parse("ou_example").expect("account"),
            name: "笔记.md".to_owned(),
            local: LocalSnapshot::capture(&session),
        },
        SyncStore::new(root.join("private")).expect("store"),
    )
}

fn remote(body: &str) -> RemoteSnapshot {
    RemoteSnapshot {
        file_token: FileToken::parse("boxcnexample").expect("token"),
        file_name: "笔记.md".to_owned(),
        version: RemoteVersion::parse("100").expect("version"),
        content: body.to_owned(),
        content_hash: ContentHash::from_bytes(body.as_bytes()),
    }
}

#[test]
fn create_establishes_a_base_only_after_verifying_the_same_body() {
    let directory = tempfile::tempdir().expect("dir");
    let body = "创建中文 🙂\r\n";
    let (plan, store) = create_plan(directory.path(), body);
    let mut fake = Fake {
        account: plan.account.clone(),
        remote: remote(body),
        creates: 0,
    };
    let (record, _) = plan
        .execute(&mut fake, &store, &CancelToken::new())
        .expect("create");
    assert_eq!(fake.creates, 1);
    assert_eq!(record.base.content, body);
    assert_eq!(record.base.remote_version.as_str(), "100");
    assert_eq!(store.load(&record.id).expect("stored"), record);
    assert!(store.recovery_ids().expect("recoveries").is_empty());
}

#[test]
fn create_verification_failure_leaves_recovery_but_no_active_link() {
    let directory = tempfile::tempdir().expect("dir");
    let (plan, store) = create_plan(directory.path(), "local");
    let mut fake = Fake {
        account: plan.account.clone(),
        remote: remote("different"),
        creates: 0,
    };
    let error = plan.execute(&mut fake, &store, &CancelToken::new());
    assert!(
        matches!(error, Err(LarkError::VerificationFailed)),
        "{error:?}"
    );
    assert!(store.list().expect("links").is_empty());
    let ids = store.recovery_ids().expect("recovery ids");
    assert_eq!(ids.len(), 1);
    let recoveries = store.recoveries(&ids[0]).expect("recovery");
    assert_eq!(recoveries.len(), 1);
    assert_eq!(recoveries[0].attempted_content, "local");
    assert_eq!(
        recoveries[0].observed.as_ref().expect("observed").content,
        "different"
    );
    assert_eq!(recoveries[0].reason, RecoveryReason::ContentMismatch);
}

#[cfg(unix)]
#[test]
fn a_verified_create_whose_link_save_fails_retains_recovery() {
    use std::os::unix::fs::PermissionsExt;

    let directory = tempfile::tempdir().expect("dir");
    let (plan, store) = create_plan(directory.path(), "local");
    let mut fake = Fake {
        account: plan.account.clone(),
        remote: remote("local"),
        creates: 0,
    };
    let links = store.root().join("links");
    fs::set_permissions(&links, fs::Permissions::from_mode(0o500)).expect("read-only links");
    let error = plan.execute(&mut fake, &store, &CancelToken::new());
    fs::set_permissions(&links, fs::Permissions::from_mode(0o700)).expect("restore links");
    assert!(matches!(error, Err(LarkError::Store(_))), "{error:?}");
    assert_eq!(fake.creates, 1);
    assert!(store.list().expect("links").is_empty());
    let ids = store.recovery_ids().expect("recovery ids");
    assert_eq!(ids.len(), 1);
    let recoveries = store.recoveries(&ids[0]).expect("recovery");
    assert_eq!(recoveries.len(), 1);
    assert_eq!(recoveries[0].reason, RecoveryReason::BasePersist);
    assert_eq!(recoveries[0].attempted_content, "local");
    assert_eq!(
        recoveries[0].observed.as_ref().expect("observed").content,
        "local"
    );
}

#[test]
fn invalid_canonical_paths_and_account_switch_stop_before_create() {
    let directory = tempfile::tempdir().expect("dir");
    let (mut plan, store) = create_plan(directory.path(), "local");
    let mut fake = Fake {
        account: plan.account.clone(),
        remote: remote("local"),
        creates: 0,
    };
    plan.local_path = std::path::PathBuf::from("relative.md");
    let error = plan.execute(&mut fake, &store, &CancelToken::new());
    assert!(matches!(error, Err(LarkError::Store(_))), "{error:?}");
    assert_eq!(fake.creates, 0);

    let (plan, store) = create_plan(directory.path(), "local");
    fake.account = AccountId::parse("ou_other").expect("other");
    let error = plan.execute(&mut fake, &store, &CancelToken::new());
    assert!(
        matches!(error, Err(LarkError::AccountMismatch)),
        "{error:?}"
    );
    assert_eq!(fake.creates, 0);
}
