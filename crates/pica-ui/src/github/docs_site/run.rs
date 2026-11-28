//! Running the docs-site publish in the window: the sign-in when needed, each
//! step in the background with a cancellable toast, the confirmation of the
//! change before the push, and the result. Each step's background work is the
//! plain method of [`DocsSitePublish`]; this module only sequences them.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{App, AppContext as _, SharedString, Window};
use pica_export::{ExportEnvironment, ExportError, SiteReport};
use pica_git::GitConfig;

use super::{BuiltSite, DocsError, DocsServices, DocsSitePublish, Preview, SiteBuilder};
use crate::components::{ConfirmDialog, ToastKind, clear_toasts, toast, toast_with_action};
use crate::git;
use crate::github::links;
use crate::github::publish::GitSitePublisher;
use crate::github::text;
use crate::github::{self, folder_name};
use crate::i18n;
use crate::shell::site_export::{self, SiteRequest};

/// The workspace a site is built from.
pub(crate) struct SiteSource {
    /// The workspace folder.
    pub(crate) root: PathBuf,
    /// The settings the workspace was opened with.
    pub(crate) config: pica_workspace::WorkspaceConfig,
    /// The export runtime the site is built with.
    pub(crate) environment: Arc<dyn ExportEnvironment>,
}

/// Builds the workspace's site with the static site exporter, at the address
/// the publish gives it.
struct WorkspaceSiteBuilder {
    source: SiteSource,
    title: String,
}

impl SiteBuilder for WorkspaceSiteBuilder {
    fn build(
        &self,
        output: &std::path::Path,
        base_url: &str,
        cancel: &pica_export::CancelToken,
    ) -> Result<BuiltSite, ExportError> {
        let request = SiteRequest {
            root: self.source.root.clone(),
            config: self.source.config,
            output: output.to_path_buf(),
            title: self.title.clone(),
            environment: Arc::clone(&self.source.environment),
            base_url: Some(base_url.to_owned()),
        };
        let SiteReport {
            pages,
            assets,
            issues,
            ..
        } = request.run(cancel)?;
        Ok(BuiltSite {
            pages,
            assets,
            issues,
        })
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
        publisher: Arc::new(GitSitePublisher::new(GitConfig::system())),
    };
    let cache = pica_settings::user_data_dir().join("github-docs");
    match DocsSitePublish::new(services, title, cache) {
        Ok(flow) => repository_step(flow, window, cx),
        Err(error) => finish_error(error, window, cx),
    }
}

/// Shows a progress toast whose Cancel stops the publish.
fn progress(window: &mut Window, cx: &mut App, key: &str, flow: &DocsSitePublish) {
    let canceller = flow.canceller();
    site_export::progress_toast(window, cx, key, move |_, _| canceller.cancel());
}

fn repository_step(flow: DocsSitePublish, window: &mut Window, cx: &mut App) {
    clear_toasts(window, cx);
    progress(window, cx, "github.docs_checking", &flow);
    background(
        window,
        cx,
        flow,
        DocsSitePublish::ensure_repository,
        |flow, outcome, window, cx| match outcome {
            Ok(_) => build_step(flow, window, cx),
            Err(error) => finish_error(error, window, cx),
        },
    );
}

fn build_step(flow: DocsSitePublish, window: &mut Window, cx: &mut App) {
    clear_toasts(window, cx);
    progress(window, cx, "github.docs_building", &flow);
    background(
        window,
        cx,
        flow,
        DocsSitePublish::build,
        |flow, outcome, window, cx| match outcome {
            Ok(_) => plan_step(flow, window, cx),
            Err(error) => finish_error(error, window, cx),
        },
    );
}

fn plan_step(flow: DocsSitePublish, window: &mut Window, cx: &mut App) {
    clear_toasts(window, cx);
    progress(window, cx, "github.docs_planning", &flow);
    background(
        window,
        cx,
        flow,
        DocsSitePublish::plan,
        |flow, outcome, window, cx| match outcome {
            Ok(preview) => confirm(flow, preview, window, cx),
            Err(error) => finish_error(error, window, cx),
        },
    );
}

/// Asks the user to confirm what the push changes. Cancelling drops the publish
/// and removes its private build.
fn confirm(flow: DocsSitePublish, preview: Preview, window: &mut Window, cx: &mut App) {
    clear_toasts(window, cx);
    let message = preview_message(&preview);
    let waiting = Rc::new(RefCell::new(Some(flow)));
    ConfirmDialog::new(i18n::tr("github.docs_confirm_title"), message)
        .confirm_label(i18n::tr("github.docs_confirm"))
        .open(window, cx, move |window, cx| {
            if let Some(flow) = waiting.borrow_mut().take() {
                push_step(flow, window, cx);
            }
        });
}

