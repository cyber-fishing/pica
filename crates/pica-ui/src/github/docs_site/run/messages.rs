//! The words of the docs-site flow: what the confirmation says, why a step
//! stopped, and the success.

use gpui::{App, SharedString, Window};

use super::super::{DocsError, Preview};
use crate::components::{ToastKind, toast, toast_with_action};
use crate::git;
use crate::github::links;
use crate::github::{self, text};
use crate::i18n;
use crate::shell::site_export;
use crate::task_center::work;

/// The confirmation text: the pages and assets, the address, the change on the
/// branch, what gets created or turned on, and the first problems the build found.
pub(super) fn preview_message(preview: &Preview) -> SharedString {
    let mut message = String::new();
    if preview.plan.removed > 0 {
        message.push_str(&i18n::text(
            "site_visibility.removed_warning",
            &site_export::args(&[("count", preview.plan.removed.to_string())]),
            "Published files will be removed.",
        ));
        message.push_str("\n\n");
    }
    message.push_str(&i18n::text(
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
    ));
    message.push('\n');
    message.push_str(&site_export::hidden_line(preview.built.hidden));
    if preview.creates_repository {
        message.push_str("\n\n");
        message.push_str(&i18n::text(
            "github.docs_create_repository",
            &site_export::args(&[("repository", preview.repository.clone())]),
            "Create the public repository %{repository}.",
        ));
    }
    if preview.enables_pages {
        message.push_str("\n\n");
        message.push_str(&i18n::text(
            "github.docs_enable_pages",
            &site_export::args(&[("repository", preview.repository.clone())]),
            "Turn on GitHub Pages for %{repository}.",
        ));
    }
    if let Some(path) = &preview.root_conflict {
        message.push_str("\n\n");
        message.push_str(&i18n::text(
            "github.docs_root_foreign",
            &site_export::args(&[("path", path.clone())]),
            "The docs root already has your own file; no overview page was added.",
        ));
    }
    if let Some(reason) = &preview.root_skipped {
        message.push_str("\n\n");
        message.push_str(&i18n::text(
            "github.docs_root_skipped",
            &site_export::args(&[("reason", reason.clone())]),
            "Pica could not add the overview page; the site is published without it.",
        ));
    }
    message.push_str(&site_export::unmatched_lines(&preview.built.unmatched));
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

/// The success toast, with a button that opens the site.
pub(super) fn published(address: &str, window: &mut Window, cx: &mut App) {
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
        move |window, cx| links::open_site_or_refuse(&address, window, cx),
    );
}

/// Shows why the publish stopped. An expired sign-in also signs the account out.
pub(super) fn finish_error(error: DocsError, window: &mut Window, cx: &mut App) {
    if let DocsError::Account(account) | DocsError::Pages(account) = &error {
        github::account_failed(account, window, cx);
    }
    let (kind, message) = error_status(&error);
    toast(window, cx, kind, message);
}

pub(super) fn error_status(error: &DocsError) -> (ToastKind, SharedString) {
    match error {
        DocsError::PushCancelled => (
            ToastKind::Warning,
            i18n::tr("publish_progress.upload_cancelled"),
        ),
        DocsError::PushTimeout(duration) => (ToastKind::Error, work::push_timeout(*duration)),
        DocsError::Pages(error) => (
            ToastKind::Warning,
            i18n::text(
                "github.docs_pages_failed",
                &site_export::args(&[("message", text::explain(error).to_string())]),
                "The site was pushed. GitHub Pages configuration failed.",
            ),
        ),
        DocsError::Cancelled => (ToastKind::Info, i18n::tr("github.docs_cancelled")),
        DocsError::VisibilityChanged => (
            ToastKind::Warning,
            i18n::tr("site_visibility.changed_while_building"),
        ),
        other => (
            ToastKind::Error,
            i18n::text(
                "github.docs_failed",
                &site_export::args(&[("message", failure_text(other))]),
                "The docs site could not be published.",
            ),
        ),
    }
}

/// The reason a step failed, in the interface language.
fn failure_text(error: &DocsError) -> String {
    match error {
        DocsError::Account(error) => text::explain(error).to_string(),
        DocsError::Build(error) => site_export::failure_toast(error).1.to_string(),
        DocsError::Git(pica_git::GitError::Timeout(duration)) => {
            work::git_timeout(*duration).to_string()
        }
        DocsError::Git(error) => git::describe(error).to_string(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::docs_site::BuiltSite;
    use crate::github::publish::PlanSummary;

    fn preview(removed: usize, hidden: usize) -> Preview {
        Preview {
            built: BuiltSite {
                pages: 4,
                hidden,
                unmatched: vec!["拼错 🙂.md".to_owned()],
                visibility_digest: None,
                assets: 2,
                issues: Vec::new(),
            },
            plan: PlanSummary {
                added: 1,
                modified: 2,
                removed,
            },
            address: "https://例子.github.io/docs/笔记 🙂/".to_owned(),
            repository: "例子/docs".to_owned(),
            creates_repository: false,
            enables_pages: false,
            root_conflict: None,
            root_skipped: None,
        }
    }

    #[test]
    fn removals_come_first_and_the_hidden_count_is_stated() {
        let text = preview_message(&preview(3, 5)).to_string();
        let first = text.split("\n\n").next().unwrap_or_default();
        assert!(first.contains('3'), "the warning leads: {text}");
        assert!(text.contains('5'), "the hidden count: {text}");
        assert!(text.contains("笔记 🙂"), "{text}");
        assert!(
            text.contains("拼错 🙂.md"),
            "unmatched entries are listed: {text}"
        );
    }

    #[test]
    fn without_removals_there_is_no_warning_paragraph() {
        let with = preview_message(&preview(3, 0)).to_string();
        let without = preview_message(&preview(0, 0)).to_string();
        assert_eq!(
            with.matches("\n\n").count(),
            without.matches("\n\n").count() + 1
        );
    }
}
