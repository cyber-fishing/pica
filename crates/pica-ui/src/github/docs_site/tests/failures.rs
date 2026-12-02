//! The docs-site steps that stop: a cancel, a refused step, a failure, or a
//! step that runs before the one it needs.

use super::*;

#[test]
fn a_name_taken_at_creation_stops_the_publish_before_anything_is_pushed() {
    let log: Log = Arc::default();
    let repositories = FakeRepositories {
        name_taken: true,
        ..FakeRepositories::with(absent(), &log)
    };
    let builder = FakeBuilder {
        log: Some(Arc::clone(&log)),
        ..FakeBuilder::default()
    };
    let publisher = FakePublisher {
        log: Some(Arc::clone(&log)),
        ..FakePublisher::default()
    };
    let (mut flow, _builder, publisher) = publish(repositories, builder, publisher);
    flow.lookup().expect("looked up");
    flow.build().expect("built");
    flow.plan().expect("planned");
    assert!(matches!(
        flow.push(),
        Err(DocsError::Account(AccountError::Other(_)))
    ));
    assert!(!entries(&log).contains(&"push".to_owned()));
    assert!(lock_or_recover(&publisher.pushed_with_auth).is_empty());
}

#[test]
fn a_pages_site_from_another_branch_stops_the_plan_before_the_confirmation() {
    let log: Log = Arc::default();
    let repositories = FakeRepositories {
        pages_elsewhere: true,
        ..FakeRepositories::with(present(), &log)
    };
    let (mut flow, _builder, _publisher) = publish(
        repositories,
        FakeBuilder::default(),
        FakePublisher::default(),
    );
    flow.lookup().expect("looked up");
    flow.build().expect("built");
    assert!(matches!(flow.plan(), Err(DocsError::Account(_))));
}

#[test]
fn a_repository_address_pages_cannot_serve_is_refused_before_building() {
    let mut other = docs_repository();
    other.clone_url = "https://example.invalid/o/docs.git".to_owned();
    let (mut flow, builder, _publisher) = publish(
        FakeRepositories::with(DocsRepository::Present(other), &Arc::default()),
        FakeBuilder::default(),
        FakePublisher::default(),
    );
    flow.lookup().expect("looked up");
    assert!(matches!(flow.build(), Err(DocsError::NoPagesAddress)));
    assert!(
        lock_or_recover(&builder.base_urls).is_empty(),
        "nothing was built"
    );
}

#[test]
fn each_step_refuses_to_run_before_the_step_it_needs() {
    let (mut early, _b, _p) = publish(
        FakeRepositories::with(present(), &Arc::default()),
        FakeBuilder::default(),
        FakePublisher::default(),
    );
    assert!(matches!(early.build(), Err(DocsError::OutOfOrder)));
    assert!(matches!(early.plan(), Err(DocsError::OutOfOrder)));
    assert!(matches!(early.push(), Err(DocsError::OutOfOrder)));
    assert!(early.pages_checkpoint().is_none());

    let (mut unplanned, _b, _p) = publish(
        FakeRepositories::with(present(), &Arc::default()),
        FakeBuilder::default(),
        FakePublisher::default(),
    );
    unplanned.lookup().expect("looked up");
    unplanned.build().expect("built");
    assert!(matches!(unplanned.push(), Err(DocsError::OutOfOrder)));
    assert!(unplanned.pages_checkpoint().is_none());
}

#[test]
fn pages_is_not_touched_before_the_push_succeeds() {
    let (log, mut flow, _b, _p) = logged(present());
    flow.lookup().expect("looked up");
    flow.build().expect("built");
    flow.plan().expect("planned");
    assert!(flow.pages_checkpoint().is_none());
    assert!(!entries(&log).contains(&"pages".to_owned()));
}

#[test]
fn cancelling_before_a_step_stops_that_step() {
    let (mut flow, builder, publisher) = publish(
        FakeRepositories::with(present(), &Arc::default()),
        FakeBuilder::default(),
        FakePublisher::default(),
    );
    flow.lookup().expect("looked up");
    flow.canceller().cancel();
    assert!(matches!(flow.build(), Err(DocsError::Cancelled)));
    assert!(
        lock_or_recover(&builder.base_urls).is_empty(),
        "the build never ran"
    );
    assert!(lock_or_recover(&publisher.targets).is_empty());
}

#[test]
fn cancelling_after_the_plan_keeps_the_push_from_running() {
    let (mut flow, _b, publisher) = publish(
        FakeRepositories::with(present(), &Arc::default()),
        FakeBuilder::default(),
        FakePublisher::default(),
    );
    flow.lookup().expect("looked up");
    flow.build().expect("built");
    flow.plan().expect("planned");
    flow.canceller().cancel();
    assert!(matches!(flow.push(), Err(DocsError::Cancelled)));
    assert!(lock_or_recover(&publisher.pushed_with_auth).is_empty());
}

