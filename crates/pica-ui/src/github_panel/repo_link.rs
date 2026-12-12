use std::path::Path;
use std::time::Duration;

use pica_git::{CancelToken, GitConfig, GitError, Repo as GitRepo};
use pica_github::{NewRepo, Repo, User};
use pica_workspace::uri::encode_path;

use crate::i18n;

use super::service::{AccountError, GitHubService};

/// Safe HTTPS link check for GitHub sign-in and account pages.
#[must_use]
pub(crate) fn is_https_link(url: &str) -> bool {
    url.starts_with("https://") && pica_markdown::is_safe_url(url, false)
}

/// Safe HTTP(S) link check for published site addresses (custom domains may use HTTP).
pub(crate) use crate::ui_kit::is_site_link;

/// Avatar initials: first character of first two alphanumeric words, or first two chars.
#[must_use]
pub(crate) fn initials(login: &str) -> String {
    let words: Vec<&str> = login
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let raw: String = match words.as_slice() {
        [] => login.chars().take(2).collect(),
        [only] => only.chars().take(2).collect(),
        [first, second, ..] => first
            .chars()
            .take(1)
            .chain(second.chars().take(1))
            .collect(),
    };
    raw.to_uppercase()
}

/// Account menu header: `"Display Name (@login)"` or `"login (@login)"`.
#[must_use]
pub(crate) fn menu_header(user: &User) -> String {
    let name = user
        .name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .unwrap_or(user.login.as_str());
    format!("{name} (@{})", user.login)
}

/// Formats remaining code lifetime as `mm:ss`.
#[must_use]
pub(crate) fn format_countdown(remaining: Duration) -> String {
    let secs = remaining.as_secs();
    format!("{:02}:{:02}", secs / 60, secs % 60)
}

/// Computes percent-encoded published site URL under `<pages_root>/<folder>/`.
#[must_use]
pub(crate) fn docs_site_address(pages_root: &str, folder: &str) -> String {
    format!(
        "{}/{}/",
        pages_root.trim_end_matches('/'),
        encode_path(folder)
    )
}

/// Extracts a friendly folder display name from a workspace root path.
#[must_use]
pub(crate) fn folder_name(root: &Path) -> String {
    root.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| "notes".to_owned())
}

/// Explains an [`AccountError`] in the active locale.
#[must_use]
pub(crate) fn explain_account_error(error: &AccountError) -> String {
    match error {
        AccountError::Cancelled => i18n::tr("github.error_cancelled"),
        AccountError::Expired => i18n::tr("github.error_expired"),
        AccountError::Denied => i18n::tr("github.error_denied"),
        AccountError::Network => i18n::tr("github.error_network"),
        AccountError::Timeout => i18n::tr("github.error_timeout"),
        AccountError::Store => i18n::tr("github.error_store"),
        AccountError::NeedsSignIn => i18n::tr("github.error_needs_sign_in"),
        AccountError::Other(message) => message.clone(),
    }
}

pub(super) fn describe_git_error(error: &GitError) -> String {
    match error {
        GitError::Timeout(duration) => {
            i18n::tr_fmt!("publish_progress.git_timeout", seconds => duration.as_secs().max(1))
        }
        GitError::Cancelled => i18n::tr("git.cancelled"),
        GitError::Busy => i18n::tr("git.err_busy"),
        GitError::AuthenticationNeeded { .. } => i18n::tr("git.err_auth"),
        GitError::IdentityMissing => i18n::tr("git.err_identity"),
        GitError::NoRemote => i18n::tr("git.err_no_remote"),
        GitError::PushRejected { .. } => i18n::tr("git.err_rejected"),
        GitError::PushTransportUnsupported { scheme } => {
            i18n::tr_fmt!("git.err_push_transport", scheme => scheme)
        }
        GitError::StalePlan => i18n::tr("git.err_stale"),
        GitError::Failed {
            command, stderr, ..
        } => i18n::tr_fmt!("git.err_failed", command => command, detail => stderr),
        other => i18n::tr_fmt!("git.err_other", detail => other),
    }
}

