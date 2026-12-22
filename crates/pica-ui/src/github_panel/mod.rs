//! GitHub account integration for the Rune workbench (`github` plugin):
//! OAuth Device Flow sign-in, Activity Bar avatar & account menu, Create
//! Repository dialog, Publish GitHub Docs Site guided flow, and Git HTTPS
//! askpass credentials.
//!
//! All network calls run on background threads through [`GitHubService`];
//! tokens live only inside [`pica_github::TokenStore`] (`KeychainStore` or
//! `MemoryStore`), never in workspace files, settings, or logs.

mod dialogs;
mod docs_publish;
mod docs_site;
mod manager;
mod repo_link;
mod service;
mod state;
mod state_events;
mod view;

use std::time::Duration;

use rune::Icon;

pub(super) static ICON_GITHUB: Icon = Icon {
    name: "pica-github-mark",
    view: 16.0,
    body: r#"<path d="M8 1.5a6.5 6.5 0 0 0-2.05 12.67c.32.06.44-.14.44-.31v-1.1c-1.81.39-2.19-.87-2.19-.87-.3-.75-.72-.95-.72-.95-.59-.4.04-.4.04-.4.65.05 1 .67 1 .67.58 1 1.52.71 1.89.54.06-.42.23-.71.41-.87-1.45-.16-2.97-.72-2.97-3.22 0-.71.25-1.29.67-1.75-.07-.16-.29-.83.06-1.72 0 0 .55-.18 1.79.67a6.2 6.2 0 0 1 3.26 0c1.24-.85 1.79-.67 1.79-.67.35.89.13 1.56.06 1.72.42.46.67 1.04.67 1.75 0 2.51-1.52 3.06-2.98 3.22.23.2.44.6.44 1.21v1.8c0 .17.12.37.44.31A6.5 6.5 0 0 0 8 1.5Z" fill="currentColor"/>"#,
};

/// Element keys exposed for keyboard focus and headless tests.
pub(crate) const ACCOUNT_BUTTON_KEY: &str = "github-account";
pub(crate) const ACCOUNT_MENU_KEY: &str = "github-account-menu";
pub(crate) const SIGN_IN_DIALOG_KEY: &str = "github-sign-in-dialog";
pub(crate) const CREATE_REPO_DIALOG_KEY: &str = "github-create-repo-dialog";
pub(crate) const DOCS_SITE_DIALOG_KEY: &str = "github-docs-site-dialog";

/// GitHub OAuth applications management page opened from the account menu.
pub(crate) const MANAGE_ACCESS_URL: &str = "https://github.com/settings/applications";

const DOCS_REPO_NAME: &str = "docs";
const DOCS_REPO_DESCRIPTION: &str = "Pica docs";
const PAGES_BRANCH: &str = "gh-pages";
const PAGES_PATH: &str = "/";
const ASKPASS_HELPER: &str = "pica";
const INDEX_DEADLINE: Duration = Duration::from_secs(300);
const LISTED_ISSUES: usize = 5;

#[allow(unused_imports)]
pub(crate) use self::docs_site::{
    BuiltSiteSummary, DocsPlanSummary, DocsPublishContext, DocsPublishTarget, DocsSiteBuilder,
    DocsSitePreview, DocsSitePublisher, PagesCheckpoint,
};
#[allow(unused_imports)]
pub(crate) use self::manager::{
    GITHUB_MANAGER_DIALOG_KEY, GitHubManagerState, ManagerLaunchContext, ManagerTab,
    OverviewBuilder,
};
#[cfg(test)]
use self::manager::{SyncPanel, SyncPrimary};
#[allow(unused_imports)]
pub(crate) use self::repo_link::{
    CreateRepoError, LinkFailure, create_and_link, docs_site_address, explain_account_error,
    folder_name, format_countdown, initials, is_https_link, is_site_link, link_folder, menu_header,
};
#[allow(unused_imports)]
pub(crate) use self::service::{
    AccountError, DocsRepository, GitHubService, LiveGitHubService, SavedSignIn, SignInCode,
    askpass_in, askpass_program,
};
#[allow(unused_imports)]
pub(crate) use self::state::{
    AccountState, GitHubHostAction, GitHubHostState, GitHubNotice, GitHubNoticeAction,
    GitHubNoticeKind, SignInContinuation,
};

#[cfg(test)]
#[allow(unused_imports)]
use std::path::{Path, PathBuf};
#[cfg(test)]
#[allow(unused_imports)]
use std::sync::{Arc, Mutex};
#[cfg(test)]
#[allow(unused_imports)]
use std::time::Instant;

#[cfg(test)]
#[allow(unused_imports)]
use self::state::{CreateRepoPending, DocsSiteStage, SignInDialogPhase};
#[cfg(test)]
#[allow(unused_imports)]
use crate::async_slot::lock_mutex as lock_or_recover;
#[cfg(test)]
#[allow(unused_imports)]
use crate::theme::WorkbenchTheme;
#[cfg(test)]
#[allow(unused_imports)]
use pica_export::{
    CancelToken as ExportCancel, DocsSite, ExportEnvironment, ExportError, SiteBuildProgress,
    SiteIssue, SiteIssueKind,
};
#[cfg(test)]
#[allow(unused_imports)]
use pica_git::{
    CancelToken, GitConfig, GitError, HttpsAuth, PlannedSite, PublishPlan as GitPublishPlan,
    PushCommand, Repo as GitRepo,
};
#[cfg(test)]
#[allow(unused_imports)]
use pica_github::{
    Client, DeviceCode, Endpoints, GitHubError, MemoryStore, NewRepo, Repo, TokenStore, User,
    suggest_repo_name,
};
#[cfg(test)]
#[allow(unused_imports)]
use pica_workspace::WorkspaceConfig;
#[cfg(test)]
#[allow(unused_imports)]
use rune::col;

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#[path = "../github_panel_tests.rs"]
mod tests;
