//! Running the docs-site publish in the window: each step in the background
//! with one progress toast, the confirmation before anything is created or
//! pushed, and the result. Each step's background work is a plain method of
//! [`DocsSitePublish`]; this module only sequences them.

mod messages;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gpui::{App, AppContext as _, WeakEntity, Window};
use pica_export::{
    DocsIndexJob, DocsSite, ExportEnvironment, ExportError, ExportTheme, SiteBuildProgress,
    SiteReport, require_ready,
};
use pica_git::{GitConfig, Timeouts};

use super::steps::PagesCheckpoint;
use super::{BuiltSite, DocsError, DocsServices, DocsSitePublish, Preview, SiteBuilder};
use crate::components::{ConfirmDialog, ToastKind, toast};
use crate::github::publish::GitSitePublisher;
use crate::github::{self, AccountError, AccountPhase, folder_name};
use crate::i18n;
use crate::shell::site_export::{SiteRequest, issue_line};
use crate::shell::site_publish::SiteSession;
use crate::task_center::work::{self, Operation, ProgressReporter, PublishProgress, WorkStatus};
use crate::task_center::{
    Completion, Phase, Progress, ResultAction, Scope, TaskCenter, TaskHandle, TaskKind,
};
use messages::preview_message;

/// The workspace a site is built from.
#[derive(Clone)]
pub(crate) struct SiteSource {
    /// The workspace folder.
    pub(crate) root: PathBuf,
    /// The settings the workspace was opened with.
    pub(crate) config: pica_workspace::WorkspaceConfig,
    /// The export runtime the site is built with.
    pub(crate) environment: Arc<dyn ExportEnvironment>,
}

/// The longest the overview page may take before its converter is killed.
const INDEX_DEADLINE: std::time::Duration = std::time::Duration::from_secs(300);

/// Builds the workspace's site with the static site exporter, at the address
/// the publish gives it.
struct WorkspaceSiteBuilder {
    source: SiteSource,
    title: String,
}

impl WorkspaceSiteBuilder {
    fn request(&self, output: &Path, base_url: Option<&str>) -> SiteRequest {
        SiteRequest {
            root: self.source.root.clone(),
            config: self.source.config,
            output: output.to_path_buf(),
            title: self.title.clone(),
            environment: Arc::clone(&self.source.environment),
            base_url: base_url.map(str::to_owned),
            theme: pica_export::ExportTheme::Light,
            strict: false,
        }
    }
}

impl SiteBuilder for WorkspaceSiteBuilder {
    fn build(
        &self,
        output: &Path,
        base_url: &str,
        cancel: &pica_export::CancelToken,
        progress: &mut dyn FnMut(SiteBuildProgress),
    ) -> Result<BuiltSite, ExportError> {
        let request = self.request(output, Some(base_url));
        // Taken before the build: a change made while it runs differs from it.
        let visibility_digest = request.visibility_digest()?;
        let SiteReport {
            pages,
            hidden,
            unmatched,
            assets,
            issues,
            ..
        } = request.run_for_publish(cancel, progress)?;
        Ok(BuiltSite {
            pages,
            hidden,
            unmatched,
            visibility_digest: Some(visibility_digest),
            assets,
            issues,
        })
    }

    fn visibility_digest(&self) -> Option<Result<String, ExportError>> {
        Some(self.request(Path::new(""), None).visibility_digest())
    }

    fn source(&self) -> Option<SiteSource> {
        Some(self.source.clone())
    }

    fn build_index(
        &self,
        output: &Path,
        title: &str,
        sites: Vec<DocsSite>,
        cancel: &pica_export::CancelToken,
    ) -> Result<Vec<String>, ExportError> {
        let environment = &self.source.environment;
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
            environment.as_ref(),
            runtime,
            cancel,
            &pica_settings::site_render_cache_dir(),
        )
    }
}

