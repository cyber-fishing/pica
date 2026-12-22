//! Publishing the workspace as a static site to any Git remote and branch.
//!
//! This wraps what already existed and keeps its behaviour and security
//! properties: the site comes from the site exporter ([`SiteRequest`]), staging
//! and pushing from `pica-git`'s [`Publisher`] (a private clone, one commit,
//! never forced unless replacing history is asked for and confirmed twice,
//! authentication left to the user's own git). The destination is remembered
//! only in the publish state, by the service.
//!
//! [`SiteRequest`]: crate::SiteRequest

mod destination;

use std::path::PathBuf;

use pica_git::{GitError, PublishOutcome, PublishRequest, Publisher, Repo};
use pica_settings::SitePublishRecord;

use crate::appearance::dress_published_site;
use crate::error::PublishError;
use crate::schema::{Choice, ConfigSchema, Field, FieldKind, Initial};
use crate::service::PublishContext;
use crate::target::{
    Capabilities, Changes, Notice, Outcome, PlanHandle, Preview, PublishPlan, PublishTarget,
    Receipt, Run, Step, ThemeSupport,
};
use crate::values::ConfigValues;
use destination::{Destination, Source};

/// The kind stored in the publish state.
pub const GIT_REMOTE_KIND: &str = "git-remote";

const THEMES: &[Choice] = &[
    Choice {
        value: "light",
        label: "site_publish.light",
    },
    Choice {
        value: "dark",
        label: "site_publish.dark",
    },
];

/// Publishes the site to a branch of a Git remote.
#[derive(Clone, Copy, Debug, Default)]
pub struct GitRemoteTarget;

/// What a plan keeps for the publish step. Dropping it removes the private
/// build.
struct Staged {
    plan: pica_git::PublishPlan,
    destination: Destination,
    source: Source,
    visibility: String,
    publisher: Publisher,
    _scratch: tempfile::TempDir,
}

impl GitRemoteTarget {
    /// The settings an earlier version remembered, when they are still valid.
    pub(crate) fn values_from_record(record: &SitePublishRecord) -> Option<ConfigValues> {
        let destination = Destination::from_record(record);
        let values = destination.to_values();
        GitRemoteTarget.schema().validate(&values).ok()?;
        destination.validate().ok()?;
        Some(values)
    }
}

/// Fills in a blank remote from the workspace's Git origin and a blank address
/// from the remote, then checks the destination.
fn resolve(
    run: &Run<'_>,
    source: &Source,
    values: &ConfigValues,
) -> Result<Destination, PublishError> {
    let mut destination = Destination::from_values(values);
    if destination.remote.is_empty() {
        let repo = Repo::discover(&source.git, source.root(), run.cancel.git())?
            .ok_or(PublishError::NoOrigin)?;
        destination.remote = repo.publish_remote_url(run.cancel.git())?;
    }
    if destination.url.is_none() {
        destination.url = pica_git::github_pages_url(&destination.remote);
    }
    destination.validate()?;
    Ok(destination)
}

/// Builds the site in a private folder and compares it with the branch.
/// Nothing is written to the remote.
fn stage(run: &Run<'_>, destination: Destination) -> Result<Staged, PublishError> {
    let source = Source::of(run.context);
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
    let publisher = Publisher::new(source.git.clone());
    run.progress.report(Step::CheckTarget);
    publisher.check_target(&request, run.cancel.git())?;
    let site = source.site(&destination, site_dir.clone());
    run.progress.report(Step::CollectPages);
    let visibility = site.visibility_digest()?;
    site.run_for_publish(run.cancel.export(), &mut |event| {
        run.progress.report(Step::Build(event));
    })?;
    run.progress.report(Step::CheckVisibility);
    if visibility != site.visibility_digest()? {
        return Err(PublishError::VisibilityChanged);
    }
    run.progress.report(Step::CompareBranch);
    let mut plan = publisher.plan(&request, run.cancel.git(), None)?;
    dress_published_site(&publisher, &mut plan, true, run.cancel.git())?;
    Ok(Staged {
        plan,
        destination,
        source,
        visibility,
        publisher,
        _scratch: scratch,
    })
}

fn receipt(outcome: Outcome, url: Option<String>, detail: Option<String>) -> Receipt {
    Receipt {
        outcome,
        url,
        detail,
        not_remembered: false,
    }
}

