use super::*;

fn record(root: &Path, body: &str) -> SyncRecord {
    let workspace = root.join("workspace");
    let local = workspace.join("笔记.md");
    fs::create_dir_all(&workspace).expect("workspace");
    fs::write(&local, body).expect("local");
    SyncRecord::new(
        fs::canonicalize(workspace).expect("root"),
        fs::canonicalize(local).expect("local"),
        AccountId::parse("ou_example").expect("account"),
        FileToken::parse("boxcnexample").expect("token"),
        "笔记.md".to_owned(),
        BaseSnapshot::new(
            body.to_owned(),
            RemoteVersion::parse("100").expect("version"),
        ),
        Some(7),
    )
    .expect("record")
}

#[test]
fn save_load_round_trip_is_atomic_and_private() {
    let directory = tempfile::tempdir().expect("dir");
    let store = SyncStore::new(directory.path().join("private")).expect("store");
    let mut record = record(directory.path(), "中文 🙂\r\n");
    store.save(&record).expect("save");
    assert_eq!(store.load(&record.id).expect("load"), record);
    record
        .advance_base(
            "next\n".to_owned(),
            RemoteVersion::parse("101").expect("version"),
            Some(8),
        )
        .expect("advance");
    store.save(&record).expect("replace");
    assert_eq!(store.load(&record.id).expect("new").base.content, "next\n");
    let names: Vec<_> = fs::read_dir(store.root().join("links"))
        .expect("links")
        .map(|entry| entry.expect("entry").file_name())
        .collect();
    assert_eq!(names.len(), 1, "a temporary file was retained");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(store.root())
                .expect("root")
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        let path = store.link_path(&record.id).expect("path");
        assert_eq!(
            fs::metadata(path).expect("record").permissions().mode() & 0o777,
            0o600
        );
    }
}

#[test]
fn hash_mismatch_and_future_schema_are_rejected() {
    let directory = tempfile::tempdir().expect("dir");
    let store = SyncStore::new(directory.path().join("private")).expect("store");
    let record = record(directory.path(), "base");
    store.save(&record).expect("save");
    let path = store.link_path(&record.id).expect("path");
    let mut value: serde_json::Value =
        serde_json::from_slice(&fs::read(&path).expect("read")).expect("JSON");
    value["base"]["content"] = serde_json::Value::String("tampered".to_owned());
    fs::write(&path, serde_json::to_vec(&value).expect("JSON")).expect("tamper");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("mode");
    }
    assert!(matches!(
        store.load(&record.id),
        Err(StoreError::Corrupt(_))
    ));
    value["version"] = serde_json::Value::from(99);
    fs::write(&path, serde_json::to_vec(&value).expect("JSON")).expect("version");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("mode");
    }
    assert!(matches!(
        store.load(&record.id),
        Err(StoreError::Corrupt(_) | StoreError::UnsupportedVersion(99))
    ));
}

#[test]
fn recovery_is_bounded_redacted_and_does_not_advance_base() {
    let directory = tempfile::tempdir().expect("dir");
    let store = SyncStore::new(directory.path().join("private")).expect("store");
    let record = record(directory.path(), "base");
    store.save(&record).expect("save");
    for version in ["101", "102", "103"] {
        let recovery = RecoveryRecord {
            link_id: record.id.clone(),
            account: record.account.clone(),
            file_token: record.file_token.clone(),
            base_version: Some(record.base.remote_version.clone()),
            attempted_content: format!("private body {version}"),
            attempted_hash: ContentHash::from_bytes(format!("private body {version}").as_bytes()),
            receipt_version: Some(RemoteVersion::parse(version).expect("version")),
            reason: RecoveryReason::VersionMismatch,
        };
        assert!(!format!("{recovery:?}").contains("private body"));
        store.save_recovery(recovery).expect("recovery");
    }
    let recoveries = store.recoveries(&record.id).expect("recoveries");
    assert_eq!(recoveries.len(), MAX_RECOVERIES);
    assert_eq!(
        recoveries[0]
            .receipt_version
            .as_ref()
            .expect("version")
            .as_str(),
        "102"
    );
    assert_eq!(store.load(&record.id).expect("base").base.content, "base");
    store.remove(&record.id).expect("unlink");
    assert_eq!(
        store.recoveries(&record.id).expect("retained").len(),
        2,
        "unlink deleted recovery data implicitly"
    );
    store.clear_recoveries(&record.id).expect("clear");
    assert!(store.recoveries(&record.id).expect("empty").is_empty());
}

