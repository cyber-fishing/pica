//! Files → "Export as Website…": the whole workspace through `pica-export`'s
//! static site exporter, in the background.
//!
//! Choosing a folder first runs a dry run in the background; its result
//! (pages, resources, broken links, skipped resources) is shown in a
//! confirmation, and only a confirmed export writes anything. One task tracks
//! the dry run, confirmation and build.
//!
//! The site is built from the files on disk, so unsaved edits are saved first
//! (the same step Git commits use). The folder must be new or empty, or the
//! output of an earlier site export; `pica-export` refuses anything else.

use std::path::Path;
use std::sync::Arc;

use gpui::{Context, PathPromptOptions, SharedString, Window};
use pica_export::{CancelToken, ExportError, ExportTheme, SiteIssue, SiteIssueKind, SitePreview};

use super::WorkbenchView;
use super::site_publish::PLUGIN;
use crate::components::{self, ConfirmDialog, ToastKind};
use crate::i18n;
use crate::task_center::work::{self, ProgressReporter};
use crate::task_center::{Completion, Phase, Progress, ResultAction, Scope, TaskHandle, TaskKind};

/// How many broken links the confirmation lists before "and N more".
pub(crate) const LISTED_ISSUES: usize = 5;

pub(crate) use pica_publish::SiteRequest;