/// Starts "Publish GitHub docs site…". Without a signed-in account, the sign-in
/// dialog opens first and the publish starts once the sign-in succeeds.
pub(crate) fn start(
    window: &mut Window,
    cx: &mut App,
    source: SiteSource,
    tasks: WeakEntity<TaskCenter>,
    site: SiteSession,
) {
    if !site.active() {
        return;
    }
    if github::is_signed_in(cx) {
        begin(window, cx, source, tasks, site);
    } else {
        github::sign_in_then(window, cx, move |window, cx| {
            begin(window, cx, source, tasks, site)
        });
    }
}

/// Creates the publish and runs its first step.
fn begin(
    window: &mut Window,
    cx: &mut App,
    source: SiteSource,
    center: WeakEntity<TaskCenter>,
    site: SiteSession,
) {
    if !site.active() {
        return;
    }
    let Some(repositories) = github::repositories(cx) else {
        return;
    };
    let title = folder_name(&source.root);
    let services = DocsServices {
        repositories,
        builder: Arc::new(WorkspaceSiteBuilder {
            source,
            title: title.clone(),
        }),
        // The push command follows the saved Git settings (#222).
        publisher: Arc::new(GitSitePublisher::new(
            GitConfig::system()
                .with_push(crate::git::push_command(cx))
                .with_timeouts(Timeouts::site_publish()),
        )),
    };
    let cache = pica_settings::user_data_dir().join("github-docs");
    let Some(tasks) = center.upgrade() else {
        return;
    };
    let task = tasks.update(cx, |tasks, cx| {
        tasks.begin(TaskKind::Publish, Scope::Workspace, title.clone(), cx)
    });
    match DocsSitePublish::new(services, title, cache) {
        Ok(flow) => lookup_step(
            PublishRun {
                flow,
                task,
                center,
                site,
                warnings: Vec::new(),
            },
            window,
            cx,
        ),
        Err(error) => record_failure(task, error, Vec::new(), window, cx),
    }
}

struct PublishRun {
    site: SiteSession,
    flow: DocsSitePublish,
    task: TaskHandle,
    center: WeakEntity<TaskCenter>,
    warnings: Vec<String>,
}

fn record_failure(
    task: TaskHandle,
    error: DocsError,
    warnings: Vec<String>,
    window: &mut Window,
    cx: &mut App,
) {
    record_result_error(task, error, warnings, None, window, cx);
}

fn record_result_error(
    task: TaskHandle,
    error: DocsError,
    warnings: Vec<String>,
    retry: Option<ResultAction>,
    window: &mut Window,
    cx: &mut App,
) {
    let outcome = if matches!(error, DocsError::Cancelled | DocsError::PushCancelled) {
        Completion::Cancelled
    } else {
        Completion::Failed
    };
    let message = messages::error_message(&error).to_string();
    if task.finish(outcome, message, warnings, retry, cx)
        && let DocsError::Account(account) | DocsError::Pages(account) = error
    {
        github::account_failed(&account, window, cx);
    }
}

/// One of the publish stages and its background work.
struct Step<T> {
    key: &'static str,
    number: u8,
    work: fn(&mut DocsSitePublish) -> Result<T, DocsError>,
    /// Where to start over when the step finds the build stale.
    restart: Option<SiteSource>,
}

