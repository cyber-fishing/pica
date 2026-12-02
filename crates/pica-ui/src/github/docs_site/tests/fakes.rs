//! Fakes for the docs-site publish: GitHub, the site build and the git publish.
//! One log records the order of the calls across all three.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use pica_export::{CancelToken as ExportCancel, DocsSite, ExportError, SiteIssue, SiteIssueKind};
use pica_git::{CancelToken, GitError, HttpsAuth, PlannedSite};
use secrecy::SecretString;

use super::super::{BuiltSite, SiteBuilder};
use crate::github::lock_or_recover;
use crate::github::publish::{PlanSummary, PublishTarget, SitePublisher};
use crate::github::service::{
    AccountError, CreatedRepository, DocsRepository, NewRepository, RepositoryService,
};

pub(super) type Log = Arc<Mutex<Vec<String>>>;

pub(super) fn record(log: &Log, entry: &str) {
    lock_or_recover(log).push(entry.to_owned());
}

/// The docs repository, as GitHub returns it: the owner in mixed case.
pub(super) fn docs_repository() -> CreatedRepository {
    CreatedRepository {
        owner: "Octo-Cat".to_owned(),
        name: "docs".to_owned(),
        clone_url: "https://github.com/Octo-Cat/docs.git".to_owned(),
        html_url: "https://github.com/Octo-Cat/docs".to_owned(),
    }
}

/// The Pages root GitHub reports once the site is on.
pub(super) const PAGES_ROOT: &str = "https://octo-cat.github.io/docs/";

pub(super) struct FakeRepositories {
    pub(super) log: Log,
    pub(super) signed_in: bool,
    /// What the lookup finds.
    pub(super) docs: DocsRepository,
    /// Whether the lookup fails with a network error.
    pub(super) fail_lookup: bool,
    /// Whether the creation is refused because the name is taken.
    pub(super) name_taken: bool,
    /// Whether the repository's Pages site is built from another branch.
    pub(super) pages_elsewhere: bool,
    /// Whether Pages is on from the right branch already.
    pub(super) pages_on: bool,
    pub(super) pages_timeout_once: AtomicBool,
}

impl FakeRepositories {
    pub(super) fn with(docs: DocsRepository, log: &Log) -> Self {
        Self {
            log: Arc::clone(log),
            signed_in: true,
            docs,
            fail_lookup: false,
            name_taken: false,
            pages_elsewhere: false,
            pages_on: false,
            pages_timeout_once: AtomicBool::new(false),
        }
    }
}

impl RepositoryService for FakeRepositories {
    fn create_repository(
        &self,
        _request: &NewRepository,
    ) -> Result<CreatedRepository, AccountError> {
        Err(AccountError::Other("not used here".to_owned()))
    }

    fn find_docs_repository(&self) -> Result<DocsRepository, AccountError> {
        record(&self.log, "lookup");
        if self.fail_lookup {
            return Err(AccountError::Network);
        }
        Ok(self.docs.clone())
    }

    fn create_docs_repository(&self) -> Result<CreatedRepository, AccountError> {
        record(&self.log, "create");
        if self.name_taken {
            return Err(AccountError::Other("name taken".to_owned()));
        }
        Ok(docs_repository())
    }

    fn pages_address(&self, repo: &CreatedRepository) -> Result<Option<String>, AccountError> {
        record(&self.log, "pages_address");
        assert_eq!(repo, &docs_repository(), "Pages is for the docs repository");
        if self.pages_elsewhere {
            return Err(AccountError::Other("from another branch".to_owned()));
        }
        Ok(self.pages_on.then(|| PAGES_ROOT.to_owned()))
    }

    fn ensure_pages(&self, repo: &CreatedRepository) -> Result<String, AccountError> {
        record(&self.log, "pages");
        if self.pages_timeout_once.swap(false, Ordering::SeqCst) {
            return Err(AccountError::Timeout);
        }
        assert_eq!(repo, &docs_repository(), "Pages is for the docs repository");
        Ok(PAGES_ROOT.to_owned())
    }

    fn git_auth(&self) -> Result<Option<HttpsAuth>, AccountError> {
        Ok(self.signed_in.then(|| {
            HttpsAuth::github_token(
                SecretString::from("gho_docs_test_token".to_owned()),
                PathBuf::from("/opt/pica/pica"),
            )
        }))
    }
}

#[derive(Default)]
pub(super) struct FakeBuilder {
    pub(super) log: Option<Log>,
    pub(super) fail: bool,
    pub(super) base_urls: Mutex<Vec<String>>,
    /// Whether the overview page is cancelled while it is written.
    pub(super) cancel_index: bool,
    /// The titles and sites the overview page was asked for.
    pub(super) indexes: Mutex<Vec<(String, Vec<DocsSite>)>>,
    /// What decides the hidden pages right now; a test changes it to hide a
    /// page while the site is being built.
    pub(super) digest: Mutex<String>,
}

