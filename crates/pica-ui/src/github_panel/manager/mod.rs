//! Unified account-wide GitHub Manager (`github_manager` plugin):
//!
//! 1. **Published Sites** (`ManagerTab::Sites`): inspect & manage all GitHub Pages
//!    sites across `<login>/docs` or any repository in the user's account.
//! 2. **Repository Files** (`ManagerTab::Files`): browse, search, create, edit,
//!    commit, download, and delete files across all public & private repositories.
//! 3. **Sync & Overwrite** (`ManagerTab::Sync`): inspect local Git status & diffs
//!    across any selected local workspace folder, fetch/pull/commit+push, and run
//!    protected remote-to-local (with auto backup & artifact-branch refusal) or
//!    local-to-remote (with lease & branch-name confirmation) overwrites.
//! 4. **Branches & Git** (`ManagerTab::Git`): branch CRUD, dry-run merge preview,
//!    merge & conflict resolution, and commit history with revert.

mod ops;
mod state;
mod tab_files;
mod tab_git;
mod tab_sites;
mod tab_sync;
mod view;

use std::path::PathBuf;

use pica_git::{
    BranchInfo, CommitSummary, MergeOutcome, MergePreview, OverwritePreview, OverwriteResult,
    PushCommand, RemotePublishedSite, WorkspaceGitStatus,
};
use pica_github::{BranchSummary, FileCommitResult, FileContent, Pages, Repo, RepoTree};

use crate::i18n;

use super::service::AccountError;

/// Overlay dialog key exposed for focus, accessibility, and headless tests.
pub(crate) const GITHUB_MANAGER_DIALOG_KEY: &str = "github-manager-dialog";

/// The 4 primary views inside the unified GitHub Manager.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ManagerTab {
    #[default]
    Sites,
    Files,
    Sync,
    Git,
}

impl ManagerTab {
    pub(crate) const ALL: [Self; 4] = [Self::Sites, Self::Files, Self::Sync, Self::Git];

    #[must_use]
    pub(crate) const fn index(self) -> usize {
        match self {
            Self::Sites => 0,
            Self::Files => 1,
            Self::Sync => 2,
            Self::Git => 3,
        }
    }

    #[must_use]
    pub(crate) const fn from_index(index: usize) -> Self {
        match index {
            0 => Self::Sites,
            1 => Self::Files,
            2 => Self::Sync,
            3 => Self::Git,
            _ => Self::Sites,
        }
    }

    #[must_use]
    pub(crate) fn label(self) -> String {
        match self {
            Self::Sites => i18n::tr("github_manager.tab_sites"),
            Self::Files => i18n::tr("github_manager.tab_files"),
            Self::Sync => i18n::tr("github_manager.tab_sync"),
            Self::Git => i18n::tr("github_manager.tab_git"),
        }
    }
}

/// Visibility filter for the account-wide repository list.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum RepoVisibilityFilter {
    #[default]
    All,
    Public,
    Private,
}

impl RepoVisibilityFilter {
    pub(super) const fn index(self) -> usize {
        match self {
            Self::All => 0,
            Self::Public => 1,
            Self::Private => 2,
        }
    }

    pub(super) const fn from_index(index: usize) -> Self {
        match index {
            1 => Self::Public,
            2 => Self::Private,
            _ => Self::All,
        }
    }

    pub(super) fn matches(self, repo: &Repo) -> bool {
        match self {
            Self::All => true,
            Self::Public => !repo.private,
            Self::Private => repo.private,
        }
    }
}

/// Launch context provided by the workbench when opening the GitHub Manager.
#[derive(Clone, Debug)]
pub(crate) struct ManagerLaunchContext {
    /// Currently open workspace folder, if in Workspace mode.
    pub active_workspace: Option<PathBuf>,
    /// All known local workspace folders (active + pinned + recent) for
    /// unified multi-workspace Git management.
    pub known_workspaces: Vec<PathBuf>,
    /// Configured push command (`git push` or `git send-pack`).
    pub push_command: PushCommand,
    /// Whether the `site_publishing` plugin is enabled.
    pub site_publishing_enabled: bool,
    /// Private Git cache directory used by `pica_git::Publisher`.
    pub cache_dir: PathBuf,
}

