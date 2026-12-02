//! The generic plan, publish, update, rename, cancel and retry behaviour,
//! through a fake per-note target.

use std::sync::Arc;

use pica_publish::{
    ConfigError, CredentialStore, MemoryCredentials, NoProgress, Outcome, PublishError, ReceiptNote,
};
use secrecy::{ExposeSecret, SecretString};

use super::common::{FakeBlog, blog_values, cancellation, service};

const FIRST: &str = "笔记 🙂/周报 一.md";
const SECOND: &str = "plain note.md";

fn workspace() -> tempfile::TempDir {
    let root = tempfile::tempdir().expect("workspace");
    std::fs::create_dir_all(root.path().join("笔记 🙂")).expect("folder");
    std::fs::write(root.path().join(FIRST), "# 周报\r\n\r\n正文 🚀\r\n").expect("first");
    std::fs::write(root.path().join(SECOND), "# Plain\r\n").expect("second");
    root
}

fn credentials() -> Arc<MemoryCredentials> {
    Arc::new(MemoryCredentials::new())
}

#[test]
fn a_plan_lists_every_note_as_added_and_writes_nothing() {
    let root = workspace();
    let (blog, remote) = FakeBlog::new();
    let service = service(root.path(), blog, credentials());
    let plan = service
        .plan(
            "fake-blog",
            &blog_values("我的博客"),
            &cancellation(),
            &NoProgress,
        )
        .expect("plan");
    assert_eq!(plan.changes.added, [SECOND.to_owned(), FIRST.to_owned()]);
    assert!(plan.changes.modified.is_empty());
    assert!(remote.ids().is_empty(), "planning never writes");
    assert!(service.state().expect("state").targets().is_empty());
}

#[test]
fn publishing_again_updates_instead_of_creating_a_duplicate() {
    let root = workspace();
    let (blog, remote) = FakeBlog::new();
    let service = service(root.path(), blog, credentials());
    let values = blog_values("我的博客");
    let plan = service
        .plan("fake-blog", &values, &cancellation(), &NoProgress)
        .expect("plan");
    let first = service
        .publish(&plan, &cancellation(), &NoProgress)
        .expect("publish");
    assert_eq!(first.outcome, Outcome::Published);
    assert_eq!(remote.ids(), ["post-1", "post-2"]);

    std::fs::write(root.path().join(SECOND), "# Plain, edited\r\n").expect("edit");
    let plan = service
        .plan("fake-blog", &values, &cancellation(), &NoProgress)
        .expect("replan");
    assert!(plan.changes.added.is_empty());
    assert_eq!(plan.changes.modified.len(), 2);
    service
        .publish(&plan, &cancellation(), &NoProgress)
        .expect("republish");
    assert_eq!(remote.ids(), ["post-1", "post-2"], "no duplicates");
    assert_eq!(
        remote.text("post-1").as_deref(),
        Some("# Plain, edited\r\n")
    );

    let state = service.state().expect("state");
    let target = &state.targets()[0];
    assert_eq!(target.name, "我的博客");
    assert_eq!(target.notes[FIRST].remote_id, "post-2");
    assert_eq!(target.last.as_ref().map(|last| last.ok), Some(true));
    assert_eq!(
        state.targets().len(),
        1,
        "the same settings are the same target"
    );
}

#[test]
fn a_one_shot_setting_does_not_hide_what_was_published_before() {
    let root = workspace();
    let (blog, remote) = FakeBlog::new();
    let service = service(root.path(), blog, credentials());
    let mut values = blog_values("我的博客");
    values.set_flag("overwrite", true);
    for _ in 0..2 {
        let plan = service
            .plan("fake-blog", &values, &cancellation(), &NoProgress)
            .expect("plan");
        service
            .publish(&plan, &cancellation(), &NoProgress)
            .expect("publish");
    }
    assert_eq!(remote.ids(), ["post-1", "post-2"], "the second run updates");
    let state = service.state().expect("state");
    assert_eq!(state.targets().len(), 1);
    assert!(state.targets()[0].values.get("overwrite").is_none());
}