impl PublishTarget for GitRemoteTarget {
    fn kind(&self) -> &'static str {
        GIT_REMOTE_KIND
    }

    fn name(&self) -> &'static str {
        "publish_center.target_git_remote"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            whole_site: true,
            can_update: true,
            uploads_media: true,
            themes: ThemeSupport::Local,
            offline_preview: true,
            guided_flow: false,
        }
    }

    fn schema(&self) -> ConfigSchema {
        ConfigSchema {
            fields: vec![
                Field::text("remote", "site_publish.remote"),
                Field::text("branch", "site_publish.branch").initial(Initial::Text("gh-pages")),
                Field::text("folder", "site_publish.folder"),
                Field::text("url", "site_publish.url").kind(FieldKind::Url),
                Field::text("title", "site_publish.site_title"),
                Field::text("theme", "site_publish.theme")
                    .kind(FieldKind::Choice(THEMES))
                    .initial(Initial::Text("light")),
                Field::text("strict", "site_publish.strict")
                    .kind(FieldKind::Flag)
                    .advanced(),
                Field::text("force", "site_publish.replace")
                    .kind(FieldKind::Flag)
                    .advanced()
                    .one_shot(),
            ],
        }
    }

    fn defaults(&self, context: &PublishContext) -> ConfigValues {
        let mut values = self.schema().initial_values();
        let title = context.root.file_name().map_or_else(
            || "Pica".to_owned(),
            |name| name.to_string_lossy().into_owned(),
        );
        values.set_text("title", title);
        values
    }

    fn describe(&self, values: &ConfigValues) -> String {
        let folder = values.optional("folder").map(|folder| format!("/{folder}"));
        let remote = values
            .optional("remote")
            .map(pica_git::redact_credentials)
            .unwrap_or_else(|| "origin".to_owned());
        format!(
            "{remote}:{}{}",
            values.text("branch"),
            folder.unwrap_or_default()
        )
    }

    fn preview(&self, run: &Run<'_>, values: &ConfigValues) -> Result<Preview, PublishError> {
        let source = Source::of(run.context);
        let destination = resolve(run, &source, values)?;
        let report = source
            .site(&destination, PathBuf::new())
            .preview_content(run.cancel.export())?;
        let notices = report
            .issues
            .into_iter()
            .map(Notice::Issue)
            .chain(report.hidden.into_iter().map(Notice::Hidden))
            .chain(report.unmatched.into_iter().map(Notice::Unmatched))
            .collect();
        Ok(Preview {
            values: destination.to_values(),
            pages: report.pages,
            assets: report.assets,
            notices,
        })
    }

    fn plan(&self, run: &Run<'_>, values: &ConfigValues) -> Result<PublishPlan, PublishError> {
        let source = Source::of(run.context);
        let destination = resolve(run, &source, values)?;
        let staged = stage(run, destination)?;
        Ok(PublishPlan {
            values: staged.destination.to_values(),
            destination: staged.destination.lines(),
            changes: Changes {
                added: staged.plan.added.clone(),
                modified: staged.plan.modified.clone(),
                removed: staged.plan.removed.clone(),
            },
            replaces_history: staged.plan.replaces_history,
            kind: GIT_REMOTE_KIND,
            handle: PlanHandle::new(staged),
        })
    }

    fn publish(&self, run: &Run<'_>, plan: &PublishPlan) -> Result<Receipt, PublishError> {
        let staged = plan
            .handle
            .get::<Staged>()
            .filter(|_| plan.kind == GIT_REMOTE_KIND)
            .ok_or(PublishError::ForeignPlan)?;
        run.progress.report(Step::CheckVisibility);
        let site = staged.source.site(&staged.destination, PathBuf::new());
        if site.visibility_digest()? != staged.visibility {
            return Err(PublishError::VisibilityChanged);
        }
        run.progress.report(Step::Upload);
        let outcome = staged
            .publisher
            .push(&staged.plan, run.cancel.git(), None)
            .map_err(|error| match error {
                GitError::Cancelled => PublishError::Cancelled,
                GitError::Timeout(duration) => PublishError::PushTimeout(duration),
                other => PublishError::Git(other),
            })?;
        let url = staged.destination.url.clone();
        let PublishOutcome::Published(published) = outcome else {
            return Ok(receipt(Outcome::NothingToPublish, url, None));
        };
        Ok(receipt(Outcome::Published, url, Some(published.commit)))
    }

    /// `git ls-remote` of the remote, quoted for a POSIX shell, so that the
    /// user's own credential helper or SSH agent can ask for a sign-in.
    /// Refuses unvalidated remotes with options, control chars, remote helpers,
    /// or embedded credentials.
    fn sign_in_command(&self, values: &ConfigValues) -> Option<String> {
        let remote = values.optional("remote")?;
        if remote.starts_with('-')
            || remote.chars().any(char::is_control)
            || remote.split_once("::").is_some_and(|(helper, _)| {
                !helper.is_empty() && !helper.contains(['/', '\\']) && !helper.contains("://")
            })
            || pica_git::redact_credentials(remote) != remote
        {
            return None;
        }
        Some(format!(
            "git ls-remote -- '{}'",
            remote.replace('\'', "'\"'\"'")
        ))
    }
}
