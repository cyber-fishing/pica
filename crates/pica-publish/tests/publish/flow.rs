//! The generic plan, publish, update, cancel and state-persistence behaviour,
//! through a fake target.

use pica_publish::{ConfigError, NoProgress, Outcome, PublishError};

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

#[test]
fn a_plan_lists_every_note_as_added_and_writes_nothing() {
    let root = workspace();
    let (blog, remote) = FakeBlog::new();
    let service = service(root.path(), blog);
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
fn publishing_again_updates_and_remembers_the_target_once() {
    let root = workspace();
    let (blog, remote) = FakeBlog::new();
    let service = service(root.path(), blog);
    let values = blog_values("我的博客");
    let plan = service
        .plan("fake-blog", &values, &cancellation(), &NoProgress)
        .expect("plan");
    let first = service
        .publish(&plan, &cancellation(), &NoProgress)
        .expect("publish");
    assert_eq!(first.outcome, Outcome::Published);
    assert_eq!(remote.ids(), [SECOND, FIRST]);

    std::fs::write(root.path().join(SECOND), "# Plain, edited\r\n").expect("edit");
    let plan = service
        .plan("fake-blog", &values, &cancellation(), &NoProgress)
        .expect("replan");
    assert!(plan.changes.added.is_empty());
    assert_eq!(plan.changes.modified.len(), 2);
    service
        .publish(&plan, &cancellation(), &NoProgress)
        .expect("republish");
    assert_eq!(remote.ids(), [SECOND, FIRST], "no duplicates");
    assert_eq!(remote.text(SECOND).as_deref(), Some("# Plain, edited\r\n"));

    let state = service.state().expect("state");
    let target = &state.targets()[0];
    assert_eq!(target.name, "我的博客");
    assert_eq!(target.last.as_ref().map(|last| last.ok), Some(true));
    assert_eq!(
        state.targets().len(),
        1,
        "the same settings are the same target"
    );
}

#[test]
fn a_one_shot_setting_is_not_remembered_with_the_target() {
    let root = workspace();
    let (blog, remote) = FakeBlog::new();
    let service = service(root.path(), blog);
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
    assert_eq!(remote.ids(), [SECOND, FIRST], "the second run updates");
    let state = service.state().expect("state");
    assert_eq!(state.targets().len(), 1);
    assert!(state.targets()[0].values.get("overwrite").is_none());
}

#[test]
fn a_cancelled_publish_writes_nothing_and_invents_no_target() {
    let root = workspace();
    let (blog, remote) = FakeBlog::new();
    let service = service(root.path(), blog);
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
fn settings_are_checked_against_the_schema_before_a_target_sees_them() {
    let root = workspace();
    let (blog, _) = FakeBlog::new();
    let service = service(root.path(), blog);
    let none = pica_publish::ConfigValues::new();
    let error = service
        .plan("fake-blog", &none, &cancellation(), &NoProgress)
        .err()
        .expect("missing blog name");
    assert!(matches!(
        error,
        PublishError::Config(ConfigError::Missing { .. })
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
fn a_damaged_state_file_does_not_stop_a_publish_and_is_not_overwritten() {
    let root = workspace();
    let (blog, _) = FakeBlog::new();
    let service = service(root.path(), blog);
    let plan = service
        .plan("fake-blog", &blog_values("b"), &cancellation(), &NoProgress)
        .expect("plan");
    std::fs::create_dir_all(root.path().join(".pica-publish")).expect("folder");
    std::fs::write(root.path().join(".pica-publish/state.json"), "{ damaged").expect("damage");
    let receipt = service
        .publish(&plan, &cancellation(), &NoProgress)
        .expect("publish still works");
    assert!(receipt.not_remembered);
    assert_eq!(
        std::fs::read_to_string(root.path().join(".pica-publish/state.json")).expect("kept"),
        "{ damaged",
        "a damaged state file is never overwritten silently"
    );
}
