//! The steps of one docs-site publish. Each is a plain method that the UI runs on
//! the background executor; `docs_site.rs` states the order and the rules.

use std::path::PathBuf;
use std::sync::Arc;

use pica_export::{CancelToken as ExportCancel, DocsSite, ExportError, SITE_SUMMARY};
use pica_git::{CancelToken, GitError};

use super::address::{pages_root, site_address};
use super::stage::{Built, Stage};
use super::{BuiltSite, Canceller, DocsError, DocsServices, Preview};
use crate::git;
use crate::github::publish::{PlanSummary, PublishTarget};
use crate::github::service::{
    AccountError, CreatedRepository, DOCS_NAME, DocsRepository, PAGES_BRANCH, RepositoryService,
};
use crate::i18n;
use crate::task_center::work::{Operation, ProgressReporter, PublishProgress};

/// The name of the private folder the built site is written to.
const SITE_FOLDER: &str = "site";
/// The name of the private folder the overview page is written to.
const ROOT_FOLDER: &str = "root";

/// One publish of the docs site, from the repository to Pages.
pub struct DocsSitePublish {
    services: DocsServices,
    folder: String,
    cache: PathBuf,
    /// Holds the built site until the plan has read it.
    work: tempfile::TempDir,
    canceller: Canceller,
    stage: Stage,
    progress: Option<PublishProgress>,
}

impl DocsSitePublish {
    /// A publish of the workspace folder `folder`, whose clones live in `cache`.
    ///
    /// # Errors
    ///
    /// [`DocsError::Io`] when the private folder for the build cannot be made.
    pub fn new(services: DocsServices, folder: String, cache: PathBuf) -> Result<Self, DocsError> {
        Ok(Self {
            services,
            folder,
            cache,
            work: tempfile::tempdir()?,
            canceller: Canceller {
                git: CancelToken::new(),
                export: ExportCancel::new(),
            },
            stage: Stage::Started,
            progress: None,
        })
    }

    /// The workspace the site is built from, when the builder knows it.
    #[must_use]
    pub(crate) fn source(&self) -> Option<super::SiteSource> {
        self.services.builder.source()
    }

    /// A handle that cancels this publish from elsewhere.
    #[must_use]
    pub fn canceller(&self) -> Canceller {
        self.canceller.clone()
    }

    pub(super) fn set_progress(&mut self, progress: PublishProgress) {
        self.progress = Some(progress);
    }

    fn report(&self, operation: Operation) {
        if let Some(progress) = &self.progress {
            progress.report(operation);
        }
    }

    /// Step 1: looks up `<login>/docs` and asks whether its push is possible
    /// at all. Reads only; nothing is created.
    ///
    /// # Errors
    ///
    /// [`DocsError::Cancelled`], [`DocsError::OutOfOrder`], [`DocsError::Account`]
    /// and [`DocsError::Git`] when no push of this publish can reach the
    /// repository (see [`DocsSitePublish::check_target`]).
    pub fn lookup(&mut self) -> Result<DocsRepository, DocsError> {
        if !matches!(self.stage, Stage::Started) {
            return Err(DocsError::OutOfOrder);
        }
        self.check_cancelled()?;
        let docs = self.services.repositories.find_docs_repository()?;
        self.check_cancelled()?;
        self.report(Operation::CheckTarget);
        self.check_target(&docs)?;
        self.stage = Stage::Looked(docs.clone());
        Ok(docs)
    }

    /// Says whether the push of this publish can reach the docs repository at
    /// all, while nothing is built and no repository is created: with
    /// `git send-pack` (#222) a repository at an HTTPS address that the user's
    /// git config does not rewrite to SSH is refused here, with the reason,
    /// instead of after a missing repository was created for it.
    fn check_target(&self, docs: &DocsRepository) -> Result<(), DocsError> {
        let target = PublishTarget {
            site: self.work.path().join(SITE_FOLDER),
            cache: self.cache.clone(),
            url: docs.clone_url(),
            branch: PAGES_BRANCH.to_owned(),
            folder: self.folder.clone(),
        };
        self.services
            .publisher
            .check_target(&target, &self.canceller.git)
            .map_err(git_error)?;
        Ok(())
    }

