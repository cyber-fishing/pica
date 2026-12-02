use std::path::PathBuf;
use std::sync::Arc;

use pica_export::{ExportEnvironment, ExportError, ExportTheme, SitePreview};
use pica_git::{GitConfig, GitError, PublishOutcome, PublishPlan, PublishRequest, Publisher, Repo};
use pica_settings::SitePublishRecord;
use pica_workspace::WorkspaceConfig;

use crate::shell::site_export::SiteRequest;

use crate::task_center::work::{Operation, ProgressReporter};

#[derive(Clone)]
pub(super) struct Source {
    pub root: PathBuf,
    pub config: WorkspaceConfig,
    pub environment: Arc<dyn ExportEnvironment>,
    pub git: GitConfig,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Destination {
    pub remote: String,
    pub branch: String,
    pub folder: Option<String>,
    pub url: Option<String>,
    pub title: String,
    pub theme: ExportTheme,
    pub strict: bool,
    pub replace_history: bool,
}

#[derive(Clone, Default)]
pub(super) struct Cancellation {
    export: pica_export::CancelToken,
    git: pica_git::CancelToken,
}

impl Cancellation {
    pub(super) fn cancel(&self) {
        self.export.cancel();
        self.git.cancel();
    }

    pub(super) fn cancelled(&self) -> bool {
        self.export.is_cancelled()
    }
}

#[derive(Debug, thiserror::Error)]
pub(super) enum Failure {
    #[error(transparent)]
    Git(#[from] GitError),
    #[error("the push exceeded its {0:?} deadline")]
    PushTimeout(std::time::Duration),
    #[error(transparent)]
    Export(#[from] ExportError),
    #[error("could not allocate a temporary folder: {0}")]
    Temporary(#[from] std::io::Error),
    #[error("the workspace has no Git origin")]
    NoOrigin,
    #[error("site visibility changed; preview the site again")]
    VisibilityChanged,
    #[error("enter a public HTTP or HTTPS website address without credentials")]
    InvalidSiteAddress,
}

pub(super) struct LocalPreview {
    pub destination: Destination,
    pub report: SitePreview,
}

pub(super) struct Comparison {
    pub plan: PublishPlan,
    pub destination: Destination,
    source: Source,
    visibility: String,
    publisher: Publisher,
    _scratch: tempfile::TempDir,
}

impl Destination {
    pub(super) fn from_record(record: SitePublishRecord) -> Option<Self> {
        let target = Self {
            remote: record.remote,
            branch: record.branch,
            folder: record.folder,
            url: record.url,
            title: record.title,
            theme: if record.dark {
                ExportTheme::Dark
            } else {
                ExportTheme::Light
            },
            strict: record.strict,
            replace_history: false,
        };
        target.validate().ok().map(|()| target)
    }

    fn record(&self) -> SitePublishRecord {
        SitePublishRecord {
            remote: self.remote.clone(),
            branch: self.branch.clone(),
            folder: self.folder.clone(),
            url: self.url.clone(),
            title: self.title.clone(),
            dark: self.theme == ExportTheme::Dark,
            strict: self.strict,
            published_at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
        }
    }

    fn validate(&self) -> Result<(), Failure> {
        if self.remote.contains("://") && self.remote.contains(['?', '#']) {
            return Err(GitError::CredentialsInUrl.into());
        }
        Publisher::validate_destination(&self.remote, &self.branch, self.folder.as_deref())?;
        if self.url.as_ref().is_some_and(|address| {
            !url::Url::parse(address).is_ok_and(|url| {
                matches!(url.scheme(), "https" | "http")
                    && url.host().is_some()
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.query().is_none()
                    && url.fragment().is_none()
            })
        }) {
            return Err(Failure::InvalidSiteAddress);
        }
        Ok(())
    }
}

impl Source {
    pub(super) fn preview(
        &self,
        mut destination: Destination,
        cancel: &Cancellation,
    ) -> Result<LocalPreview, Failure> {
        if destination.remote.is_empty() {
            let repo =
                Repo::discover(&self.git, &self.root, &cancel.git)?.ok_or(Failure::NoOrigin)?;
            destination.remote = repo.publish_remote_url(&cancel.git)?;
        }
        if destination.url.is_none() {
            destination.url = pica_git::github_pages_url(&destination.remote);
        }
        destination.validate()?;
        let check = self.site(&destination, PathBuf::new());
        let report = check.preview_content(&cancel.export)?;
        Ok(LocalPreview {
            destination,
            report,
        })
    }

    pub(super) fn compare(
        &self,
        destination: Destination,
        cancel: &Cancellation,
        progress: &dyn ProgressReporter<Operation>,
    ) -> Result<Comparison, Failure> {
        destination.validate()?;
        let scratch = tempfile::tempdir()?;
        let site_dir = scratch.path().join("site");
        let cache = scratch.path().join("git");
        let request = PublishRequest {
            site: &site_dir,
            cache: &cache,
            url: &destination.remote,
            branch: &destination.branch,
            subdir: destination.folder.as_deref(),
            replace_history: destination.replace_history,
        };
        let publisher = Publisher::new(self.git.clone());
        progress.report(Operation::CheckTarget);
        publisher.check_target(&request, &cancel.git)?;
        let site = self.site(&destination, site_dir.clone());
        progress.report(Operation::CollectPages);
        let visibility = site.visibility_digest()?;
        site.run_with_progress(&cancel.export, &mut |event| {
            progress.report(Operation::Build(event));
        })?;
        progress.report(Operation::CheckVisibility);
        if visibility != site.visibility_digest()? {
            return Err(Failure::VisibilityChanged);
        }
        progress.report(Operation::CompareBranch);
        let plan = publisher.plan(&request, &cancel.git, None)?;
        Ok(Comparison {
            plan,
            destination,
            source: self.clone(),
            visibility,
            publisher,
            _scratch: scratch,
        })
    }

    fn site(&self, target: &Destination, output: PathBuf) -> SiteRequest {
        SiteRequest {
            root: self.root.clone(),
            config: self.config,
            environment: self.environment.clone(),
            output,
            title: target.title.clone(),
            theme: target.theme,
            base_url: target.url.clone(),
            strict: target.strict,
        }
    }
}

impl Comparison {
    pub(super) fn publish(
        &self,
        cancel: &Cancellation,
        progress: &dyn ProgressReporter<Operation>,
    ) -> Result<(PublishOutcome, bool), Failure> {
        progress.report(Operation::CheckVisibility);
        let site = self.source.site(&self.destination, PathBuf::new());
        if site.visibility_digest()? != self.visibility {
            return Err(Failure::VisibilityChanged);
        }
        progress.report(Operation::Upload);
        let result =
            self.publisher
                .push(&self.plan, &cancel.git, None)
                .map_err(|error| match error {
                    GitError::Timeout(duration) => Failure::PushTimeout(duration),
                    other => Failure::Git(other),
                })?;
        let remembered = !matches!(result, PublishOutcome::Published(_))
            || self.destination.record().save(&self.source.root).is_ok();
        Ok((result, remembered))
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::process::Command;

    use pica_export::{ExportRequest, ReadyRuntime, RuntimeStatus};
    use pica_git::PushCommand;

    use super::*;
    use crate::task_center::work::PublishProgress;

    struct FakeExport;

    impl ExportEnvironment for FakeExport {
        fn status(&self) -> RuntimeStatus {
            RuntimeStatus::Ready(ReadyRuntime::for_tests("/opt/pica-test-runtime"))
        }

        fn recheck(&self) -> RuntimeStatus {
            self.status()
        }

        fn run(&self, _: &ReadyRuntime, request: &ExportRequest<'_>) -> Result<(), ExportError> {
            std::fs::write(request.output, request.document.to_json()).expect("render test page");
            Ok(())
        }
    }

    fn source(root: &Path) -> Source {
        Source {
            root: root.to_owned(),
            config: WorkspaceConfig::default(),
            environment: Arc::new(FakeExport),
            git: GitConfig::system().with_push(PushCommand::SendPack),
        }
    }

    fn destination(remote: &Path) -> Destination {
        Destination {
            remote: remote.to_str().expect("UTF-8 remote").to_owned(),
            branch: "gh-pages".to_owned(),
            folder: Some("站点 🌱 docs".to_owned()),
            url: Some("https://example.org/notes/".to_owned()),
            title: "Field Notes".to_owned(),
            theme: ExportTheme::Dark,
            strict: false,
            replace_history: false,
        }
    }

    fn git_at(directory: &Path, args: &[&str]) -> bool {
        Command::new("git")
            .arg("-C")
            .arg(directory)
            .args(args)
            .output()
            .expect("test runs the system Git")
            .status
            .success()
    }

    #[test]
    fn local_preview_needs_no_remote_and_reads_the_same_site_model() {
        let workspace = tempfile::tempdir().expect("workspace");
        std::fs::write(
            workspace.path().join("index.md"),
            "# Home\n\n[Missing](missing.md)\n",
        )
        .expect("homepage");
        let source = source(workspace.path());
        let destination = destination(&workspace.path().join("unavailable-remote"));
        let cancel = Cancellation::default();
        let preview = source
            .preview(destination.clone(), &cancel)
            .expect("offline preview");
        let scratch = tempfile::tempdir().expect("output parent");
        let output = scratch.path().join("site");
        let export = source
            .site(&destination, output.clone())
            .preview_content(&cancel.export)
            .expect("same read-only export preview");
        assert_eq!(preview.report, export);
        assert_eq!(preview.report.pages, 1);
        assert_eq!(preview.report.issues.len(), 1);
        assert!(!output.exists());
        assert_eq!(std::fs::read_dir(workspace.path()).unwrap().count(), 1);

        let mut bad = destination;
        bad.remote = "https://example.org/site?private=example-token".to_owned();
        let Err(error) = source.preview(bad, &cancel) else {
            panic!("refuse URL credentials")
        };
        assert!(matches!(error, Failure::Git(GitError::CredentialsInUrl)));
        assert!(!error.to_string().contains("example-token"));
    }

    #[test]
    fn only_confirmed_publish_creates_a_remote_branch_and_releases_temporary_files() {
        let workspace = tempfile::tempdir().expect("workspace");
        std::fs::write(workspace.path().join("index.md"), "# Home\n").expect("homepage");
        std::fs::write(workspace.path().join("笔记 📝 one.md"), "# Note\n").expect("note");
        let remote = tempfile::tempdir().expect("remote");
        assert!(git_at(remote.path(), &["init", "--bare", "-q"]));
        let source = source(workspace.path());
        let proposed = destination(remote.path());
        let cancel = Cancellation::default();
        let comparison = source
            .compare(proposed.clone(), &cancel, &PublishProgress::default())
            .expect("compare");
        let scratch = comparison._scratch.path().to_owned();
        assert!(scratch.exists());
        assert!(comparison.plan.added.contains(&"index.html".to_owned()));
        let branch = "refs/heads/gh-pages";
        assert!(!git_at(remote.path(), &["show-ref", "--verify", branch]));
        cancel.cancel();
        drop(comparison);
        assert!(!scratch.exists());
        assert!(!git_at(remote.path(), &["show-ref", "--verify", branch]));
        let cancel = Cancellation::default();
        let confirmed = source
            .compare(proposed, &cancel, &PublishProgress::default())
            .expect("read remote again");
        let scratch = confirmed._scratch.path().to_owned();
        assert!(matches!(
            confirmed.publish(&cancel, &PublishProgress::default()),
            Ok((PublishOutcome::Published(_), true))
        ));
        assert!(git_at(remote.path(), &["show-ref", "--verify", branch]));
        let record = SitePublishRecord::load(workspace.path()).expect("remember after success");
        assert_eq!(record.folder.as_deref(), Some("站点 🌱 docs"));
        let target = Destination::from_record(record).expect("validated record");
        assert_eq!(target, confirmed.destination);
        SitePublishRecord::clear(workspace.path()).expect("clear record");
        assert!(SitePublishRecord::load(workspace.path()).is_none());
        drop(confirmed);
        assert!(!scratch.exists());
    }

    #[test]
    fn a_moved_remote_rejects_both_older_plans() {
        let workspace = tempfile::tempdir().expect("workspace");
        let home = workspace.path().join("index.md");
        let remote = tempfile::tempdir().expect("remote");
        assert!(git_at(remote.path(), &["init", "--bare", "-q"]));
        let source = source(workspace.path());
        let destination = destination(remote.path());
        let cancel = Cancellation::default();
        let publish = |destination, text| {
            std::fs::write(&home, text).expect("homepage");
            source
                .compare(destination, &cancel, &PublishProgress::default())
                .expect("compare")
        };
        let initial = publish(destination.clone(), "# Initial\n");
        assert!(matches!(
            initial.publish(&cancel, &PublishProgress::default()),
            Ok((PublishOutcome::Published(_), true))
        ));
        let stale = publish(destination.clone(), "# Older normal plan\n");
        let mut force = destination.clone();
        force.replace_history = true;
        let stale_force = publish(force, "# Older replacement plan\n");
        let newer = publish(destination, "# Newer\n");
        assert!(matches!(
            newer.publish(&cancel, &PublishProgress::default()),
            Ok((PublishOutcome::Published(_), true))
        ));
        for old in [stale, stale_force] {
            assert!(matches!(
                old.publish(&cancel, &PublishProgress::default()),
                Err(Failure::Git(GitError::PushRejected { .. }))
            ));
        }
        let current = source
            .preview(newer.destination.clone(), &cancel)
            .expect("preview");
        let latest = source
            .compare(current.destination, &cancel, &PublishProgress::default())
            .expect("recompare");
        assert!(
            latest.plan.is_empty(),
            "the newer publication stays in place"
        );
    }
}