/// Tracks the stage while its work runs off the UI thread.
fn run_step<T: Send + 'static>(
    window: &mut Window,
    cx: &mut App,
    mut run: PublishRun,
    step: Step<T>,
    next: impl FnOnce(PublishRun, T, &mut Window, &mut App) + 'static,
) {
    let canceller = run.flow.canceller();
    if !run.site.active()
        || !run.task.enter(
            Phase::Running,
            stage(step.key, step.number, WorkStatus::default()),
            Some(Box::new(move || canceller.cancel())),
            cx,
        )
    {
        record_failure(run.task, DocsError::Cancelled, run.warnings, window, cx);
        return;
    }
    let restart = step.restart;
    let handle = window.window_handle();
    let PublishRun {
        site,
        mut flow,
        task,
        center,
        warnings,
    } = run;
    let progress = PublishProgress::default();
    flow.set_progress(progress.clone());
    let worker = cx.background_spawn(async move {
        let outcome = (step.work)(&mut flow);
        (flow, outcome)
    });
    cx.spawn(async move |cx| {
        let (flow, outcome) = work::observe(
            cx.background_executor().clone(),
            worker,
            progress,
            |status| {
                cx.update(|cx| task.report(stage(step.key, step.number, status), cx));
            },
        )
        .await;
        cx.update(|cx| {
            handle
                .update(cx, |_, window, cx| match outcome {
                    Ok(value) if site.active() && !task.is_cancelling(cx) => {
                        github::show_pending_notices(window, cx);
                        next(
                            PublishRun {
                                site,
                                flow,
                                task,
                                center,
                                warnings,
                            },
                            value,
                            window,
                            cx,
                        );
                    }
                    Ok(_) => {
                        if let Some(checkpoint) = flow.pages_checkpoint() {
                            let recovery = PagesRecovery {
                                site,
                                checkpoint,
                                center,
                                warnings,
                                source: flow.source(),
                            };
                            task.finish(
                                Completion::Cancelled,
                                i18n::tr("github.docs_pages_paused").to_string(),
                                recovery.warnings.clone(),
                                Some(recovery.retry()),
                                cx,
                            );
                        } else {
                            record_failure(task, DocsError::Cancelled, warnings, window, cx);
                        }
                        cx.background_spawn(async move { drop(flow) }).detach();
                    }
                    Err(error) if !site.active() && !matches!(error, DocsError::PushCancelled) => {
                        record_failure(task, DocsError::Cancelled, warnings, window, cx);
                        cx.background_spawn(async move { drop(flow) }).detach();
                    }
                    Err(DocsError::VisibilityChanged) => {
                        record_failure(task, DocsError::VisibilityChanged, warnings, window, cx);
                        if let Some(source) = restart {
                            start(window, cx, source, center, site);
                        }
                    }
                    Err(error) => {
                        let retry = flow
                            .source()
                            .filter(|_| !matches!(error, DocsError::Cancelled))
                            .map(|source| {
                                let available = site.clone();
                                ResultAction::new("tasks.retry", move |window, cx| {
                                    crate::components::close_dialog(window, cx);
                                    start(window, cx, source.clone(), center.clone(), site.clone());
                                })
                                .requiring(move |_| available.active())
                            });
                        record_result_error(task, error, warnings, retry, window, cx);
                    }
                })
                .ok();
        });
    })
    .detach();
}

fn lookup_step(flow: PublishRun, window: &mut Window, cx: &mut App) {
    let step = Step {
        key: "github.docs_checking",
        number: 1,
        work: DocsSitePublish::lookup,
        restart: None,
    };
    run_step(window, cx, flow, step, |flow, _docs, window, cx| {
        build_step(flow, window, cx);
    });
}

fn build_step(flow: PublishRun, window: &mut Window, cx: &mut App) {
    let step = Step {
        key: "github.docs_building",
        number: 2,
        work: DocsSitePublish::build,
        restart: None,
    };
    run_step(window, cx, flow, step, |flow, _site, window, cx| {
        plan_step(flow, window, cx);
    });
}

fn plan_step(flow: PublishRun, window: &mut Window, cx: &mut App) {
    let step = Step {
        key: "github.docs_planning",
        number: 3,
        work: DocsSitePublish::plan,
        restart: None,
    };
    run_step(window, cx, flow, step, |flow, preview, window, cx| {
        confirm(flow, preview, window, cx);
    });
}

