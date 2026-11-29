//! The words of the docs-site flow: what the confirmation says, why a step
//! stopped, and the success.

use gpui::{App, SharedString, Window};

use super::super::{DocsError, Preview};
use crate::components::{ToastKind, clear_toasts, toast, toast_with_action};
use crate::git;
use crate::github::links;
use crate::github::{self, text};
use crate::i18n;
use crate::shell::site_export;

/// The confirmation text: the pages and assets, the address, the change on the
/// branch, what gets created or turned on, and the first problems the build found.
pub(super) fn preview_message(preview: &Preview) -> SharedString {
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
        move |window, cx| links::open_site_or_refuse(&address, window, cx),
    );
}

/// Shows why the publish stopped. An expired sign-in also signs the account out.
pub(super) fn finish_error(error: DocsError, window: &mut Window, cx: &mut App) {
    if let DocsError::Account(account) = &error {
        github::account_failed(account, window, cx);
    }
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
