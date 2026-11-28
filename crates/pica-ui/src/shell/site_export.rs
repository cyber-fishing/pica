//! Files → "Export as Website…": the whole workspace through `pica-export`'s
//! static site exporter, in the background.
//!
//! The site is built from the files on disk, so unsaved edits are saved first
//! (the same step Git commits use). The folder must be new or empty, or the
//! output of an earlier site export; `pica-export` refuses anything else.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use gpui::{Context, PathPromptOptions, Window};
use pica_export::{
    CancelToken, ExportEnvironment, ExportTheme, SiteJob, SiteReport, collect_pages, require_ready,
};
use pica_workspace::{WorkspaceConfig, WorkspaceSession};

use super::WorkbenchView;
use crate::components::{self, ToastKind};
use crate::i18n;

/// The longest a site export may run before its converters are killed.
const DEADLINE: Duration = Duration::from_secs(600);

/// Everything the background job needs, owned.
struct SiteRequest {
    root: PathBuf,
    config: WorkspaceConfig,
    output: PathBuf,
    title: String,
    environment: Arc<dyn ExportEnvironment>,
}

impl SiteRequest {
    fn run(&self) -> Result<SiteReport, pica_export::ExportError> {
        let session = WorkspaceSession::open(&self.root, self.config).map_err(|error| {
            pica_export::ExportError::Io {
                context: "opening the workspace".to_owned(),
                source: std::io::Error::other(error),
            }
        })?;
        let status = self.environment.status();
        let runtime = require_ready(&status)?;
        SiteJob {
            root: session.root().to_path_buf(),
            pages: collect_pages(&session)?,
            output: self.output.clone(),
            title: self.title.clone(),
            theme: ExportTheme::Light,
            base_url: None,
            nojekyll: true,
            strict: false,
            timeout: DEADLINE,
        }
        .run(
            self.environment.as_ref(),
            runtime,
            &CancelToken::new(),
            &mut |_| {},
        )
    }
}

impl WorkbenchView {
    /// Asks for a folder and exports the workspace there as a website.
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
            let request = SiteRequest {
                root,
                config,
                output: output.clone(),
                title,
                environment,
            };
            this.update_in(cx, |_, window, cx| {
                components::toast(
                    window,
                    cx,
                    ToastKind::Info,
                    i18n::tr("site_export.exporting"),
                );
            })
            .ok();
            let result = cx
                .background_executor()
                .spawn(async move { request.run() })
                .await;
            this.update_in(cx, |_, window, cx| {
                let (kind, message) = outcome_toast(&output, result);
                components::toast(window, cx, kind, message);
            })
            .ok();
        })
        .detach();
    }
}

/// The toast that tells how a site export ended.
fn outcome_toast(
    output: &std::path::Path,
    result: Result<SiteReport, pica_export::ExportError>,
) -> (ToastKind, gpui::SharedString) {
    let args = |pairs: &[(&str, String)]| -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), value.clone()))
            .collect()
    };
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
        Err(error) => (
            ToastKind::Error,
            i18n::text(
                "site_export.failed",
                &args(&[("message", error.to_string())]),
                "The website export failed.",
            ),
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use pica_export::{ExportError, SiteIssue, SiteIssueKind, SiteReport};

    use super::*;

    fn report(issues: Vec<SiteIssue>) -> SiteReport {
        SiteReport {
            output: PathBuf::from("/out"),
            files: Vec::new(),
            pages: 3,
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
}