#[test]
fn a_renamed_note_still_maps_to_its_remote_post() {
    let root = workspace();
    let (blog, remote) = FakeBlog::new();
    let service = service(root.path(), blog, credentials());
    let values = blog_values("我的博客");
    let plan = service
        .plan("fake-blog", &values, &cancellation(), &NoProgress)
        .expect("plan");
    service
        .publish(&plan, &cancellation(), &NoProgress)
        .expect("publish");

    let renamed = "归档 📦/周报 一.md";
    std::fs::create_dir_all(root.path().join("归档 📦")).expect("folder");
    std::fs::rename(root.path().join(FIRST), root.path().join(renamed)).expect("move");
    let store =
        pica_publish::StateStore::new(root.path(), pica_workspace::WorkspaceConfig::default());
    let mut state = store.load().expect("load");
    assert_eq!(state.rename_note("笔记 🙂", "归档 📦"), 1);
    store.save(&state).expect("save");

    let plan = service
        .plan("fake-blog", &values, &cancellation(), &NoProgress)
        .expect("replan");
    assert!(plan.changes.modified.contains(&renamed.to_owned()));
    service
        .publish(&plan, &cancellation(), &NoProgress)
        .expect("republish");
    assert_eq!(
        remote.ids(),
        ["post-1", "post-2"],
        "the moved note updated its post"
    );
}

#[test]
fn a_cancelled_publish_writes_nothing_and_invents_no_target() {
    let root = workspace();
    let (blog, remote) = FakeBlog::new();
    let service = service(root.path(), blog, credentials());
    let plan = service
        .plan("fake-blog", &blog_values("b"), &cancellation(), &NoProgress)
        .expect("plan");
    let cancel = cancellation();
    cancel.cancel();
    let error = service
        .publish(&plan, &cancel, &NoProgress)
        .expect_err("cancelled");
    assert!(matches!(error, PublishError::Cancelled));
    assert!(remote.ids().is_empty());
    assert!(service.state().expect("state").targets().is_empty());
}

#[test]
fn a_partial_failure_keeps_what_was_sent_so_a_retry_does_not_duplicate_it() {
    let root = workspace();
    let (blog, remote) = FakeBlog::new();
    *blog.fail_after.lock().unwrap() = Some(1);
    let service = service(root.path(), Arc::clone(&blog), credentials());
    let values = blog_values("我的博客");
    let plan = service
        .plan("fake-blog", &values, &cancellation(), &NoProgress)
        .expect("plan");
    let error = service
        .publish(&plan, &cancellation(), &NoProgress)
        .expect_err("stops half way");
    assert!(matches!(&error, PublishError::Partial { done, .. } if done.len() == 1));
    assert_eq!(remote.ids(), ["post-1"]);
    let state = service.state().expect("state");
    assert_eq!(
        state.targets()[0].last.as_ref().map(|last| last.ok),
        Some(false)
    );
    assert_eq!(state.targets()[0].notes.len(), 1);

    *blog.fail_after.lock().unwrap() = None;
    let plan = service
        .plan("fake-blog", &values, &cancellation(), &NoProgress)
        .expect("replan");
    assert_eq!(plan.changes.modified, [SECOND.to_owned()]);
    assert_eq!(plan.changes.added, [FIRST.to_owned()]);
    service
        .publish(&plan, &cancellation(), &NoProgress)
        .expect("retry");
    assert_eq!(remote.ids(), ["post-1", "post-2"]);
    assert_eq!(
        service.state().expect("state").targets()[0]
            .last
            .as_ref()
            .map(|last| last.ok),
        Some(true)
    );
}

#[test]
fn unpublish_takes_the_post_off_and_forgets_the_mapping() {
    let root = workspace();
    let (blog, remote) = FakeBlog::new();
    let service = service(root.path(), blog, credentials());
    let plan = service
        .plan("fake-blog", &blog_values("b"), &cancellation(), &NoProgress)
        .expect("plan");
    service
        .publish(&plan, &cancellation(), &NoProgress)
        .expect("publish");
    let id = service.state().expect("state").targets()[0].id.clone();
    service
        .unpublish(&id, &["post-1".to_owned()], &cancellation(), &NoProgress)
        .expect("unpublish");
    assert_eq!(remote.ids(), ["post-2"]);
    assert_eq!(service.state().expect("state").targets()[0].notes.len(), 1);
    let mut other = pica_publish::PublishState::default();
    let missing = other.upsert("nowhere", "elsewhere", &blog_values("elsewhere"));
    assert!(matches!(
        service.unpublish(&missing, &[], &cancellation(), &NoProgress),
        Err(PublishError::UnknownTarget(_))
    ));
}

