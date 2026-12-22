use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use pica_export::{DocsSite, ExportError, SITE_SUMMARY, SiteBuildProgress};
use pica_git::{GitConfig, GitError, Timeouts, github_pages_url};
use pica_github::Repo;
use pica_publish::{
    ConfigValues, GITHUB_PAGES_KIND, PublishContext, PublishService, Registry, dress_page,
};

use crate::i18n;

use super::docs_site::{
    DocsCancel, DocsPlanSummary, DocsPublishContext, DocsPublishTarget, DocsSiteBuilder,
    DocsSitePreview, DocsSitePublisher, PagesCheckpoint, StagedDocsSession, TempStagingDir,
};
use super::repo_link::{describe_git_error, docs_site_address, explain_account_error, folder_name};
use super::service::{AccountError, DocsRepository, GitHubService};
use super::{DOCS_REPO_NAME, PAGES_BRANCH};

pub(super) fn prepare_docs_site(
    service: Arc<dyn GitHubService>,
    builder: Arc<dyn DocsSiteBuilder>,
    publisher: Arc<dyn DocsSitePublisher>,
    context: DocsPublishContext,
    cancel: &DocsCancel,
    report: &impl Fn(String, Option<f32>),
) -> Result<(DocsSitePreview, StagedDocsSession), DocsRunError> {
    let folder = folder_name(&context.root);
    let work = TempStagingDir::create("pica-docs-site").map_err(DocsRunError::Io)?;
    if cancel.is_cancelled() {
        return Err(DocsRunError::Cancelled);
    }
    report(i18n::tr("github.docs_checking"), Some(0.1));
    let docs = service.find_docs_repo().map_err(DocsRunError::Account)?;
    if cancel.is_cancelled() {
        return Err(DocsRunError::Cancelled);
    }
    let target = DocsPublishTarget {
        site: work.path().join("site"),
        cache: context.cache_dir.clone(),
        url: docs.clone_url(),
        branch: PAGES_BRANCH.to_owned(),
        folder: folder.clone(),
    };
    report(i18n::tr("publish_progress.check_target"), Some(0.15));
    publisher
        .check_target(&target, &cancel.git)
        .map_err(map_docs_git_err)?;
    let root_url = github_pages_url(&docs.clone_url()).ok_or(DocsRunError::NoPagesAddress)?;
    let address = docs_site_address(&root_url, &folder);

    report(i18n::tr("github.docs_building"), Some(0.25));
    let built = builder
        .build(&target.site, &address, &cancel.export, &mut |progress| {
            let (msg, frac) = match progress {
                SiteBuildProgress::Preparing(p) => (
                    i18n::tr_fmt!("publish_progress.prepare", done => p.done, total => p.total),
                    Some(0.25 + 0.2 * ratio(p.done, p.total)),
                ),
                SiteBuildProgress::Writing(p) => (
                    i18n::tr_fmt!("publish_progress.write", done => p.done, total => p.total),
                    Some(0.45 + 0.25 * ratio(p.done, p.total)),
                ),
                SiteBuildProgress::Finishing => (i18n::tr("publish_progress.finish"), Some(0.72)),
            };
            report(msg, frac);
        })
        .map_err(map_docs_export_err)?;
    if cancel.is_cancelled() {
        return Err(DocsRunError::Cancelled);
    }

    report(i18n::tr("github.docs_planning"), Some(0.8));
    let index_title = i18n::tr_fmt!("github.docs_index_title", login => docs.owner());
    let (plan, enables_pages, root_conflict, root_skipped) = match &docs {
        DocsRepository::Present(repo) => {
            report(i18n::tr("publish_progress.check_pages"), Some(0.82));
            let pages_on = service
                .pages_address(repo)
                .map_err(DocsRunError::Account)?
                .is_some();
            report(i18n::tr("publish_progress.compare"), Some(0.86));
            let auth = service.git_auth().map_err(DocsRunError::Account)?;
            let base_plan = publisher
                .plan(&target, auth.as_ref(), &cancel.git)
                .map_err(map_docs_git_err)?;
            // The local preview shows the theme the site will have.
            let looks = publisher.appearance();
            dress_page(&target.site, &looks.stylesheet(Some(&folder))).map_err(DocsRunError::Io)?;
            let (merged, conflict, skipped) = add_docs_root(
                &DocsRootServices {
                    publisher: publisher.as_ref(),
                    builder: builder.as_ref(),
                    work_root: work.path(),
                },
                &index_title,
                base_plan,
                cancel,
                report,
            )?;
            (merged, !pages_on, conflict, skipped)
        }
        DocsRepository::Absent { .. } => {
            report(i18n::tr("publish_progress.overview"), Some(0.9));
            let summary = std::fs::read_to_string(target.site.join(SITE_SUMMARY)).ok();
            let sites: Vec<DocsSite> = summary
                .map(|summary| DocsSite {
                    folder: folder.clone(),
                    summary,
                })
                .into_iter()
                .collect();
            let root_dir = fresh_dir(&work.path().join("root")).map_err(DocsRunError::Io)?;
            let index_files = builder
                .build_index(&root_dir, &index_title, sites, &cancel.export)
                .map_err(map_docs_export_err)?;
            let summary = DocsPlanSummary {
                added: built.pages + built.assets + index_files.len(),
                modified: 0,
                removed: 0,
            };
            (summary, true, None, None)
        }
    };

    let preview = DocsSitePreview {
        built: built.clone(),
        plan,
        address,
        repository: format!("{}/{DOCS_REPO_NAME}", docs.owner()),
        creates_repository: matches!(docs, DocsRepository::Absent { .. }),
        enables_pages,
        root_conflict,
        root_skipped,
    };
    let session = StagedDocsSession {
        service,
        builder,
        publisher,
        context,
        folder,
        docs,
        built,
        work,
    };
    Ok((preview, session))
}

