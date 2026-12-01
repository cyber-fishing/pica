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
    DocsIndexJob, DocsSite, ExportEnvironment, ExportError, ExportTheme, SiteReport, require_ready,
};
use pica_git::GitConfig;

use super::{BuiltSite, DocsError, DocsServices, DocsSitePublish, Preview, SiteBuilder};
use crate::components::ConfirmDialog;
use crate::github::publish::GitSitePublisher;
use crate::github::{self, folder_name};
use crate::i18n;
use crate::shell::site_export::{SiteRequest, issue_line};
use crate::task_center::{
    Completion, Phase, Progress, ResultAction, Scope, TaskCenter, TaskHandle, TaskKind,
};
use messages::{finish_error, preview_message, published};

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
        } = request.run(cancel)?;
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
        .run(environment.as_ref(), runtime, cancel)
    }
}

/// Starts "Publish GitHub docs site…". Without a signed-in account, the sign-in
/// dialog opens first and the publish starts once the sign-in succeeds.
pub(crate) fn start(
    window: &mut Window,
    cx: &mut App,
    source: SiteSource,
    tasks: WeakEntity<TaskCenter>,
) {
    if github::is_signed_in(cx) {
        begin(window, cx, source, tasks);
    } else {
        github::sign_in_then(window, cx, move |window, cx| {
            begin(window, cx, source, tasks)
        });
    }
}

/// Creates the publish and runs its first step.
fn begin(window: &mut Window, cx: &mut App, source: SiteSource, center: WeakEntity<TaskCenter>) {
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
            GitConfig::system().with_push(crate::git::push_command(cx)),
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
                warnings: Vec::new(),
            },
            window,
            cx,
        ),
        Err(error) => record_failure(task, error, Vec::new(), window, cx),
    }
}

struct PublishRun {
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
    let outcome = if matches!(error, DocsError::Cancelled) {
        Completion::Cancelled
    } else {
        Completion::Failed
    };
    let message = messages::error_status(&error).1.to_string();
    if task.finish(outcome, message, warnings, retry, cx) {
        finish_error(error, window, cx);
    }
}

/// One of the publish stages and its background work.
struct Step<T> {
    key: &'static str,
    number: u8,
    cancellable: bool,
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
    let cancel = step.cancellable.then(|| {
        let canceller = run.flow.canceller();
        Box::new(move || canceller.cancel()) as Box<dyn Fn()>
    });
    if !run.task.enter(
        Phase::Running,
        Progress::Stage {
            label: step.key,
            step: step.number,
            total: 6,
        },
        cancel,
        cx,
    ) {
        record_failure(run.task, DocsError::Cancelled, run.warnings, window, cx);
        return;
    }
    let restart = step.restart;
    let handle = window.window_handle();
    let PublishRun {
        mut flow,
        task,
        center,
        warnings,
    } = run;
    let work = cx.background_spawn(async move {
        let outcome = (step.work)(&mut flow);
        (flow, outcome)
    });
    cx.spawn(async move |cx| {
        let (flow, outcome) = work.await;
        cx.update(|cx| {
            handle
                .update(cx, |_, window, cx| match outcome {
                    Ok(value) if !task.is_cancelling(cx) => {
                        github::show_pending_notices(window, cx);
                        next(
                            PublishRun {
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
                    Ok(_) => record_failure(task, DocsError::Cancelled, warnings, window, cx),
                    Err(DocsError::VisibilityChanged) => {
                        record_failure(task, DocsError::VisibilityChanged, warnings, window, cx);
                        if let Some(source) = restart {
                            start(window, cx, source, center);
                        }
                    }
                    Err(error) => {
                        let retry = flow
                            .source()
                            .filter(|_| !matches!(error, DocsError::Cancelled))
                            .map(|source| ResultAction {
                                label: "tasks.retry",
                                run: Rc::new(move |window, cx| {
                                    crate::components::close_dialog(window, cx);
                                    start(window, cx, source.clone(), center.clone());
                                }),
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
        cancellable: true,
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
        cancellable: true,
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
        cancellable: true,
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
        Progress::Indeterminate,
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
    let waiting = Rc::new(RefCell::new(Some(flow)));
    let dropped = Rc::clone(&waiting);
    let cancelled = Rc::clone(&waiting);
    let mut dialog = ConfirmDialog::new(i18n::tr("github.docs_confirm_title"), message)
        .confirm_label(i18n::tr("github.docs_confirm"))
        .on_cancel(move |window, cx| {
            if let Some(run) = cancelled.borrow_mut().take() {
                record_failure(run.task, DocsError::Cancelled, run.warnings, window, cx);
            }
        });
    if preview.plan.removed > 0 {
        dialog = dialog.danger();
    }
    if let Some(source) = source {
        dialog = dialog.extra_action(i18n::tr("site_visibility.manage"), move |window, cx| {
            // The build is stale once the list changes: drop it and start over.
            if let Some(run) = dropped.borrow_mut().take() {
                record_failure(run.task, DocsError::Cancelled, run.warnings, window, cx);
            }
            let source = source.clone();
            let center = center.clone();
            let (root, config) = (source.root.clone(), source.config);
            crate::site_visibility::manage(window, cx, &root, config, move |window, cx| {
                start(window, cx, source.clone(), center.clone());
            });
        });
    }
    dialog.open(window, cx, move |window, cx| {
        if let Some(flow) = waiting.borrow_mut().take() {
            push_step(flow, window, cx);
        }
    });
}

/// Creates the repository when it is missing, then pushes. Creating the
/// repository and pushing happen only after the confirmation.
fn push_step(flow: PublishRun, window: &mut Window, cx: &mut App) {
    let step = Step {
        key: "github.docs_publishing",
        number: 5,
        cancellable: true,
        work: DocsSitePublish::push,
        restart: flow.flow.source(),
    };
    run_step(window, cx, flow, step, |flow, _repository, window, cx| {
        pages_step(flow, window, cx);
    });
}

/// Pages builds from the branch that was just pushed, so it comes after the
/// push. Turning it on cannot be undone from here, so it has no Cancel.
fn pages_step(flow: PublishRun, window: &mut Window, cx: &mut App) {
    let step = Step {
        key: "github.docs_enabling_pages",
        number: 6,
        cancellable: false,
        work: DocsSitePublish::ensure_pages,
        restart: None,
    };
    run_step(window, cx, flow, step, |run, address, window, cx| {
        let url = address.clone();
        let action = Rc::new(move |window: &mut Window, cx: &mut App| {
            github::links::open_site_or_refuse(&url, window, cx);
        });
        if run.task.finish(
            Completion::Succeeded,
            address.clone(),
            run.warnings,
            Some(ResultAction {
                label: "github.docs_open_site",
                run: action,
            }),
            cx,
        ) {
            published(&address, window, cx);
        }
    });
}
