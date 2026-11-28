//! The docs-site steps with fakes: GitHub, the site build and the git publish.
//! One log records the order of the calls across all three fakes, so the tests
//! can check that Pages comes after the push and the push after the plan.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use pica_export::{CancelToken as ExportCancel, ExportError, SiteIssue, SiteIssueKind};
use pica_git::{CancelToken, GitError, HttpsAuth};
use secrecy::SecretString;

use super::*;
use crate::github::publish::{PlanSummary, PublishTarget, SitePublisher};
use crate::github::service::{AccountError, CreatedRepository, NewRepository, RepositoryService};

/// The folder of the workspace in these tests: CJK, emoji and a space.
const FOLDER: &str = "笔记 本 🙂";
/// The address of the folder under the docs repository's Pages site.
const SITE: &str = "https://octo-cat.github.io/docs/%E7%AC%94%E8%AE%B0%20%E6%9C%AC%20%F0%9F%99%82/";

type Log = Arc<Mutex<Vec<String>>>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn record(log: &Log, entry: &str) {
    lock(log).push(entry.to_owned());
}

/// The docs repository, as GitHub returns it: the owner in mixed case.
fn docs_repository() -> CreatedRepository {
    CreatedRepository {
        owner: "Octo-Cat".to_owned(),
        name: "docs".to_owned(),
        clone_url: "https://github.com/Octo-Cat/docs.git".to_owned(),
        html_url: "https://github.com/Octo-Cat/docs".to_owned(),
    }
}

struct FakeRepositories {
    log: Log,
    signed_in: bool,
    fail_docs: bool,
}

impl RepositoryService for FakeRepositories {
    fn create_repository(
        &self,
        _request: &NewRepository,
    ) -> Result<CreatedRepository, AccountError> {
        Err(AccountError::Other("not used here".to_owned()))
    }

    fn ensure_docs_repository(&self) -> Result<CreatedRepository, AccountError> {
        record(&self.log, "docs");
        if self.fail_docs {
            return Err(AccountError::Network);
        }
        Ok(docs_repository())
    }

    fn ensure_pages(&self, repo: &CreatedRepository) -> Result<String, AccountError> {
        record(&self.log, "pages");
        assert_eq!(repo, &docs_repository(), "Pages is for the docs repository");
        Ok("https://octo-cat.github.io/docs/".to_owned())
    }

    fn git_auth(&self) -> Option<HttpsAuth> {
        self.signed_in.then(|| {
            HttpsAuth::github_token(
                SecretString::from("gho_docs_test_token".to_owned()),
                PathBuf::from("/opt/pica/pica"),
            )
        })
    }
}

#[derive(Default)]
struct FakeBuilder {
    log: Option<Log>,
    fail: bool,
    base_urls: Mutex<Vec<String>>,
}

impl SiteBuilder for FakeBuilder {
    fn build(
        &self,
        output: &Path,
        base_url: &str,
        cancel: &ExportCancel,
    ) -> Result<BuiltSite, ExportError> {
        if let Some(log) = &self.log {
            record(log, "build");
        }
        lock(&self.base_urls).push(base_url.to_owned());
        assert!(!output.exists(), "the site is written to a new folder");
        if cancel.is_cancelled() {
            return Err(ExportError::Cancelled);
        }
        if self.fail {
            return Err(ExportError::Io {
                context: "building the site".to_owned(),
                source: std::io::Error::other("no disk"),
            });
        }
        Ok(BuiltSite {
            pages: 2,
            assets: 1,
            issues: vec![SiteIssue {
                page: "a.md".to_owned(),
                kind: SiteIssueKind::BrokenLink,
                target: "missing.md".to_owned(),
            }],
        })
    }
}

#[derive(Default)]
struct FakePublisher {
    log: Option<Log>,
    fail_plan: bool,
    targets: Mutex<Vec<PublishTarget>>,
    pushed_with_auth: Mutex<Vec<bool>>,
    planned: AtomicBool,
}