struct DocsRootServices<'a> {
    publisher: &'a dyn DocsSitePublisher,
    builder: &'a dyn DocsSiteBuilder,
    work_root: &'a Path,
}

fn add_docs_root(
    services: &DocsRootServices<'_>,
    index_title: &str,
    base: DocsPlanSummary,
    cancel: &DocsCancel,
    report: &impl Fn(String, Option<f32>),
) -> Result<(DocsPlanSummary, Option<String>, Option<String>), DocsRunError> {
    if cancel.is_cancelled() {
        return Err(DocsRunError::Cancelled);
    }
    report(i18n::tr("publish_progress.overview"), Some(0.92));
    let sites = services
        .publisher
        .sites()
        .map_err(map_docs_git_err)?
        .into_iter()
        .map(|s| DocsSite {
            folder: s.folder,
            summary: s.summary,
        })
        .collect();
    let looks = services.publisher.appearance();
    let title = looks.home_title().unwrap_or(index_title);
    let root_dir = fresh_dir(&services.work_root.join("root")).map_err(DocsRunError::Io)?;
    services
        .builder
        .build_index(&root_dir, title, sites, &cancel.export)
        .map_err(map_docs_export_err)?;
    dress_page(&root_dir, &looks.stylesheet(None)).map_err(DocsRunError::Io)?;
    if cancel.is_cancelled() {
        return Err(DocsRunError::Cancelled);
    }
    match services.publisher.add_root_files(&root_dir, &cancel.git) {
        Ok(with_root) => Ok((with_root, None, None)),
        Err(GitError::RootFileNotOwned { path }) => Ok((base, Some(path), None)),
        Err(GitError::Cancelled) => Err(DocsRunError::Cancelled),
        Err(err) => Ok((base, None, Some(describe_git_error(&err)))),
    }
}

pub(super) fn execute_docs_push_and_pages(
    session: &StagedDocsSession,
    cancel: &DocsCancel,
    report: &impl Fn(String, Option<f32>),
) -> Result<(String, Repo), DocsPushFailure> {
    if cancel.is_cancelled() {
        return Err(DocsPushFailure::BeforePush(DocsRunError::Cancelled));
    }
    report(i18n::tr("publish_progress.visibility"), Some(0.15));
    if let (Some(before), Some(now)) = (
        session.built.visibility_digest.as_ref(),
        session.builder.visibility_digest(),
    ) {
        let current = now.map_err(|e| DocsPushFailure::BeforePush(DocsRunError::Export(e)))?;
        if &current != before {
            return Err(DocsPushFailure::BeforePush(DocsRunError::VisibilityChanged));
        }
    }
    if cancel.is_cancelled() {
        return Err(DocsPushFailure::BeforePush(DocsRunError::Cancelled));
    }
    let repo = match &session.docs {
        DocsRepository::Present(repo) => repo.clone(),
        DocsRepository::Absent { .. } => {
            report(i18n::tr("publish_progress.create"), Some(0.3));
            let created = session
                .service
                .create_docs_repo()
                .map_err(|e| DocsPushFailure::BeforePush(DocsRunError::Account(e)))?;
            if cancel.is_cancelled() {
                return Err(DocsPushFailure::BeforePush(DocsRunError::Cancelled));
            }
            let target = DocsPublishTarget {
                site: session.site_dir(),
                cache: session.context.cache_dir.clone(),
                url: created.clone_url.clone(),
                branch: PAGES_BRANCH.to_owned(),
                folder: session.folder.clone(),
            };
            let auth = session
                .service
                .git_auth()
                .map_err(|e| DocsPushFailure::BeforePush(DocsRunError::Account(e)))?;
            let base = session
                .publisher
                .plan(&target, auth.as_ref(), &cancel.git)
                .map_err(|e| DocsPushFailure::BeforePush(map_docs_git_err(e)))?;
            let index_title = i18n::tr_fmt!("github.docs_index_title", login => &created.owner);
            let _ = add_docs_root(
                &DocsRootServices {
                    publisher: session.publisher.as_ref(),
                    builder: session.builder.as_ref(),
                    work_root: session.work.path(),
                },
                &index_title,
                base,
                cancel,
                report,
            )
            .map_err(DocsPushFailure::BeforePush)?;
            created
        }
    };
    let auth = session
        .service
        .git_auth()
        .map_err(|e| DocsPushFailure::BeforePush(DocsRunError::Account(e)))?;
    if cancel.is_cancelled() {
        return Err(DocsPushFailure::BeforePush(DocsRunError::Cancelled));
    }
    report(i18n::tr("publish_progress.upload"), Some(0.6));
    session
        .publisher
        .push(auth.as_ref(), &cancel.git)
        .map_err(|err| match err {
            GitError::Timeout(d) => DocsPushFailure::BeforePush(DocsRunError::PushTimeout(d)),
            GitError::Cancelled => DocsPushFailure::BeforePush(DocsRunError::PushCancelled),
            other => DocsPushFailure::BeforePush(DocsRunError::Git(other)),
        })?;
    report(i18n::tr("github.docs_enabling_pages"), Some(0.85));
    let checkpoint = PagesCheckpoint {
        repository: repo.clone(),
        folder: session.folder.clone(),
        context: session.context.clone(),
    };
    let pages_root = session
        .service
        .ensure_pages(&repo, &cancel.pages)
        .map_err(|err| DocsPushFailure::AfterPush {
            checkpoint: Box::new(checkpoint.clone()),
            error: err,
        })?;
    let url = docs_site_address(&pages_root, &session.folder);
    record_github_pages_publish(&session.context, &url);
    Ok((url, repo))
}

