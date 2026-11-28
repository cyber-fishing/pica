//! The git side of publishing the docs site: staging the built site on the
//! `gh-pages` branch of the docs repository, and pushing exactly what was
//! staged. The docs-site flow runs git through [`SitePublisher`], so its steps
//! are tested with a fake that never touches git or the network.

use std::path::PathBuf;
use std::sync::Mutex;

use pica_git::{
    CancelToken, GitConfig, GitError, HttpsAuth, PublishPlan, PublishRequest, Publisher,
};

/// Where one site publish goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublishTarget {
    /// The built site, a folder of files.
    pub site: PathBuf,
    /// The private folder the work clones live in.
    pub cache: PathBuf,
    /// The repository address to push to.
    pub url: String,
    /// The branch that receives the site.
    pub branch: String,
    /// The folder of the branch that receives the site.
    pub folder: String,
}

/// What a plan would change, to show before the user confirms.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlanSummary {
    /// Files the branch does not have yet.
    pub added: usize,
    /// Files whose content changes.
    pub modified: usize,
    /// Files an earlier publish put there that the site no longer has.
    pub removed: usize,
}

/// The publish steps of the docs site. `plan` fetches the branch and stages the
/// site on it, and writes nothing to the remote. `push` sends exactly the plan
/// staged last.
pub trait SitePublisher: Send + Sync + 'static {
    /// Stages the site described by `target` and reports what would change.
    ///
    /// # Errors
    ///
    /// The errors of [`Publisher::plan`]: an unusable target, a failed fetch or
    /// missing credentials.
    fn plan(
        &self,
        target: &PublishTarget,
        auth: Option<&HttpsAuth>,
        cancel: &CancelToken,
    ) -> Result<PlanSummary, GitError>;

    /// Pushes the plan staged last, as one commit that is never forced.
    ///
    /// # Errors
    ///
    /// [`GitError::StalePlan`] when nothing was planned, and the errors of
    /// [`Publisher::push`].
    fn push(&self, auth: Option<&HttpsAuth>, cancel: &CancelToken) -> Result<(), GitError>;
}

/// The seam over `pica_git::Publisher`, which keeps the plan between its two
/// steps.
pub struct GitSitePublisher {
    publisher: Publisher,
    staged: Mutex<Option<PublishPlan>>,
}

impl GitSitePublisher {
    /// A publisher that runs git as `config` says.
    #[must_use]
    pub fn new(config: GitConfig) -> Self {
        Self {
            publisher: Publisher::new(config),
            staged: Mutex::new(None),
        }
    }
}

impl SitePublisher for GitSitePublisher {
    fn plan(
        &self,
        target: &PublishTarget,
        auth: Option<&HttpsAuth>,
        cancel: &CancelToken,
    ) -> Result<PlanSummary, GitError> {
        let request = PublishRequest {
            site: &target.site,
            cache: &target.cache,
            url: &target.url,
            branch: &target.branch,
            subdir: Some(&target.folder),
            replace_history: false,
        };
        let plan = self.publisher.plan(&request, cancel, auth)?;
        let summary = PlanSummary {
            added: plan.added.len(),
            modified: plan.modified.len(),
            removed: plan.removed.len(),
        };
        *self
            .staged
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(plan);
        Ok(summary)
    }

    fn push(&self, auth: Option<&HttpsAuth>, cancel: &CancelToken) -> Result<(), GitError> {
        let staged = self
            .staged
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        let plan = staged.ok_or(GitError::StalePlan)?;
        self.publisher.push(&plan, cancel, auth).map(|_| ())
    }
}