impl SiteBuilder for FakeBuilder {
    fn build(
        &self,
        output: &Path,
        base_url: &str,
        cancel: &ExportCancel,
        _progress: &mut dyn FnMut(pica_export::SiteBuildProgress),
    ) -> Result<BuiltSite, ExportError> {
        if let Some(log) = &self.log {
            record(log, "build");
        }
        lock_or_recover(&self.base_urls).push(base_url.to_owned());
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
        std::fs::create_dir(output)
            .and_then(|()| std::fs::write(output.join("index.html"), "<main>Docs fixture</main>"))
            .map_err(|source| ExportError::Io {
                context: "writing the site fixture".to_owned(),
                source,
            })?;
        Ok(BuiltSite {
            pages: 2,
            hidden: 1,
            unmatched: Vec::new(),
            visibility_digest: Some(lock_or_recover(&self.digest).clone()),
            assets: 1,
            issues: vec![SiteIssue {
                page: "a.md".to_owned(),
                kind: SiteIssueKind::BrokenLink,
                target: "missing.md".to_owned(),
            }],
        })
    }

    fn visibility_digest(&self) -> Option<Result<String, ExportError>> {
        Some(Ok(lock_or_recover(&self.digest).clone()))
    }

    fn build_index(
        &self,
        output: &Path,
        title: &str,
        sites: Vec<DocsSite>,
        cancel: &ExportCancel,
    ) -> Result<Vec<String>, ExportError> {
        assert!(
            output.is_dir() && output.read_dir().unwrap().next().is_none(),
            "the overview page is written to an empty folder"
        );
        if self.cancel_index || cancel.is_cancelled() {
            return Err(ExportError::Cancelled);
        }
        lock_or_recover(&self.indexes).push((title.to_owned(), sites));
        Ok(INDEX_FILES.iter().map(|file| (*file).to_owned()).collect())
    }
}

/// The files the fake overview page writes.
pub(super) const INDEX_FILES: [&str; 2] = ["assets/pica-docs.css", "index.html"];

#[derive(Default)]
pub(super) struct FakePublisher {
    pub(super) log: Option<Log>,
    pub(super) fail_check_target: Option<String>,
    pub(super) fail_plan: bool,
    pub(super) checked_targets: Mutex<Vec<PublishTarget>>,
    pub(super) targets: Mutex<Vec<PublishTarget>>,
    pub(super) pushed_with_auth: Mutex<Vec<bool>>,
    pub(super) planned: AtomicBool,
    /// A docs-root file that is not Pica's: adding root files fails with it.
    pub(super) foreign_root_file: Option<String>,
    /// Adding root files fails with this unsafe path.
    pub(super) unsafe_root_file: Option<String>,
    /// How many times the root files were added.
    pub(super) root_added: Mutex<usize>,
}

impl SitePublisher for FakePublisher {
    fn check_target(&self, target: &PublishTarget, cancel: &CancelToken) -> Result<(), GitError> {
        if cancel.is_cancelled() {
            return Err(GitError::Cancelled);
        }
        lock_or_recover(&self.checked_targets).push(target.clone());
        if let Some(scheme) = &self.fail_check_target {
            return Err(GitError::PushTransportUnsupported {
                scheme: scheme.clone(),
            });
        }
        Ok(())
    }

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
        lock_or_recover(&self.targets).push(target.clone());
        self.planned.store(true, Ordering::SeqCst);
        Ok(PlanSummary {
            added: 3,
            modified: 1,
            removed: 0,
        })
    }

    fn sites(&self) -> Result<Vec<PlannedSite>, GitError> {
        Ok(vec![
            PlannedSite {
                folder: "旧 站".to_owned(),
                summary: "{}".to_owned(),
            },
            PlannedSite {
                folder: "笔记 本 🙂".to_owned(),
                summary: "{}".to_owned(),
            },
        ])
    }

    fn add_root_files(&self, dir: &Path, cancel: &CancelToken) -> Result<PlanSummary, GitError> {
        if cancel.is_cancelled() {
            return Err(GitError::Cancelled);
        }
        assert!(dir.is_dir(), "the overview page is in a folder");
        if let Some(path) = &self.unsafe_root_file {
            return Err(GitError::UnsafePublishPath(path.clone()));
        }
        if let Some(path) = &self.foreign_root_file {
            return Err(GitError::RootFileNotOwned { path: path.clone() });
        }
        *lock_or_recover(&self.root_added) += 1;
        Ok(PlanSummary {
            added: 5,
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
        lock_or_recover(&self.pushed_with_auth).push(auth.is_some());
        Ok(())
    }
}