pub(super) fn record_github_pages_publish(context: &DocsPublishContext, url: &str) {
    let git = GitConfig::system()
        .with_push(context.push_command)
        .with_timeouts(Timeouts::site_publish());
    let service = PublishService::new(
        Arc::new(Registry::builtin()),
        PublishContext {
            root: context.root.clone(),
            config: context.config,
            environment: Arc::clone(&context.environment),
            git,
            note_css: context.note_css.clone(),
            custom_syntax: context.custom_syntax.clone(),
        },
    );
    let _ = service.record_published(
        GITHUB_PAGES_KIND,
        &ConfigValues::new(),
        Some(url.to_owned()),
    );
}

#[derive(Debug)]
pub(super) enum DocsRunError {
    Account(AccountError),
    Export(ExportError),
    Git(GitError),
    Io(std::io::Error),
    NoPagesAddress,
    VisibilityChanged,
    Cancelled,
    PushCancelled,
    PushTimeout(Duration),
}

pub(super) enum DocsPushFailure {
    BeforePush(DocsRunError),
    AfterPush {
        checkpoint: Box<PagesCheckpoint>,
        error: AccountError,
    },
}

fn map_docs_git_err(error: GitError) -> DocsRunError {
    match error {
        GitError::Cancelled => DocsRunError::Cancelled,
        other => DocsRunError::Git(other),
    }
}

fn map_docs_export_err(error: ExportError) -> DocsRunError {
    match error {
        ExportError::Cancelled => DocsRunError::Cancelled,
        other => DocsRunError::Export(other),
    }
}

pub(super) fn describe_docs_error(error: &DocsRunError) -> String {
    match error {
        DocsRunError::PushCancelled => i18n::tr("publish_progress.upload_cancelled"),
        DocsRunError::PushTimeout(d) => {
            i18n::tr_fmt!("publish_progress.upload_timeout", seconds => d.as_secs().max(1))
        }
        DocsRunError::Cancelled => i18n::tr("github.docs_cancelled"),
        DocsRunError::VisibilityChanged => i18n::tr("site_visibility.changed_while_building"),
        DocsRunError::Account(err) => {
            i18n::tr_fmt!("github.docs_failed", message => &explain_account_error(err))
        }
        DocsRunError::Export(err) => i18n::tr_fmt!("github.docs_failed", message => err),
        DocsRunError::Git(err) => {
            i18n::tr_fmt!("github.docs_failed", message => &describe_git_error(err))
        }
        DocsRunError::Io(err) => i18n::tr_fmt!("github.docs_failed", message => err),
        DocsRunError::NoPagesAddress => {
            i18n::tr_fmt!("github.docs_failed", message => &i18n::tr("github.error_protocol"))
        }
    }
}

fn fresh_dir(dir: &Path) -> Result<PathBuf, std::io::Error> {
    match std::fs::remove_dir_all(dir) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => return Err(err),
        _ => {}
    }
    std::fs::create_dir_all(dir)?;
    Ok(dir.to_path_buf())
}

fn ratio(done: usize, total: usize) -> f32 {
    if total == 0 {
        0.0
    } else {
        (done.min(total) as f32) / (total as f32)
    }
}
