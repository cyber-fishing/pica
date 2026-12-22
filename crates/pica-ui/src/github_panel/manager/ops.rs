use std::fs;
use std::path::{Component, Path, PathBuf};

use pica_export::DocsAppearance;
use pica_git::{
    CancelToken, ConflictResolution, FileChange, FileChangeKind, GitConfig, GitError, MergeOutcome,
    MergePreview, OverwriteDirection, OverwritePreview, OverwriteResult, Publisher, PushCommand,
    Repo as GitRepo, Timeouts,
};
use pica_github::{
    BranchSummary, FileCommitResult, FileContent, Pages, PagesSource, Repo, RepoTree,
};

use crate::i18n;

use super::super::PAGES_BRANCH;
use super::super::repo_link::{describe_git_error, explain_account_error};
use super::super::service::{AccountError, GitHubService};
use super::sync_toolbar::repo_label;
use super::{LocalGitSnapshot, PagesRepoSummary, SiteListing};

const COMMIT_LOG_LIMIT: usize = 25;

pub(super) fn git_config(push_command: PushCommand) -> GitConfig {
    GitConfig::system()
        .with_push(push_command)
        .with_timeouts(Timeouts::site_publish())
}

pub(super) fn load_repos(service: &dyn GitHubService) -> Result<Vec<Repo>, AccountError> {
    service.list_repos()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn load_sites_for_repo(
    service: &dyn GitHubService,
    owner: &str,
    name: &str,
    clone_url: &str,
    html_url: &str,
    cache_dir: &Path,
    push_command: PushCommand,
    cancel: &CancelToken,
) -> (
    Option<PagesRepoSummary>,
    Result<SiteListing, String>,
    Option<AccountError>,
) {
    let pages = match service.repo_pages(owner, name) {
        Ok(pages) => pages,
        Err(err) => {
            let msg = explain_account_error(&err);
            return (None, Err(msg), Some(err));
        }
    };
    let branch = pages
        .as_ref()
        .map(|p| p.source.branch.trim())
        .filter(|b| !b.is_empty())
        .unwrap_or(PAGES_BRANCH)
        .to_owned();
    let summary = PagesRepoSummary {
        owner: owner.to_owned(),
        name: name.to_owned(),
        clone_url: clone_url.to_owned(),
        html_url: html_url.to_owned(),
        pages,
        branch: branch.clone(),
    };
    let auth = match service.git_auth() {
        Ok(auth) => auth,
        Err(err) => {
            let msg = explain_account_error(&err);
            return (Some(summary), Err(msg), Some(err));
        }
    };
    let publisher = Publisher::new(git_config(push_command));
    let sites = publisher
        .list_published_sites(cache_dir, clone_url, &branch, auth.as_ref(), cancel)
        .and_then(|sites| {
            let looks = match publisher.listed_appearance(cache_dir, clone_url, &branch)? {
                Some(text) => DocsAppearance::parse(&text).map_err(|err| err.to_string()),
                None => Ok(DocsAppearance::default()),
            };
            Ok(SiteListing { sites, looks })
        })
        .map_err(|err| describe_git_error(&err));
    (Some(summary), sites, None)
}

pub(super) fn enable_repo_pages(
    service: &dyn GitHubService,
    owner: &str,
    name: &str,
    branch: &str,
) -> Result<Pages, AccountError> {
    service.enable_repo_pages(
        owner,
        name,
        &PagesSource {
            branch: branch.to_owned(),
            path: "/".to_owned(),
        },
    )
}

pub(super) fn disable_repo_pages(
    service: &dyn GitHubService,
    owner: &str,
    name: &str,
) -> Result<(), AccountError> {
    service.disable_pages(owner, name)
}

pub(super) fn load_branches(
    service: &dyn GitHubService,
    owner: &str,
    name: &str,
) -> Result<Vec<BranchSummary>, AccountError> {
    service.list_branches(owner, name)
}

pub(super) fn load_tree(
    service: &dyn GitHubService,
    owner: &str,
    name: &str,
    git_ref: &str,
) -> Result<RepoTree, AccountError> {
    service.list_tree(owner, name, git_ref)
}

pub(super) fn load_file_content(
    service: &dyn GitHubService,
    owner: &str,
    name: &str,
    path: &str,
    git_ref: Option<&str>,
) -> Result<FileContent, AccountError> {
    service.get_file_content(owner, name, path, git_ref)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn upsert_remote_file(
    service: &dyn GitHubService,
    owner: &str,
    name: &str,
    path: &str,
    branch: &str,
    content: &[u8],
    message: &str,
    expected_sha: Option<&str>,
) -> Result<FileCommitResult, AccountError> {
    service.upsert_file(owner, name, path, branch, content, message, expected_sha)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn delete_remote_file(
    service: &dyn GitHubService,
    owner: &str,
    name: &str,
    path: &str,
    branch: &str,
    message: &str,
    expected_sha: &str,
) -> Result<FileCommitResult, AccountError> {
    service.delete_file(owner, name, path, branch, message, expected_sha)
}

/// Safely downloads remote bytes to `rel_path` strictly inside `workspace_root`,
/// rejecting path traversal, absolute paths, Windows separators, and symlink escapes.
pub(super) fn download_file_to_workspace(
    workspace_root: &Path,
    rel_path: &str,
    bytes: &[u8],
) -> Result<PathBuf, String> {
    let clean_rel = validate_safe_relative_path(rel_path)?;
    let canonical_root = workspace_root
        .canonicalize()
        .map_err(|e| format!("workspace unavailable: {e}"))?;
    let destination = canonical_root.join(&clean_rel);
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create parent directory: {e}"))?;
        let canonical_parent = parent
            .canonicalize()
            .map_err(|e| format!("failed to resolve destination directory: {e}"))?;
        if !canonical_parent.starts_with(&canonical_root) {
            return Err("refused to write outside the selected workspace folder".to_owned());
        }
    }
    if let Ok(meta) = fs::symlink_metadata(&destination)
        && meta.file_type().is_symlink()
    {
        return Err("refused to overwrite a symbolic link".to_owned());
    }
    fs::write(&destination, bytes).map_err(|e| format!("failed to write file: {e}"))?;
    Ok(destination)
}

fn validate_safe_relative_path(rel_path: &str) -> Result<PathBuf, String> {
    if rel_path.is_empty()
        || rel_path.starts_with('/')
        || rel_path.ends_with('/')
        || rel_path.contains('\\')
        || rel_path.chars().any(char::is_control)
    {
        return Err("invalid relative file path".to_owned());
    }
    let mut clean = PathBuf::new();
    for comp in Path::new(rel_path).components() {
        match comp {
            Component::Normal(seg) => clean.push(seg),
            _ => return Err("refused path traversal outside workspace".to_owned()),
        }
    }
    if clean.as_os_str().is_empty() {
        return Err("invalid relative file path".to_owned());
    }
    Ok(clean)
}

/// Maps a published `.html` path back to a matching local `.md` source file
/// inside `workspace_root`, if one exists.
pub(super) fn resolve_local_source_for_published_file(
    workspace_root: &Path,
    published_rel: &str,
) -> Option<PathBuf> {
    let clean = validate_safe_relative_path(published_rel).ok()?;
    let rel_str = clean.to_string_lossy();
    let stem = if let Some(prefix) = rel_str.strip_suffix("/index.html") {
        prefix
    } else if rel_str == "index.html" {
        "index"
    } else {
        rel_str.strip_suffix(".html")?
    };
    let candidate = workspace_root.join(format!("{stem}.md"));
    if candidate.is_file() {
        return Some(candidate);
    }
    if stem == "index" {
        let readme = workspace_root.join("README.md");
        if readme.is_file() {
            return Some(readme);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Local Workspace Git Operations
// ---------------------------------------------------------------------------

fn open_repo(
    root: &Path,
    push_command: PushCommand,
    cancel: &CancelToken,
) -> Result<Option<GitRepo>, String> {
    GitRepo::discover(&git_config(push_command), root, cancel)
        .map_err(|err| describe_git_error(&err))
}

pub(super) fn load_local_git_snapshot(
    root: &Path,
    push_command: PushCommand,
    cancel: &CancelToken,
) -> Result<LocalGitSnapshot, String> {
    let Some(repo) = open_repo(root, push_command, cancel)? else {
        return Ok(LocalGitSnapshot {
            is_git_repo: false,
            status: None,
            branches: Vec::new(),
            log: Vec::new(),
        });
    };
    let mut status = repo.status(cancel).map_err(|e| describe_git_error(&e))?;
    // A merge is committed as a whole, so then everything must stay visible.
    if !status.is_merging {
        status.files.retain(|file| !is_clutter(file));
    }
    let branches = repo
        .list_branches(cancel)
        .map_err(|e| describe_git_error(&e))?;
    let log = repo
        .log(COMMIT_LOG_LIMIT, cancel)
        .map_err(|e| describe_git_error(&e))?;
    Ok(LocalGitSnapshot {
        is_git_repo: true,
        status: Some(status),
        branches,
        log,
    })
}

/// New files that are no notes: Finder's folder settings and Pica's own local
/// records. Once such a file is in the repository its changes do show.
fn is_clutter(file: &FileChange) -> bool {
    let new = file.staged.is_none() && file.unstaged == Some(FileChangeKind::Untracked);
    new && file
        .path
        .split('/')
        .any(|part| matches!(part, ".DS_Store" | ".pica-publish" | ".pica-cache"))
}

/// Reads where each folder is backed up. A folder that cannot be read is left
/// out, so it is not shown as "not backed up".
pub(super) fn load_folder_repos(
    folders: Vec<PathBuf>,
    push_command: PushCommand,
    cancel: &CancelToken,
) -> Vec<(PathBuf, Option<String>)> {
    folders
        .into_iter()
        .filter(|folder| folder.is_dir())
        .filter_map(|folder| {
            let remote = match open_repo(&folder, push_command, cancel).ok()? {
                Some(repo) => repo.origin_url(cancel).ok()?,
                None => None,
            };
            Some((folder, remote.as_deref().map(repo_label)))
        })
        .collect()
}

pub(super) fn load_file_diff(
    root: &Path,
    push_command: PushCommand,
    path: &str,
    staged: bool,
    cancel: &CancelToken,
) -> Result<String, String> {
    let Some(repo) = open_repo(root, push_command, cancel)? else {
        return Err(i18n::tr("github_manager.sync_not_git_repo"));
    };
    let diff = repo
        .diff(Some(path), staged, cancel)
        .map_err(|e| describe_git_error(&e))?;
    if !diff.is_empty() || staged {
        return Ok(diff);
    }
    repo.diff(Some(path), true, cancel)
        .map_err(|e| describe_git_error(&e))
}

pub(super) fn git_fetch(
    service: &dyn GitHubService,
    root: &Path,
    push_command: PushCommand,
    remote: &str,
    cancel: &CancelToken,
) -> (Result<(), String>, Option<AccountError>) {
    let auth = match service.git_auth() {
        Ok(auth) => auth,
        Err(err) => return (Err(explain_account_error(&err)), Some(err)),
    };
    let repo = match open_repo(root, push_command, cancel) {
        Ok(Some(repo)) => repo,
        Ok(None) => return (Err(i18n::tr("github_manager.sync_not_git_repo")), None),
        Err(err) => return (Err(err), None),
    };
    match repo.fetch(remote, auth.as_ref(), cancel) {
        Ok(()) => (Ok(()), None),
        Err(err) => (Err(describe_git_error(&err)), None),
    }
}

pub(super) fn git_pull(
    service: &dyn GitHubService,
    root: &Path,
    push_command: PushCommand,
    remote: &str,
    branch: &str,
    cancel: &CancelToken,
) -> (Result<MergeOutcome, String>, Option<AccountError>) {
    let auth = match service.git_auth() {
        Ok(auth) => auth,
        Err(err) => return (Err(explain_account_error(&err)), Some(err)),
    };
    let repo = match open_repo(root, push_command, cancel) {
        Ok(Some(repo)) => repo,
        Ok(None) => return (Err(i18n::tr("github_manager.sync_not_git_repo")), None),
        Err(err) => return (Err(err), None),
    };
    match repo.pull_merge(remote, branch, auth.as_ref(), cancel) {
        Ok(outcome) => (Ok(outcome), None),
        Err(err) => (Err(describe_git_error(&err)), None),
    }
}

/// A commit to create before pushing. `paths: None` takes every change.
pub(super) struct CommitRequest {
    pub message: String,
    pub paths: Option<Vec<String>>,
}

/// Commits (when asked) and pushes to `remote` (when given).
pub(super) fn git_commit_and_push(
    service: &dyn GitHubService,
    root: &Path,
    push_command: PushCommand,
    remote: Option<&str>,
    branch: &str,
    commit: Option<&CommitRequest>,
    cancel: &CancelToken,
) -> (Result<String, String>, Option<AccountError>) {
    let repo = match open_repo(root, push_command, cancel) {
        Ok(Some(repo)) => repo,
        Ok(None) => return (Err(i18n::tr("github_manager.sync_not_git_repo")), None),
        Err(err) => return (Err(err), None),
    };
    if let Some(request) = commit
        && let Err(err) = repo.stage_and_commit(request.paths.as_deref(), &request.message, cancel)
    {
        return (Err(describe_git_error(&err)), None);
    }
    let Some(remote_name) = remote else {
        return (Ok(i18n::tr("github_manager.done_committed")), None);
    };
    // The commit is already safe locally, so a failed push must say so.
    let push_failed = |reason: String| {
        if commit.is_some() {
            i18n::tr_fmt!("github_manager.sync_committed_not_pushed", reason => &reason)
        } else {
            reason
        }
    };
    let auth = match service.git_auth() {
        Ok(auth) => auth,
        Err(err) => return (Err(push_failed(explain_account_error(&err))), Some(err)),
    };
    match repo.push_branch(remote_name, branch, None, auth.as_ref(), cancel) {
        Ok(()) => (Ok(i18n::tr("github_manager.done_pushed")), None),
        Err(err) => (Err(push_failed(describe_git_error(&err))), None),
    }
}

pub(super) fn git_preview_overwrite(
    service: &dyn GitHubService,
    root: &Path,
    push_command: PushCommand,
    remote: &str,
    branch: &str,
    direction: OverwriteDirection,
    cancel: &CancelToken,
) -> (Result<OverwritePreview, String>, Option<AccountError>) {
    let auth = match service.git_auth() {
        Ok(auth) => auth,
        Err(err) => return (Err(explain_account_error(&err)), Some(err)),
    };
    let repo = match open_repo(root, push_command, cancel) {
        Ok(Some(repo)) => repo,
        Ok(None) => return (Err(i18n::tr("github_manager.sync_not_git_repo")), None),
        Err(err) => return (Err(err), None),
    };
    let res = match direction {
        OverwriteDirection::RemoteToLocal => {
            repo.preview_remote_overwrite_local(remote, branch, auth.as_ref(), cancel)
        }
        OverwriteDirection::LocalToRemote => {
            repo.preview_local_overwrite_remote(remote, branch, auth.as_ref(), cancel)
        }
    };
    match res {
        Ok(preview) => (Ok(preview), None),
        Err(err) => (Err(describe_git_error(&err)), None),
    }
}

pub(super) fn git_apply_remote_to_local(
    service: &dyn GitHubService,
    root: &Path,
    push_command: PushCommand,
    remote: &str,
    branch: &str,
    cancel: &CancelToken,
) -> (Result<OverwriteResult, String>, Option<AccountError>) {
    let auth = match service.git_auth() {
        Ok(auth) => auth,
        Err(err) => return (Err(explain_account_error(&err)), Some(err)),
    };
    let repo = match open_repo(root, push_command, cancel) {
        Ok(Some(repo)) => repo,
        Ok(None) => return (Err(i18n::tr("github_manager.sync_not_git_repo")), None),
        Err(err) => return (Err(err), None),
    };
    match repo.apply_remote_overwrite_local(remote, branch, true, auth.as_ref(), cancel) {
        Ok(res) => (Ok(res), None),
        Err(GitError::ArtifactBranchOverwriteRefused { .. }) => {
            (Err(i18n::tr("github_manager.sync_artifact_refused")), None)
        }
        Err(err) => (Err(describe_git_error(&err)), None),
    }
}

pub(super) fn git_apply_local_to_remote(
    service: &dyn GitHubService,
    root: &Path,
    push_command: PushCommand,
    remote: &str,
    branch: &str,
    expected_remote_sha: &str,
    cancel: &CancelToken,
) -> (Result<OverwriteResult, String>, Option<AccountError>) {
    let auth = match service.git_auth() {
        Ok(auth) => auth,
        Err(err) => return (Err(explain_account_error(&err)), Some(err)),
    };
    let repo = match open_repo(root, push_command, cancel) {
        Ok(Some(repo)) => repo,
        Ok(None) => return (Err(i18n::tr("github_manager.sync_not_git_repo")), None),
        Err(err) => return (Err(err), None),
    };
    match repo.apply_local_overwrite_remote(
        remote,
        branch,
        expected_remote_sha,
        auth.as_ref(),
        cancel,
    ) {
        Ok(res) => (Ok(res), None),
        Err(err) => (Err(describe_git_error(&err)), None),
    }
}

pub(super) fn git_create_branch(
    root: &Path,
    push_command: PushCommand,
    name: &str,
    cancel: &CancelToken,
) -> Result<(), String> {
    let Some(repo) = open_repo(root, push_command, cancel)? else {
        return Err(i18n::tr("github_manager.sync_not_git_repo"));
    };
    repo.create_branch(name, None, true, cancel)
        .map_err(|e| describe_git_error(&e))
}

pub(super) fn git_checkout_branch(
    root: &Path,
    push_command: PushCommand,
    name: &str,
    cancel: &CancelToken,
) -> Result<(), String> {
    let Some(repo) = open_repo(root, push_command, cancel)? else {
        return Err(i18n::tr("github_manager.sync_not_git_repo"));
    };
    repo.checkout_branch(name, cancel)
        .map_err(|e| describe_git_error(&e))
}

pub(super) fn git_delete_branch(
    root: &Path,
    push_command: PushCommand,
    name: &str,
    cancel: &CancelToken,
) -> Result<(), String> {
    let Some(repo) = open_repo(root, push_command, cancel)? else {
        return Err(i18n::tr("github_manager.sync_not_git_repo"));
    };
    repo.delete_branch(name, false, cancel)
        .map_err(|e| describe_git_error(&e))
}

pub(super) fn git_preview_merge(
    root: &Path,
    push_command: PushCommand,
    source: &str,
    cancel: &CancelToken,
) -> Result<MergePreview, String> {
    let Some(repo) = open_repo(root, push_command, cancel)? else {
        return Err(i18n::tr("github_manager.sync_not_git_repo"));
    };
    repo.preview_merge(source, cancel)
        .map_err(|e| describe_git_error(&e))
}

pub(super) fn git_merge_branch(
    root: &Path,
    push_command: PushCommand,
    source: &str,
    cancel: &CancelToken,
) -> Result<MergeOutcome, String> {
    let Some(repo) = open_repo(root, push_command, cancel)? else {
        return Err(i18n::tr("github_manager.sync_not_git_repo"));
    };
    repo.merge_branch(source, cancel)
        .map_err(|e| describe_git_error(&e))
}

pub(super) fn git_resolve_conflict(
    root: &Path,
    push_command: PushCommand,
    path: &str,
    resolution: ConflictResolution,
    cancel: &CancelToken,
) -> Result<(), String> {
    let Some(repo) = open_repo(root, push_command, cancel)? else {
        return Err(i18n::tr("github_manager.sync_not_git_repo"));
    };
    repo.resolve_conflict(path, resolution, cancel)
        .map_err(|e| describe_git_error(&e))
}

pub(super) fn git_abort_merge(
    root: &Path,
    push_command: PushCommand,
    cancel: &CancelToken,
) -> Result<(), String> {
    let Some(repo) = open_repo(root, push_command, cancel)? else {
        return Err(i18n::tr("github_manager.sync_not_git_repo"));
    };
    repo.abort_merge(cancel).map_err(|e| describe_git_error(&e))
}

pub(super) fn git_revert_commit(
    root: &Path,
    push_command: PushCommand,
    sha: &str,
    cancel: &CancelToken,
) -> Result<String, String> {
    let Some(repo) = open_repo(root, push_command, cancel)? else {
        return Err(i18n::tr("github_manager.sync_not_git_repo"));
    };
    repo.revert_commit(sha, cancel)
        .map_err(|e| describe_git_error(&e))
}
