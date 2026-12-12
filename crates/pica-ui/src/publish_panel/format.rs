use std::time::{SystemTime, UNIX_EPOCH};

use pica_export::SiteBuildProgress;
use pica_publish::{
    ConfigError, ConfigValues, FailureKind, LastResult, Line, Notice, PublishError, Step, TargetId,
};

use crate::i18n;

/// Formats Unix seconds `at` relative to `now` (`just_now` / `minutes_ago` / `hours_ago` / `days_ago`).
#[must_use]
pub(crate) fn age_text_at(at: u64, now: u64) -> String {
    let age = now.saturating_sub(at);
    let (key, count) = if age >= 86_400 {
        ("site_publish.days_ago", age / 86_400)
    } else if age >= 3_600 {
        ("site_publish.hours_ago", age / 3_600)
    } else if age >= 60 {
        ("site_publish.minutes_ago", age / 60)
    } else {
        return i18n::tr("site_publish.just_now");
    };
    i18n::tr_fmt!(key, count => count)
}

/// Formats Unix seconds `at` relative to the current wall clock.
#[must_use]
pub(crate) fn age_text(at: u64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    age_text_at(at, now)
}

/// Formats a target's last publish outcome (`never` / `published_ago` / `failed_ago`).
#[must_use]
pub(crate) fn result_text(last: Option<&LastResult>) -> String {
    let Some(last) = last else {
        return i18n::tr("publish_center.never");
    };
    let key = if last.ok {
        "publish_center.published_ago"
    } else {
        "publish_center.failed_ago"
    };
    i18n::tr_fmt!(key, age => &age_text(last.at))
}

use crate::ui_kit::issue_line;

pub(super) fn format_line(line: &Line) -> String {
    match line {
        Line::Text(s) => s.clone(),
        Line::Message { key, args } => {
            let owned: Vec<_> = args
                .iter()
                .map(|(k, v)| ((*k).to_owned(), v.clone()))
                .collect();
            i18n::text(key, &owned, key)
        }
    }
}

pub(super) fn format_notice(notice: &Notice) -> String {
    match notice {
        Notice::Issue(issue) => issue_line(issue),
        Notice::Hidden(path) => i18n::tr_fmt!("site_publish.hidden_path", path => path),
        Notice::Unmatched(path) => {
            i18n::tr_fmt!("site_publish.unmatched_path", path => path)
        }
    }
}

pub(super) fn format_publish_error(error: &PublishError) -> String {
    match (error.kind(), error) {
        (FailureKind::UploadTimedOut(d), _) => {
            i18n::tr_fmt!("publish_progress.upload_timeout", seconds => d.as_secs().max(1))
        }
        (FailureKind::TimedOut(d), _) => {
            i18n::tr_fmt!("publish_progress.git_timeout", seconds => d.as_secs().max(1))
        }
        (FailureKind::NeedsPreview, _) => i18n::tr("site_publish.stale"),
        (FailureKind::NeedsAuthentication, _) => i18n::tr("site_publish.auth"),
        (FailureKind::Rejected, _) => i18n::tr("site_publish.diverged"),
        (FailureKind::CredentialsInAddress, _) => i18n::tr("site_publish.credentials"),
        (_, PublishError::NoOrigin) => i18n::tr("site_publish.no_origin"),
        (_, PublishError::Config(ConfigError::InvalidUrl { .. })) => {
            i18n::tr("site_publish.invalid_site_address")
        }
        _ => i18n::tr_fmt!("site_publish.failed", error => error),
    }
}

pub(super) fn format_step_progress(step: Step) -> (String, Option<f32>) {
    match step {
        Step::CheckTarget => (i18n::tr("publish_progress.check_target"), Some(0.1)),
        Step::CollectPages => (i18n::tr("publish_progress.collect"), Some(0.2)),
        Step::Build(SiteBuildProgress::Preparing(p)) => (
            i18n::tr_fmt!("publish_progress.prepare", done => p.done, total => p.total),
            Some(0.25 + 0.25 * frac(p.done, p.total)),
        ),
        Step::Build(SiteBuildProgress::Writing(p)) => (
            i18n::tr_fmt!("publish_progress.write", done => p.done, total => p.total),
            Some(0.5 + 0.3 * frac(p.done, p.total)),
        ),
        Step::Build(SiteBuildProgress::Finishing) => {
            (i18n::tr("publish_progress.finish"), Some(0.85))
        }
        Step::CheckVisibility => (i18n::tr("publish_progress.visibility"), Some(0.9)),
        Step::CompareBranch => (i18n::tr("publish_progress.compare"), Some(0.92)),
        Step::Upload => (i18n::tr("publish_progress.upload"), None),
    }
}

fn frac(done: usize, total: usize) -> f32 {
    if total == 0 {
        0.0
    } else {
        (done.min(total) as f32) / (total as f32)
    }
}

/// Host-level actions emitted by [`PublishSidebarState`] and [`PublishWizardState`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PublishHostAction {
    /// Open the publish wizard at Step 1 (Select Target).
    OpenNewTargetWizard,
    /// Open the publish wizard pre-filled with a validated saved target.
    OpenTargetWizard {
        kind: String,
        values: ConfigValues,
        preview_now: bool,
    },
    /// Hand off to the guided GitHub Docs Site flow (`GITHUB_PAGES_KIND`).
    LaunchGitHubDocsSite,
    /// Open the workspace site visibility manager (`.pica-site.toml` / front matter).
    ManageSiteVisibility,
    /// A publish completed; refresh sidebar and Git panels.
    TargetPublished { kind: String, url: Option<String> },
    /// A saved target was removed from `.pica-publish/state.json`.
    TargetRemoved { id: TargetId },
}

/// Severity for user notifications emitted by the publish wizard.
pub(crate) type PublishNoticeKind = crate::status_chrome::ToastSeverity;

/// Toast notification emitted after publish completion or errors.
pub(crate) type PublishNotice = crate::ui_kit::PanelNotice<String>;
