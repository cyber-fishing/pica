//! The steps of one docs-site publish. Each is a plain method that the UI runs on
//! the background executor; `docs_site.rs` states the order and the rules.

use std::path::PathBuf;

use pica_export::{CancelToken as ExportCancel, ExportError};
use pica_git::CancelToken;

use super::address::{pages_root, site_address};
use super::stage::{Built, Stage};
use super::{BuiltSite, Canceller, DocsError, DocsServices, Preview};
use crate::github::publish::{PlanSummary, PublishTarget};
use crate::github::service::{CreatedRepository, DOCS_NAME, DocsRepository, PAGES_BRANCH};

/// The name of the private folder the built site is written to.
const SITE_FOLDER: &str = "site";

/// One publish of the docs site, from the repository to Pages.
pub struct DocsSitePublish {
    services: DocsServices,
    folder: String,
    cache: PathBuf,
    /// Holds the built site until the plan has read it.
    work: tempfile::TempDir,
    canceller: Canceller,
    stage: Stage,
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
        })
    }

    /// A handle that cancels this publish from elsewhere.
    #[must_use]
    pub fn canceller(&self) -> Canceller {
        self.canceller.clone()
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
            .check_target(&target, &self.canceller.git)?;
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
        let site = self
            .services
            .builder
            .build(&output, &address, &self.canceller.export)
            .map_err(|error| match error {
                ExportError::Cancelled => DocsError::Cancelled,
                other => DocsError::Build(other),
            })?;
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
        let (summary, enables_pages) = self.describe(&built)?;
        let preview = Preview {
            built: built.site.clone(),
            plan: summary.clone(),
            address: built.address.clone(),
            repository: format!("{}/{DOCS_NAME}", built.docs.owner()),
            creates_repository: matches!(built.docs, DocsRepository::Absent { .. }),
            enables_pages,
        };
        self.stage = Stage::Planned(built);
        Ok(preview)
    }

    /// Step 4, after the user confirmed the preview: creates the repository if
    /// it is missing, then pushes the change that was shown. Returns the
    /// repository the site went to.
    ///
    /// # Errors
    ///
    /// [`DocsError::Cancelled`], [`DocsError::OutOfOrder`],
    /// [`DocsError::Account`] (a name that is taken, for one) and
    /// [`DocsError::Git`].
    pub fn push(&mut self) -> Result<CreatedRepository, DocsError> {
        let Stage::Planned(built) = self.stage.clone() else {
            return Err(DocsError::OutOfOrder);
        };
        self.check_cancelled()?;
        let repository = match built.docs {
            DocsRepository::Present(repository) => repository,
            DocsRepository::Absent { .. } => {
                let created = self.services.repositories.create_docs_repository()?;
                // The new repository has no branch yet, so the site is staged
                // on it again, as the push will see it.
                self.stage_on(&created.clone_url)?;
                created
            }
        };
        let auth = self.services.repositories.git_auth()?;
        self.services
            .publisher
            .push(auth.as_ref(), &self.canceller.git)?;
        self.stage = Stage::Pushed(repository.clone());
        Ok(repository)
    }

    /// Step 5: turns Pages on for the docs repository, unless it is on already,
    /// and returns the address of this folder's site. Pages builds from the
    /// branch the push updated, so this comes after the push.
    ///
    /// # Errors
    ///
    /// [`DocsError::OutOfOrder`] and [`DocsError::Account`].
    pub fn ensure_pages(&mut self) -> Result<String, DocsError> {
        let Stage::Pushed(repository) = self.stage.clone() else {
            return Err(DocsError::OutOfOrder);
        };
        let root = self.services.repositories.ensure_pages(&repository)?;
        Ok(site_address(&root, &self.folder))
    }

    /// The change a plan of `built` makes, and whether Pages must be turned on.
    fn describe(&self, built: &Built) -> Result<(PlanSummary, bool), DocsError> {
        match &built.docs {
            DocsRepository::Present(repository) => {
                let pages_on = self
                    .services
                    .repositories
                    .pages_address(repository)?
                    .is_some();
                let summary = self.stage_on(&repository.clone_url)?;
                Ok((summary, !pages_on))
            }
            DocsRepository::Absent { .. } => {
                let files = built.site.pages + built.site.assets;
                let summary = PlanSummary {
                    added: files,
                    modified: 0,
                    removed: 0,
                };
                Ok((summary, true))
            }
        }
    }

    /// Stages the built site on the Pages branch of the repository at `url` and
    /// says what would change there. It fetches the branch and writes nothing to
    /// the remote.
    fn stage_on(&self, url: &str) -> Result<PlanSummary, DocsError> {
        let target = PublishTarget {
            site: self.work.path().join(SITE_FOLDER),
            cache: self.cache.clone(),
            url: url.to_owned(),
            branch: PAGES_BRANCH.to_owned(),
            folder: self.folder.clone(),
        };
        let auth = self.services.repositories.git_auth()?;
        let summary = self
            .services
            .publisher
            .plan(&target, auth.as_ref(), &self.canceller.git)?;
        Ok(summary)
    }

    fn check_cancelled(&self) -> Result<(), DocsError> {
        if self.canceller.git.is_cancelled() || self.canceller.export.is_cancelled() {
            Err(DocsError::Cancelled)
        } else {
            Ok(())
        }
    }
}
