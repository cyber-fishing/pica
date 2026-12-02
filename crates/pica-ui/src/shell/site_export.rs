//! Files → "Export as Website…": the whole workspace through `pica-export`'s
//! static site exporter, in the background.
//!
//! Choosing a folder first runs a dry run in the background; its result
//! (pages, resources, broken links, skipped resources) is shown in a
//! confirmation, and only a confirmed export writes anything. The dry run and
//! the export each show a toast with a Cancel button.
//!
//! The site is built from the files on disk, so unsaved edits are saved first
//! (the same step Git commits use). The folder must be new or empty, or the
//! output of an earlier site export; `pica-export` refuses anything else.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gpui::{Context, PathPromptOptions, SharedString, Window};
use pica_export::{
    CancelToken, ExportEnvironment, ExportError, ExportTheme, SiteBuildProgress, SiteIssue,
    SiteIssueKind, SiteJob, SitePreview, SiteReport, collect_listed_files,
    collect_pages_cancellable, collect_visibility, require_ready,
};
use pica_workspace::{WorkspaceConfig, WorkspaceSession};

use super::WorkbenchView;
use crate::components::{self, ConfirmDialog, ProgressToast, ToastKind};
use crate::i18n;

/// The longest a site export may run before its converters are killed.
const DEADLINE: Duration = Duration::from_secs(600);

/// How many broken links the confirmation lists before "and N more".
pub(crate) const LISTED_ISSUES: usize = 5;

/// Everything the background jobs need, owned.
pub(crate) struct SiteRequest {
    /// The workspace folder the site is built from.
    pub(crate) root: PathBuf,
    /// The workspace settings the folder was opened with.
    pub(crate) config: WorkspaceConfig,
    /// The folder the site is written to.
    pub(crate) output: PathBuf,
    /// The name shown on the site's contents page.
    pub(crate) title: String,
    /// The export runtime.
    pub(crate) environment: Arc<dyn ExportEnvironment>,
    /// The public address of the site, when it has one (GitHub Pages).
    pub(crate) base_url: Option<String>,
    /// The output site's theme.
    pub(crate) theme: ExportTheme,
    /// Refuse to build a site with broken links.
    pub(crate) strict: bool,
}

impl SiteRequest {
    /// Collects the current saved pages for either preview or export.
    fn job(&self, cancel: &CancelToken) -> Result<SiteJob, ExportError> {
        let session =
            WorkspaceSession::open(&self.root, self.config).map_err(|error| ExportError::Io {
                context: "opening the workspace".to_owned(),
                source: std::io::Error::other(error),
            })?;
        Ok(SiteJob {
            root: session.root().to_path_buf(),
            pages: collect_pages_cancellable(&session, cancel)?,
            visibility: collect_visibility(&session)?,
            listed_files: collect_listed_files(&session)?,
            output: self.output.clone(),
            title: self.title.clone(),
            theme: self.theme,
            base_url: self.base_url.clone(),
            nojekyll: true,
            strict: self.strict,
            timeout: DEADLINE,
        })
    }

    /// The fingerprint of what decides which pages the site leaves out, for
    /// the GitHub docs publish to compare before it pushes.
    pub(crate) fn visibility_digest(&self) -> Result<String, ExportError> {
        let session =
            WorkspaceSession::open(&self.root, self.config).map_err(|error| ExportError::Io {
                context: "opening the workspace".to_owned(),
                source: std::io::Error::other(error),
            })?;
        pica_export::visibility_digest(&session)
    }

    pub(crate) fn preview(&self, cancel: &CancelToken) -> Result<SitePreview, ExportError> {
        let status = self.environment.status();
        require_ready(&status)?;
        self.job(cancel)?.preview(cancel)
    }

    pub(crate) fn preview_content(&self, cancel: &CancelToken) -> Result<SitePreview, ExportError> {
        self.job(cancel)?.preview_content(cancel)
    }

    pub(crate) fn run(&self, cancel: &CancelToken) -> Result<SiteReport, ExportError> {
        let status = self.environment.status();
        let runtime = require_ready(&status)?;
        self.job(cancel)?
            .run(self.environment.as_ref(), runtime, cancel, &mut |_| {})
    }