impl ManagerLaunchContext {
    /// Creates a launch context for a single workspace with production cache dir.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn for_test(workspace: PathBuf, cache_dir: PathBuf) -> Self {
        Self {
            active_workspace: Some(workspace.clone()),
            known_workspaces: vec![workspace],
            push_command: PushCommand::Push,
            site_publishing_enabled: true,
            cache_dir,
        }
    }
}

/// Metadata for the repository currently inspected in the Published Sites tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PagesRepoSummary {
    pub owner: String,
    pub name: String,
    pub clone_url: String,
    pub html_url: String,
    pub pages: Option<Pages>,
    pub branch: String,
}

/// Snapshot of a local workspace Git repository for Tab 3 & Tab 4.
#[derive(Clone, Debug)]
pub(super) struct LocalGitSnapshot {
    pub is_git_repo: bool,
    pub status: Option<WorkspaceGitStatus>,
    pub branches: Vec<BranchInfo>,
    pub log: Vec<CommitSummary>,
}

/// Inline destructive confirmation banner displayed inside the Manager dialog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum PendingConfirm {
    DisablePages {
        owner: String,
        name: String,
    },
    DeleteSite {
        repo_url: String,
        branch: String,
        subdir: Option<String>,
        label: String,
    },
    DeleteSiteFile {
        repo_url: String,
        branch: String,
        subdir: Option<String>,
        path: String,
    },
    DeleteRepoFile {
        owner: String,
        name: String,
        branch: String,
        path: String,
        sha: String,
    },
    DeleteBranch {
        name: String,
    },
    RevertCommit {
        sha: String,
        short_sha: String,
    },
}

/// Transient status/error banner shown inside the Manager dialog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::github_panel) enum ManagerBanner {
    Success(String),
    Info(String),
    Warning(String),
    Error(String),
}

/// Background completions delivered into [`GitHubManagerState`].
pub(super) enum ManagerEvent {
    ReposLoaded {
        generation: u64,
        result: Result<Vec<Repo>, AccountError>,
    },
    SitesLoaded {
        generation: u64,
        summary: Option<PagesRepoSummary>,
        result: Result<Vec<RemotePublishedSite>, String>,
        auth_error: Option<AccountError>,
    },
    PagesEnabled {
        generation: u64,
        result: Result<Pages, AccountError>,
    },
    PagesDisabled {
        generation: u64,
        result: Result<(), AccountError>,
    },
    SiteDeleted {
        generation: u64,
        result: Result<(), String>,
        auth_error: Option<AccountError>,
    },
    BranchesLoaded {
        generation: u64,
        owner: String,
        name: String,
        result: Result<Vec<BranchSummary>, AccountError>,
    },
    TreeLoaded {
        generation: u64,
        owner: String,
        name: String,
        branch: String,
        result: Result<RepoTree, AccountError>,
    },
    FileLoaded {
        generation: u64,
        path: String,
        result: Result<FileContent, AccountError>,
    },
    FileSaved {
        generation: u64,
        result: Result<FileCommitResult, AccountError>,
    },
    FileDeleted {
        generation: u64,
        path: String,
        result: Result<FileCommitResult, AccountError>,
    },
    FileDownloaded {
        generation: u64,
        result: Result<PathBuf, String>,
    },
    LocalGitLoaded {
        generation: u64,
        target: PathBuf,
        result: Result<LocalGitSnapshot, String>,
    },
    DiffLoaded {
        generation: u64,
        path: String,
        result: Result<String, String>,
    },
    GitActionDone {
        generation: u64,
        banner: ManagerBanner,
        refresh_local: bool,
        auth_error: Option<AccountError>,
    },
    OverwritePreviewed {
        generation: u64,
        result: Result<OverwritePreview, String>,
        auth_error: Option<AccountError>,
    },
    OverwriteApplied {
        generation: u64,
        result: Result<OverwriteResult, String>,
        auth_error: Option<AccountError>,
    },
    MergePreviewed {
        generation: u64,
        result: Result<MergePreview, String>,
    },
    MergeFinished {
        generation: u64,
        result: Result<MergeOutcome, String>,
    },
}

pub(crate) use self::state::GitHubManagerState;
