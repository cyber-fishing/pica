use pica_markdown::CustomSyntaxRuleSet;
use pica_settings::Settings;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use pica_export::{
    CancelToken as ExportCancel, DocsAppearance, DocsIndexJob, DocsSite, ExportEnvironment,
    ExportError, ExportTheme, SiteBuildProgress, SiteIssue, SiteReport, require_ready,
};
use pica_git::{
    CancelToken, GitConfig, GitError, HttpsAuth, PlannedSite, PublishPlan as GitPublishPlan,
    PublishRequest, Publisher, PushCommand,
};
use pica_github::Repo;
use pica_publish::{SiteRequest, dress_published_site};
use pica_workspace::{ScanCancel, WorkspaceConfig};

use crate::async_slot::lock_mutex as lock_or_recover;

use super::INDEX_DEADLINE;
use super::service::{DocsRepository, GitHubService};

// ---------------------------------------------------------------------------
// Publish GitHub Docs Site staging & guided flow helpers
// ---------------------------------------------------------------------------

/// RAII staging directory without requiring `tempfile` in non-test dependencies.
pub(super) struct TempStagingDir {
    path: PathBuf,
}

impl TempStagingDir {
    pub(super) fn create(prefix: &str) -> Result<Self, std::io::Error> {
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let base = std::env::temp_dir();
        let pid = std::process::id();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        for attempt in 0..32u32 {
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let candidate = base.join(format!("{prefix}-{pid}-{nanos}-{n}-{attempt}"));
            #[cfg(unix)]
            let builder = {
                use std::os::unix::fs::DirBuilderExt;
                let mut builder = std::fs::DirBuilder::new();
                builder.mode(0o700);
                builder
            };
            #[cfg(not(unix))]
            let builder = std::fs::DirBuilder::new();
            match builder.create(&candidate) {
                Ok(()) => return Ok(Self { path: candidate }),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(err),
            }
        }
        Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "could not allocate unique staging directory",
        ))
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempStagingDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Workspace context needed to publish a GitHub Docs site.
#[derive(Clone)]
pub(crate) struct DocsPublishContext {
    pub root: PathBuf,
    pub config: WorkspaceConfig,
    pub environment: Arc<dyn ExportEnvironment>,
    pub push_command: PushCommand,
    pub cache_dir: PathBuf,
    pub note_css: String,
    pub custom_syntax: CustomSyntaxRuleSet,
}

impl DocsPublishContext {
    /// Creates a production docs-publish context using Pica's user data cache.
    #[must_use]
    pub(crate) fn new(
        root: PathBuf,
        config: WorkspaceConfig,
        environment: Arc<dyn ExportEnvironment>,
        push_command: PushCommand,
    ) -> Self {
        Self {
            root,
            config,
            environment,
            push_command,
            cache_dir: pica_settings::user_data_dir().join("github-docs"),
            note_css: String::new(),
            custom_syntax: CustomSyntaxRuleSet::default(),
        }
    }

    /// Publishes with the document styles and syntax rules of `settings`.
    #[must_use]
    pub(crate) fn with_styles(mut self, settings: &Settings) -> Self {
        self.note_css = settings.site_css();
        self.custom_syntax = settings.custom_syntax.clone();
        self
    }
}

/// Summary of files built for the workspace site.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BuiltSiteSummary {
    pub pages: usize,
    pub hidden: usize,
    pub unmatched: Vec<String>,
    pub visibility_digest: Option<String>,
    pub assets: usize,
    pub issues: Vec<SiteIssue>,
}

/// Diff summary staged for `gh-pages`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct DocsPlanSummary {
    pub added: usize,
    pub modified: usize,
    pub removed: usize,
}

/// Preview shown to the user before anything is created or pushed on GitHub.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DocsSitePreview {
    pub built: BuiltSiteSummary,
    pub plan: DocsPlanSummary,
    pub address: String,
    pub repository: String,
    pub creates_repository: bool,
    pub enables_pages: bool,
    pub root_conflict: Option<String>,
    pub root_skipped: Option<String>,
}

/// Seam for building static sites and root docs index pages (mocked in unit tests).
pub(crate) trait DocsSiteBuilder: Send + Sync + 'static {
    fn build(
        &self,
        output: &Path,
        base_url: &str,
        cancel: &ExportCancel,
        progress: &mut dyn FnMut(SiteBuildProgress),
    ) -> Result<BuiltSiteSummary, ExportError>;
    fn visibility_digest(&self) -> Option<Result<String, ExportError>>;
    fn build_index(
        &self,
        output: &Path,
        title: &str,
        sites: Vec<DocsSite>,
        cancel: &ExportCancel,
    ) -> Result<Vec<String>, ExportError>;
}