/// Asks the user to confirm what the publish creates and changes. Cancelling
/// drops the publish and removes its private build.
fn confirm(mut flow: PublishRun, preview: Preview, window: &mut Window, cx: &mut App) {
    if !flow.task.enter(
        Phase::WaitingForConfirmation,
        stage("github.docs_reviewing", 4, WorkStatus::default()),
        None,
        cx,
    ) {
        record_failure(flow.task, DocsError::Cancelled, flow.warnings, window, cx);
        return;
    }
    flow.warnings = preview
        .built
        .issues
        .iter()
        .take(32)
        .map(issue_line)
        .collect();
    let message = preview_message(&preview);
    let source = flow.flow.source();
    let center = flow.center.clone();
    let site = flow.site.clone();
    let waiting = Rc::new(RefCell::new(Some(flow)));
    let dropped = Rc::clone(&waiting);
    let cancelled = Rc::clone(&waiting);
    let local = Rc::clone(&waiting);
    let retire = Rc::downgrade(&waiting);
    let mut dialog = ConfirmDialog::new(i18n::tr("github.docs_reviewing"), message)
        .confirm_label(i18n::tr("github.docs_confirm"))
        .cancel_label(i18n::tr("github.docs_back_to_editor"))
        .review_action(i18n::tr("github.docs_preview_local"), move |window, cx| {
            let address = local
                .borrow()
                .as_ref()
                .and_then(|run| run.flow.local_preview());
            if let Some(address) = address {
                cx.open_url(address.as_str());
            } else {
                toast(
                    window,
                    cx,
                    ToastKind::Error,
                    i18n::tr("github.docs_preview_unavailable"),
                );
            }
        })
        .on_cancel(move |window, cx| {
            if let Some(run) = cancelled.borrow_mut().take() {
                record_failure(run.task, DocsError::Cancelled, run.warnings, window, cx);
            }
        });
    if preview.plan.removed > 0 {
        dialog = dialog.danger();
    }
    if let Some(source) = source {
        let site = site.clone();
        dialog = dialog.extra_action(i18n::tr("site_visibility.manage"), move |window, cx| {
            // The build is stale once the list changes: drop it and start over.
            if let Some(run) = dropped.borrow_mut().take() {
                record_failure(run.task, DocsError::Cancelled, run.warnings, window, cx);
            }
            let source = source.clone();
            let center = center.clone();
            let (root, config) = (source.root.clone(), source.config);
            crate::site_visibility::manage(window, cx, &root, config, site.clone(), {
                let site = site.clone();
                move |window, cx| {
                    start(window, cx, source.clone(), center.clone(), site.clone());
                }
            });
        });
    }
    dialog.open(window, cx, move |window, cx| {
        if let Some(flow) = waiting.borrow_mut().take() {
            push_step(flow, window, cx);
        }
    });
    site.track_dialog(window, cx, move |cx| {
        if let Some(waiting) = retire.upgrade()
            && let Some(run) = waiting.borrow_mut().take()
        {
            cx.background_spawn(async move { drop(run.flow) }).detach();
        }
    });
}

/// Creates the repository when it is missing, then pushes. Creating the
/// repository and pushing happen only after the confirmation.
fn push_step(flow: PublishRun, window: &mut Window, cx: &mut App) {
    let step = Step {
        key: "github.docs_publishing",
        number: 5,
        work: DocsSitePublish::push,
        restart: flow.flow.source(),
    };
    run_step(window, cx, flow, step, |flow, _repository, window, cx| {
        pages_step(flow, window, cx);
    });
}

/// Pages builds from the branch that was just pushed. This step can be
/// repeated independently of the build and upload.
fn pages_step(run: PublishRun, window: &mut Window, cx: &mut App) {
    let Some(checkpoint) = run.flow.pages_checkpoint() else {
        record_failure(run.task, DocsError::OutOfOrder, run.warnings, window, cx);
        return;
    };
    let source = run.flow.source();
    cx.background_spawn(async move { drop(run.flow) }).detach();
    PagesRecovery {
        site: run.site,
        checkpoint,
        center: run.center,
        warnings: run.warnings,
        source,
    }
    .run(run.task, window, cx);
}

const PAGES_STAGE: &str = "github.docs_enabling_pages";

fn stage(label: &'static str, step: u8, status: WorkStatus) -> Progress {
    Progress::Stage {
        label,
        step,
        total: 6,
        status,
    }
}

#[derive(Clone)]
struct PagesRecovery {
    site: SiteSession,
    checkpoint: PagesCheckpoint,
    center: WeakEntity<TaskCenter>,
    warnings: Vec<String>,
    /// The workspace, to record the result in its publish state.
    source: Option<SiteSource>,
}