impl WorkbenchView {
    /// Asks for a folder, shows what the export would do, and exports the
    /// workspace there as a website once the user confirms.
    pub(super) fn export_site(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !PLUGIN.enabled(cx) {
            return;
        }
        let Some(open) = &self.open else {
            self.report(i18n::tr("site_export.no_workspace"), cx);
            return;
        };
        if components::has_dialog(window, cx)
            || open
                .status
                .read(cx)
                .tasks()
                .read(cx)
                .has_active(TaskKind::SiteExport, Scope::Workspace)
        {
            return;
        }
        let model = open.model.downgrade();
        let site = self.site_session.clone();
        let save = self.save_all(cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = save.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if !site.active() || this.model() != model.upgrade().as_ref() {
                    return;
                }
                match result {
                    super::save_batch::BatchOutcome::Saved
                        if this.dirty_documents(cx).is_empty() =>
                    {
                        this.choose_site_output(window, cx)
                    }
                    super::save_batch::BatchOutcome::Cancelled => {}
                    super::save_batch::BatchOutcome::Saved
                    | super::save_batch::BatchOutcome::Incomplete => components::toast(
                        window,
                        cx,
                        ToastKind::Error,
                        i18n::tr("site_export.unsaved_failed"),
                    ),
                }
            });
        })
        .detach();
    }

    fn choose_site_output(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &self.open else { return };
        let session = open.model.read(cx).session();
        let root = session.root().to_path_buf();
        let config = *session.config();
        let title = root.file_name().map_or_else(
            || "Pica".to_owned(),
            |name| name.to_string_lossy().into_owned(),
        );
        let environment = self.export.environment();
        let site = self.site_session.clone();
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
                if site.active() {
                    this.preview_site(request, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Checks the saved source before asking to write the site.
    fn preview_site(
        &mut self,
        request: Arc<SiteRequest>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !PLUGIN.enabled(cx) {
            return;
        }
        let Some(center) = self
            .open
            .as_ref()
            .map(|open| open.status.read(cx).tasks().clone())
        else {
            return;
        };
        if center
            .read(cx)
            .has_active(TaskKind::SiteExport, Scope::Workspace)
        {
            return;
        }
        let title = request.output.file_name().map_or_else(
            || request.title.clone(),
            |name| name.to_string_lossy().into_owned(),
        );
        let task = center.update(cx, |center, cx| {
            center.begin(TaskKind::SiteExport, Scope::Workspace, title, cx)
        });
        let preview = Arc::clone(&request);
        let site = self.site_session.clone();
        run_site_task(
            task,
            "site_export.checking",
            window,
            cx,
            move |cancel, _| preview.preview(cancel),
            move |this, task, preview, window, cx| {
                if site.active() {
                    this.confirm_site_export(request, task, preview, window, cx);
                } else {
                    finish_site_failure(task, &ExportError::Cancelled, cx);
                }
            },
        );
    }

    fn confirm_site_export(
        &mut self,
        request: Arc<SiteRequest>,
        mut task: TaskHandle,
        preview: Result<SitePreview, ExportError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let preview = match preview {
            Ok(preview) => preview,
            Err(error) => return finish_site_failure(task, &error, cx),
        };
        if task.is_cancelling(cx) {
            return finish_site_failure(task, &ExportError::Cancelled, cx);
        }
        if !task.enter(
            Phase::WaitingForConfirmation,
            Progress::Indeterminate,
            None,
            cx,
        ) {
            return;
        }
        let message = preview_message(&request.output, &preview);
        let view = cx.weak_entity();
        let manage_view = view.clone();
        let manage_request = Arc::clone(&request);
        let site = self.site_session.clone();
        let manage_site = site.clone();
        let cancel_task = task.clone();
        let manage_task = task.clone();
        ConfirmDialog::new(i18n::tr("site_export.confirm_title"), message)
            .confirm_label(i18n::tr("site_export.confirm_export"))
            .on_cancel(move |_, cx| {
                finish_site_failure(cancel_task.clone(), &ExportError::Cancelled, cx)
            })
            .extra_action(i18n::tr("site_visibility.manage"), move |window, cx| {
                finish_site_failure(manage_task.clone(), &ExportError::Cancelled, cx);
                if !manage_site.active() {
                    return;
                }
                let (view, request) = (manage_view.clone(), Arc::clone(&manage_request));
                let (root, config) = (request.root.clone(), request.config);
                crate::site_visibility::manage(
                    window,
                    cx,
                    &root,
                    config,
                    manage_site.clone(),
                    move |window, cx| {
                        let request = Arc::clone(&request);
                        view.update(cx, |this, cx| this.preview_site(request, window, cx))
                            .ok();
                    },
                );
            })
            .open(window, cx, move |window, cx| {
                if !site.active() {
                    return;
                }
                let request = Arc::clone(&request);
                view.update(cx, |this, cx| {
                    this.write_site(request, task.clone(), window, cx)
                })
                .ok();
            });
        self.site_session.track_dialog(window, cx, |_| {});
    }

    fn write_site(
        &mut self,
        request: Arc<SiteRequest>,
        task: TaskHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let root = request.root.clone();
        let workbench = cx.weak_entity();
        run_site_task(
            task,
            "site_export.exporting",
            window,
            cx,
            move |cancel, report| {
                request.run_with_progress(cancel, &mut |progress| {
                    report.report(Progress::Operation(work::Operation::Build(progress)))
                })
            },
            move |_, task, result, _, cx| match result {
                Ok(report) => {
                    let publish = ResultAction::new("site_publish.title", move |window, cx| {
                        let _ = workbench.update(cx, |view, cx| {
                            if view
                                .model()
                                .is_some_and(|model| model.read(cx).session().root() == root)
                            {
                                view.publish_site(window, cx);
                            }
                        });
                    })
                    .requiring(|cx| PLUGIN.enabled(cx));
                    task.finish(
                        Completion::Succeeded,
                        String::new(),
                        report.issues.iter().map(issue_line).collect(),
                        [ResultAction::reveal(report.output), publish],
                        cx,
                    );
                }
                Err(error) => finish_site_failure(task, &error, cx),
            },
        );
    }
}

fn run_site_task<R: Send + 'static>(
    mut task: TaskHandle,
    label: &'static str,
    window: &mut Window,
    cx: &mut Context<WorkbenchView>,
    work: impl FnOnce(&CancelToken, &dyn ProgressReporter<Progress>) -> Result<R, ExportError>
    + Send
    + 'static,
    done: impl FnOnce(
        &mut WorkbenchView,
        TaskHandle,
        Result<R, ExportError>,
        &mut Window,
        &mut Context<WorkbenchView>,
    ) + 'static,
) {
    let cancel = CancelToken::new();
    let stop = cancel.clone();
    if !task.enter(
        Phase::Running,
        Progress::Label(label),
        Some(Box::new(move || stop.cancel())),
        cx,
    ) {
        return;
    }
    let work = work::spawn(
        cx.background_executor().clone(),
        move |progress: &dyn ProgressReporter<Progress>| work(&cancel, progress),
    );
    cx.spawn_in(window, async move |this, cx| {
        let result = work
            .observe(|progress| {
                let _ = this.update(cx, |_, cx| task.report(progress, cx));
            })
            .await;
        let _ = this.update_in(cx, |this, window, cx| done(this, task, result, window, cx));
    })
    .detach();
}

fn finish_site_failure(task: TaskHandle, error: &ExportError, cx: &mut gpui::App) {
    let (completion, message) = match error {
        ExportError::Cancelled => (Completion::Cancelled, String::new()),
        _ => (Completion::Failed, failure_message(error).to_string()),
    };
    task.finish(completion, message, Vec::new(), None, cx);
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
pub(crate) fn failure_message(error: &ExportError) -> SharedString {
    if matches!(error, ExportError::Cancelled) {
        return i18n::tr("site_export.cancelled");
    }
    i18n::text(
        "site_export.failed",
        &args(&[("message", error.to_string())]),
        "The website export failed.",
    )
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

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
