//! Publishing the open workspace as a documentation site on the account's
//! GitHub Pages: the steps behind "Publish GitHub docs site…".
//!
//! [`DocsSitePublish`] holds one publish and runs its steps in order: the docs
//! repository, the build, the plan, the push and Pages. Each step is a method
//! over traits, so the order and the arguments are tested with fakes. The UI in
//! `docs_site/run.rs` runs each step in the background and asks for the user's
//! confirmation before the push.

mod run;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use pica_export::{CancelToken as ExportCancel, ExportError, SiteIssue};
use pica_git::{CancelToken, GitError};

pub(crate) use run::{SiteSource, start};

use super::publish::{PlanSummary, PublishTarget, SitePublisher};
use super::service::{AccountError, CreatedRepository, RepositoryService};
use crate::shell::links::percent_encode_path;

/// The branch the site is published to, and GitHub Pages builds from.
const BRANCH: &str = "gh-pages";
/// The name of the private folder the built site is written to.
const SITE_FOLDER: &str = "site";

/// What a site build produced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuiltSite {
    /// Pages written.
    pub pages: usize,
    /// Files in the `assets/` folder.
    pub assets: usize,
    /// Broken links and left-out resources.
    pub issues: Vec<SiteIssue>,
}

/// Builds the site of the open workspace.
pub trait SiteBuilder: Send + Sync + 'static {
    /// Writes the site into `output`, which is absent, with `base_url` as its
    /// public address.
    ///
    /// # Errors
    ///
    /// The errors of the site export, including [`ExportError::Cancelled`].
    fn build(
        &self,
        output: &Path,
        base_url: &str,
        cancel: &ExportCancel,
    ) -> Result<BuiltSite, ExportError>;
}

/// The services one publish runs on.
pub struct DocsServices {
    /// GitHub: the docs repository, Pages and the git credentials.
    pub repositories: Arc<dyn RepositoryService>,
    /// The site build.
    pub builder: Arc<dyn SiteBuilder>,
    /// The git side of the publish.
    pub publisher: Arc<dyn SitePublisher>,
}

/// What the user sees before the push: the site and the change it makes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preview {
    /// The built site.
    pub built: BuiltSite,
    /// The change on the branch.
    pub plan: PlanSummary,
    /// The address the site will have.
    pub address: String,
    /// The repository the site goes to, as `owner/name`.
    pub repository: String,
}