    pub(crate) fn run_for_publish(
        &self,
        cancel: &CancelToken,
        progress: &mut dyn FnMut(SiteBuildProgress),
    ) -> Result<SiteReport, ExportError> {
        let status = self.environment.status();
        let runtime = require_ready(&status)?;
        self.job(cancel)?.run_cached(
            self.environment.as_ref(),
            runtime,
            cancel,
            &pica_settings::site_render_cache_dir(),
            progress,
        )
    }
}

impl WorkbenchView {
    /// Asks for a folder, shows what the export would do, and exports the
    /// workspace there as a website once the user confirms.
    pub(super) fn export_site(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &self.open else {
            self.report(i18n::tr("site_export.no_workspace"), cx);
            return;
        };
        let session = open.model.read(cx).session();
        let root = session.root().to_path_buf();
        let config = *session.config();
        let title = root.file_name().map_or_else(
            || "Pica".to_owned(),
            |name| name.to_string_lossy().into_owned(),
        );
        if !self.save_all(window, cx) {
            components::toast(
                window,
                cx,
                ToastKind::Error,
                i18n::tr("site_export.unsaved_failed"),
            );
            return;
        }
        let environment = self.export.environment();
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(i18n::tr("site_export.choose_folder")),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(output) = paths.into_iter().next() else {
                return;
            };
            let request = Arc::new(SiteRequest {
                root,
                config,
                output,
                title,
                environment,
                base_url: None,
                theme: ExportTheme::Light,
                strict: false,
            });
            this.update_in(cx, |this, window, cx| {
                this.preview_site(request, window, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Runs the dry run behind a progress toast and shows its result. Also
    /// the refresh after the user changed what the website shows.
    fn preview_site(
        &mut self,
        request: Arc<SiteRequest>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cancel = CancelToken::new();
        let progress = cancellable_toast(window, cx, "site_export.checking", &cancel);
        cx.spawn_in(window, async move |this, cx| {
            let preview = {
                let (request, cancel) = (Arc::clone(&request), cancel.clone());
                cx.background_executor()
                    .spawn(async move { request.preview(&cancel) })
                    .await
            };
            this.update_in(cx, |this, window, cx| {
                progress.dismiss(window, cx);
                this.confirm_site_export(request, preview, window, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Shows the dry run's result; only the confirmation starts the export.
    fn confirm_site_export(
        &mut self,
        request: Arc<SiteRequest>,
        preview: Result<SitePreview, ExportError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let preview = match preview {
            Ok(preview) => preview,
            Err(error) => {
                let (kind, message) = failure_toast(&error);
                components::toast(window, cx, kind, message);
                return;
            }
        };
        let message = preview_message(&request.output, &preview);
        let view = cx.weak_entity();
        let manage_view = view.clone();
        let manage_request = Arc::clone(&request);
        ConfirmDialog::new(i18n::tr("site_export.confirm_title"), message)
            .confirm_label(i18n::tr("site_export.confirm_export"))
            .extra_action(i18n::tr("site_visibility.manage"), move |window, cx| {
                let (view, request) = (manage_view.clone(), Arc::clone(&manage_request));
                let (root, config) = (request.root.clone(), request.config);
                crate::site_visibility::manage(window, cx, &root, config, move |window, cx| {
                    let request = Arc::clone(&request);
                    view.update(cx, |this, cx| this.preview_site(request, window, cx))
                        .ok();
                });
            })
            .open(window, cx, move |window, cx| {
                let request = Arc::clone(&request);
                view.update(cx, |this, cx| this.write_site(request, window, cx))
                    .ok();
            });
    }

    /// Writes the site in the background; the toast's Cancel stops it and
    /// leaves nothing at the output folder.
    fn write_site(
        &mut self,
        request: Arc<SiteRequest>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cancel = CancelToken::new();
        let progress = cancellable_toast(window, cx, "site_export.exporting", &cancel);
        cx.spawn_in(window, async move |this, cx| {
            let output = request.output.clone();
            let root = request.root.clone();
            let result = cx
                .background_executor()
                .spawn(async move { request.run(&cancel) })
                .await;
            this.update_in(cx, |_, window, cx| {
                progress.dismiss(window, cx);
                let exported = result.is_ok();
                let (kind, message) = outcome_toast(&output, result);
                let action = crate::action_registry::registry()
                    .descriptor(crate::action_registry::SITE_PUBLISH_ID);
                if let (true, Some(action)) = (exported, action) {
                    let workbench = this.clone();
                    components::toast_with_action(
                        window,
                        cx,
                        kind,
                        message,
                        action.title(),
                        move |window, cx| {
                            let _ = workbench.update(cx, |view, cx| {
                                if view
                                    .model()
                                    .is_some_and(|model| model.read(cx).session().root() == root)
                                {
                                    view.publish_site(window, cx);
                                }
                            });
                        },
                    );
                } else {
                    components::toast(window, cx, kind, message);
                }
            })
            .ok();
        })
        .detach();
    }
}

/// A toast with `key`'s text that stays until `cancel` is pressed or it is
/// cleared.
fn cancellable_toast(
    window: &mut Window,
    cx: &mut gpui::App,
    key: &str,
    cancel: &CancelToken,
) -> ProgressToast {
    let progress = ProgressToast::new();
    let cancel = cancel.clone();
    progress.show_with_action(
        window,
        cx,
        i18n::tr(key),
        i18n::tr("site_export.cancel"),
        move |_, _| cancel.cancel(),
    );
    progress
}

/// The keyword-argument list of an `i18n` template.
pub(crate) fn args(pairs: &[(&str, String)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_owned(), value.clone()))
        .collect()
}

/// What the confirmation says: the counts, the folder, whether an earlier
/// export is replaced, and the first problems.
fn preview_message(output: &Path, preview: &SitePreview) -> SharedString {
    let mut message = i18n::text(
        "site_export.preview",
        &args(&[
            ("path", output.display().to_string()),
            ("pages", preview.pages.to_string()),
            ("assets", preview.assets.to_string()),
        ]),
        "The website will be written.",
    )
    .to_string();
    message.push('\n');
    message.push_str(&hidden_line(preview.hidden.len()));
    message.push_str(&unmatched_lines(&preview.unmatched));
    if preview.replaces_previous {
        message.push('\n');
        message.push_str(&i18n::tr("site_export.preview_replaces"));
    }
    if !preview.issues.is_empty() {
        message.push_str("\n\n");
        message.push_str(&i18n::text(
            "site_export.preview_warnings",
            &args(&[("warnings", preview.issues.len().to_string())]),
            "Some links or resources are broken.",
        ));
        for issue in preview.issues.iter().take(LISTED_ISSUES) {
            message.push_str(&format!("\n• {}", issue_line(issue)));
        }
        if let Some(rest) = preview.issues.len().checked_sub(LISTED_ISSUES)
            && rest > 0
        {
            message.push_str(&format!(
                "\n{}",
                i18n::text(
                    "site_export.preview_more",
                    &args(&[("count", rest.to_string())]),
                    "and more",
                )
            ));
        }
    }
    message.into()
}

/// A warning line for `.pica-site.toml` entries that name nothing, or nothing
/// when all of them do. Shared with the GitHub docs publish.
pub(crate) fn unmatched_lines(unmatched: &[String]) -> String {
    if unmatched.is_empty() {
        return String::new();
    }
    let text = i18n::text(
        "site_visibility.unmatched",
        &args(&[
            ("count", unmatched.len().to_string()),
            ("entries", unmatched.join(", ")),
        ]),
        "Some entries of .pica-site.toml match nothing.",
    );
    format!("\n{text}")
}

/// "N documents will not be published." Shared with the GitHub docs publish.
pub(crate) fn hidden_line(count: usize) -> String {
    i18n::text(
        "site_visibility.not_published",
        &args(&[("count", count.to_string())]),
        "Some documents will not be published.",
    )
    .to_string()
}

/// One broken link or left-out resource, as a sentence.
pub(crate) fn issue_line(issue: &SiteIssue) -> String {
    let key = match issue.kind {
        SiteIssueKind::BrokenLink => "site_export.issue_broken_link",
        SiteIssueKind::MissingAnchor => "site_export.issue_missing_anchor",
        SiteIssueKind::SkippedResource => "site_export.issue_skipped",
        SiteIssueKind::HiddenTarget => "site_export.issue_hidden_target",
        SiteIssueKind::UnclearVisibility => "site_export.issue_unclear_visibility",
    };
    format!("{}: {} {}", issue.page, i18n::tr(key), issue.target)
}

/// The kind and text of the toast for a failed site export.
pub(crate) fn failure_toast(error: &ExportError) -> (ToastKind, SharedString) {
    if matches!(error, ExportError::Cancelled) {
        return (ToastKind::Info, i18n::tr("site_export.cancelled"));
    }
    (
        ToastKind::Error,
        i18n::text(
            "site_export.failed",
            &args(&[("message", error.to_string())]),
            "The website export failed.",
        ),
    )
}

/// The toast that tells how a site export ended.
fn outcome_toast(
    output: &Path,
    result: Result<SiteReport, ExportError>,
) -> (ToastKind, SharedString) {
    match result {
        Ok(report) if report.issues.is_empty() => (
            ToastKind::Success,
            i18n::text(
                "site_export.done",
                &args(&[
                    ("path", output.display().to_string()),
                    ("pages", report.pages.to_string()),
                    ("assets", report.assets.to_string()),
                ]),
                "Website exported.",
            ),
        ),
        Ok(report) => (
            ToastKind::Warning,
            i18n::text(
                "site_export.done_with_warnings",
                &args(&[
                    ("path", output.display().to_string()),
                    ("pages", report.pages.to_string()),
                    ("warnings", report.issues.len().to_string()),
                ]),
                "Website exported with warnings.",
            ),
        ),
        Err(error) => failure_toast(&error),
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;

    fn report(issues: Vec<SiteIssue>) -> SiteReport {
        SiteReport {
            output: PathBuf::from("/out"),
            files: Vec::new(),
            pages: 3,
            hidden: 0,
            unmatched: Vec::new(),
            assets: 1,
            bytes: 10,
            issues,
        }
    }

    #[test]
    fn the_toast_kind_follows_the_outcome() {
        let out = Path::new("/out/网站");
        let (kind, message) = outcome_toast(out, Ok(report(Vec::new())));
        assert_eq!(kind, ToastKind::Success);
        assert!(message.contains("/out/网站"), "{message}");
        let issue = SiteIssue {
            page: "a.md".to_owned(),
            kind: SiteIssueKind::BrokenLink,
            target: "x.md".to_owned(),
        };
        assert_eq!(
            outcome_toast(out, Ok(report(vec![issue]))).0,
            ToastKind::Warning
        );
        let error = ExportError::OutputExists {
            path: out.to_path_buf(),
        };
        assert_eq!(outcome_toast(out, Err(error)).0, ToastKind::Error);
    }

    #[test]
    fn a_cancelled_export_is_information_not_an_error() {
        let out = Path::new("/out");
        assert_eq!(
            outcome_toast(out, Err(ExportError::Cancelled)).0,
            ToastKind::Info
        );
    }

    #[test]
    fn the_confirmation_shows_counts_the_folder_and_the_first_problems() {
        let issue = |n: usize| SiteIssue {
            page: format!("笔记/页 {n}.md"),
            kind: SiteIssueKind::SkippedResource,
            target: format!("private/表 {n}.xlsx"),
        };
        let preview = SitePreview {
            pages: 7,
            hidden: vec!["私人/秘密 🙂.md".to_owned(); 2],
            unmatched: vec!["拼错 🙂.md".to_owned()],
            assets: 3,
            asset_paths: Vec::new(),
            issues: (0..7).map(issue).collect(),
            replaces_previous: true,
        };
        let text = preview_message(Path::new("/out/网站 🌐"), &preview).to_string();
        for needle in [
            "/out/网站 🌐",
            "7",
            "3",
            "笔记/页 0.md",
            "private/表 4.xlsx",
        ] {
            assert!(text.contains(needle), "{needle} in {text}");
        }
        assert!(
            !text.contains("表 5.xlsx"),
            "only the first problems: {text}"
        );
        assert!(
            text.lines()
                .any(|line| line.contains('2') && !line.contains('/')),
            "{text}"
        );
        assert!(
            text.contains("拼错 🙂.md"),
            "unmatched entries are listed: {text}"
        );
        let clean = SitePreview {
            issues: Vec::new(),
            replaces_previous: false,
            ..preview
        };
        let text = preview_message(Path::new("/out"), &clean).to_string();
        assert!(!text.contains('•'), "{text}");
    }
}