#[test]
fn each_failure_keeps_the_kind_of_the_step_that_failed() {
    let (mut lookup_failed, _b, _p) = publish(
        FakeRepositories {
            fail_lookup: true,
            ..FakeRepositories::with(present(), &Arc::default())
        },
        FakeBuilder::default(),
        FakePublisher::default(),
    );
    assert!(matches!(
        lookup_failed.lookup(),
        Err(DocsError::Account(AccountError::Network))
    ));

    let (mut build_failed, _b, _p) = publish(
        FakeRepositories::with(present(), &Arc::default()),
        FakeBuilder {
            fail: true,
            ..FakeBuilder::default()
        },
        FakePublisher::default(),
    );
    build_failed.lookup().expect("looked up");
    assert!(matches!(build_failed.build(), Err(DocsError::Build(_))));

    let (mut plan_failed, _b, _p) = publish(
        FakeRepositories::with(present(), &Arc::default()),
        FakeBuilder::default(),
        FakePublisher {
            fail_plan: true,
            ..FakePublisher::default()
        },
    );
    plan_failed.lookup().expect("looked up");
    plan_failed.build().expect("built");
    assert!(matches!(plan_failed.plan(), Err(DocsError::Git(_))));
}

#[test]
fn the_publish_asks_for_credentials_only_when_signed_in() {
    let log: Log = Arc::default();
    let (mut flow, _b, publisher) = publish(
        FakeRepositories {
            signed_in: false,
            ..FakeRepositories::with(present(), &log)
        },
        FakeBuilder::default(),
        FakePublisher::default(),
    );
    flow.lookup().expect("looked up");
    flow.build().expect("built");
    flow.plan().expect("planned");
    flow.push().expect("pushed");
    assert_eq!(*lock_or_recover(&publisher.pushed_with_auth), [false]);
}

#[test]
fn an_unreachable_push_transport_stops_at_lookup_before_building_or_creating() {
    let log: Log = Arc::default();
    let repositories = FakeRepositories::with(absent(), &log);
    let builder = FakeBuilder {
        log: Some(Arc::clone(&log)),
        ..FakeBuilder::default()
    };
    let publisher = FakePublisher {
        log: Some(Arc::clone(&log)),
        fail_check_target: Some("https".to_owned()),
        ..FakePublisher::default()
    };
    let (mut flow, builder, publisher) = publish(repositories, builder, publisher);
    let error = flow
        .lookup()
        .expect_err("send-pack cannot reach https://github.com");
    assert!(matches!(
        error,
        DocsError::Git(pica_git::GitError::PushTransportUnsupported { ref scheme }) if scheme == "https"
    ));
    assert_eq!(entries(&log), ["lookup"]);
    assert!(
        lock_or_recover(&builder.base_urls).is_empty(),
        "nothing was built"
    );
    assert_eq!(lock_or_recover(&publisher.checked_targets).len(), 1);
    assert!(
        matches!(flow.build(), Err(DocsError::OutOfOrder)),
        "stage did not advance past Started"
    );
}

#[test]
fn hiding_a_page_while_the_site_builds_stops_the_push_and_creates_nothing() {
    let (log, mut flow, builder, publisher) = logged(absent());
    flow.lookup().expect("looked up");
    flow.build().expect("built");
    flow.plan().expect("planned");
    *lock_or_recover(&builder.digest) = "a page was hidden after the build".to_owned();
    assert!(matches!(flow.push(), Err(DocsError::VisibilityChanged)));
    let entries = entries(&log);
    assert!(!entries.contains(&"create".to_owned()), "{entries:?}");
    assert!(!entries.contains(&"push".to_owned()), "{entries:?}");
    assert!(lock_or_recover(&publisher.pushed_with_auth).is_empty());
}

#[test]
fn an_unchanged_list_lets_the_push_go_ahead() {
    let (_log, mut flow, _builder, _publisher) = logged(present());
    flow.lookup().expect("looked up");
    flow.build().expect("built");
    flow.plan().expect("planned");
    flow.push().expect("pushed");
}

#[test]
fn pages_timeout_can_resume_after_dropping_the_build_and_push_plan() {
    let log: Log = Arc::default();
    let (mut flow, _, _) = publish(
        FakeRepositories {
            pages_timeout_once: std::sync::atomic::AtomicBool::new(true),
            ..FakeRepositories::with(present(), &log)
        },
        FakeBuilder::default(),
        FakePublisher {
            log: Some(log.clone()),
            ..FakePublisher::default()
        },
    );
    flow.lookup().expect("lookup");
    flow.build().expect("build");
    flow.plan().expect("plan");
    assert!(flow.pages_checkpoint().is_none());
    flow.push().expect("push");
    let checkpoint = flow.pages_checkpoint().expect("acknowledged push");
    drop(flow);
    assert_eq!(checkpoint.ensure(), Err(AccountError::Timeout));
    assert_eq!(checkpoint.ensure().as_deref(), Ok(SITE));
    let log = lock_or_recover(&log);
    assert_eq!(&log[log.len() - 3..], ["push", "pages", "pages"]);
    assert_eq!(log.iter().filter(|entry| *entry == "push").count(), 1);
}