/// Why a publish step failed.
#[derive(Debug, thiserror::Error)]
pub enum DocsError {
    /// GitHub refused a request or could not be reached.
    #[error(transparent)]
    Account(#[from] AccountError),
    /// The site could not be built.
    #[error(transparent)]
    Build(ExportError),
    /// Git could not publish.
    #[error(transparent)]
    Git(#[from] GitError),
    /// The private folder for the build could not be made.
    #[error("cannot prepare the site folder: {0}")]
    Io(#[from] std::io::Error),
    /// The user cancelled the publish.
    #[error("the publish was cancelled")]
    Cancelled,
    /// A step ran before the step it needs.
    #[error("the docs site publish ran its steps out of order")]
    OutOfOrder,
}

/// Where the publish stands. Each step moves it on by one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Started,
    Repository,
    Built,
    Planned,
    Pushed,
}

/// Cancels a publish from another thread: the git and the export operations
/// stop where they can, and the next step does not start.
#[derive(Clone, Debug)]
pub struct Canceller {
    git: CancelToken,
    export: ExportCancel,
}

impl Canceller {
    /// Asks the running step to stop.
    pub fn cancel(&self) {
        self.git.cancel();
        self.export.cancel();
    }
}

/// One publish of the docs site, from the repository to Pages.
pub struct DocsSitePublish {
    services: DocsServices,
    folder: String,
    cache: PathBuf,
    /// Holds the built site until the plan has read it.
    work: tempfile::TempDir,
    canceller: Canceller,
    stage: Stage,
    repository: Option<CreatedRepository>,
    built: Option<BuiltSite>,
    address: Option<String>,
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
            repository: None,
            built: None,
            address: None,
        })
    }

    /// A handle that cancels this publish from elsewhere.
    #[must_use]
    pub fn canceller(&self) -> Canceller {
        self.canceller.clone()
    }

    /// Step 1: makes sure `<login>/docs` exists, and returns it.
    ///
    /// # Errors
    ///
    /// [`DocsError::Cancelled`], [`DocsError::OutOfOrder`] and
    /// [`DocsError::Account`].
    pub fn ensure_repository(&mut self) -> Result<CreatedRepository, DocsError> {
        self.expect(Stage::Started)?;
        self.check_cancelled()?;
        let repository = self.services.repositories.ensure_docs_repository()?;
        self.repository = Some(repository.clone());
        self.stage = Stage::Repository;
        Ok(repository)
    }

    /// Step 2: builds the site into the private folder, with the address it
    /// will have.
    ///
    /// # Errors
    ///
    /// [`DocsError::Cancelled`], [`DocsError::OutOfOrder`] and
    /// [`DocsError::Build`].
    pub fn build(&mut self) -> Result<BuiltSite, DocsError> {
        self.expect(Stage::Repository)?;
        self.check_cancelled()?;
        let address = self.site_address(&self.default_pages_root()?);
        let output = self.work.path().join(SITE_FOLDER);
        let built = self
            .services
            .builder
            .build(&output, &address, &self.canceller.export)
            .map_err(|error| match error {
                ExportError::Cancelled => DocsError::Cancelled,
                other => DocsError::Build(other),
            })?;
        self.address = Some(address);
        self.built = Some(built.clone());
        self.stage = Stage::Built;
        Ok(built)
    }

    /// Step 3: stages the site on the branch and describes the change. Nothing
    /// is pushed.
    ///
    /// # Errors
    ///
    /// [`DocsError::Cancelled`], [`DocsError::OutOfOrder`] and
    /// [`DocsError::Git`].
    pub fn plan(&mut self) -> Result<Preview, DocsError> {
        self.expect(Stage::Built)?;
        self.check_cancelled()?;
        let repository = self.repository_or_out_of_order()?;
        let target = PublishTarget {
            site: self.work.path().join(SITE_FOLDER),
            cache: self.cache.clone(),
            url: repository.clone_url,
            branch: BRANCH.to_owned(),
            folder: self.folder.clone(),
        };
        let auth = self.services.repositories.git_auth();
        let plan = self
            .services
            .publisher
            .plan(&target, auth.as_ref(), &self.canceller.git)?;
        self.stage = Stage::Planned;
        Ok(self.preview(plan))
    }

    /// Step 4, after the user confirmed the preview: pushes the staged plan.
    ///
    /// # Errors
    ///
    /// [`DocsError::Cancelled`], [`DocsError::OutOfOrder`] and
    /// [`DocsError::Git`].
    pub fn push(&mut self) -> Result<(), DocsError> {
        self.expect(Stage::Planned)?;
        self.check_cancelled()?;
        let auth = self.services.repositories.git_auth();
        self.services
            .publisher
            .push(auth.as_ref(), &self.canceller.git)?;
        self.stage = Stage::Pushed;
        Ok(())
    }

    /// Step 5: turns Pages on for the docs repository, unless it is on already,
    /// and returns the address of this folder's site. The push must have
    /// happened first, because Pages builds from the branch.
    ///
    /// # Errors
    ///
    /// [`DocsError::OutOfOrder`] and [`DocsError::Account`].
    pub fn ensure_pages(&mut self) -> Result<String, DocsError> {
        self.expect(Stage::Pushed)?;
        let repository = self.repository_or_out_of_order()?;
        let pages_root = self.services.repositories.ensure_pages(&repository)?;
        Ok(self.site_address(&pages_root))
    }

    /// Fails unless the publish stands at `stage`.
    fn expect(&self, stage: Stage) -> Result<(), DocsError> {
        if self.stage == stage {
            Ok(())
        } else {
            Err(DocsError::OutOfOrder)
        }
    }

    fn check_cancelled(&self) -> Result<(), DocsError> {
        if self.canceller.git.is_cancelled() || self.canceller.export.is_cancelled() {
            Err(DocsError::Cancelled)
        } else {
            Ok(())
        }
    }

    fn repository_or_out_of_order(&self) -> Result<CreatedRepository, DocsError> {
        self.repository.clone().ok_or(DocsError::OutOfOrder)
    }

    /// The Pages root the site would have before GitHub answers: the usual
    /// `https://<owner>.github.io/<repository>` address, in lower case.
    fn default_pages_root(&self) -> Result<String, DocsError> {
        let repository = self.repository_or_out_of_order()?;
        Ok(format!(
            "https://{}.github.io/{}",
            repository.owner.to_ascii_lowercase(),
            repository.name
        ))
    }

    /// The address of this workspace's folder under a Pages root.
    fn site_address(&self, pages_root: &str) -> String {
        site_address(pages_root, &self.folder)
    }

    fn preview(&self, plan: PlanSummary) -> Preview {
        Preview {
            built: self.built.clone().unwrap_or_else(|| BuiltSite {
                pages: 0,
                assets: 0,
                issues: Vec::new(),
            }),
            plan,
            address: self.address.clone().unwrap_or_default(),
            repository: self
                .repository
                .as_ref()
                .map(|repository| format!("{}/{}", repository.owner, repository.name))
                .unwrap_or_default(),
        }
    }
}

/// The address of `folder` under a Pages root, with the folder percent-encoded:
/// `https://octo.github.io/docs` and `笔记` give
/// `https://octo.github.io/docs/%E7%AC%94%E8%AE%B0/`.
#[must_use]
pub fn site_address(pages_root: &str, folder: &str) -> String {
    format!(
        "{}/{}/",
        pages_root.trim_end_matches('/'),
        percent_encode_path(folder)
    )
}