/// Records a finished docs-site publish in the workspace's publish state, in
/// the background; a failure to record never affects the publish.
fn record_published(source: Option<SiteSource>, address: &str, cx: &mut App) {
    let Some(source) = source else {
        return;
    };
    let address = address.to_owned();
    cx.background_spawn(async move {
        // Recording only writes the publish state; it runs no git, so the push
        // command and timeouts of the configured GitConfig do not apply.
        let service = crate::shell::site_publish::service(
            source.root,
            source.config,
            source.environment,
            GitConfig::system(),
        );
        let _ = service.record_published(
            pica_publish::GITHUB_PAGES_KIND,
            &pica_publish::ConfigValues::new(),
            Some(address),
        );
    })
    .detach();
}

impl PagesRecovery {
    fn retry(self) -> ResultAction {
        let available = self.site.clone();
        ResultAction::new("github.docs_retry_pages", move |window, cx| {
            crate::components::close_dialog(window, cx);
            let recovery = self.clone();
            if github::is_signed_in(cx) {
                recovery.begin(window, cx);
            } else {
                github::sign_in_then(window, cx, move |window, cx| recovery.begin(window, cx));
            }
        })
        .requiring(move |_| available.active())
    }

    fn begin(self, window: &mut Window, cx: &mut App) {
        if !self.site.active() {
            return;
        }
        let Ok(task) = self.center.update(cx, |center, cx| {
            center.begin(
                TaskKind::Publish,
                Scope::Workspace,
                self.checkpoint.folder().to_owned(),
                cx,
            )
        }) else {
            return;
        };
        self.run(task, window, cx);
    }

    fn run(self, mut task: TaskHandle, window: &mut Window, cx: &mut App) {
        let cancel = pica_workspace::ScanCancel::new();
        let stop = cancel.clone();
        if !task.enter(
            Phase::Running,
            stage(PAGES_STAGE, 6, WorkStatus::default()),
            Some(Box::new(move || stop.cancel())),
            cx,
        ) {
            return;
        }
        let same_account = matches!(
            github::phase(cx),
            Some(AccountPhase::SignedIn(account))
                if account.login.eq_ignore_ascii_case(self.checkpoint.owner())
        );
        if !same_account {
            self.finish(
                task,
                Err(AccountError::Other(
                    i18n::tr("github.docs_pages_wrong_account").to_string(),
                )),
                window,
                cx,
            );
            return;
        }
        let progress = PublishProgress::default();
        progress.report(Operation::ConfigurePages);
        let checkpoint = self.checkpoint.clone();
        let worker = cx.background_spawn(async move { checkpoint.ensure_cancellable(&cancel) });
        let handle = window.window_handle();
        cx.spawn(async move |cx| {
            let outcome = work::observe(
                cx.background_executor().clone(),
                worker,
                progress,
                |status| {
                    cx.update(|cx| task.report(stage(PAGES_STAGE, 6, status), cx));
                },
            )
            .await;
            cx.update(|cx| {
                let _ = handle.update(cx, |_, window, cx| self.finish(task, outcome, window, cx));
            });
        })
        .detach();
    }