pub(super) struct WorkspaceSiteBuilder {
    pub(super) root: PathBuf,
    pub(super) config: WorkspaceConfig,
    pub(super) environment: Arc<dyn ExportEnvironment>,
    pub(super) title: String,
    pub(super) note_css: String,
    pub(super) custom_syntax: CustomSyntaxRuleSet,
}

impl WorkspaceSiteBuilder {
    fn request(&self, output: &Path, base_url: Option<&str>) -> SiteRequest {
        SiteRequest {
            root: self.root.clone(),
            config: self.config,
            output: output.to_path_buf(),
            title: self.title.clone(),
            environment: Arc::clone(&self.environment),
            base_url: base_url.map(str::to_owned),
            theme: ExportTheme::Light,
            strict: false,
            note_css: self.note_css.clone(),
            custom_syntax: self.custom_syntax.clone(),
        }
    }
}

impl DocsSiteBuilder for WorkspaceSiteBuilder {
    fn build(
        &self,
        output: &Path,
        base_url: &str,
        cancel: &ExportCancel,
        progress: &mut dyn FnMut(SiteBuildProgress),
    ) -> Result<BuiltSiteSummary, ExportError> {
        let req = self.request(output, Some(base_url));
        let digest = req.visibility_digest()?;
        let SiteReport {
            pages,
            hidden,
            unmatched,
            assets,
            issues,
            ..
        } = req.run_for_publish(cancel, progress)?;
        Ok(BuiltSiteSummary {
            pages,
            hidden,
            unmatched,
            visibility_digest: Some(digest),
            assets,
            issues,
        })
    }

    fn visibility_digest(&self) -> Option<Result<String, ExportError>> {
        Some(self.request(Path::new(""), None).visibility_digest())
    }

    fn build_index(
        &self,
        output: &Path,
        title: &str,
        sites: Vec<DocsSite>,
        cancel: &ExportCancel,
    ) -> Result<Vec<String>, ExportError> {
        build_docs_index(self.environment.as_ref(), output, title, sites, cancel)
    }
}

/// Renders the overview page listing every site of a docs branch.
pub(super) fn build_docs_index(
    environment: &dyn ExportEnvironment,
    output: &Path,
    title: &str,
    sites: Vec<DocsSite>,
    cancel: &ExportCancel,
) -> Result<Vec<String>, ExportError> {
    let status = environment.status();
    let runtime = require_ready(&status)?;
    DocsIndexJob {
        output: output.to_path_buf(),
        title: title.to_owned(),
        sites,
        theme: ExportTheme::Light,
        timeout: INDEX_DEADLINE,
    }
    .run_cached(
        environment,
        runtime,
        cancel,
        &pica_settings::site_render_cache_dir(),
    )
}

/// Target parameters for staging a docs site onto `gh-pages`.
#[derive(Clone, Debug)]
pub(crate) struct DocsPublishTarget {
    pub site: PathBuf,
    pub cache: PathBuf,
    pub url: String,
    pub branch: String,
    pub folder: String,
}

/// Seam for `pica_git::Publisher` operations in the docs-site guided flow.
pub(crate) trait DocsSitePublisher: Send + Sync + 'static {
    fn check_target(
        &self,
        target: &DocsPublishTarget,
        cancel: &CancelToken,
    ) -> Result<(), GitError>;
    fn plan(
        &self,
        target: &DocsPublishTarget,
        auth: Option<&HttpsAuth>,
        cancel: &CancelToken,
    ) -> Result<DocsPlanSummary, GitError>;
    fn sites(&self) -> Result<Vec<PlannedSite>, GitError>;
    fn add_root_files(&self, dir: &Path, cancel: &CancelToken)
    -> Result<DocsPlanSummary, GitError>;
    /// The names and themes stored on the planned branch.
    fn appearance(&self) -> DocsAppearance {
        DocsAppearance::default()
    }
    fn push(&self, auth: Option<&HttpsAuth>, cancel: &CancelToken) -> Result<(), GitError>;
}

pub(super) struct GitDocsPublisher {
    publisher: Publisher,
    staged: Mutex<Option<GitPublishPlan>>,
    looks: Mutex<DocsAppearance>,
}