#[test]
fn conditional_replacement_never_overwrites_a_newer_record() {
    let directory = tempfile::tempdir().expect("dir");
    let store = SyncStore::new(directory.path().join("private")).expect("store");
    let expected = record(directory.path(), "base");
    store.save(&expected).expect("save");
    let mut current = expected.clone();
    current.last_runtime_revision = Some(99);
    store.save(&current).expect("newer record");
    let mut updated = expected.clone();
    updated
        .advance_base(
            "next".to_owned(),
            RemoteVersion::parse("101").expect("version"),
            Some(8),
        )
        .expect("advance");
    assert!(matches!(
        store.compare_and_save(&expected, &updated),
        Err(StoreError::ConcurrentModification)
    ));
    assert_eq!(store.load(&expected.id).expect("load"), current);
    store.compare_and_save(&current, &updated).expect("replace");
    assert_eq!(store.load(&expected.id).expect("updated"), updated);
}

#[test]
fn concurrent_clones_cannot_exceed_the_active_link_budget() {
    let directory = tempfile::tempdir().expect("dir");
    let store = SyncStore::new(directory.path().join("private")).expect("store");
    let template = record(directory.path(), "base");
    let mut workers = Vec::new();
    for index in 0..MAX_LINKS + 8 {
        let store = store.clone();
        let mut record = template.clone();
        record.id = LinkId::parse(format!("{index:064x}")).expect("link id");
        workers.push(std::thread::spawn(move || store.save(&record)));
    }
    let results: Vec<_> = workers
        .into_iter()
        .map(|worker| worker.join().expect("worker"))
        .collect();
    assert_eq!(
        results.iter().filter(|result| result.is_ok()).count(),
        MAX_LINKS
    );
    assert!(results.iter().all(|result| match result {
        Ok(()) | Err(StoreError::Full(_)) => true,
        Err(_) => false,
    }));
    assert_eq!(store.list().expect("list").len(), MAX_LINKS);
}

#[test]
fn recovery_bundle_count_stays_enumerable_at_its_global_limit() {
    let directory = tempfile::tempdir().expect("dir");
    let store = SyncStore::new(directory.path().join("private")).expect("store");
    let template = record(directory.path(), "base");
    let make = |index: usize| RecoveryRecord {
        link_id: LinkId::parse(format!("{index:064x}")).expect("link id"),
        account: template.account.clone(),
        file_token: template.file_token.clone(),
        base_version: None,
        attempted_content: "attempt".to_owned(),
        attempted_hash: ContentHash::from_bytes(b"attempt"),
        receipt_version: None,
        reason: RecoveryReason::BasePersist,
    };
    for index in 0..MAX_RECOVERY_BUNDLES {
        store.save_recovery(make(index)).expect("recovery");
    }
    assert!(matches!(
        store.save_recovery(make(MAX_RECOVERY_BUNDLES)),
        Err(StoreError::Full(_))
    ));
    assert_eq!(
        store.recovery_ids().expect("recovery ids").len(),
        MAX_RECOVERY_BUNDLES
    );
}

#[cfg(unix)]
#[test]
fn a_group_readable_record_is_rejected() {
    use std::os::unix::fs::PermissionsExt;

    let directory = tempfile::tempdir().expect("dir");
    let store = SyncStore::new(directory.path().join("private")).expect("store");
    let record = record(directory.path(), "base");
    store.save(&record).expect("save");
    let path = store.link_path(&record.id).expect("path");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("mode");
    assert!(matches!(
        store.load(&record.id),
        Err(StoreError::Invalid(_))
    ));
}
