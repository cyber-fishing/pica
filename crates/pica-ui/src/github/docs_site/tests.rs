//! The docs-site steps with fakes: GitHub, the site build and the git publish.
//! One log records the order of the calls across all three fakes, so the tests
//! can check that nothing is created before the confirmation, that Pages comes
//! after the push and that the push comes after the plan.

mod failures;
mod fakes;

use std::path::PathBuf;
use std::sync::Arc;

use fakes::{FakeBuilder, FakePublisher, FakeRepositories, Log, docs_repository};

use super::*;
use crate::github::lock_or_recover;
use crate::github::publish::PlanSummary;
use crate::github::service::{AccountError, DocsRepository};

/// The folder of the workspace in these tests: CJK, emoji and a space.
const FOLDER: &str = "笔记 本 🙂";
/// The address of the folder under the docs repository's Pages site.
const SITE: &str = "https://octo-cat.github.io/docs/%E7%AC%94%E8%AE%B0%20%E6%9C%AC%20%F0%9F%99%82/";

/// The repository that already exists.
fn present() -> DocsRepository {
    DocsRepository::Present(docs_repository())
}

/// The repository that does not exist yet, under the signed-in login.
fn absent() -> DocsRepository {
    DocsRepository::Absent {
        owner: "Octo-Cat".to_owned(),
    }
}

/// A publish over fakes, with the log shared by all of them.
fn publish(
    repositories: FakeRepositories,
    builder: FakeBuilder,
    publisher: FakePublisher,
) -> (DocsSitePublish, Arc<FakeBuilder>, Arc<FakePublisher>) {
    let builder = Arc::new(builder);
    let publisher = Arc::new(publisher);
    let services = DocsServices {
        repositories: Arc::new(repositories),
        builder: Arc::clone(&builder) as Arc<dyn SiteBuilder>,
        publisher: Arc::clone(&publisher) as Arc<dyn SitePublisher>,
    };
    let flow = DocsSitePublish::new(services, FOLDER.to_owned(), PathBuf::from("/private/cache"))
        .expect("a publish");
    (flow, builder, publisher)
}

pub(super) fn planned_review() -> (DocsSitePublish, Preview, Log) {
    let (log, mut flow, _, _) = logged(present());
    flow.lookup().expect("lookup");
    flow.build().expect("build");
    assert!(flow.local_preview().is_none());
    let preview = flow.plan().expect("plan");
    (flow, preview, log)
}

/// A publish whose every fake records into one log.
fn logged(docs: DocsRepository) -> (Log, DocsSitePublish, Arc<FakeBuilder>, Arc<FakePublisher>) {
    let log: Log = Arc::default();
    let repositories = FakeRepositories::with(docs, &log);
    let builder = FakeBuilder {
        log: Some(Arc::clone(&log)),
        ..FakeBuilder::default()
    };
    let publisher = FakePublisher {
        log: Some(Arc::clone(&log)),
        ..FakePublisher::default()
    };
    let (flow, builder, publisher) = publish(repositories, builder, publisher);
    (log, flow, builder, publisher)
}

fn entries(log: &Log) -> Vec<String> {
    lock_or_recover(log).clone()
}

#[test]
fn the_site_is_built_for_the_docs_address_of_the_folder() {
    let (mut flow, builder, _publisher) = publish(
        FakeRepositories::with(present(), &Arc::default()),
        FakeBuilder::default(),
        FakePublisher::default(),
    );
    flow.lookup().expect("looked up");
    flow.build().expect("built");
    assert_eq!(*lock_or_recover(&builder.base_urls), [SITE.to_owned()]);
}

#[test]
fn the_plan_targets_gh_pages_in_the_folder_with_the_repository_and_credentials() {
    let (mut flow, _builder, publisher) = publish(
        FakeRepositories::with(present(), &Arc::default()),
        FakeBuilder::default(),
        FakePublisher::default(),
    );
    flow.lookup().expect("looked up");
    flow.build().expect("built");
    flow.plan().expect("planned");
    let targets = lock_or_recover(&publisher.targets).clone();
    assert_eq!(targets.len(), 1);
    let target = &targets[0];
    assert_eq!(target.url, "https://github.com/Octo-Cat/docs.git");
    assert_eq!(target.branch, "gh-pages");
    assert_eq!(target.folder, FOLDER);
    assert_eq!(target.cache, PathBuf::from("/private/cache"));
    assert!(target.site.ends_with("site"), "{:?}", target.site);
}