// ---------------------------------------------------------------------------
// Create Repository local + GitHub flow (never auto-commits or pushes)
// ---------------------------------------------------------------------------

/// Outcome of linking a repository when creation succeeded but linking failed.
#[derive(Debug)]
pub(crate) struct LinkFailure {
    pub created: Repo,
    pub error: GitError,
}

/// Errors returned by [`create_and_link`] and [`link_folder`].
#[derive(Debug, thiserror::Error)]
pub(crate) enum CreateRepoError {
    #[error(transparent)]
    Account(#[from] AccountError),
    #[error(transparent)]
    Git(#[from] GitError),
    #[error("this folder is inside another Git repository")]
    InsideRepository,
    #[error("this folder already has an origin: {url}")]
    OriginExists { url: String },
    #[error("the repository was created, but this folder could not be linked to it")]
    Linking(Box<LinkFailure>),
}

/// Runs `git init -b main` if needed, verifies `origin`, creates the GitHub repo,
/// and configures `origin`. Never auto-commits or pushes.
pub(crate) fn create_and_link(
    service: &dyn GitHubService,
    root: &Path,
    request: &NewRepo,
    replace_origin: bool,
    cancel: &CancelToken,
) -> Result<Repo, CreateRepoError> {
    let repo = workspace_git_repo(root, cancel)?;
    check_existing_origin(&repo, replace_origin, cancel)?;
    if cancel.is_cancelled() {
        return Err(GitError::Cancelled.into());
    }
    let created = service.create_repo(request)?;
    set_origin(&repo, &created.clone_url, replace_origin, cancel).map_err(|error| {
        CreateRepoError::Linking(Box::new(LinkFailure {
            created: created.clone(),
            error,
        }))
    })?;
    Ok(created)
}

/// Retries pointing `origin` at an already-created repository without creating another.
pub(crate) fn link_folder(
    root: &Path,
    clone_url: &str,
    replace_origin: bool,
    cancel: &CancelToken,
) -> Result<(), CreateRepoError> {
    let repo = workspace_git_repo(root, cancel)?;
    check_existing_origin(&repo, replace_origin, cancel)?;
    set_origin(&repo, clone_url, replace_origin, cancel)?;
    Ok(())
}

fn workspace_git_repo(root: &Path, cancel: &CancelToken) -> Result<GitRepo, CreateRepoError> {
    match GitRepo::discover(&GitConfig::system(), root, cancel)? {
        Some(repo) if repo.is_top_level() => Ok(repo),
        Some(_) => Err(CreateRepoError::InsideRepository),
        None => Ok(GitRepo::init(root, cancel)?),
    }
}

fn check_existing_origin(
    repo: &GitRepo,
    replace_origin: bool,
    cancel: &CancelToken,
) -> Result<(), CreateRepoError> {
    match repo.origin_url(cancel)? {
        Some(url) if !replace_origin => Err(CreateRepoError::OriginExists { url }),
        _ => Ok(()),
    }
}

fn set_origin(
    repo: &GitRepo,
    url: &str,
    replace_origin: bool,
    cancel: &CancelToken,
) -> Result<(), GitError> {
    if replace_origin {
        repo.replace_origin(url, cancel)
    } else {
        repo.add_origin(url, cancel)
    }
}

pub(super) fn describe_create_error(error: &CreateRepoError) -> String {
    match error {
        CreateRepoError::Account(err) => explain_account_error(err),
        CreateRepoError::Git(err) => describe_git_error(err),
        CreateRepoError::InsideRepository => i18n::tr("github.inside_repository"),
        CreateRepoError::OriginExists { url } => i18n::tr_fmt!("github.origin_exists", url => url),
        CreateRepoError::Linking(failure) => {
            i18n::tr_fmt!("github.linking_failed", url => &failure.created.html_url, message => &describe_git_error(&failure.error))
        }
    }
}