    fn finish(
        self,
        task: TaskHandle,
        outcome: Result<String, AccountError>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let address = match outcome {
            Ok(address) => address,
            Err(AccountError::Cancelled) => {
                let retry = self.clone().retry();
                task.finish(
                    Completion::Cancelled,
                    i18n::tr("tasks.pages_cancelled").to_string(),
                    self.warnings,
                    Some(retry),
                    cx,
                );
                return;
            }
            Err(error) => {
                let warnings = self.warnings.clone();
                record_result_error(
                    task,
                    DocsError::Pages(error),
                    warnings,
                    Some(self.retry()),
                    window,
                    cx,
                );
                return;
            }
        };
        record_published(self.source.clone(), &address, cx);
        let url = address.clone();
        let action = ResultAction::new("github.docs_open_site", move |window, cx| {
            github::links::open_site_or_refuse(&url, window, cx);
        });
        task.finish(
            Completion::Succeeded,
            String::new(),
            self.warnings,
            Some(action),
            cx,
        );
    }
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, px, size};

    use super::*;
    use crate::components::TestWindowExt as _;

    #[gpui::test]
    fn retiring_the_plugin_discards_review_and_its_private_build(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::components::init(cx);
            crate::theme::Theme::dark().install(cx);
        });
        let center = cx.new(TaskCenter::new);
        let root = center.clone();
        let (_, visual) =
            cx.add_window_view(move |window, cx| crate::components::window_root(root, window, cx));
        visual.simulate_resize(size(px(720.0), px(600.0)));
        let (flow, preview, log) = super::super::tests::planned_review();
        let index = flow
            .local_preview()
            .expect("preview")
            .to_file_path()
            .expect("file URL");
        let before = github::lock_or_recover(&log).clone();
        let site = SiteSession::default();
        visual.update(|window, cx| {
            let task = center.update(cx, |center, cx| {
                center.begin(TaskKind::Publish, Scope::Workspace, "Docs".into(), cx)
            });
            confirm(
                PublishRun {
                    site: site.clone(),
                    flow,
                    task,
                    center: center.downgrade(),
                    warnings: Vec::new(),
                },
                preview,
                window,
                cx,
            );
        });
        assert!(index.exists());
        assert!(visual.update(crate::components::has_dialog));
        visual.update(|window, cx| {
            center.update(cx, |center, cx| {
                center.retire_scope(TaskKind::Publish, Scope::Workspace, cx);
            });
            site.retire(window, cx);
        });
        visual.run_until_parked();
        assert!(!visual.update(crate::components::has_dialog));
        assert!(!index.exists());
        assert_eq!(*github::lock_or_recover(&log), before);
        assert!(!center.read_with(visual, |center, _| {
            center.has_active(TaskKind::Publish, Scope::Workspace)
        }));
    }

    #[gpui::test]
    fn browser_preview_keeps_the_build_in_review_and_cancel_releases_it(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::components::init(cx);
            crate::theme::Theme::dark().install(cx);
        });
        let center = cx.new(TaskCenter::new);
        let root = center.clone();
        let (_, visual) =
            cx.add_window_view(move |window, cx| crate::components::window_root(root, window, cx));
        visual.simulate_resize(size(px(720.0), px(600.0)));
        let (flow, preview, log) = super::super::tests::planned_review();
        let address = flow.local_preview().expect("generated home page");
        let index = address.to_file_path().expect("local file URL");
        let before = github::lock_or_recover(&log).clone();

        visual.update(|window, cx| {
            let task = center.update(cx, |center, cx| {
                center.begin(TaskKind::Publish, Scope::Workspace, "Docs".into(), cx)
            });
            confirm(
                PublishRun {
                    site: SiteSession::default(),
                    flow,
                    task,
                    center: center.downgrade(),
                    warnings: Vec::new(),
                },
                preview,
                window,
                cx,
            );
            window.draw(cx).clear(cx);
            window.press("enter", cx);
        });
        assert!(visual.update(crate::components::has_dialog));
        for _ in 0..2 {
            visual.update(|window, cx| {
                window.draw(cx).clear(cx);
                window.click("pica-dialog-review", cx);
            });
            assert_eq!(visual.opened_url().as_deref(), Some(address.as_str()));
            assert!(visual.update(crate::components::has_dialog));
            assert_eq!(
                std::fs::read_to_string(&index).expect("previewed output"),
                "<main>Docs fixture</main>"
            );
        }
        assert_eq!(*github::lock_or_recover(&log), before);
        visual.update(|window, cx| {
            window.draw(cx).clear(cx);
            window.click(crate::components::CANCEL_BUTTON, cx);
        });
        visual.run_until_parked();
        assert!(!visual.update(crate::components::has_dialog));
        assert!(!index.exists());
        assert_eq!(*github::lock_or_recover(&log), before);
    }
}