#[test]
fn the_preview_shows_pages_assets_warnings_the_change_and_the_address() {
    let (mut flow, _builder, _publisher) = publish(
        FakeRepositories::with(present(), &Arc::default()),
        FakeBuilder::default(),
        FakePublisher::default(),
    );
    flow.lookup().expect("looked up");
    flow.build().expect("built");
    let preview = flow.plan().expect("planned");
    assert_eq!(preview.built.pages, 2);
    assert_eq!(preview.built.assets, 1);
    assert_eq!(preview.built.issues.len(), 1);
    assert_eq!(
        preview.plan,
        PlanSummary {
            added: 5,
            modified: 1,
            removed: 0,
        },
        "the plan with the root files in it"
    );
    assert_eq!(preview.root_conflict, None);
    assert_eq!(preview.address, SITE);
    assert_eq!(preview.repository, "Octo-Cat/docs");
    assert!(!preview.creates_repository, "the repository exists");
    assert!(preview.enables_pages, "Pages is off");
}

#[test]
fn a_missing_repository_is_previewed_as_created_with_every_file_added() {
    let (log, mut flow, _builder, publisher) = logged(absent());
    flow.lookup().expect("looked up");
    flow.build().expect("built");
    let preview = flow.plan().expect("planned");
    assert!(preview.creates_repository);
    assert!(preview.enables_pages);
    assert_eq!(
        preview.plan,
        PlanSummary {
            added: 5,
            modified: 0,
            removed: 0,
        },
        "the build's pages and assets, and the overview page, are all additions"
    );
    assert_eq!(preview.repository, "Octo-Cat/docs");
    assert_eq!(preview.address, SITE);
    assert!(
        lock_or_recover(&publisher.targets).is_empty(),
        "no remote is read"
    );
    assert_eq!(entries(&log), ["lookup", "build"]);
}

#[test]
fn nothing_is_created_before_the_confirmation_and_cancelling_creates_nothing() {
    let (log, mut flow, _builder, publisher) = logged(absent());
    flow.lookup().expect("looked up");
    flow.build().expect("built");
    flow.plan().expect("planned");
    assert!(!entries(&log).contains(&"create".to_owned()));

    flow.canceller().cancel();
    assert!(matches!(flow.push(), Err(DocsError::Cancelled)));
    assert!(
        !entries(&log).contains(&"create".to_owned()),
        "still nothing"
    );
    assert!(lock_or_recover(&publisher.pushed_with_auth).is_empty());
}

#[test]
fn a_missing_repository_is_created_only_at_the_push_and_planned_against_it() {
    let (log, mut flow, _builder, publisher) = logged(absent());
    flow.lookup().expect("looked up");
    flow.build().expect("built");
    flow.plan().expect("planned");
    let repository = flow.push().expect("pushed");
    assert_eq!(repository, docs_repository());
    let pages = flow
        .pages_checkpoint()
        .expect("acknowledged push")
        .ensure()
        .expect("Pages is on");
    assert_eq!(pages, SITE);
    assert_eq!(
        entries(&log),
        ["lookup", "build", "create", "plan", "push", "pages"],
        "the steps ran in order, with the creation after confirmation"
    );
    assert_eq!(*lock_or_recover(&publisher.pushed_with_auth), [true]);
}

#[test]
fn an_existing_repository_is_planned_before_the_confirmation_and_pushed_after_it() {
    let (log, mut flow, _builder, _publisher) = logged(present());
    flow.lookup().expect("looked up");
    flow.build().expect("built");
    flow.plan().expect("planned");
    flow.push().expect("pushed");
    flow.pages_checkpoint()
        .expect("acknowledged push")
        .ensure()
        .expect("Pages is on");
    assert_eq!(
        entries(&log),
        ["lookup", "build", "pages_address", "plan", "push", "pages"],
    );
}

