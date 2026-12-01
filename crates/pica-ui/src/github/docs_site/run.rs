//! Running the docs-site publish in the window: each step in the background
//! with one progress toast, the confirmation before anything is created or
//! pushed, and the result. Each step's background work is a plain method of
//! [`DocsSitePublish`]; this module only sequences them.

mod messages;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gpui::{App, AppContext as _, Window};
use pica_export::{
    DocsIndexJob, DocsSite, ExportEnvironment, ExportError, ExportTheme, SiteReport, require_ready,
};
use pica_git::GitConfig;

use super::{BuiltSite, DocsError, DocsServices, DocsSitePublish, Preview, SiteBuilder};
use crate::components::{ConfirmDialog, ProgressToast};
use crate::github::publish::GitSitePublisher;
use crate::github::{self, folder_name};
use crate::i18n;
use crate::shell::site_export::SiteRequest;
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
pub(crate) fn start(window: &mut Window, cx: &mut App, source: SiteSource) {
    if github::is_signed_in(cx) {
        begin(window, cx, source);
    } else {
        github::sign_in_then(window, cx, move |window, cx| begin(window, cx, source));
    }
}

/// Creates the publish and runs its first step.
fn begin(window: &mut Window, cx: &mut App, source: SiteSource) {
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
    match DocsSitePublish::new(services, title, cache) {
        Ok(flow) => lookup_step(
            PublishRun {
                flow,
                toast: ProgressToast::new(),
            },
            window,
            cx,
        ),
        Err(error) => finish_error(error, window, cx),
    }
}

struct PublishRun {
    flow: DocsSitePublish,
    toast: ProgressToast,
}

/// One step of the publish: the text of its progress toast, whether that toast
/// offers Cancel, and the background work of the step.
struct Step<T> {
    key: &'static str,
    cancellable: bool,
    work: fn(&mut DocsSitePublish) -> Result<T, DocsError>,
    /// Where to start over when the step finds the build stale.
    restart: Option<SiteSource>,
}

/// Runs `step` on the background executor behind its progress toast. `next` runs
/// in the window with the publish and the step's value; a failure is shown instead.
fn run_step<T: Send + 'static>(
    window: &mut Window,
    cx: &mut App,
    mut run: PublishRun,
    step: Step<T>,
    next: impl FnOnce(PublishRun, T, &mut Window, &mut App) + 'static,
) {
    announce(window, cx, &run, &step);
    let restart = step.restart.clone();
    let handle = window.window_handle();
    let work = cx.background_spawn(async move {
        let outcome = (step.work)(&mut run.flow);
        (run, outcome)
    });
    cx.spawn(async move |cx| {
        let (run, outcome) = work.await;
        cx.update(|cx| {
            handle
                .update(cx, |_, window, cx| match outcome {
                    Ok(value) => {
                        github::show_pending_notices(window, cx);
                        next(run, value, window, cx);
                    }
                    Err(DocsError::VisibilityChanged) => {
                        run.toast.dismiss(window, cx);
                        finish_error(DocsError::VisibilityChanged, window, cx);
                        if let Some(source) = restart {
                            start(window, cx, source);
                        }
                    }
                    Err(error) => {
                        run.toast.dismiss(window, cx);
                        finish_error(error, window, cx);
                    }
                })
                .ok();
        });
    })
    .detach();
}

/// Shows the progress toast of `step`. A cancellable step's Cancel stops the
/// publish; a step that cannot be stopped shows no Cancel.
fn announce<T>(window: &mut Window, cx: &mut App, run: &PublishRun, step: &Step<T>) {
    let message = i18n::tr(step.key);
    if step.cancellable {
        let canceller = run.flow.canceller();
        run.toast.show_with_action(
            window,
            cx,
            message,
            i18n::tr("site_export.cancel"),
            move |_, _| {
                canceller.cancel();
            },
        );
    } else {
        run.toast.show(window, cx, message);
    }
}

fn lookup_step(flow: PublishRun, window: &mut Window, cx: &mut App) {
    let step = Step {
        key: "github.docs_checking",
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
fn confirm(flow: PublishRun, preview: Preview, window: &mut Window, cx: &mut App) {
    flow.toast.dismiss(window, cx);
    let message = preview_message(&preview);
    let source = flow.flow.source();
    let waiting = Rc::new(RefCell::new(Some(flow)));
    let dropped = Rc::clone(&waiting);
    let mut dialog = ConfirmDialog::new(i18n::tr("github.docs_confirm_title"), message)
        .confirm_label(i18n::tr("github.docs_confirm"));
    if preview.plan.removed > 0 {
        dialog = dialog.danger();
    }
    if let Some(source) = source {
        dialog = dialog.extra_action(i18n::tr("site_visibility.manage"), move |window, cx| {
            // The build is stale once the list changes: drop it and start over.
            dropped.borrow_mut().take();
            let source = source.clone();
            let (root, config) = (source.root.clone(), source.config);
            crate::site_visibility::manage(window, cx, &root, config, move |window, cx| {
                start(window, cx, source.clone());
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
        cancellable: false,
        work: DocsSitePublish::ensure_pages,
        restart: None,
    };
    run_step(window, cx, flow, step, |run, address, window, cx| {
        run.toast.dismiss(window, cx);
        published(&address, window, cx);
    });
}