impl SitePublisher for FakePublisher {
    fn plan(
        &self,
        target: &PublishTarget,
        _auth: Option<&HttpsAuth>,
        cancel: &CancelToken,
    ) -> Result<PlanSummary, GitError> {
        if let Some(log) = &self.log {
            record(log, "plan");
        }
        if cancel.is_cancelled() {
            return Err(GitError::Cancelled);
        }
        if self.fail_plan {
            return Err(GitError::NoRemote);
        }
        lock(&self.targets).push(target.clone());
        self.planned.store(true, Ordering::SeqCst);
        Ok(PlanSummary {
            added: 3,
            modified: 1,
            removed: 0,
        })
    }

    fn push(&self, auth: Option<&HttpsAuth>, _cancel: &CancelToken) -> Result<(), GitError> {
        if let Some(log) = &self.log {
            record(log, "push");
        }
        if !self.planned.load(Ordering::SeqCst) {
            return Err(GitError::StalePlan);
        }
        lock(&self.pushed_with_auth).push(auth.is_some());
        Ok(())
    }
}

/// A publish over fakes. `log` sees every call of the repositories, the builder
/// and the publisher.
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

fn signed_in() -> FakeRepositories {
    FakeRepositories {
        log: Arc::default(),
        signed_in: true,
        fail_docs: false,
    }
}

fn ordered_log() -> (Log, FakeRepositories, FakeBuilder, FakePublisher) {
    let log: Log = Arc::default();
    let repositories = FakeRepositories {
        log: Arc::clone(&log),
        ..signed_in()
    };
    let builder = FakeBuilder {
        log: Some(Arc::clone(&log)),
        ..FakeBuilder::default()
    };
    let publisher = FakePublisher {
        log: Some(Arc::clone(&log)),
        ..FakePublisher::default()
    };
    (log, repositories, builder, publisher)
}

#[test]
fn the_site_is_built_for_the_docs_address_of_the_folder() {
    let (mut flow, builder, _publisher) = publish(
        signed_in(),
        FakeBuilder::default(),
        FakePublisher::default(),
    );
    flow.ensure_repository().expect("the docs repository");
    flow.build().expect("built");
    assert_eq!(*lock(&builder.base_urls), [SITE.to_owned()]);
}

#[test]
fn the_plan_targets_gh_pages_in_the_folder_with_the_repository_and_credentials() {
    let (mut flow, _builder, publisher) = publish(
        signed_in(),
        FakeBuilder::default(),
        FakePublisher::default(),
    );
    flow.ensure_repository().expect("the docs repository");
    flow.build().expect("built");
    flow.plan().expect("planned");
    let targets = lock(&publisher.targets).clone();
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
        signed_in(),
        FakeBuilder::default(),
        FakePublisher::default(),
    );
    flow.ensure_repository().expect("the docs repository");
    flow.build().expect("built");
    let preview = flow.plan().expect("planned");
    assert_eq!(preview.built.pages, 2);
    assert_eq!(preview.built.assets, 1);
    assert_eq!(preview.built.issues.len(), 1);
    assert_eq!(
        preview.plan,
        PlanSummary {
            added: 3,
            modified: 1,
            removed: 0,
        }
    );
    assert_eq!(preview.address, SITE);
    assert_eq!(preview.repository, "Octo-Cat/docs");
}

#[test]
fn pages_comes_after_the_push_and_the_push_after_the_plan() {
    let (log, repositories, builder, publisher) = ordered_log();
    let (mut flow, _builder, publisher) = publish(repositories, builder, publisher);
    flow.ensure_repository().expect("the docs repository");
    flow.build().expect("built");
    flow.plan().expect("planned");
    flow.push().expect("pushed");
    let pages = flow.ensure_pages().expect("Pages is on");
    assert_eq!(pages, SITE);
    assert_eq!(
        *lock(&log),
        ["docs", "build", "plan", "push", "pages"],
        "the steps ran in order"
    );
    assert_eq!(*lock(&publisher.pushed_with_auth), [true]);
}

