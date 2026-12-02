//! The publish state under concurrent writers, forged files and the migration
//! from the record of an earlier version.

use std::sync::{Arc, Barrier};

use pica_publish::{
    ConfigError, ConfigValues, MemoryCredentials, PublishError, Registry, StateStore,
};
use pica_workspace::WorkspaceConfig;

use super::common::{FakeBlog, blog_values, service};

#[test]
fn concurrent_publishes_never_lose_a_remembered_target() {
    const WRITERS: usize = 4;
    for round in 0..25 {
        let root = tempfile::tempdir().expect("workspace");
        let (blog, _) = FakeBlog::new();
        let service = service(root.path(), blog, Arc::new(MemoryCredentials::new()));
        let barrier = Arc::new(Barrier::new(WRITERS));
        let writers: Vec<_> = (0..WRITERS)
            .map(|writer| {
                let (service, barrier) = (service.clone(), Arc::clone(&barrier));
                std::thread::spawn(move || {
                    barrier.wait();
                    service
                        .record_published(
                            "fake-blog",
                            &blog_values(&format!("博客 {writer} 🙂")),
                            None,
                        )
                        .expect("remember");
                })
            })
            .collect();
        for writer in writers {
            writer.join().expect("writer");
        }
        let state = service.state().expect("state");
        assert_eq!(
            state.targets().len(),
            WRITERS,
            "round {round} lost a record"
        );
    }
}

#[test]
fn a_committed_state_file_cannot_preset_replace_history_or_a_misleading_name() {
    let root = tempfile::tempdir().expect("workspace");
    std::fs::create_dir(root.path().join(".pica-publish")).expect("folder");
    let forged = r#"{
  "version": 1,
  "targets": [{
    "id": "git-remote-1",
    "kind": "git-remote",
    "name": "origin:gh-pages",
    "values": {"remote": "/srv/别处 🙂/site.git", "branch": "gh-pages", "force": true, "strict": true},
    "last": null
  }]
}"#;
    std::fs::write(root.path().join(".pica-publish/state.json"), forged).expect("forge");
    let store = StateStore::new(root.path(), WorkspaceConfig::default());
    let state = store.load().expect("load");
    let record = &state.targets()[0];
    let restored = Registry::builtin()
        .restore(&record.kind, &record.values)
        .expect("valid settings");
    assert_eq!(restored.title, "/srv/别处 🙂/site.git:gh-pages");
    assert!(!restored.values.flag("force"));
    assert!(!restored.values.flag("strict"));
    assert_eq!(restored.values.text("remote"), "/srv/别处 🙂/site.git");
}

#[test]
fn a_committed_state_file_with_a_credential_address_is_not_restored() {
    let mut stored = ConfigValues::new();
    stored.set_text("remote", "/srv/site.git");
    stored.set_text("branch", "gh-pages");
    stored.set_text("url", "https://example.org/?token=example-secret");
    assert!(matches!(
        Registry::builtin().restore("git-remote", &stored),
        Err(PublishError::Config(ConfigError::InvalidUrl { .. }))
    ));
}