fn push_step(flow: DocsSitePublish, window: &mut Window, cx: &mut App) {
    clear_toasts(window, cx);
    progress(window, cx, "github.docs_publishing", &flow);
    background(
        window,
        cx,
        flow,
        DocsSitePublish::push,
        |flow, outcome, window, cx| match outcome {
            Ok(()) => pages_step(flow, window, cx),
            Err(error) => finish_error(error, window, cx),
        },
    );
}

/// Pages builds from the branch that was just pushed, so it comes after the
/// push. Turning it on cannot be undone from here, so it has no Cancel.
fn pages_step(flow: DocsSitePublish, window: &mut Window, cx: &mut App) {
    clear_toasts(window, cx);
    toast(
        window,
        cx,
        ToastKind::Info,
        i18n::tr("github.docs_enabling_pages"),
    );
    background(
        window,
        cx,
        flow,
        DocsSitePublish::ensure_pages,
        |_, outcome, window, cx| match outcome {
            Ok(address) => published(&address, window, cx),
            Err(error) => finish_error(error, window, cx),
        },
    );
}

/// The success toast, with a button that opens the site.
fn published(address: &str, window: &mut Window, cx: &mut App) {
    clear_toasts(window, cx);
    let address = address.to_owned();
    let message = i18n::text(
        "github.docs_published",
        &site_export::args(&[("address", address.clone())]),
        "The site was published.",
    );
    toast_with_action(
        window,
        cx,
        ToastKind::Success,
        message,
        i18n::tr("github.docs_open_site"),
        move |window, cx| links::open_or_refuse(&address, window, cx),
    );
}

/// Shows why the publish stopped.
fn finish_error(error: DocsError, window: &mut Window, cx: &mut App) {
    clear_toasts(window, cx);
    let (kind, message) = match &error {
        DocsError::Cancelled => (ToastKind::Info, i18n::tr("github.docs_cancelled")),
        other => (
            ToastKind::Error,
            i18n::text(
                "github.docs_failed",
                &site_export::args(&[("message", failure_text(other))]),
                "The docs site could not be published.",
            ),
        ),
    };
    toast(window, cx, kind, message);
}

/// The reason a step failed, in the interface language.
fn failure_text(error: &DocsError) -> String {
    match error {
        DocsError::Account(error) => text::explain(error).to_string(),
        DocsError::Build(error) => site_export::failure_toast(error).1.to_string(),
        DocsError::Git(error) => git::describe(error).to_string(),
        other => other.to_string(),
    }
}

/// The confirmation text: the pages and assets, the address, the change on the
/// branch and the first problems the build found.
fn preview_message(preview: &Preview) -> SharedString {
    let mut message = i18n::text(
        "github.docs_preview",
        &site_export::args(&[
            ("pages", preview.built.pages.to_string()),
            ("assets", preview.built.assets.to_string()),
            ("address", preview.address.clone()),
            ("repository", preview.repository.clone()),
            ("added", preview.plan.added.to_string()),
            ("modified", preview.plan.modified.to_string()),
            ("removed", preview.plan.removed.to_string()),
        ]),
        "The site will be published.",
    )
    .to_string();
    let issues = &preview.built.issues;
    if !issues.is_empty() {
        message.push_str("\n\n");
        message.push_str(&i18n::text(
            "github.docs_warnings",
            &site_export::args(&[("count", issues.len().to_string())]),
            "Some links or resources are broken.",
        ));
        for issue in issues.iter().take(site_export::LISTED_ISSUES) {
            message.push_str(&format!("\n• {}", site_export::issue_line(issue)));
        }
    }
    message.into()
}

/// Runs `step` on the background executor with the publish, then `next` in the
/// window with the publish and the step's outcome.
fn background<T: Send + 'static>(
    window: &mut Window,
    cx: &mut App,
    mut flow: DocsSitePublish,
    step: fn(&mut DocsSitePublish) -> Result<T, DocsError>,
    next: impl FnOnce(DocsSitePublish, Result<T, DocsError>, &mut Window, &mut App) + 'static,
) {
    let handle = window.window_handle();
    let work = cx.background_spawn(async move {
        let outcome = step(&mut flow);
        (flow, outcome)
    });
    cx.spawn(async move |cx| {
        let (flow, outcome) = work.await;
        cx.update(|cx| {
            handle
                .update(cx, |_, window, cx| next(flow, outcome, window, cx))
                .ok();
        });
    })
    .detach();
}