#[test]
fn the_overview_page_is_made_from_the_branch_sites_and_added_to_the_plan() {
    let (mut flow, builder, publisher) = publish(
        FakeRepositories::with(present(), &Arc::default()),
        FakeBuilder::default(),
        FakePublisher::default(),
    );
    flow.lookup().expect("looked up");
    flow.build().expect("built");
    let preview = flow.plan().expect("planned");
    assert_eq!(preview.plan.added, 5, "the root files are counted");
    assert_eq!(*lock_or_recover(&publisher.root_added), 1);
    let indexes = lock_or_recover(&builder.indexes);
    assert_eq!(indexes.len(), 1);
    assert!(indexes[0].0.contains("Octo-Cat"), "{}", indexes[0].0);
    let folders: Vec<&str> = indexes[0].1.iter().map(|s| s.folder.as_str()).collect();
    assert_eq!(folders, ["旧 站", FOLDER]);
}

#[test]
fn a_missing_repository_counts_the_overview_page_of_its_only_site() {
    let (_log, mut flow, builder, _publisher) = logged(absent());
    flow.lookup().expect("looked up");
    flow.build().expect("built");
    let preview = flow.plan().expect("planned");
    assert_eq!(preview.plan.added, 3 + fakes::INDEX_FILES.len());
    let indexes = lock_or_recover(&builder.indexes);
    assert_eq!(indexes.len(), 1);
    assert!(indexes[0].1.len() <= 1, "only this folder's own site");
}

#[test]
fn a_foreign_root_file_is_a_warning_and_the_publish_goes_on() {
    let (mut flow, _builder, publisher) = publish(
        FakeRepositories::with(present(), &Arc::default()),
        FakeBuilder::default(),
        FakePublisher {
            foreign_root_file: Some("index.html".to_owned()),
            ..FakePublisher::default()
        },
    );
    flow.lookup().expect("looked up");
    flow.build().expect("built");
    let preview = flow.plan().expect("planned");
    assert_eq!(preview.root_conflict.as_deref(), Some("index.html"));
    assert_eq!(
        preview.plan,
        PlanSummary {
            added: 3,
            modified: 1,
            removed: 0,
        },
        "the plan without the root files"
    );
    flow.push().expect("the publish continues");
    assert_eq!(*lock_or_recover(&publisher.pushed_with_auth), [true]);
}

#[test]
fn cancelling_during_the_root_step_creates_and_pushes_nothing() {
    let (log, mut flow, _builder, publisher) = logged(absent());
    flow.lookup().expect("looked up");
    flow.build().expect("built");
    flow.canceller().cancel();
    assert!(matches!(flow.plan(), Err(DocsError::Cancelled)));

    let log2: Log = Arc::default();
    let (mut flow, _builder, publisher2) = publish(
        FakeRepositories::with(present(), &log2),
        FakeBuilder {
            cancel_index: true,
            ..FakeBuilder::default()
        },
        FakePublisher {
            log: Some(Arc::clone(&log2)),
            ..FakePublisher::default()
        },
    );
    flow.lookup().expect("looked up");
    flow.build().expect("built");
    assert!(matches!(flow.plan(), Err(DocsError::Cancelled)));
    assert_eq!(*lock_or_recover(&publisher2.root_added), 0);
    assert!(matches!(flow.push(), Err(DocsError::OutOfOrder)));
    assert!(!entries(&log2).contains(&"create".to_owned()));
    assert!(!entries(&log2).contains(&"push".to_owned()));
    assert!(!entries(&log).contains(&"create".to_owned()));
    assert!(lock_or_recover(&publisher.pushed_with_auth).is_empty());
}

#[test]
fn any_other_root_refusal_skips_the_overview_page_and_the_publish_goes_on() {
    let (mut flow, _builder, publisher) = publish(
        FakeRepositories::with(present(), &Arc::default()),
        FakeBuilder::default(),
        FakePublisher {
            unsafe_root_file: Some("assets".to_owned()),
            ..FakePublisher::default()
        },
    );
    flow.lookup().expect("looked up");
    flow.build().expect("built");
    let preview = flow.plan().expect("planned");
    assert_eq!(preview.root_conflict, None);
    assert!(preview.root_skipped.is_some());
    assert_eq!(preview.plan.added, 3, "the plan without the root files");
    flow.push().expect("the publish continues");
    assert_eq!(*lock_or_recover(&publisher.pushed_with_auth), [true]);
}