    /// Step 2: builds the site into the private folder, at the address it will
    /// have.
    ///
    /// # Errors
    ///
    /// [`DocsError::Cancelled`], [`DocsError::OutOfOrder`],
    /// [`DocsError::NoPagesAddress`] and [`DocsError::Build`].
    pub fn build(&mut self) -> Result<BuiltSite, DocsError> {
        let Stage::Looked(docs) = self.stage.clone() else {
            return Err(DocsError::OutOfOrder);
        };
        self.check_cancelled()?;
        let address = site_address(&pages_root(&docs.clone_url())?, &self.folder);
        let output = self.work.path().join(SITE_FOLDER);
        self.report(Operation::CollectPages);
        let site = self
            .services
            .builder
            .build(&output, &address, &self.canceller.export, &mut |progress| {
                self.report(Operation::Build(progress));
            })
            .map_err(build_error)?;
        self.stage = Stage::Built(Built {
            docs,
            site: site.clone(),
            address,
        });
        Ok(site)
    }

    /// Step 3: describes the change, and creates nothing. An existing
    /// repository's branch is fetched and the site staged on it, which reads the
    /// remote and writes nothing there. A missing repository has no branch to
    /// compare with, so every page and asset is an addition.
    ///
    /// # Errors
    ///
    /// [`DocsError::Cancelled`], [`DocsError::OutOfOrder`],
    /// [`DocsError::Account`] and [`DocsError::Git`].
    pub fn plan(&mut self) -> Result<Preview, DocsError> {
        let Stage::Built(built) = self.stage.clone() else {
            return Err(DocsError::OutOfOrder);
        };
        self.check_cancelled()?;
        let (summary, enables_pages, root) = self.describe(&built)?;
        let preview = Preview {
            built: built.site.clone(),
            plan: summary.clone(),
            address: built.address.clone(),
            repository: format!("{}/{DOCS_NAME}", built.docs.owner()),
            creates_repository: matches!(built.docs, DocsRepository::Absent { .. }),
            enables_pages,
            root_conflict: root.conflict,
            root_skipped: root.skipped,
        };
        self.stage = Stage::Planned(built);
        Ok(preview)
    }

    /// Entry point of the generated workspace site while the plan is in review.
    pub(super) fn local_preview(&self) -> Option<url::Url> {
        if !matches!(self.stage, Stage::Planned(_)) {
            return None;
        }
        let index = self.work.path().join(SITE_FOLDER).join("index.html");
        if !index.is_file() {
            return None;
        }
        url::Url::from_file_path(index).ok()
    }

    /// Step 4, after the user confirmed the preview: creates the repository if
    /// it is missing, then pushes the change that was shown. Returns the
    /// repository the site went to.
    ///
    /// # Errors
    ///
    /// [`DocsError::Cancelled`], [`DocsError::OutOfOrder`],
    /// [`DocsError::VisibilityChanged`], [`DocsError::Build`] (the list can no
    /// longer be read), [`DocsError::Account`] (a name that is taken, for one)
    /// and [`DocsError::Git`].
    pub fn push(&mut self) -> Result<CreatedRepository, DocsError> {
        let Stage::Planned(built) = self.stage.clone() else {
            return Err(DocsError::OutOfOrder);
        };
        self.check_cancelled()?;
        self.report(Operation::CheckVisibility);
        self.ensure_visibility_unchanged(&built)?;
        self.check_cancelled()?;
        let repository = match built.docs {
            DocsRepository::Present(repository) => repository,
            DocsRepository::Absent { .. } => {
                self.report(Operation::CreateRepository);
                let created = self.services.repositories.create_docs_repository()?;
                self.check_cancelled()?;
                // The new repository has no branch yet, so the site is staged
                // on it again, as the push will see it.
                self.stage_on(&created.clone_url, &built.docs)?;
                created
            }
        };
        let auth = self.services.repositories.git_auth()?;
        self.check_cancelled()?;
        self.report(Operation::Upload);
        self.services
            .publisher
            .push(auth.as_ref(), &self.canceller.git)
            .map_err(|error| match error {
                GitError::Timeout(duration) => DocsError::PushTimeout(duration),
                GitError::Cancelled => DocsError::PushCancelled,
                other => DocsError::Git(other),
            })?;
        self.stage = Stage::Pushed(repository.clone());
        Ok(repository)
    }

