//! Publishing the open workspace as a documentation site on the account's
//! GitHub Pages: the steps behind "Publish GitHub docs site…".
//!
//! [`DocsSitePublish`] holds one publish and runs its steps in order: look up
//! the docs repository (reads only), build, plan (reads only), then after the
//! user confirms, create the repository if it is missing, push and turn on
//! Pages. Nothing is created on GitHub before the confirmation. Each step is a
//! method over traits, so the order and the arguments are tested with fakes. The
//! UI in `docs_site/run.rs` runs each step in the background and asks for the
//! user's confirmation before anything is written.
//!
//! With `git send-pack` as the push command (Settings › Git, #222), which
//! cannot reach an HTTPS repository, the lookup step asks the publisher first
//! whether the push can reach the docs repository at all, so the publish stops
//! before the site is built and before a missing repository is created.

mod address;
mod run;
mod stage;
mod steps;
#[cfg(test)]
mod tests;

use std::path::Path;
use std::sync::Arc;

use pica_export::{
    CancelToken as ExportCancel, DocsSite, ExportError, SiteBuildProgress, SiteIssue,
};
use pica_git::{CancelToken, GitError};

pub(crate) use run::{SiteSource, start};
pub use steps::DocsSitePublish;

use super::publish::{PlanSummary, SitePublisher};
use super::service::{AccountError, RepositoryService};

/// What a site build produced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuiltSite {
    /// Pages written.
    pub pages: usize,
    /// Pages left out because the site hides them.
    pub hidden: usize,
    /// Entries of the visibility list that name nothing in the workspace.
    pub unmatched: Vec<String>,
    /// A fingerprint of what decided the hidden pages when the build started,
    /// to be compared with the current one before pushing; `None` when the
    /// builder cannot tell.
    pub visibility_digest: Option<String>,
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
        progress: &mut dyn FnMut(SiteBuildProgress),
    ) -> Result<BuiltSite, ExportError>;

    /// The fingerprint of what decides which pages the site leaves out right
    /// now (see [`BuiltSite::visibility_digest`]); `None` when the builder
    /// has no workspace of its own.
    ///
    /// # Errors
    ///
    /// A corrupt visibility list or a workspace that cannot be read.
    fn visibility_digest(&self) -> Option<Result<String, ExportError>> {
        None
    }

    /// The workspace the site is built from, so that "Manage…" can change what
    /// the site shows and the publish can start over. `None` when the builder
    /// has no workspace of its own.
    fn source(&self) -> Option<SiteSource> {
        None
    }

    /// Writes the overview page of the docs branch, with one card per site,
    /// into `output`, an empty folder. Returns the relative paths written.
    ///
    /// # Errors
    ///
    /// The errors of the page export, including [`ExportError::Cancelled`].
    fn build_index(
        &self,
        output: &Path,
        title: &str,
        sites: Vec<DocsSite>,
        cancel: &ExportCancel,
    ) -> Result<Vec<String>, ExportError>;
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
    /// Whether the repository does not exist yet and is created on confirmation.
    pub creates_repository: bool,
    /// Whether GitHub Pages is off and is turned on after the push.
    pub enables_pages: bool,
    /// A file of the docs root that is not Pica's, because of which no
    /// overview page is added.
    pub root_conflict: Option<String>,
    /// Why the overview page was skipped for another reason, when it was.
    pub root_skipped: Option<String>,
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
    /// The transfer deadline passed before Git acknowledged the push.
    #[error("the push exceeded its {0:?} deadline")]
    PushTimeout(std::time::Duration),
    /// The user stopped the transfer before Git acknowledged the push.
    #[error("the push was cancelled")]
    PushCancelled,
    /// The branch was pushed and the Pages configuration failed.
    #[error("the branch was pushed, but Pages could not be configured: {0}")]
    Pages(AccountError),
    /// The user cancelled the publish.
    #[error("the publish was cancelled")]
    Cancelled,
    /// A step ran before the step it needs.
    #[error("the docs site publish ran its steps out of order")]
    OutOfOrder,
    /// The docs repository's address is not one GitHub Pages serves.
    #[error("GitHub Pages has no address for the docs repository")]
    NoPagesAddress,
    /// Which pages the site shows changed after the site was built, so the
    /// built site is stale. Nothing was pushed.
    #[error("what the site shows changed while it was being built; nothing was pushed")]
    VisibilityChanged,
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
