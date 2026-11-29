//! The git side of publishing the docs site: staging the built site on the
//! `gh-pages` branch of the docs repository, and pushing exactly what was
//! staged. The docs-site flow runs git through [`SitePublisher`], so its steps
//! are tested with a fake that never touches git or the network.
//!
//! The publisher runs git as its `GitConfig` says, push command included
//! (#222): with `git send-pack`, a repository the command cannot reach is
//! refused by [`SitePublisher::check_target`] before anything is built or
//! created, and `plan` stages only where the push can go.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use pica_git::{
    CancelToken, GitConfig, GitError, HttpsAuth, PlannedSite, PublishPlan, PublishRequest,
    Publisher,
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
    /// Says whether the site can be published to `target` at all, to ask
    /// before anything is built, fetched or created. With `git push` it is
    /// always possible; with `git send-pack` a repository the command cannot
    /// reach (HTTPS, unless the user's git config rewrites it to SSH) is
    /// [`GitError::PushTransportUnsupported`]. Nothing leaves the machine.
    ///
    /// # Errors
    ///
    /// [`GitError::CredentialsInUrl`] and [`GitError::InvalidPublishTarget`]
    /// for a target that cannot be used, and
    /// [`GitError::PushTransportUnsupported`] as described above.
    fn check_target(&self, target: &PublishTarget, cancel: &CancelToken) -> Result<(), GitError>;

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

    /// The Pica sites on the branch of the plan staged last, this folder's
    /// included.
    ///
    /// # Errors
    ///
    /// [`GitError::StalePlan`] when nothing was planned, and the errors of
    /// [`Publisher::sites_in_plan`].
    fn sites(&self) -> Result<Vec<PlannedSite>, GitError>;

    /// Adds the files of `dir` at the branch root of the plan staged last and
    /// reports the change of the whole plan, root files included.
    ///
    /// # Errors
    ///
    /// [`GitError::StalePlan`] when nothing was planned,
    /// [`GitError::RootFileNotOwned`] (the plan is left as it was) and the
    /// errors of [`Publisher::add_root_files`].
    fn add_root_files(&self, dir: &Path, cancel: &CancelToken) -> Result<PlanSummary, GitError>;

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

/// The docs-site publish to `target`, in the terms of `pica_git::Publisher`:
/// into a folder of the branch, and never replacing its history.
fn request(target: &PublishTarget) -> PublishRequest<'_> {
    PublishRequest {
        site: &target.site,
        cache: &target.cache,
        url: &target.url,
        branch: &target.branch,
        subdir: Some(&target.folder),
        replace_history: false,
    }
}

/// What `plan` changes.
fn summary_of(plan: &PublishPlan) -> PlanSummary {
    PlanSummary {
        added: plan.added.len(),
        modified: plan.modified.len(),
        removed: plan.removed.len(),
    }
}

impl SitePublisher for GitSitePublisher {
    fn check_target(&self, target: &PublishTarget, cancel: &CancelToken) -> Result<(), GitError> {
        self.publisher.check_target(&request(target), cancel)
    }

    fn plan(
        &self,
        target: &PublishTarget,
        auth: Option<&HttpsAuth>,
        cancel: &CancelToken,
    ) -> Result<PlanSummary, GitError> {
        let request = request(target);
        let plan = self.publisher.plan(&request, cancel, auth)?;
        let summary = summary_of(&plan);
        *super::lock_or_recover(&self.staged) = Some(plan);
        Ok(summary)
    }

    fn sites(&self) -> Result<Vec<PlannedSite>, GitError> {
        let staged = super::lock_or_recover(&self.staged);
        let plan = staged.as_ref().ok_or(GitError::StalePlan)?;
        self.publisher.sites_in_plan(plan)
    }

    fn add_root_files(&self, dir: &Path, cancel: &CancelToken) -> Result<PlanSummary, GitError> {
        let mut staged = super::lock_or_recover(&self.staged);
        let plan = staged.as_mut().ok_or(GitError::StalePlan)?;
        self.publisher.add_root_files(plan, dir, cancel)?;
        Ok(summary_of(plan))
    }

    fn push(&self, auth: Option<&HttpsAuth>, cancel: &CancelToken) -> Result<(), GitError> {
        let staged = super::lock_or_recover(&self.staged).take();
        let plan = staged.ok_or(GitError::StalePlan)?;
        self.publisher.push(&plan, cancel, auth).map(|_| ())
    }
}