impl GitDocsPublisher {
    pub(super) fn new(config: GitConfig) -> Self {
        Self {
            publisher: Publisher::new(config),
            staged: Mutex::new(None),
            looks: Mutex::default(),
        }
    }

    fn request(target: &DocsPublishTarget) -> PublishRequest<'_> {
        PublishRequest {
            site: &target.site,
            cache: &target.cache,
            url: &target.url,
            branch: &target.branch,
            subdir: Some(&target.folder),
            replace_history: false,
        }
    }

    fn summary(plan: &GitPublishPlan) -> DocsPlanSummary {
        DocsPlanSummary {
            added: plan.added.len(),
            modified: plan.modified.len(),
            removed: plan.removed.len(),
        }
    }
}

impl DocsSitePublisher for GitDocsPublisher {
    fn check_target(
        &self,
        target: &DocsPublishTarget,
        cancel: &CancelToken,
    ) -> Result<(), GitError> {
        self.publisher.check_target(&Self::request(target), cancel)
    }

    fn plan(
        &self,
        target: &DocsPublishTarget,
        auth: Option<&HttpsAuth>,
        cancel: &CancelToken,
    ) -> Result<DocsPlanSummary, GitError> {
        let mut plan = self.publisher.plan(&Self::request(target), cancel, auth)?;
        let looks = dress_published_site(&self.publisher, &mut plan, true, cancel)?;
        *lock_or_recover(&self.looks) = looks;
        let summary = Self::summary(&plan);
        *lock_or_recover(&self.staged) = Some(plan);
        Ok(summary)
    }

    fn appearance(&self) -> DocsAppearance {
        lock_or_recover(&self.looks).clone()
    }

    fn sites(&self) -> Result<Vec<PlannedSite>, GitError> {
        let staged = lock_or_recover(&self.staged);
        let plan = staged.as_ref().ok_or(GitError::StalePlan)?;
        self.publisher.sites_in_plan(plan)
    }

    fn add_root_files(
        &self,
        dir: &Path,
        cancel: &CancelToken,
    ) -> Result<DocsPlanSummary, GitError> {
        let mut staged = lock_or_recover(&self.staged);
        let plan = staged.as_mut().ok_or(GitError::StalePlan)?;
        self.publisher.add_root_files(plan, dir, cancel)?;
        Ok(Self::summary(plan))
    }

    fn push(&self, auth: Option<&HttpsAuth>, cancel: &CancelToken) -> Result<(), GitError> {
        let staged = lock_or_recover(&self.staged).take();
        let plan = staged.ok_or(GitError::StalePlan)?;
        self.publisher.push(&plan, cancel, auth).map(|_| ())
    }
}

/// Holds a staged docs-site build between Preview and Confirmed Push.
pub(super) struct StagedDocsSession {
    pub(super) service: Arc<dyn GitHubService>,
    pub(super) builder: Arc<dyn DocsSiteBuilder>,
    pub(super) publisher: Arc<dyn DocsSitePublisher>,
    pub(super) context: DocsPublishContext,
    pub(super) folder: String,
    pub(super) docs: DocsRepository,
    pub(super) built: BuiltSiteSummary,
    pub(super) work: TempStagingDir,
}

impl StagedDocsSession {
    pub(super) fn site_dir(&self) -> PathBuf {
        self.work.path().join("site")
    }

    pub(super) fn local_preview(&self) -> Option<PathBuf> {
        let index = self.site_dir().join("index.html");
        index.is_file().then_some(index)
    }
}

/// Checkpoint kept when `gh-pages` push succeeded but GitHub Pages setup failed.
#[derive(Clone)]
pub(crate) struct PagesCheckpoint {
    pub repository: Repo,
    pub folder: String,
    pub context: DocsPublishContext,
}

#[derive(Clone, Debug)]
pub(super) struct DocsCancel {
    pub(super) git: CancelToken,
    pub(super) export: ExportCancel,
    pub(super) pages: ScanCancel,
}

impl DocsCancel {
    pub(super) fn new() -> Self {
        Self {
            git: CancelToken::new(),
            export: ExportCancel::new(),
            pages: ScanCancel::new(),
        }
    }

    pub(super) fn cancel(&self) {
        self.git.cancel();
        self.export.cancel();
        self.pages.cancel();
    }

    pub(super) fn is_cancelled(&self) -> bool {
        self.git.is_cancelled() || self.export.is_cancelled() || self.pages.is_cancelled()
    }
}