#[test]
fn each_step_refuses_to_run_before_the_step_it_needs() {
    let (mut early, _b, _p) = publish(
        signed_in(),
        FakeBuilder::default(),
        FakePublisher::default(),
    );
    assert!(matches!(early.build(), Err(DocsError::OutOfOrder)));
    assert!(matches!(early.plan(), Err(DocsError::OutOfOrder)));
    assert!(matches!(early.push(), Err(DocsError::OutOfOrder)));
    assert!(matches!(early.ensure_pages(), Err(DocsError::OutOfOrder)));

    let (mut unplanned, _b, _p) = publish(
        signed_in(),
        FakeBuilder::default(),
        FakePublisher::default(),
    );
    unplanned.ensure_repository().expect("the docs repository");
    unplanned.build().expect("built");
    assert!(matches!(unplanned.push(), Err(DocsError::OutOfOrder)));
    assert!(matches!(
        unplanned.ensure_pages(),
        Err(DocsError::OutOfOrder)
    ));
}

#[test]
fn pages_is_not_touched_before_the_push_succeeds() {
    let (log, repositories, builder, publisher) = ordered_log();
    let (mut flow, _b, _p) = publish(repositories, builder, publisher);
    flow.ensure_repository().expect("the docs repository");
    flow.build().expect("built");
    flow.plan().expect("planned");
    assert!(matches!(flow.ensure_pages(), Err(DocsError::OutOfOrder)));
    assert!(!lock(&log).contains(&"pages".to_owned()));
}

#[test]
fn cancelling_before_a_step_stops_that_step() {
    let (mut flow, builder, publisher) = publish(
        signed_in(),
        FakeBuilder::default(),
        FakePublisher::default(),
    );
    flow.ensure_repository().expect("the docs repository");
    flow.canceller().cancel();
    assert!(matches!(flow.build(), Err(DocsError::Cancelled)));
    assert!(lock(&builder.base_urls).is_empty(), "the build never ran");
    assert!(lock(&publisher.targets).is_empty());
}

#[test]
fn cancelling_after_the_plan_keeps_the_push_from_running() {
    let (mut flow, _b, publisher) = publish(
        signed_in(),
        FakeBuilder::default(),
        FakePublisher::default(),
    );
    flow.ensure_repository().expect("the docs repository");
    flow.build().expect("built");
    flow.plan().expect("planned");
    flow.canceller().cancel();
    assert!(matches!(flow.push(), Err(DocsError::Cancelled)));
    assert!(lock(&publisher.pushed_with_auth).is_empty());
}

#[test]
fn each_failure_keeps_the_kind_of_the_step_that_failed() {
    let (mut repos_failed, _b, _p) = publish(
        FakeRepositories {
            fail_docs: true,
            ..signed_in()
        },
        FakeBuilder::default(),
        FakePublisher::default(),
    );
    assert!(matches!(
        repos_failed.ensure_repository(),
        Err(DocsError::Account(AccountError::Network))
    ));

    let (mut build_failed, _b, _p) = publish(
        signed_in(),
        FakeBuilder {
            fail: true,
            ..FakeBuilder::default()
        },
        FakePublisher::default(),
    );
    build_failed
        .ensure_repository()
        .expect("the docs repository");
    assert!(matches!(build_failed.build(), Err(DocsError::Build(_))));

    let (mut plan_failed, _b, _p) = publish(
        signed_in(),
        FakeBuilder::default(),
        FakePublisher {
            fail_plan: true,
            ..FakePublisher::default()
        },
    );
    plan_failed
        .ensure_repository()
        .expect("the docs repository");
    plan_failed.build().expect("built");
    assert!(matches!(plan_failed.plan(), Err(DocsError::Git(_))));
}

#[test]
fn the_publish_asks_for_credentials_only_when_signed_in() {
    let (mut flow, _b, publisher) = publish(
        FakeRepositories {
            signed_in: false,
            ..signed_in()
        },
        FakeBuilder::default(),
        FakePublisher::default(),
    );
    flow.ensure_repository().expect("the docs repository");
    flow.build().expect("built");
    flow.plan().expect("planned");
    flow.push().expect("pushed");
    assert_eq!(*lock(&publisher.pushed_with_auth), [false]);
}

#[test]
fn a_site_address_encodes_the_folder_and_ends_with_one_slash() {
    assert_eq!(
        site_address("https://octo.github.io/docs/", "笔记"),
        "https://octo.github.io/docs/%E7%AC%94%E8%AE%B0/"
    );
    assert_eq!(
        site_address("https://octo.github.io/docs", "my notes"),
        "https://octo.github.io/docs/my%20notes/"
    );
}