    /// Refuses to push a site built before the user changed which pages it
    /// shows (a page hidden while "building…" ran would otherwise go public).
    fn ensure_visibility_unchanged(&self, built: &Built) -> Result<(), DocsError> {
        let (Some(before), Some(now)) = (
            built.site.visibility_digest.as_ref(),
            self.services.builder.visibility_digest(),
        ) else {
            return Ok(());
        };
        if now.map_err(DocsError::Build)? == *before {
            Ok(())
        } else {
            Err(DocsError::VisibilityChanged)
        }
    }

    /// A confirmed push can proceed to Pages independently of the build.
    pub(super) fn pages_checkpoint(&self) -> Option<PagesCheckpoint> {
        let Stage::Pushed(repository) = &self.stage else {
            return None;
        };
        Some(PagesCheckpoint {
            repository: repository.clone(),
            repositories: Arc::clone(&self.services.repositories),
            folder: self.folder.clone(),
        })
    }

    /// The change a plan of `built` makes, whether Pages must be turned on, and
    /// the root file that kept the overview page out, if any.
    fn describe(&self, built: &Built) -> Result<(PlanSummary, bool, RootNote), DocsError> {
        match &built.docs {
            DocsRepository::Present(repository) => {
                self.report(Operation::CheckPages);
                let pages_on = self
                    .services
                    .repositories
                    .pages_address(repository)?
                    .is_some();
                let (summary, conflict) = self.stage_on(&repository.clone_url, &built.docs)?;
                Ok((summary, !pages_on, conflict))
            }
            DocsRepository::Absent { .. } => {
                let files = built.site.pages + built.site.assets;
                let summary = PlanSummary {
                    added: files + self.new_root_file_count(built)?,
                    modified: 0,
                    removed: 0,
                };
                Ok((summary, true, RootNote::default()))
            }
        }
    }

    /// Stages the built site, and the overview page of the branch, on the Pages
    /// branch of the repository at `url` and says what would change there, with
    /// the root file that kept the overview page out, if any. It fetches the
    /// branch and writes nothing to the remote.
    fn stage_on(
        &self,
        url: &str,
        docs: &DocsRepository,
    ) -> Result<(PlanSummary, RootNote), DocsError> {
        let target = PublishTarget {
            site: self.work.path().join(SITE_FOLDER),
            cache: self.cache.clone(),
            url: url.to_owned(),
            branch: PAGES_BRANCH.to_owned(),
            folder: self.folder.clone(),
        };
        self.check_cancelled()?;
        self.report(Operation::CompareBranch);
        let auth = self.services.repositories.git_auth()?;
        let summary = self
            .services
            .publisher
            .plan(&target, auth.as_ref(), &self.canceller.git)
            .map_err(git_error)?;
        self.add_root(summary, docs)
    }

    /// Adds the overview page of the docs branch to the staged plan. A root
    /// file of the user's own leaves the page out and is reported, and the
    /// publish goes on without it.
    fn add_root(
        &self,
        summary: PlanSummary,
        docs: &DocsRepository,
    ) -> Result<(PlanSummary, RootNote), DocsError> {
        self.check_cancelled()?;
        self.report(Operation::BuildOverview);
        let sites = self.services.publisher.sites().map_err(git_error)?;
        let sites = sites
            .into_iter()
            .map(|site| DocsSite {
                folder: site.folder,
                summary: site.summary,
            })
            .collect();
        let dir = self.fresh_root_folder()?;
        self.services
            .builder
            .build_index(&dir, &self.index_title(docs), sites, &self.canceller.export)
            .map_err(build_error)?;
        self.check_cancelled()?;
        match self
            .services
            .publisher
            .add_root_files(&dir, &self.canceller.git)
        {
            Ok(with_root) => Ok((with_root, RootNote::default())),
            Err(GitError::RootFileNotOwned { path }) => Ok((
                summary,
                RootNote {
                    conflict: Some(path),
                    skipped: None,
                },
            )),
            Err(GitError::Cancelled) => Err(DocsError::Cancelled),
            // Any other refusal (a folder that collides with the page's assets,
            // a manifest that is a folder) leaves the plan as it was: the
            // sites are published without the overview page.
            Err(error) => Ok((
                summary,
                RootNote {
                    conflict: None,
                    skipped: Some(git::describe(&error).to_string()),
                },
            )),
        }
    }