#[test]
fn a_target_without_unpublish_refuses_it() {
    let root = workspace();
    let (blog, _) = FakeBlog::new();
    let service = service(root.path(), blog, credentials());
    let mut git = pica_publish::ConfigValues::new();
    git.set_text("branch", "gh-pages");
    let store =
        pica_publish::StateStore::new(root.path(), pica_workspace::WorkspaceConfig::default());
    let mut state = store.load().expect("load");
    let id = state.upsert("git-remote", "x", &git);
    store.save(&state).expect("save");
    assert!(matches!(
        service.unpublish(&id, &[], &cancellation(), &NoProgress),
        Err(PublishError::Unsupported("git-remote"))
    ));
}

#[test]
fn settings_are_checked_against_the_schema_before_a_target_sees_them() {
    let root = workspace();
    let (blog, _) = FakeBlog::new();
    let service = service(root.path(), blog, credentials());
    let none = pica_publish::ConfigValues::new();
    let error = service
        .plan("fake-blog", &none, &cancellation(), &NoProgress)
        .err()
        .expect("missing blog name");
    assert!(matches!(
        error,
        PublishError::Config(ConfigError::Missing { .. })
    ));
    let mut with_secret = blog_values("b");
    with_secret.set_text("token", "example-token");
    let error = service
        .plan("fake-blog", &with_secret, &cancellation(), &NoProgress)
        .err()
        .expect("a secret is not a setting");
    assert!(matches!(
        error,
        PublishError::Config(ConfigError::SecretInValues { .. })
    ));
    assert!(matches!(
        service.plan("nowhere", &none, &cancellation(), &NoProgress),
        Err(PublishError::UnknownTarget(_))
    ));
    assert!(matches!(
        service.preview("fake-blog", &blog_values("b"), &cancellation(), &NoProgress),
        Err(PublishError::Unsupported("fake-blog"))
    ));
}

#[test]
fn a_credential_never_reaches_the_workspace_files_or_the_receipt() {
    let root = workspace();
    let (blog, _) = FakeBlog::new();
    let credentials = credentials();
    let secret = "example-secret-token-0451";
    credentials
        .set("fake-blog", "me", SecretString::from(secret))
        .expect("store the secret");
    let service = service(root.path(), blog, Arc::clone(&credentials));
    let plan = service
        .plan("fake-blog", &blog_values("b"), &cancellation(), &NoProgress)
        .expect("plan");
    let receipt = service
        .publish(&plan, &cancellation(), &NoProgress)
        .expect("publish");
    assert!(!format!("{receipt:?}").contains(secret));
    let mut seen = 0;
    let mut pending = vec![root.path().to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(directory).expect("directory") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                pending.push(path);
            } else {
                seen += 1;
                let text = std::fs::read_to_string(&path).unwrap_or_default();
                assert!(!text.contains(secret), "{}", path.display());
            }
        }
    }
    assert!(seen >= 3, "the state file was among the files searched");
    let kept = credentials
        .get("fake-blog", "me")
        .expect("get")
        .expect("still stored");
    assert_eq!(kept.expose_secret(), secret);
}

#[test]
fn a_damaged_state_file_does_not_stop_a_publish_and_is_not_overwritten() {
    let root = workspace();
    let (blog, _) = FakeBlog::new();
    let service = service(root.path(), blog, credentials());
    let plan = service
        .plan("fake-blog", &blog_values("b"), &cancellation(), &NoProgress)
        .expect("plan");
    std::fs::create_dir_all(root.path().join(".pica-publish")).expect("folder");
    std::fs::write(root.path().join(".pica-publish/state.json"), "{ damaged").expect("damage");
    let receipt = service
        .publish(&plan, &cancellation(), &NoProgress)
        .expect("publish still works");
    assert_eq!(receipt.notes, [ReceiptNote::NotRemembered]);
    assert_eq!(
        std::fs::read_to_string(root.path().join(".pica-publish/state.json")).expect("kept"),
        "{ damaged",
        "a damaged state file is never overwritten silently"
    );
}