    /// How many files the overview page of a branch that does not exist yet
    /// would add: the page for this folder's own site alone.
    fn new_root_file_count(&self, built: &Built) -> Result<usize, DocsError> {
        self.check_cancelled()?;
        self.report(Operation::BuildOverview);
        let summary =
            std::fs::read_to_string(self.work.path().join(SITE_FOLDER).join(SITE_SUMMARY)).ok();
        let sites = summary
            .map(|summary| DocsSite {
                folder: self.folder.clone(),
                summary,
            })
            .into_iter()
            .collect();
        let dir = self.fresh_root_folder()?;
        let files = self
            .services
            .builder
            .build_index(
                &dir,
                &self.index_title(&built.docs),
                sites,
                &self.canceller.export,
            )
            .map_err(build_error)?;
        Ok(files.len())
    }

    /// An empty private folder for the overview page.
    fn fresh_root_folder(&self) -> Result<PathBuf, DocsError> {
        let dir = self.work.path().join(ROOT_FOLDER);
        match std::fs::remove_dir_all(&dir) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
        std::fs::create_dir_all(&dir)?;
        Ok(dir)
    }

    /// The heading of the overview page, in the interface language.
    fn index_title(&self, docs: &DocsRepository) -> String {
        i18n::text(
            "github.docs_index_title",
            &[("login".to_owned(), docs.owner().to_owned())],
            "docs",
        )
        .to_string()
    }

    fn check_cancelled(&self) -> Result<(), DocsError> {
        if self.canceller.git.is_cancelled() || self.canceller.export.is_cancelled() {
            Err(DocsError::Cancelled)
        } else {
            Ok(())
        }
    }
}

/// The only data needed to recheck Pages after an acknowledged push.
#[derive(Clone)]
pub(super) struct PagesCheckpoint {
    repository: CreatedRepository,
    repositories: Arc<dyn RepositoryService>,
    folder: String,
}

impl PagesCheckpoint {
    pub(super) fn folder(&self) -> &str {
        &self.folder
    }

    pub(super) fn owner(&self) -> &str {
        &self.repository.owner
    }

    #[cfg(test)]
    pub(super) fn ensure(&self) -> Result<String, AccountError> {
        self.ensure_cancellable(&pica_workspace::ScanCancel::new())
    }

    pub(super) fn ensure_cancellable(
        &self,
        cancel: &pica_workspace::ScanCancel,
    ) -> Result<String, AccountError> {
        let root = self
            .repositories
            .ensure_pages_cancellable(&self.repository, cancel)?;
        Ok(site_address(&root, &self.folder))
    }
}

/// A git failure, preserving cancellation.
fn git_error(error: GitError) -> DocsError {
    match error {
        GitError::Cancelled => DocsError::Cancelled,
        other => DocsError::Git(other),
    }
}

/// A build failure of the root step; a cancel stays a cancel.
fn build_error(error: ExportError) -> DocsError {
    match error {
        ExportError::Cancelled => DocsError::Cancelled,
        other => DocsError::Build(other),
    }
}

/// Why the overview page is not part of a plan, if it is not.
#[derive(Default)]
struct RootNote {
    /// A root file of the user's own that was left alone.
    conflict: Option<String>,
    /// Another reason the page was skipped, in words.
    skipped: Option<String>,
}
